//! Resolve a public model once. A job always refers to an immutable Hub commit.
use std::{collections::HashSet, ops::RangeInclusive, path::Path, time::Duration};

use anyhow::{Context, Result, bail, ensure};
use reqwest::{Client, StatusCode, Url, header};
use serde::{Deserialize, Serialize};
use tokio::{fs, io::AsyncWriteExt, time::sleep};

mod modelscope;
pub(crate) use modelscope::ModelScope;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Weight {
    pub path: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Snapshot {
    pub repo: String,
    pub commit: String,
    pub files: Vec<Weight>,
}

#[derive(Deserialize)]
struct Model {
    sha: String,
    private: bool,
    gated: serde_json::Value,
    siblings: Vec<Sibling>,
}

#[derive(Deserialize)]
struct Sibling {
    rfilename: String,
    lfs: Option<Lfs>,
}

#[derive(Deserialize)]
struct Lfs {
    size: u64,
    sha256: String,
}

pub fn valid_hex(value: &str, digits: usize) -> bool {
    value.len() == digits && value.bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn validate_repo(repo: &str) -> Result<()> {
    ensure!(
        repo.len() <= 200
            && repo.split('/').count() <= 2
            && repo.split('/').all(|s| {
                !s.is_empty()
                    && !s.starts_with('.')
                    && s.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
            }),
        "Enter a Hugging Face model ID such as facebook/opt-125m"
    );
    Ok(())
}

// Accept model page links only at the input boundary. The Hub client, cache,
// and torrents always use a validated repository ID, never the pasted URL.
pub fn model_id(input: &str) -> Result<&str> {
    let input = input.trim();
    let scope = input
        .strip_prefix(Site::ModelScope.base())
        .or_else(|| input.strip_prefix("https://modelscope.ai/models/"));
    let repo = if let Some(path) = scope.or_else(|| input.strip_prefix(Site::HuggingFace.base())) {
        let path = path.split(['?', '#']).next().unwrap_or_default();
        let path = path.strip_suffix('/').unwrap_or(path);
        ensure!(
            !path.starts_with("datasets/")
                && !path.starts_with("spaces/")
                && (scope.is_none() || path.contains('/')),
            "Choose a model page on Hugging Face or ModelScope"
        );
        path
    } else {
        input
    };
    ensure!(
        validate_repo(repo).is_ok(),
        "Enter a model ID such as Qwen/Qwen3.5-0.8B or its Hugging Face or ModelScope page URL"
    );
    Ok(repo)
}

pub fn validate_path(path: &str) -> Result<()> {
    ensure!(
        path.len() <= 1024
            && path.split('/').all(|s| {
                !s.is_empty()
                    && s.len() <= 255
                    && !s.starts_with('.')
                    && s.is_ascii()
                    && !s.contains([':', '\\'])
                    && !s.chars().any(char::is_control)
            }),
        "Cannot safely save the file at {path:?}"
    );
    Ok(())
}

fn looks_like_weight(path: &str) -> bool {
    let Some((_, ext)) = path.rsplit_once('.') else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "safetensors"
            | "bin"
            | "gguf"
            | "ggml"
            | "pt"
            | "pth"
            | "ckpt"
            | "msgpack"
            | "h5"
            | "onnx"
            | "ot"
            | "npz"
            | "tflite"
            | "pb"
            | "mlmodel"
            | "data"
            | "params"
    )
}

impl Snapshot {
    pub fn total(&self) -> u64 {
        self.files.iter().map(|f| f.size).sum()
    }

    pub fn validate(&self) -> Result<()> {
        validate_repo(&self.repo)?;
        ensure!(valid_hex(&self.commit, 40), "Invalid Hub commit ID");
        ensure!(!self.files.is_empty(), "No public LFS weight files found");
        let mut names = HashSet::new();
        let mut bytes = 0u64;
        for f in &self.files {
            validate_path(&f.path)?;
            ensure!(
                names.insert(f.path.to_ascii_lowercase()),
                "File names must be unique, even when case is ignored"
            );
            ensure!(
                f.size > 0 && valid_hex(&f.sha256, 64),
                "Invalid weight file metadata"
            );
            bytes = bytes
                .checked_add(f.size)
                .context("Total file size exceeds the supported range")?;
        }
        ensure!(
            bytes <= 2 * 1024u64.pow(4),
            "Select up to 2 TiB of weights per transfer"
        );
        Ok(())
    }

    pub fn same_revision(&self, other: &Self) -> bool {
        self.repo.eq_ignore_ascii_case(&other.repo) && self.commit == other.commit
    }

    // Hub paths define the canonical v1 piece order, regardless of the order
    // in which the selections were submitted or imported.
    pub fn union(&self, other: &Self) -> Result<Self> {
        ensure!(self.same_revision(other), "Different model revisions");
        let mut result = self.clone();
        result.files.extend_from_slice(&other.files);
        result.files.sort_by(|a, b| a.path.cmp(&b.path));
        result.files.dedup();
        // Two records with the same path but different digests or sizes
        // survive deduplication and fail the unique path check.
        result.validate()?;
        Ok(result)
    }

    pub fn select(&self, paths: &[String]) -> Result<Self> {
        let selected: HashSet<_> = paths.iter().collect();
        let mut result = self.clone();
        result.files.retain(|f| selected.contains(&f.path));
        ensure!(
            result.files.len() == paths.len(),
            "The selected files are unavailable in this model revision"
        );
        result.validate()?;
        Ok(result)
    }
}

// Only these origins can supply WebSeed pieces. An imported url-list
// never controls the URLs used by the HTTP client.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Site {
    #[default]
    HuggingFace,
    HfMirror,
    ModelScope,
}

