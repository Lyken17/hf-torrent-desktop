//! Canonical v1 multi-file torrents. BEP 19 appends <name>/<path> to the base URL.
use std::sync::LazyLock;

use anyhow::{Context, Result, ensure};
use bendy::serde::{from_bytes, to_bytes};
use serde::{Deserialize, Serialize};
use sha1::Sha1;
use sha2::{Digest, Sha256};
use tokio::{fs::File, io::AsyncReadExt};

use crate::hub::{Hub, Site, Snapshot, valid_hex, validate_path, validate_repo, webseeds};
use crate::storage::Files;

pub const PIECE: usize = 4 * 1024 * 1024;
pub const MAX_META: usize = 16 * 1024 * 1024;
pub static TRACKERS: LazyLock<Vec<&str>> = LazyLock::new(|| {
    include_str!("../resources/trackerslist/trackers_all.txt")
        .split_ascii_whitespace()
        .collect()
});

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Torrent {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    announce: String,
    // Omit an absent list when checking the canonical encoding of older torrents.
    #[serde(
        rename = "announce-list",
        default,
        skip_serializing_if = "Vec::is_empty"
    )]
    announce_list: Vec<Vec<String>>,
    pub info: Info,
    #[serde(rename = "url-list")]
    webseeds: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Info {
    files: Vec<Entry>,
    name: String,
    #[serde(rename = "piece length")]
    pub piece_length: usize,
    #[serde(with = "serde_bytes")]
    pub pieces: Vec<u8>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Entry {
    length: u64,
    path: Vec<String>,
}

fn entries(snapshot: &Snapshot) -> Vec<Entry> {
    snapshot
        .files
        .iter()
        .map(|f| Entry {
            length: f.size,
            path: f.path.split('/').map(str::to_owned).collect(),
        })
        .collect()
}

impl Torrent {
    pub fn bundled() -> Result<[Self; 2]> {
        Ok([
            Self::parse(include_bytes!("../samples/opt-125m.torrent"))?,
            Self::parse(include_bytes!("../samples/opt-125m-pytorch-flax.torrent"))?,
        ])
    }

    pub fn replace_trackers(&mut self, urls: Vec<String>) {
        self.announce = urls.first().cloned().unwrap_or_default();
        self.announce_list = urls.into_iter().map(|url| vec![url]).collect();
    }

    pub fn trackers(&self) -> impl Iterator<Item = &String> {
        self.announce_list.iter().flatten()
    }

    #[cfg(test)]
    pub fn remove_announce_list(&mut self) {
        self.announce_list.clear();
    }

    fn for_repo(repo: &str, info: Info) -> Self {
        Self {
            announce: TRACKERS[0].to_owned(),
            announce_list: TRACKERS.iter().map(|&url| vec![url.to_owned()]).collect(),
            info,
            webseeds: webseeds(repo).map(|seed| seed.url).collect(),
        }
    }

    pub fn encode(&self) -> Result<Vec<u8>> {
        let bytes = to_bytes(self)?;
        ensure!(bytes.len() <= MAX_META, "Torrent metadata is too large");
        Ok(bytes)
    }

    pub fn hash(&self) -> Result<[u8; 20]> {
        Ok(Sha1::digest(to_bytes(&self.info)?).into())
    }

    pub fn commit(&self) -> &str {
        &self.info.name
    }

    pub fn files(&self) -> impl Iterator<Item = (String, u64)> + '_ {
        self.info.files.iter().map(|f| (f.path.join("/"), f.length))
    }

    pub fn repo(&self) -> Result<&str> {
        let mut repo = None;
        for url in &self.webseeds {
            let Some(name) = Site::BEP19
                .iter()
                .find_map(|site| url.strip_prefix(site.base())?.strip_suffix("/resolve/"))
            else {
                continue;
            };
            validate_repo(name)?;
            ensure!(
                repo.is_none_or(|prior| prior == name),
                "WebSeeds reference different repositories"
            );
            repo = Some(name);
        }
        repo.context(
            "Open an HF Torrent file with a Hugging Face or HF-Mirror /resolve/ WebSeed URL",
        )
    }

    pub fn matches(&self, snapshot: &Snapshot) -> Result<()> {
        ensure!(
            self.repo()?.eq_ignore_ascii_case(&snapshot.repo) && self.info.name == snapshot.commit,
            "The torrent does not match this model revision"
        );
        ensure!(
            self.info.files == entries(snapshot),
            "The torrent's file list or sizes differ from the Hub metadata"
        );
        let count = snapshot.total().div_ceil(self.info.piece_length as u64);
        ensure!(
            self.info.pieces.len() as u64 == count * 20,
            "Incorrect piece count in the torrent"
        );
        Ok(())
    }

    // Never pass arbitrary tracker, mirror, filename or peer URLs from an imported file
    // to the client. Only the canonical info dict participates in the swarm identity.
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        ensure!(bytes.len() <= MAX_META, "The torrent file exceeds 16 MiB");
        let t: Self = from_bytes(bytes).context("Could not parse the HF Torrent file")?;
        ensure!(
            t.encode()? == bytes,
            "The torrent does not use canonical bencoding"
        );
        let repo = t.repo()?.to_owned();
        ensure!(
            valid_hex(&t.info.name, 40),
            "The torrent must specify an exact model commit"
        );
        ensure!(
            t.info.piece_length == PIECE,
            "HF Torrent requires 4 MiB pieces"
        );
        ensure!(!t.info.files.is_empty(), "The torrent contains no files");
        for f in &t.info.files {
            ensure!(
                f.path.iter().all(|s| !s.contains('/')),
                "Unsafe file path in the torrent"
            );
            validate_path(&f.path.join("/"))?;
        }
        Ok(Self::for_repo(&repo, t.info))
    }

    pub async fn inspect(&self, hub: &Hub) -> Result<Snapshot> {
        let full = hub.inspect(self.repo()?, &self.info.name).await?;
        self.selection(&full)
    }

    pub fn selection(&self, full: &Snapshot) -> Result<Snapshot> {
        ensure!(
            self.repo()?.eq_ignore_ascii_case(&full.repo) && self.info.name == full.commit,
            "The torrent does not match this model revision"
        );
        let names: Vec<_> = self.info.files.iter().map(|f| f.path.join("/")).collect();
        let selected = full.select(&names)?;
        self.matches(&selected)?;
        Ok(selected)
    }

    // Stream the file set once. SHA-256 resets per file, SHA-1 only at piece boundaries.
    #[cfg(test)]
    pub async fn verify(
        snapshot: &Snapshot,
        dir: &std::path::Path,
        progress: impl Fn(u64),
    ) -> Result<Self> {
        Self::verify_files(snapshot, &Files::in_dir(snapshot, dir, true), progress).await
    }

    pub async fn verify_files(
        snapshot: &Snapshot,
        files: &Files,
        progress: impl Fn(u64),
    ) -> Result<Self> {
        snapshot.validate()?;
        ensure!(
            files.entries.len() == snapshot.files.len(),
            "Missing weight files"
        );
        let mut piece = Sha1::new();
        let mut filled = 0;
        let mut hashes = Vec::new();
        let mut done = 0;
        let mut buf = vec![0; 512 * 1024];
        for (spec, entry) in snapshot.files.iter().zip(&files.entries) {
            let mut file = File::open(&entry.path)
                .await
                .with_context(|| format!("Could not read {}", spec.path))?;
            ensure!(
                file.metadata().await?.len() == spec.size,
                "Unexpected file size for {}",
                spec.path
            );
            let mut sha = Sha256::new();
            let mut left = spec.size;
            while left > 0 {
                let n = buf.len().min(PIECE - filled).min(left as usize);
                file.read_exact(&mut buf[..n]).await?;
                sha.update(&buf[..n]);
                piece.update(&buf[..n]);
                filled += n;
                if filled == PIECE {
                    hashes.extend_from_slice(&piece.finalize_reset());
                    filled = 0;
                }
                left -= n as u64;
                done += n as u64;
                progress(done);
            }
            ensure!(
                hex::encode(sha.finalize()) == spec.sha256,
                "The SHA-256 digest for {} differs from the Hub metadata. Torrent creation and seeding were blocked.",
                spec.path
            );
        }
        if filled > 0 {
            hashes.extend_from_slice(&piece.finalize())
        }
        Ok(Self::for_repo(
            &snapshot.repo,
            Info {
                files: entries(snapshot),
                name: snapshot.commit.clone(),
                piece_length: PIECE,
                pieces: hashes,
            },
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imports_normalize_trusted_webseeds_without_changing_the_swarm() -> Result<()> {
        let sample = include_bytes!("../samples/opt-125m.torrent");
        let mut torrent = Torrent::parse(sample)?;
        let hash = torrent.hash()?;
        let primary = "https://huggingface.co/facebook/opt-125m/resolve/";
        let mirror = "https://hf-mirror.com/facebook/opt-125m/resolve/";
        let untrusted = "https://hf-mirror.com.example.org/facebook/opt-125m/resolve/";
        assert_eq!(torrent.webseeds, [primary, mirror]);
        for urls in [vec![primary], vec![mirror], vec![untrusted, primary]] {
            torrent.webseeds = urls.into_iter().map(String::from).collect();
            let normalized = Torrent::parse(&torrent.encode()?)?;
            assert_eq!(normalized.hash()?, hash);
            assert_eq!(normalized.encode()?, sample);
        }
        torrent.webseeds = vec![untrusted.into()];
        assert!(Torrent::parse(&torrent.encode()?).is_err());
        torrent.webseeds = vec![
            primary.into(),
            "https://hf-mirror.com/test/other/resolve/".into(),
        ];
        assert!(Torrent::parse(&torrent.encode()?).is_err());
        Ok(())
    }
}
