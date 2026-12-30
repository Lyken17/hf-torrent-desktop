//! Hub-style repository cache. Only verified blobs are visible to snapshots.
//! Locks are scoped to one digest and released before a transfer starts seeding.
use std::{
    collections::HashSet,
    fs::{self, File, OpenOptions, TryLockError},
    io::ErrorKind,
    os::unix::fs::{MetadataExt, OpenOptionsExt, symlink},
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use sha2::{Digest, Sha256};
use tokio::{io::AsyncReadExt, time::sleep};

use crate::{
    engine::{next_id, save_atomic},
    hub::{Hub, ModelScope, Site, Snapshot, Weight, valid_hex, validate_path},
    job::{Job, Meter, Mode, Phase, check_dir},
    storage::Files,
};

fn directory(path: &Path) -> Result<()> {
    match fs::create_dir(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == ErrorKind::AlreadyExists => check_dir(path),
        Err(e) => Err(e.into()),
    }
}

fn child_path(root: &Path, name: &str) -> Result<PathBuf> {
    let mut path = root.to_owned();
    for parent in Path::new(name).parent().unwrap().components() {
        path.push(parent);
        directory(&path)?;
    }
    Ok(root.join(name))
}

pub fn repository(folder: &Path, snapshot: &Snapshot, revision: Option<&str>) -> Result<PathBuf> {
    let dir = folder.join(format!("models--{}", snapshot.repo.replace('/', "--")));
    directory(&dir)?;
    directory(&dir.join("torrents"))?;
    if let Some(name) = revision.filter(|s| !valid_hex(s, 40) && validate_path(s).is_ok()) {
        let refs = dir.join("refs");
        directory(&refs)?;
        let path = child_path(&refs, name)?;
        if !path.is_symlink() {
            save_atomic(&path, snapshot.commit.as_bytes())?;
        }
    }
    Ok(dir)
}

// Older records only stored the commit. Prefer a matching main ref, or
// a single unambiguous named ref. Never follow links outside the cache.
pub fn cached_revision(dir: &Path, commit: &str) -> Option<String> {
    let refs = dir.join("refs");
    check_dir(dir).ok()?;
    check_dir(&refs).ok()?;
    let mut pending = vec![refs.clone()];
    let mut names = Vec::new();
    while let Some(parent) = pending.pop() {
        for entry in fs::read_dir(parent).ok()?.flatten() {
            let path = entry.path();
            let Some(name) = path.strip_prefix(&refs).ok().and_then(Path::to_str) else {
                continue;
            };
            if validate_path(name).is_err() {
                continue;
            }
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_dir() {
                pending.push(path);
            } else if meta.is_file()
                && meta.len() <= 42
                && !valid_hex(name, 40)
                && fs::read_to_string(&path).is_ok_and(|value| value.trim() == commit)
            {
                if name == "main" {
                    return Some(name.to_owned());
                }
                names.push(name.to_owned());
            }
        }
    }
    (names.len() == 1).then(|| names.pop().unwrap())
}

async fn lock_blob(path: &Path, progress: &Meter) -> Result<File> {
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(TryLockError::WouldBlock) => {
                progress.lock().unwrap().phase = Phase::Waiting;
                sleep(Duration::from_millis(150)).await;
            }
            Err(TryLockError::Error(e)) => return Err(e.into()),
        }
    }
}

async fn matches(path: &Path, spec: &Weight) -> Result<bool> {
    let meta = match path.symlink_metadata() {
        Ok(meta) => meta,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e.into()),
    };
    ensure!(meta.is_file(), "Unsafe cache entry ({})", path.display());
    if meta.len() != spec.size {
        return Ok(false);
    }
    let mut file = tokio::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
        .await?;
    let mut sha = Sha256::new();
    let mut buf = vec![0; 512 * 1024];
    loop {
        let n = file.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        sha.update(&buf[..n]);
    }
    Ok(hex::encode(sha.finalize()) == spec.sha256)
}

// Older releases used <repo>-<commit prefix>-<job suffix>/weights. Only
// inspect siblings of the chosen repository with that exact naming convention.
fn legacy_folders(job: &Job) -> Vec<PathBuf> {
    let prefix = format!(
        "{}-",
        job.snapshot.repo.replace('/', "--").to_ascii_lowercase()
    );
    let Some(parent) = job.dir.parent() else {
        return vec![];
    };
    let Ok(entries) = fs::read_dir(parent) else {
        return vec![];
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_str()?.to_ascii_lowercase();
            let (commit, id) = name.strip_prefix(&prefix)?.split_once('-')?;
            if !valid_hex(commit, 8) || !valid_hex(id, 8) || !entry.file_type().ok()?.is_dir() {
                return None;
            }
            Some(entry.path())
        })
        .collect()
}