#[derive(Clone, Serialize)]
pub struct WebSeedInfo {
    name: &'static str,
    pub url: String,
}

// BEP 19 appends the torrent name (the Hub commit). ModelScope has independent
// commits, so its verified file URLs are resolved only at download time.
pub fn webseeds(repo: &str) -> impl Iterator<Item = WebSeedInfo> {
    Site::BEP19.into_iter().map(move |site| site.info(repo))
}

impl Site {
    pub const BEP19: [Self; 2] = [Self::HuggingFace, Self::HfMirror];

    fn info(self, repo: &str) -> WebSeedInfo {
        WebSeedInfo {
            name: match self {
                Self::HuggingFace => "Hugging Face",
                Self::HfMirror => "HF-Mirror",
                Self::ModelScope => "ModelScope",
            },
            url: format!("{}{repo}/resolve/", self.base()),
        }
    }

    pub fn base(self) -> &'static str {
        match self {
            Self::HuggingFace => "https://huggingface.co/",
            Self::HfMirror => "https://hf-mirror.com/",
            Self::ModelScope => "https://www.modelscope.ai/models/",
        }
    }
}

#[derive(Clone)]
pub struct Hub {
    client: Client,
    base: Url,
    mirror: Option<Url>,
    modelscope: Option<Url>,
}

impl Hub {
    pub fn new() -> Result<Self> {
        let mut hub = Self::at(Site::HuggingFace.base())?;
        hub.mirror = Some(Url::parse(Site::HfMirror.base())?);
        hub.modelscope = Some(Url::parse(Site::ModelScope.base())?);
        Ok(hub)
    }

