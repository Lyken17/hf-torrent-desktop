//! Resolve a public model once. A job always refers to an immutable Hub commit.
use std::{collections::HashSet, path::Path, time::Duration};

use anyhow::{Context, Result, bail, ensure};
use reqwest::{Client, StatusCode, Url, header};
use serde::{Deserialize, Serialize};
use tokio::{fs, io::AsyncWriteExt, time::sleep};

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
        "请输入 Hugging Face 模型 ID，例如 facebook/opt-125m"
    );
    Ok(())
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
        "无法安全保存文件路径 {path:?}"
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
        ensure!(valid_hex(&self.commit, 40), "无效的 Hub 提交 ID");
        ensure!(!self.files.is_empty(), "没有可用的公开 LFS 权重文件");
        let mut names = HashSet::new();
        let mut bytes = 0u64;
        for f in &self.files {
            validate_path(&f.path)?;
            ensure!(
                names.insert(f.path.to_ascii_lowercase()),
                "文件名重复或仅大小写不同"
            );
            ensure!(f.size > 0 && valid_hex(&f.sha256, 64), "权重元数据无效");
            bytes = bytes.checked_add(f.size).context("文件总大小溢出")?;
        }
        ensure!(bytes <= 2 * 1024u64.pow(4), "一次最多可选 2 TiB 权重");
        Ok(())
    }

    pub fn select(&self, paths: &[String]) -> Result<Self> {
        let selected: HashSet<_> = paths.iter().collect();
        let mut result = self.clone();
        result.files.retain(|f| selected.contains(&f.path));
        ensure!(
            result.files.len() == paths.len(),
            "选择的文件不在当前模型版本中"
        );
        result.validate()?;
        Ok(result)
    }
}

#[derive(Clone)]
pub struct Hub {
    client: Client,
    base: Url,
}

impl Hub {
    pub fn new() -> Result<Self> {
        Self::at("https://huggingface.co/")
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
        })
    }

    pub async fn inspect(&self, repo: &str, revision: &str) -> Result<Snapshot> {
        validate_repo(repo)?;
        ensure!(
            !revision.is_empty() && revision.len() <= 256 && !matches!(revision, "." | ".."),
            "请输入分支、标签或提交 ID"
        );
        let mut url = self.base.join(&format!("api/models/{repo}/revision"))?;
        url.path_segments_mut().unwrap().push(revision);
        url.query_pairs_mut().append_pair("blobs", "true");
        let response = self
            .client
            .get(url)
            .send()
            .await
            .context("连接 Hugging Face 失败")?;
        match response.status() {
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                bail!("模型不存在或需要授权，只支持公开模型")
            }
            StatusCode::NOT_FOUND => bail!("找不到该模型或版本"),
            _ => {}
        }
        let model: Model = response
            .error_for_status()?
            .json()
            .await
            .context("无法读取模型文件清单")?;
        ensure!(
            !model.private && model.gated == false,
            "只支持无需授权即可访问的公开模型"
        );
        if valid_hex(revision, 40) {
            ensure!(model.sha == revision, "Hub 返回的提交和请求不一致");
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
        ensure!(valid_hex(&snapshot.commit, 40), "无效的 Hub 提交 ID");
        ensure!(!snapshot.files.is_empty(), "没有可用的公开 LFS 权重文件");
        // Only the selected subset needs to fit a torrent and the destination filesystem.
        Ok(snapshot)
    }

    fn resolve(&self, snapshot: &Snapshot, file: &Weight) -> Result<Url> {
        let mut url = self
            .base
            .join(&format!("{}/resolve/{}", snapshot.repo, snapshot.commit))?;
        url.path_segments_mut()
            .unwrap()
            .extend(file.path.split('/'));
        Ok(url)
    }

    async fn response(
        &self,
        url: &Url,
        size: u64,
        start: u64,
        end: u64,
    ) -> Result<reqwest::Response> {
        ensure!(start <= end && end < size, "无效的 HTTP 字节区间");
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
                "WebSeed 返回了错误的 Content-Range，预期 {expected}"
            );
        } else {
            ensure!(
                whole && resp.status() == StatusCode::OK,
                "HTTP 源未按要求返回字节区间"
            );
        }
        ensure!(
            resp.content_length().is_none_or(|n| n == end - start + 1),
            "HTTP 响应长度不匹配"
        );
        Ok(resp)
    }

    pub(crate) async fn range(
        &self,
        snapshot: &Snapshot,
        file: &Weight,
        start: u64,
        end: u64,
    ) -> Result<Vec<u8>> {
        let url = self.resolve(snapshot, file)?;
        let mut response = self.response(&url, file.size, start, end).await?;
        let len = (end - start + 1) as usize;
        let mut bytes = Vec::with_capacity(len);
        while let Some(chunk) = response.chunk().await.map_err(|e| e.without_url())? {
            ensure!(bytes.len() + chunk.len() <= len, "WebSeed 返回字节过多");
            bytes.extend_from_slice(&chunk);
        }
        ensure!(bytes.len() == len, "WebSeed 响应不完整");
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
            let url = self.resolve(snapshot, spec)?;
            let path = dir.join(&spec.path);
            let mut file = fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
                .await?;
            let mut offset = file.metadata().await?.len();
            ensure!(offset <= spec.size, "本地临时文件大于源文件");
            progress(previous + offset, 0);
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
                            "下载数据超出预期大小"
                        );
                        file.write_all(&chunk).await?;
                        offset += chunk.len() as u64;
                        progress(previous + offset, chunk.len() as u64);
                    }
                    ensure!(offset == spec.size, "HTTP 响应提前结束");
                    Ok::<_, anyhow::Error>(())
                }
                .await;
                if let Err(error) = result {
                    file.flush().await?;
                    if attempt == 3 {
                        return Err(error).context(format!("下载 {} 失败", spec.path));
                    }
                    offset = file.metadata().await?.len();
                    sleep(Duration::from_secs(1 << attempt)).await;
                }
            }
            file.sync_all().await?;
            previous += spec.size;
        }
        Ok(())
    }
}