async fn import_existing(
    legacy: &[PathBuf],
    previous: &[PathBuf],
    spec: &Weight,
    blob: &Path,
) -> Result<bool> {
    let candidates = legacy
        .iter()
        .map(|d| d.join("weights").join(&spec.path))
        .chain(previous.iter().flat_map(|d| {
            [
                d.join("blobs").join(&spec.sha256),
                d.join("weights").join(&spec.path),
            ]
        }));
    for path in candidates {
        if !path.is_file() || path.canonicalize().ok().as_ref() != Some(&path) {
            continue;
        }
        if matches(&path, spec).await? {
            match fs::hard_link(&path, blob) {
                Ok(()) => (),
                Err(e) if e.kind() == ErrorKind::CrossesDevices => {
                    // A merged record may refer to another volume. Publish a
                    // complete verified copy without changing its original.
                    let tmp = blob.with_extension(format!("{}.tmp", next_id()));
                    let result = async {
                        tokio::fs::copy(&path, &tmp).await?;
                        ensure!(matches(&tmp, spec).await?, "Local file changed during copy");
                        fs::rename(&tmp, blob)?;
                        Ok::<_, anyhow::Error>(())
                    }
                    .await;
                    if result.is_err() {
                        let _ = fs::remove_file(&tmp);
                    }
                    result?;
                }
                Err(e) => return Err(e).context("Could not link the verified weight to the cache"),
            }
            return Ok(true);
        }
    }
    Ok(false)
}

// Copy a possible HTTP prefix before writing. BT will recheck every piece
// and HTTP will verify the complete digest. Never append HTTP to BT staging.
async fn resume_prefix(
    folders: &[PathBuf],
    commit: &str,
    spec: &Weight,
    incoming: &Path,
    http_partial: Option<&Path>,
) -> Result<()> {
    let prefix = &commit[..8];
    let candidate = folders
        .iter()
        .filter_map(|dir| {
            let name = dir.file_name()?.to_str()?;
            if name.rsplit('-').nth(1)? != prefix {
                return None;
            }
            Some(dir.join(".partial").join(&spec.path))
        })
        .chain(http_partial.map(Path::to_path_buf))
        .filter_map(|path| {
            let meta = path.symlink_metadata().ok()?;
            if !meta.is_file()
                || meta.len() == 0
                || meta.len() >= spec.size
                || path.canonicalize().ok()? != path
            {
                return None;
            }
            Some((meta.len(), path))
        })
        .max_by_key(|(len, _)| *len);
    if let Some((len, path)) = candidate {
        let temp = incoming.with_extension(format!("{}.tmp", next_id()));
        if tokio::fs::copy(path, &temp).await? == len {
            fs::rename(temp, incoming)?;
        } else {
            fs::remove_file(temp)?;
        }
    }
    Ok(())
}

async fn download(
    job: &Job,
    hub: &Hub,
    scope: &ModelScope,
    spec: &Weight,
    blob: &Path,
    progress: &Meter,
    done: u64,
) -> Result<()> {
    let incoming = blob.with_extension("incomplete");
    if let Ok(meta) = incoming.symlink_metadata() {
        ensure!(
            meta.is_file() && meta.nlink() == 1,
            "Unsafe partial download"
        );
    }
    let resumed = incoming.try_exists()?;
    for attempt in 0..=1 {
        progress.lock().unwrap().phase = Phase::Downloading;
        let update = |n, site, received| {
            let mut p = progress.lock().unwrap();
            p.transferred = done + n;
            p.http += received;
            if site == Site::ModelScope {
                p.modelscope += received;
            }
        };
        let paired = attempt == 0 && scope.contains_key(&spec.path);
        if paired {
            hub.download_matched(&job.snapshot, spec, &incoming, scope, update)
                .await?;
        } else {
            hub.download_file(&job.snapshot, spec, &incoming, |n, received| {
                update(n, Site::HuggingFace, received)
            })
            .await?;
        }
        progress.lock().unwrap().phase = Phase::CheckingCache;
        if matches(&incoming, spec).await? {
            fs::rename(incoming, blob)?;
            return Ok(());
        }
        fs::rename(
            &incoming,
            blob.with_extension(format!("failed-{}", next_id())),
        )?;
        if (!resumed && !paired) || attempt > 0 {
            break;
        }
    }
    bail!(
        "The SHA-256 digest for {} differs from the Hub metadata",
        spec.path
    )
}

// Only discard private staging files when a verified blob is already in place
// and the caller still owns its lock. Legacy folders are never cleaned here.
fn discard_staging(path: &Path) {
    if path
        .symlink_metadata()
        .is_ok_and(|m| m.is_file() && m.nlink() == 1)
    {
        let _ = fs::remove_file(path);
    }
}

pub struct Cache {
    pub files: Files,
    locks: Vec<File>,
}