    pub(crate) fn at(base: &str) -> Result<Self> {
        let client = Client::builder()
            .user_agent(concat!("HF-Torrent-Desktop/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(15))
            .read_timeout(Duration::from_secs(45))
            .build()?;
        Ok(Self {
            client,
            base: Url::parse(base)?,
            mirror: None,
            modelscope: None,
        })
    }

    pub fn has_mirror(&self) -> bool {
        self.mirror.is_some()
    }

    pub(crate) fn has_modelscope(&self, repo: &str) -> bool {
        self.modelscope.is_some() && repo.contains('/')
    }

    pub(crate) fn preview_seeds(&self, repo: &str) -> Vec<WebSeedInfo> {
        let mut seeds: Vec<_> = webseeds(repo).collect();
        if self.has_modelscope(repo) {
            seeds.push(Site::ModelScope.info(repo));
        }
        seeds
    }

    #[cfg(test)]
    pub fn with_mirror(mut self, mirror: &Hub) -> Self {
        self.mirror = Some(mirror.base.clone());
        self
    }

    pub async fn inspect(&self, repo: &str, revision: &str) -> Result<Snapshot> {
        let repo = model_id(repo)?;
        ensure!(
            !revision.is_empty() && revision.len() <= 256 && !matches!(revision, "." | ".."),
            "Enter a branch, tag, or commit ID"
        );
        let mut url = self.base.join(&format!("api/models/{repo}/revision"))?;
        url.path_segments_mut().unwrap().push(revision);
        url.query_pairs_mut().append_pair("blobs", "true");
        let response = self
            .client
            .get(url)
            .send()
            .await
            .context("Could not connect to Hugging Face")?;
        match response.status() {
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                bail!("This model is missing or requires authorization. Choose a public model.")
            }
            StatusCode::NOT_FOUND => bail!("Model or revision not found"),
            _ => {}
        }
        let model: Model = response
            .error_for_status()?
            .json()
            .await
            .context("Could not read the model's file list")?;
        ensure!(
            !model.private && model.gated == false,
            "Choose a public model that requires no authorization"
        );
        if valid_hex(revision, 40) {
            ensure!(
                model.sha == revision,
                "The Hub returned a different commit than requested"
            );
        }
        let mut files: Vec<_> = model
            .siblings
            .into_iter()
            .filter(|s| looks_like_weight(&s.rfilename))
            .filter_map(|s| {
                s.lfs.map(|lfs| Weight {
                    path: s.rfilename,
                    size: lfs.size,
                    sha256: lfs.sha256,
                })
            })
            .collect();
        files.sort_by(|a, b| a.path.cmp(&b.path));
        let snapshot = Snapshot {
            repo: repo.to_string(),
            commit: model.sha,
            files,
        };
        ensure!(valid_hex(&snapshot.commit, 40), "Invalid Hub commit ID");
        ensure!(
            !snapshot.files.is_empty(),
            "No public LFS weight files found"
        );
        // Only the selected subset needs to fit a torrent and the destination filesystem.
        Ok(snapshot)
    }

    fn resolve(base: &Url, snapshot: &Snapshot, file: &Weight) -> Result<Url> {
        let mut url = base.join(&format!("{}/resolve/{}", snapshot.repo, snapshot.commit))?;
        url.path_segments_mut()
            .unwrap()
            .extend(file.path.split('/'));
        Ok(url)
    }

    pub(crate) fn webseed_url(
        &self,
        site: Site,
        snapshot: &Snapshot,
        file: &Weight,
        scope: &ModelScope,
    ) -> Result<Url> {
        let base = match site {
            Site::HuggingFace => &self.base,
            Site::HfMirror => self
                .mirror
                .as_ref()
                .context("HF-Mirror is not configured")?,
            Site::ModelScope => {
                return scope
                    .get(&file.path)
                    .cloned()
                    .context("No matching ModelScope weight");
            }
        };
        Self::resolve(base, snapshot, file)
    }

    async fn response(
        &self,
        url: &Url,
        size: u64,
        start: u64,
        end: u64,
    ) -> Result<reqwest::Response> {
        ensure!(start <= end && end < size, "Invalid HTTP byte range");
        let mut req = self
            .client
            .get(url.clone())
            .header(header::ACCEPT_ENCODING, "identity");
        let whole = start == 0 && end == size - 1;
        if !whole {
            req = req.header(header::RANGE, format!("bytes={start}-{end}"));
        }
        let resp = req
            .send()
            .await
            .map_err(|e| e.without_url())?
            .error_for_status()
            .map_err(|e| e.without_url())?;
        if resp.status() == StatusCode::PARTIAL_CONTENT {
            let expected = format!("bytes {start}-{end}/{size}");
            ensure!(
                resp.headers()
                    .get(header::CONTENT_RANGE)
                    .and_then(|v| v.to_str().ok())
                    == Some(&expected),
                "Unexpected WebSeed Content-Range. Expected {expected}"
            );
        } else {
            ensure!(
                whole && resp.status() == StatusCode::OK,
                "The HTTP server did not return the requested byte range"
            );
        }
        ensure!(
            resp.content_length().is_none_or(|n| n == end - start + 1),
            "Unexpected HTTP response length"
        );
        Ok(resp)
    }

    pub(crate) async fn range(
        &self,
        url: &Url,
        size: u64,
        range: RangeInclusive<u64>,
        mut received: impl FnMut(u64),
    ) -> Result<Vec<u8>> {
        let (start, end) = range.into_inner();
        let mut response = self.response(url, size, start, end).await?;
        let len = (end - start + 1) as usize;
        let mut bytes = Vec::with_capacity(len);
        while let Some(chunk) = response.chunk().await.map_err(|e| e.without_url())? {
            ensure!(
                bytes.len() + chunk.len() <= len,
                "The WebSeed returned more bytes than requested"
            );
            received(chunk.len() as u64);
            bytes.extend_from_slice(&chunk);
        }
        ensure!(bytes.len() == len, "Incomplete WebSeed response");
        Ok(bytes)
    }

    // Only the HTTP path uses file length for resumption. BT may preallocate files.
    pub async fn download(
        &self,
        snapshot: &Snapshot,
        dir: &Path,
        mut progress: impl FnMut(u64, u64),
    ) -> Result<()> {
        let mut previous = 0;
        for spec in &snapshot.files {
            self.download_file(snapshot, spec, &dir.join(&spec.path), |n, received| {
                progress(previous + n, received)
            })
            .await?;
            previous += spec.size;
        }
        Ok(())
    }

    pub async fn download_file(
        &self,
        snapshot: &Snapshot,
        spec: &Weight,
        path: &Path,
        mut progress: impl FnMut(u64, u64),
    ) -> Result<()> {
        let url = Self::resolve(&self.base, snapshot, spec)?;
        let mut file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)
            .await?;
        let mut offset = file.metadata().await?.len();
        ensure!(
            offset <= spec.size,
            "The partial download is larger than the source file"
        );
        progress(offset, 0);
        for attempt in 0..4 {
            if offset == spec.size {
                break;
            }
            let result = async {
                let mut response = self
                    .response(&url, spec.size, offset, spec.size - 1)
                    .await?;
                while let Some(chunk) = response.chunk().await.map_err(|e| e.without_url())? {
                    ensure!(
                        offset + chunk.len() as u64 <= spec.size,
                        "Downloaded data exceeds the expected size"
                    );
                    file.write_all(&chunk).await?;
                    offset += chunk.len() as u64;
                    progress(offset, chunk.len() as u64);
                }
                ensure!(offset == spec.size, "The HTTP response ended early");
                Ok::<_, anyhow::Error>(())
            }
            .await;
            if let Err(error) = result {
                file.flush().await?;
                if attempt == 3 {
                    return Err(error).context(format!("Could not download {}", spec.path));
                }
                offset = file.metadata().await?.len();
                sleep(Duration::from_secs(1 << attempt)).await;
            }
        }
        file.sync_all().await?;
        Ok(())
    }
}
