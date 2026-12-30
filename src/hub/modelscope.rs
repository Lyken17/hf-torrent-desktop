//! ModelScope shares repository names with the Hub, but has its own Git history.
use std::{collections::HashMap, path::Path, time::Duration};

use anyhow::{Result, ensure};
use reqwest::Url;
use serde::Deserialize;
use tokio::{fs, io::AsyncWriteExt};

use super::{Hub, Site, Snapshot, Weight, valid_hex};
use crate::metainfo::PIECE;

/// File URLs pinned to the ModelScope revisions matching one Hub snapshot.
pub(crate) type ModelScope = HashMap<String, Url>;

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Listing {
    code: u32,
    data: Files,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Files {
    files: Vec<Entry>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Entry {
    path: String,
    size: Option<u64>,
    sha256: Option<String>,
    revision: Option<String>,
}

impl Hub {
    #[cfg(test)]
    pub(crate) fn with_modelscope(mut self, origin: &Hub) -> Self {
        self.modelscope = Some(origin.base.join("models/").unwrap());
        self
    }

    // A missing model, slow service, or malformed listing must not block other sources.
    pub(crate) async fn modelscope(&self, snapshot: &Snapshot) -> ModelScope {
        let Some(base) = &self.modelscope else {
            return ModelScope::new();
        };
        if !snapshot.repo.contains('/') {
            return ModelScope::new();
        }
        self.match_files(base, snapshot).await.unwrap_or_default()
    }

    async fn match_files(&self, base: &Url, snapshot: &Snapshot) -> Result<ModelScope> {
        let url = base.join(&format!(
            "/api/v1/models/{}/repo/files?Recursive=true&Revision=master",
            snapshot.repo
        ))?;
        let mut response = self
            .client
            .get(url)
            .timeout(Duration::from_secs(6))
            .send()
            .await?
            .error_for_status()?;
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            ensure!(
                bytes.len() + chunk.len() <= 16 * 1024 * 1024,
                "ModelScope listing too large"
            );
            bytes.extend_from_slice(&chunk);
        }
        let listing: Listing = serde_json::from_slice(&bytes)?;
        ensure!(listing.code == 200, "ModelScope listing unavailable");
        let wanted: HashMap<_, _> = snapshot
            .files
            .iter()
            .map(|file| (file.path.as_str(), file))
            .collect();
        let mut urls = ModelScope::new();
        for entry in listing.data.files {
            let Some(file) = wanted.get(entry.path.as_str()) else {
                continue;
            };
            let Some(revision) = entry.revision.filter(|id| valid_hex(id, 40)) else {
                continue;
            };
            if entry.size != Some(file.size)
                || !entry
                    .sha256
                    .is_some_and(|sha| sha.eq_ignore_ascii_case(&file.sha256))
            {
                continue;
            }
            // Only use our own origin and the already validated Hub paths.
            let mut url = base.join(&format!("{}/resolve/{revision}", snapshot.repo))?;
            url.path_segments_mut()
                .unwrap()
                .extend(file.path.split('/'));
            urls.insert(entry.path, url);
        }
        Ok(urls)
    }

    // Before a torrent exists there are no piece hashes. Fetch adjacent ranges in
    // parallel but append only a contiguous prefix. The cache checks the whole file
    // against the Hub digest and retries from the Hub on a mismatch.
    pub(crate) async fn download_matched(
        &self,
        snapshot: &Snapshot,
        file: &Weight,
        path: &Path,
        scope: &ModelScope,
        progress: impl Fn(u64, Site, u64),
    ) -> Result<()> {
        let mut output = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)
            .await?;
        let mut offset = output.metadata().await?.len();
        ensure!(
            offset <= file.size,
            "The partial download is larger than the source file"
        );
        let primary = self.webseed_url(Site::HuggingFace, snapshot, file, scope)?;
        let secondary = self.webseed_url(Site::ModelScope, snapshot, file, scope)?;
        let mut only = None;
        while offset < file.size {
            let fetch = async |site, start, end| {
                let url = if site == Site::ModelScope {
                    &secondary
                } else {
                    &primary
                };
                self.range(url, file.size, start..=end - 1, |n| {
                    progress(offset, site, n)
                })
                .await
            };
            let mid = (offset + PIECE as u64).min(file.size);
            let end = (mid + PIECE as u64).min(file.size);
            let first = only.unwrap_or(Site::ModelScope);
            let (mut left, right) = if mid < end && only.is_none() {
                let (a, b) = tokio::join!(
                    fetch(first, offset, mid),
                    fetch(Site::HuggingFace, mid, end)
                );
                (a, Some(b))
            } else {
                (fetch(first, offset, mid).await, None)
            };
            // A failed origin is skipped for the rest of this file. If neither
            // serves ranges, let the regular Hub client resume at the saved prefix.
            if left.is_err() && right.as_ref().is_some_and(Result::is_ok) {
                // Preserve an already received second range when replacing the first.
                only = Some(Site::HuggingFace);
                left = fetch(Site::HuggingFace, offset, mid).await;
            }
            let Ok(left) = left else { break };
            output.write_all(&left).await?;
            offset = mid;
            if let Some(result) = right {
                match result {
                    Ok(bytes) => {
                        output.write_all(&bytes).await?;
                        offset = end;
                    }
                    Err(_) => only = Some(Site::ModelScope),
                }
            }
            progress(offset, first, 0);
        }
        output.sync_all().await?;
        if offset < file.size {
            drop(output);
            self.download_file(snapshot, file, path, |n, received| {
                progress(n, Site::HuggingFace, received);
            })
            .await?;
        }
        Ok(())
    }
}