impl Cache {
    pub async fn prepare(
        job: &Job,
        hub: &Hub,
        progress: &Meter,
        cache_only: bool,
        direct: bool,
    ) -> Result<Self> {
        let blobs = job.dir.join("blobs");
        let lock_root = job
            .dir
            .parent()
            .context("Missing cache root")?
            .join(".locks");
        let locks = lock_root.join(job.dir.file_name().context("Missing repository name")?);
        let partials = job.dir.join(".partial");
        for dir in [
            &blobs,
            &lock_root,
            &locks,
            &partials,
            &job.dir.join("torrents"),
            &job.dir.join("snapshots"),
            &job.weights_dir(),
        ] {
            directory(dir)?;
        }
        let legacy = legacy_folders(job);
        let mut files = Files::blobs(&job.snapshot, &job.dir);
        let mut pending = Vec::new();
        let mut done = 0;
        let mut reused = 0;
        let mut seen = HashSet::new();
        let mut order: Vec<_> = job.snapshot.files.iter().enumerate().collect();
        // A torrent may need several locks concurrently. Always acquire them in digest order.
        let scope = tokio::sync::OnceCell::new();
        if !direct {
            order.sort_by_key(|(_, f)| &f.sha256);
        } else {
            // Show local savings immediately, even if a missing file sorts first.
            order.sort_by_cached_key(|(_, f)| {
                !blobs.join(&f.sha256).exists()
                    && !legacy
                        .iter()
                        .any(|d| d.join("weights").join(&f.path).is_file())
            });
        }
        let restored = job.torrent_file().is_file();
        for (index, spec) in order {
            let entry = &mut files.entries[index];
            let blob = &entry.path;
            let first = seen.insert(&spec.sha256);
            let guard = if first {
                Some(lock_blob(&locks.join(format!("{}.lock", spec.sha256)), progress).await?)
            } else {
                None
            };
            progress.lock().unwrap().phase = Phase::CheckingCache;
            let partial = partials.join(&spec.sha256);
            let incoming = blob.with_extension("incomplete");
            if matches(blob, spec).await?
                || (!blob.exists()
                    && import_existing(&legacy, &job.previous_dirs, spec, blob).await?)
            {
                reused += spec.size;
            } else if cache_only && job.auto_sources {
                bail!(
                    "No matching torrent for {}. Import a matching torrent and retry, or use Hybrid mode to allow HTTPS.",
                    spec.path
                );
            } else if cache_only {
                bail!(
                    "Missing or corrupt cached weight {}. Run download first.",
                    spec.path
                );
            } else if direct {
                if !incoming.try_exists()? {
                    resume_prefix(&legacy, &job.snapshot.commit, spec, &incoming, None).await?;
                }
                let matches = scope
                    .get_or_init(|| async {
                        if job.mode == Mode::Hybrid {
                            hub.modelscope(&job.snapshot).await
                        } else {
                            ModelScope::new()
                        }
                    })
                    .await;
                download(job, hub, matches, spec, blob, progress, done).await?;
            } else {
                if !partial.try_exists()? && !partial.is_symlink() {
                    resume_prefix(
                        &legacy,
                        &job.snapshot.commit,
                        spec,
                        &partial,
                        Some(&incoming),
                    )
                    .await?;
                }
                entry.path = partial;
                entry.read_only = false;
                pending.extend(guard);
                continue;
            }
            // A paused torrent may have preallocated the same file before HTTP finished.
            discard_staging(&partial);
            done += spec.size;
            let mut p = progress.lock().unwrap();
            p.transferred = done;
            if !restored {
                p.reused = reused;
            }
        }
        Ok(Self {
            files,
            locks: pending,
        })
    }

    // Called only after checking every file and the imported torrent's info hash.
    pub fn publish(mut self, job: &Job) -> Result<Files> {
        let mut installed = HashSet::new();
        for (spec, entry) in job.snapshot.files.iter().zip(&mut self.files.entries) {
            if !entry.read_only {
                let blob = job.dir.join("blobs").join(&spec.sha256);
                if installed.insert(&spec.sha256) {
                    fs::rename(&entry.path, &blob)?;
                    discard_staging(&blob.with_extension("incomplete"));
                }
                entry.path = blob;
                entry.read_only = true;
            }
            let link = child_path(&job.weights_dir(), &spec.path)?;
            let mut target = PathBuf::from("../..");
            for _ in Path::new(&spec.path).parent().unwrap().components() {
                target.push("..");
            }
            target.push("blobs");
            target.push(&spec.sha256);
            match symlink(&target, &link) {
                Ok(()) => (),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => {
                    ensure!(
                        link.read_link().is_ok_and(|v| v == target),
                        "Unexpected snapshot entry ({})",
                        link.display()
                    );
                }
                Err(e) => return Err(e.into()),
            }
        }
        drop(self.locks);
        Ok(self.files)
    }
}
