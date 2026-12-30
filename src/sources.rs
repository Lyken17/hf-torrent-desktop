//! Match selections to disjoint torrents. Only Hybrid can fetch uncovered weights over HTTPS.
//! Only the parent job is persisted, exported and seeded.
use std::{collections::HashSet, path::Path, sync::Arc, time::Duration};

use anyhow::Result;
use tokio::{fs, sync::watch, time::sleep};

use crate::{
    hub::{Hub, Snapshot},
    job::{Job, Meter, Mode, Phase, check_dir, read_torrent},
    metainfo::Torrent,
    settings::Settings,
    storage::Files,
};

struct Part {
    snapshot: Snapshot,
    source: Option<Torrent>,
    progress: Meter,
}

impl Part {
    async fn fetch(
        self,
        parent: &Job,
        hub: &Hub,
        settings: watch::Receiver<Arc<Settings>>,
    ) -> Result<(Torrent, Files)> {
        let job = Job {
            snapshot: self.snapshot,
            mode: match (parent.mode, &self.source) {
                (Mode::Hybrid, None) => Mode::Http,
                (mode, _) => mode,
            },
            ..parent.clone()
        };
        // A peer-only selection can include weights without torrent metadata
        // only if all of them are already available and verified locally.
        let cache_only = job.mode == Mode::Peers && self.source.is_none();
        job.download(hub, &self.progress, settings, self.source, cache_only)
            .await
    }
}

// Never combine piece hashes from separate torrents. In a v1 torrent the
// last piece of one file can include the beginning of the next file.
async fn plan(job: &Job, library: Option<&Path>) -> Result<Vec<Part>> {
    let mut remaining = job.snapshot.clone();
    let mut parts = vec![];
    // A user may import a torrent for just the extra files. Keep that
    // swarm pinned even when the cache contains a larger overlapping one.
    if let Some(pin) = library.map(|dir| job.source_file(dir))
        && pin.try_exists()?
    {
        let torrent = read_torrent(&pin).await?;
        let snapshot = torrent.selection(&remaining)?;
        let paths: HashSet<_> = snapshot.files.iter().map(|f| &f.path).collect();
        remaining.files.retain(|f| !paths.contains(&f.path));
        parts.push(Part {
            snapshot,
            source: Some(torrent),
            progress: Meter::default(),
        });
        if remaining.files.is_empty() {
            return Ok(parts);
        }
    }
    let selected = &remaining;
    let mut candidates = vec![];
    let mut seen = HashSet::new();
    let mut consider = |torrent: Torrent| {
        let Ok(snapshot) = torrent.selection(selected) else {
            return false;
        };
        let exact = snapshot.files.len() == selected.files.len();
        let names: Vec<_> = snapshot.files.iter().map(|f| f.path.clone()).collect();
        if seen.insert(names) {
            candidates.push(Part {
                snapshot,
                source: Some(torrent),
                progress: Meter::default(),
            });
        }
        exact
    };
    for torrent in Torrent::bundled()? {
        consider(torrent);
    }
    // A verified export can be reused even after its transfer was removed.
    // Previously imported sources can also supply metadata in a fresh destination.
    let exports = (job.dir.join("torrents"), "torrent");
    let imports = library.map(|dir| (dir.to_owned(), "source"));
    'search: for (dir, extension) in std::iter::once(exports).chain(imports) {
        if check_dir(&dir).is_err() {
            continue;
        }
        let mut entries = fs::read_dir(dir).await?;
        while let Some(entry) = entries.next_entry().await? {
            let path = entry.path();
            let candidate = if path.extension().is_some_and(|ext| ext == extension) {
                path
            } else if extension == "source"
                && path.extension().is_some_and(|ext| ext == "json")
                && path
                    .file_stem()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| crate::hub::valid_hex(n, 32))
                && let Ok(previous) = crate::engine::read_job(&path)
                && previous.snapshot.same_revision(selected)
            {
                previous.torrent_file()
            } else {
                continue;
            };
            if let Ok(torrent) = read_torrent(&candidate).await
                && consider(torrent)
            {
                break 'search;
            }
        }
    }
    // Prefer the exact swarm, then the largest non-overlapping subsets. An
    // overlapping pair of swarms must never race to write the same weight.
    candidates.sort_by_key(|part| std::cmp::Reverse(part.snapshot.total()));
    let mut covered = HashSet::new();
    candidates.retain(|part| {
        if part
            .snapshot
            .files
            .iter()
            .any(|f| covered.contains(&f.path))
        {
            return false;
        }
        covered.extend(part.snapshot.files.iter().map(|f| f.path.clone()));
        true
    });
    parts.extend(candidates);
    remaining.files.retain(|f| !covered.contains(&f.path));
    if !remaining.files.is_empty() {
        parts.push(Part {
            snapshot: remaining,
            source: None,
            progress: Meter::default(),
        });
    }
    Ok(parts)
}

