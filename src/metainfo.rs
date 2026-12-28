//! Canonical v1 multi-file torrents. BEP 19 appends <name>/<path> to the base URL.
use std::{path::Path, sync::LazyLock};

use anyhow::{Context, Result, ensure};
use bendy::serde::{from_bytes, to_bytes};
use serde::{Deserialize, Serialize};
use sha1::Sha1;
use sha2::{Digest, Sha256};
use tokio::{fs::File, io::AsyncReadExt};

use crate::hub::{Hub, Snapshot, valid_hex, validate_path, validate_repo};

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
            webseeds: vec![format!("https://huggingface.co/{repo}/resolve/")],
        }
    }

    pub fn encode(&self) -> Result<Vec<u8>> {
        let bytes = to_bytes(self)?;
        ensure!(bytes.len() <= MAX_META, "种子元数据过大");
        Ok(bytes)
    }

    pub fn hash(&self) -> Result<[u8; 20]> {
        Ok(Sha1::digest(to_bytes(&self.info)?).into())
    }

    pub fn repo(&self) -> Result<&str> {
        let repo = self
            .webseeds
            .iter()
            .find_map(|s| {
                s.strip_prefix("https://huggingface.co/")?
                    .strip_suffix("/resolve/")
            })
            .context("仅支持带 Hugging Face /resolve/ WebSeed 的 HF Torrent 种子")?;
        validate_repo(repo)?;
        Ok(repo)
    }

    pub fn matches(&self, snapshot: &Snapshot) -> Result<()> {
        ensure!(
            self.repo()? == snapshot.repo && self.info.name == snapshot.commit,
            "种子与模型版本不一致"
        );
        ensure!(
            self.info.files == entries(snapshot),
            "种子文件列表或大小与 Hub 不一致"
        );
        let count = snapshot.total().div_ceil(self.info.piece_length as u64);
        ensure!(
            self.info.pieces.len() as u64 == count * 20,
            "种子分片数量不正确"
        );
        Ok(())
    }

    // Never pass arbitrary tracker, mirror, filename or peer URLs from an imported file
    // to the client. Only the canonical info dict participates in the swarm identity.
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        ensure!(bytes.len() <= MAX_META, "种子文件超过 16 MiB");
        let t: Self = from_bytes(bytes).context("无法解析 HF Torrent 种子")?;
        ensure!(t.encode()? == bytes, "种子编码不是标准 bencode");
        let repo = t.repo()?.to_owned();
        ensure!(valid_hex(&t.info.name, 40), "种子未固定到模型提交");
        ensure!(
            t.info.piece_length == PIECE,
            "只支持 4 MiB 分片的 HF Torrent 种子"
        );
        ensure!(!t.info.files.is_empty(), "种子不含文件");
        for f in &t.info.files {
            ensure!(f.path.iter().all(|s| !s.contains('/')), "不安全的种子路径");
            validate_path(&f.path.join("/"))?;
        }
        Ok(Self::for_repo(&repo, t.info))
    }

    pub async fn inspect(&self, hub: &Hub) -> Result<Snapshot> {
        let full = hub.inspect(self.repo()?, &self.info.name).await?;
        let names: Vec<_> = self.info.files.iter().map(|f| f.path.join("/")).collect();
        let selected = full.select(&names)?;
        self.matches(&selected)?;
        Ok(selected)
    }

    // Stream the file set once. SHA-256 resets per file, SHA-1 only at piece boundaries.
    pub async fn verify(snapshot: &Snapshot, dir: &Path, progress: impl Fn(u64)) -> Result<Self> {
        snapshot.validate()?;
        let mut piece = Sha1::new();
        let mut filled = 0;
        let mut hashes = Vec::new();
        let mut done = 0;
        let mut buf = vec![0; 512 * 1024];
        for spec in &snapshot.files {
            let mut file = File::open(dir.join(&spec.path))
                .await
                .with_context(|| format!("读取 {} 失败", spec.path))?;
            ensure!(
                file.metadata().await?.len() == spec.size,
                "{} 文件长度错误",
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
                "{} SHA-256 与 Hub 不一致，已阻止发布和做种",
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
