use std::{collections::HashSet, path::Path, time::Duration};

use anyhow::{Context, Result, ensure};
use reqwest::Url;
use serde::{Deserialize, Serialize};

use crate::metainfo::TRACKERS;

pub const SETTINGS_FILE: &str = "settings.json";
const MAX_LIST_BYTES: usize = 1024 * 1024;
const MAX_TRACKERS: usize = 512;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Settings {
    pub trackers: Vec<String>,
    pub max_upload_seconds: u64,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            trackers: TRACKERS.iter().map(|s| s.to_string()).collect(),
            max_upload_seconds: 0,
        }
    }
}

impl Settings {
    pub fn load(library: &Path) -> Result<Self> {
        let path = library.join(SETTINGS_FILE);
        if !path.try_exists()? {
            return Ok(Self::default());
        }
        let settings: Self = serde_json::from_slice(&std::fs::read(path)?)?;
        settings.validated()
    }

    pub fn validated(mut self) -> Result<Self> {
        ensure!(self.max_upload_seconds <= u32::MAX as u64, "上传时限过长");
        let mut seen = HashSet::new();
        let mut unique = vec![];
        for (i, line) in self.trackers.iter().enumerate() {
            let url = tracker_url(line.trim()).with_context(|| {
                format!("第 {} 个 Tracker 地址无效，请检查协议、主机和端口", i + 1)
            })?;
            if seen.insert(url) {
                unique.push(line.trim().to_string());
            }
        }
        ensure!(
            unique.len() <= MAX_TRACKERS,
            "最多可配置 {MAX_TRACKERS} 个 Tracker"
        );
        self.trackers = unique;
        Ok(self)
    }
}

fn parse_url(s: &str) -> Option<Url> {
    if s.len() > 2048
        || !s.contains("://")
        || s.contains(['\\', '<', '>', '"'])
        || s.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return None;
    }
    let url = Url::parse(s).ok()?;
    (url.host().is_some()
        && url.port() != Some(0)
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none())
    .then_some(url)
}

fn tracker_url(s: &str) -> Option<Url> {
    let url = parse_url(s)?;
    match url.scheme() {
        "http" | "https" => Some(url),
        "udp" if url.port().is_some() => Some(url),
        _ => None,
    }
}

#[derive(Default, Serialize, Debug)]
pub struct ImportPreview {
    pub trackers: Vec<String>,
    pub skipped: usize,
    pub duplicates: usize,
}

impl ImportPreview {
    pub fn parse(text: &str) -> Result<Self> {
        ensure!(text.len() <= MAX_LIST_BYTES, "Tracker 清单超过 1 MiB");
        let mut result = Self::default();
        let mut seen = HashSet::new();
        for line in text.trim_start_matches('\u{feff}').lines().map(str::trim) {
            if line.is_empty() || line.starts_with('#') || line.starts_with("//") {
                continue;
            }
            if let Some(url) = tracker_url(line) {
                if seen.insert(url) {
                    result.trackers.push(line.into());
                } else {
                    result.duplicates += 1;
                }
            } else {
                result.skipped += 1;
            }
        }
        ensure!(
            !result.trackers.is_empty(),
            "未找到有效的 Tracker。请检查清单内容，支持 UDP、HTTP 和 HTTPS 地址。"
        );
        ensure!(
            result.trackers.len() <= MAX_TRACKERS,
            "清单超过 {MAX_TRACKERS} 个 Tracker，请分批筛选"
        );
        Ok(result)
    }

    pub async fn fetch(source: &str) -> Result<Self> {
        let url = parse_url(source.trim())
            .filter(|url| matches!(url.scheme(), "http" | "https"))
            .context("请输入有效的 HTTP 或 HTTPS 清单网址")?;
        let mut response = reqwest::Client::builder()
            .user_agent("HF Torrent/0.1")
            .timeout(Duration::from_secs(20))
            .build()?
            .get(url)
            .send()
            .await
            .map_err(|err| err.without_url())
            .context("读取清单失败")?
            .error_for_status()
            .map_err(|err| err.without_url())?;
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|err| err.without_url())? {
            ensure!(
                bytes.len() + chunk.len() <= MAX_LIST_BYTES,
                "Tracker 清单超过 1 MiB"
            );
            bytes.extend_from_slice(&chunk);
        }
        let text = std::str::from_utf8(&bytes).context("清单需要使用 UTF-8 编码")?;
        if !text.contains('<') {
            return Self::parse(text);
        }
        // Only extract tracker-shaped absolute links. Never follow page links or run scripts.
        let mut list = String::new();
        for token in
            text.split(|ch: char| ch.is_whitespace() || matches!(ch, '<' | '>' | '"' | '\''))
        {
            if !token.contains("://") {
                continue;
            }
            let link = token.replace("&amp;", "&");
            if let Some(url) = tracker_url(&link)
                && (url.scheme() == "udp"
                    || url.path().split('/').any(|segment| {
                        segment
                            .split('.')
                            .next()
                            .is_some_and(|name| name.eq_ignore_ascii_case("announce"))
                    }))
            {
                list.push_str(&link);
                list.push('\n');
            }
        }
        Self::parse(&list)
    }
}