pub async fn download(
    job: &Job,
    hub: &Hub,
    library: Option<&Path>,
    progress: &Meter,
    settings: watch::Receiver<Arc<Settings>>,
) -> Result<(Torrent, Files)> {
    let mut parts = plan(job, library).await?;
    if parts.len() == 1 {
        let mut part = parts.pop().unwrap();
        part.progress = progress.clone();
        if job.mode == Mode::Hybrid && part.source.is_none() {
            progress.lock().unwrap().message =
                Some("No matching torrents found. Using HTTPS for the selected files.".into());
        }
        return part.fetch(job, hub, settings).await;
    }

    let meters: Vec<_> = parts.iter().map(|part| part.progress.clone()).collect();
    let (prior_http, prior_mirror, prior_bt) = {
        let p = progress.lock().unwrap();
        (p.http, p.hf_mirror, p.bt)
    };
    // Keep just one active swarm (one tracker list) alongside the direct
    // download. Dropping this future on pause cancels both paths.
    let mut remainder = parts
        .last()
        .is_some_and(|p| p.source.is_none())
        .then(|| parts.pop().unwrap());
    // Check coverage before contacting peers. A missing torrent should
    // explain how to proceed even when the other swarms have no seeders.
    if job.mode == Mode::Peers
        && let Some(local) = remainder.take()
    {
        local.fetch(job, hub, settings.clone()).await?;
    }
    let https = async {
        if let Some(part) = remainder {
            part.fetch(job, hub, settings.clone()).await?;
        }
        Ok::<_, anyhow::Error>(())
    };
    let peers = async {
        for part in parts {
            part.fetch(job, hub, settings.clone()).await?;
        }
        Ok::<_, anyhow::Error>(())
    };
    let workers = async { tokio::try_join!(peers, https) };
    tokio::pin!(workers);
    loop {
        let result = tokio::select! {
            result = &mut workers => Some(result),
            _ = sleep(Duration::from_millis(150)) => None,
        };
        {
            let mut p = progress.lock().unwrap();
            p.phase = Phase::Downloading;
            p.transferred = 0;
            p.reused = 0;
            p.http = prior_http;
            p.hf_mirror = prior_mirror;
            p.bt = prior_bt;
            p.peers = 0;
            p.trackers.clear();
            p.message = None;
            for meter in &meters {
                let part = meter.lock().unwrap();
                p.transferred += part.transferred;
                p.reused += part.reused;
                p.http += part.http;
                p.hf_mirror += part.hf_mirror;
                p.bt += part.bt;
                p.peers += part.peers;
                p.trackers.extend_from_slice(&part.trackers);
                if part.message.is_some() {
                    p.message.clone_from(&part.message);
                }
            }
        }
        if let Some(result) = result {
            result?;
            break;
        }
    }
    {
        let mut p = progress.lock().unwrap();
        p.phase = Phase::Verifying;
        p.checked = 0;
    }
    // Rebuild the combined piece stream in the original Hub path order.
    let files = Files::blobs(&job.snapshot, &job.dir);
    let torrent = Torrent::verify_files(&job.snapshot, &files, |n| {
        progress.lock().unwrap().checked = n
    })
    .await?;
    Ok((torrent, files))
}
