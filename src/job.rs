//! Each transfer has an independent torrent and shares verified repository blobs.
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    fs,
    sync::watch,
    time::{Instant, sleep},
};

use crate::{
    cache::Cache,
    hub::{Hub, Snapshot},
    metainfo::{MAX_META, Torrent},
    settings::Settings,
    storage::Files,
    swarm::{Network, Role, Swarm, TrackerState},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Http,
    Hybrid,
    Peers,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Job {
    pub id: String,
    pub snapshot: Snapshot,
    // Display the branch or tag used to resolve the immutable snapshot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
    pub dir: PathBuf,
    #[serde(default)]
    pub shared: bool,
    #[serde(default, alias = "auto_hybrid")]
    pub auto_sources: bool,
    // A larger selection has a different info hash. Leave the earlier
    // metadata in place for sharing, resuming, and subset discovery.
    #[serde(default)]
    pub generation: u32,
    // Read-only candidates from duplicate records saved in other folders.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub previous_dirs: Vec<PathBuf>,
    pub mode: Mode,
    pub public: bool,
    pub seed: bool,
    pub paused: bool,
    pub peer: Option<SocketAddr>,
}

#[derive(Default, Serialize, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Phase {
    #[default]
    Queued,
    Waiting,
    CheckingCache,
    Checking,
    Downloading,
    Verifying,
    Ready,
    Seeding,
    Paused,
    Failed,
}

#[derive(Default, Serialize)]
pub struct Progress {
    pub phase: Phase,
    pub transferred: u64,
    pub checked: u64,
    pub reused: u64,
    pub http: u64,
    pub hf_mirror: u64,
    pub modelscope: u64,
    pub bt: u64,
    pub uploaded: u64,
    pub peers: u32,
    pub trackers: Vec<TrackerState>,
    pub seed_time: SeedTime,
    #[serde(skip)]
    pub seed_tick: Option<Instant>,
    pub port: Option<u16>,
    pub hash: Option<String>,
    pub message: Option<String>,
}

pub type Meter = Arc<Mutex<Progress>>;

#[derive(Clone, Copy, Default, Serialize, Deserialize)]
pub struct SeedTime {
    pub millis: u64,
    pub expired: bool,
}

impl SeedTime {
    fn load(path: &Path) -> Result<Self> {
        if !path.try_exists()? {
            return Ok(Self::default());
        }
        Ok(serde_json::from_slice(&std::fs::read(path)?)?)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        crate::engine::save_atomic(path, &serde_json::to_vec(self)?)
    }

    fn remaining(&self, limit: u64) -> Duration {
        if limit == 0 {
            Duration::MAX
        } else {
            Duration::from_secs(limit).saturating_sub(Duration::from_millis(self.millis))
        }
    }
}

async fn read_torrent_bytes(path: &Path) -> Result<Vec<u8>> {
    let meta = fs::symlink_metadata(path).await?;
    ensure!(
        meta.is_file() && meta.len() <= MAX_META as u64,
        "Choose a .torrent file no larger than 16 MiB"
    );
    Ok(fs::read(path).await?)
}

pub async fn read_torrent(path: &Path) -> Result<Torrent> {
    Torrent::parse(&read_torrent_bytes(path).await?)
}

pub(crate) async fn save_export(path: &Path, torrent: &Torrent) -> Result<()> {
    let bytes = torrent.encode()?;
    if path.try_exists()? {
        let previous = read_torrent_bytes(path).await?;
        if previous == bytes {
            return Ok(());
        }
        // Refresh trackers and WebSeeds only for the same repository and full info dictionary.
        let mut original = Torrent::parse(&previous)?;
        original.replace_trackers(torrent.trackers().cloned().collect());
        ensure!(
            original.encode()? == bytes,
            "The existing torrent does not match the local weights"
        );
    }
    crate::engine::save_atomic(path, &bytes)
}

pub fn check_dir(dir: &Path) -> Result<()> {
    ensure!(
        dir.symlink_metadata()?.is_dir(),
        "The folder is missing or is a symbolic link ({})",
        dir.display()
    );
    Ok(())
}

pub(crate) fn prepare_files(dir: &Path, snapshot: &Snapshot, read_only: bool) -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    check_dir(dir)?;
    for spec in &snapshot.files {
        let path = dir.join(&spec.path);
        let mut parent = dir.to_owned();
        for part in Path::new(&spec.path).parent().unwrap().components() {
            parent.push(part);
            if !parent.try_exists()? {
                std::fs::create_dir(&parent)?;
            }
            check_dir(&parent)?;
        }
        match path.symlink_metadata() {
            Ok(meta) => ensure!(
                meta.is_file() && (read_only || meta.nlink() == 1),
                "Invalid existing file ({})",
                path.display()
            ),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

impl Job {
    pub fn time_file(&self, library: &Path) -> PathBuf {
        library.join(format!("{}.time", self.id))
    }

    fn metadata_id(&self) -> String {
        if self.generation == 0 {
            self.id.clone()
        } else {
            format!("{}-{}", self.id, self.generation)
        }
    }

    pub fn source_file(&self, library: &Path) -> PathBuf {
        library.join(format!("{}.source", self.metadata_id()))
    }

    // Only touch copies owned by this job. The file selected for import is never edited.
    async fn sync_metadata(
        &self,
        path: &Path,
        expected_hash: Option<&str>,
        settings: &Settings,
        allow_subset: bool,
    ) -> Result<Option<String>> {
        if !path.try_exists()? {
            return Ok(None);
        }
        check_dir(path.parent().context("Torrent folder not found")?)?;
        let original = read_torrent_bytes(path).await?;
        let mut torrent = Torrent::parse(&original)?;
        let complete = if allow_subset {
            torrent.selection(&self.snapshot)?.files.len() == self.snapshot.files.len()
        } else {
            torrent.matches(&self.snapshot)?;
            true
        };
        let hash = hex::encode(torrent.hash()?);
        if let Some(expected) = expected_hash.filter(|_| complete) {
            ensure!(
                hash == expected,
                "The torrent's info hash differs from the transfer's info hash"
            );
        }
        torrent.replace_trackers(settings.trackers.clone());
        let bytes = torrent.encode()?;
        if bytes != original {
            crate::engine::save_atomic(path, &bytes)?;
        }
        Ok(complete.then_some(hash))
    }

    pub async fn sync_trackers(
        &self,
        library: &Path,
        expected_hash: Option<&str>,
        settings: &Settings,
    ) -> Result<()> {
        // An imported subset can remain cached after switching to HTTPS.
        // Only a full source shares an info hash with the combined export.
        let source = self
            .sync_metadata(
                &self.source_file(library),
                expected_hash,
                settings,
                self.auto_sources || self.mode == Mode::Http,
            )
            .await;
        let hash = expected_hash.or_else(|| source.as_ref().ok()?.as_deref());
        let export = self
            .sync_metadata(&self.torrent_file(), hash, settings, false)
            .await;
        source.context("Could not update the cached torrent")?;
        export.context("Could not update the shared torrent")?;
        Ok(())
    }

    pub fn weights_dir(&self) -> PathBuf {
        if self.shared {
            self.dir.join("snapshots").join(&self.snapshot.commit)
        } else {
            self.dir.join("weights")
        }
    }

    pub fn torrent_file(&self) -> PathBuf {
        if self.shared {
            return self.dir.join("torrents").join(format!(
                "{}-{}-{}.torrent",
                self.snapshot.repo.replace('/', "--"),
                &self.snapshot.commit[..8],
                self.metadata_id()
            ));
        }
        self.dir.join(format!(
            "{}-{}.torrent",
            self.snapshot.repo.replace('/', "--"),
            &self.snapshot.commit[..8]
        ))
    }

    #[cfg(test)]
    pub async fn run(&self, hub: &Hub, library: &Path, progress: Meter) -> Result<()> {
        let (_sender, settings) = watch::channel(Arc::new(Settings::default()));
        self.run_configured(hub, library, progress, settings).await
    }

    // Only the parent of a split transfer exports a torrent and starts seeding.
    pub(crate) async fn download(
        &self,
        hub: &Hub,
        progress: &Meter,
        mut settings: watch::Receiver<Arc<Settings>>,
        mut candidate: Option<Torrent>,
        cache_only: bool,
    ) -> Result<(Torrent, Files)> {
        let final_dir = self.weights_dir();
        let incoming = self.dir.join(".partial");
        let net = Network {
            public: self.public,
            peer: self.peer,
        };
        let exists = !self.shared && final_dir.try_exists()?;
        let direct = self.mode == Mode::Http
            || (self.mode == Mode::Hybrid && self.auto_sources && candidate.is_none());
        let cache = if self.shared {
            Some(Cache::prepare(self, hub, progress, cache_only, direct).await?)
        } else {
            None
        };
        let mut files = if let Some(cache) = &cache {
            cache.files.clone()
        } else if exists {
            prepare_files(&final_dir, &self.snapshot, true)?;
            Files::in_dir(&self.snapshot, &final_dir, true)
        } else {
            if !incoming.try_exists()? {
                fs::create_dir(&incoming).await?
            }
            prepare_files(&incoming, &self.snapshot, false)?;
            if self.mode == Mode::Http {
                progress.lock().unwrap().phase = Phase::Downloading;
                hub.download(&self.snapshot, &incoming, |done, received| {
                    let mut p = progress.lock().unwrap();
                    p.transferred = done;
                    p.http += received;
                })
                .await?;
            }
            Files::in_dir(&self.snapshot, &incoming, false)
        };

        if !direct && !exists && !cache_only {
            let torrent = candidate.as_mut().context("Missing torrent metadata")?;
            torrent.matches(&self.snapshot)?;
            torrent.replace_trackers(settings.borrow_and_update().trackers.clone());
            if files.entries.iter().any(|f| !f.read_only) {
                let role = if self.mode == Mode::Hybrid {
                    Role::Hybrid
                } else {
                    Role::Peers
                };
                let mut swarm =
                    Swarm::open(hub, &self.snapshot, torrent, &files, role, net).await?;
                let (prior_http, prior_mirror, prior_scope, prior_bt) = {
                    let p = progress.lock().unwrap();
                    (p.http, p.hf_mirror, p.modelscope, p.bt)
                };
                let mut last_progress = Instant::now();
                let mut last = 0;
                loop {
                    if settings.has_changed().unwrap_or(false) {
                        torrent.replace_trackers(settings.borrow_and_update().trackers.clone());
                        swarm.update_trackers(torrent)?;
                    }
                    let stats = swarm.stats()?;
                    if stats.checking || stats.done != last {
                        last_progress = Instant::now();
                        last = stats.done;
                    }
                    if last_progress.elapsed() > Duration::from_secs(180)
                        && role == Role::Hybrid
                        && stats.peers == 0
                    {
                        bail!(
                            "WebSeed stalled ({}). Check your connection and try again.",
                            stats.warning.as_deref().unwrap_or("no sources connected")
                        );
                    }
                    {
                        let mut p = progress.lock().unwrap();
                        p.phase = if stats.checking {
                            Phase::Checking
                        } else {
                            Phase::Downloading
                        };
                        if stats.checking {
                            p.checked = stats.done;
                        } else {
                            p.transferred = stats.done;
                        }
                        p.http = prior_http + stats.http;
                        p.hf_mirror = prior_mirror + stats.hf_mirror;
                        p.modelscope = prior_scope + stats.modelscope;
                        p.bt = prior_bt + stats.bt;
                        p.peers = stats.peers;
                        p.trackers = swarm.trackers();
                        p.message = stats.warning.or_else(|| {
                            (role == Role::Peers
                                && stats.peers == 0
                                && last_progress.elapsed() > Duration::from_secs(5))
                            .then(|| "Waiting for a seeder. Hybrid mode can fetch missing pieces from HTTP WebSeeds.".into())
                        });
                    }
                    if stats.finished {
                        break;
                    }
                    sleep(Duration::from_millis(200)).await;
                }
            }
        }
        {
            let mut p = progress.lock().unwrap();
            p.phase = Phase::Verifying;
            p.checked = 0;
            p.peers = 0;
            p.trackers.clear();
            p.message = None;
            p.transferred = self.snapshot.total();
        }
        let result = Torrent::verify_files(&self.snapshot, &files, |n| {
            progress.lock().unwrap().checked = n
        })
        .await;
        let torrent = match result {
            Ok(t) => t,
            Err(error) => {
                if !self.shared && !exists && self.mode == Mode::Http {
                    // Keep the failed copy for diagnosis. A retry must not resume from a bad EOF.
                    let failed = self
                        .dir
                        .join(format!(".failed-{}", crate::engine::next_id()));
                    fs::rename(&incoming, &failed)
                        .await
                        .context("Could not move the unverified files to a separate folder")?;
                }
                return Err(error);
            }
        };
        if let Some(source) = candidate {
            ensure!(
                torrent.hash()? == source.hash()?,
                "The downloaded weights do not match the source torrent"
            )
        }
        if let Some(cache) = cache {
            files = cache.publish(self)?;
        } else if !exists {
            fs::rename(&incoming, &final_dir).await?;
            files = Files::in_dir(&self.snapshot, &final_dir, true);
        }
        Ok((torrent, files))
    }

    pub async fn run_configured(
        &self,
        hub: &Hub,
        library: &Path,
        progress: Meter,
        mut settings: watch::Receiver<Arc<Settings>>,
    ) -> Result<()> {
        self.snapshot.validate()?;
        check_dir(&self.dir).context("The transfer folder is unavailable")?;
        let (mut torrent, files) = if self.auto_sources {
            ensure!(
                self.shared && self.mode != Mode::Http,
                "Invalid automatic torrent selection"
            );
            crate::sources::download(self, hub, Some(library), &progress, settings.clone()).await?
        } else {
            let source =
                if self.mode == Mode::Http || (!self.shared && self.weights_dir().try_exists()?) {
                    None
                } else {
                    Some(read_torrent(&self.source_file(library)).await?)
                };
            self.download(hub, &progress, settings.clone(), source, false)
                .await?
        };
        let current = loop {
            let latest = settings.borrow_and_update().clone();
            torrent.replace_trackers(latest.trackers.clone());
            save_export(&self.torrent_file(), &torrent).await?;
            if !settings.has_changed().unwrap_or(false) {
                break latest;
            }
        };
        self.seed_verified(
            hub,
            progress,
            settings,
            current,
            (torrent, files),
            Some(&self.time_file(library)),
        )
        .await
    }

    // Desktop jobs resume their persisted timer. A foreground run owns only
    // its own seeding interval and never touches desktop job records.
    pub(crate) async fn seed_verified(
        &self,
        hub: &Hub,
        progress: Meter,
        mut settings: watch::Receiver<Arc<Settings>>,
        mut current: Arc<Settings>,
        (mut torrent, files): (Torrent, Files),
        time_path: Option<&Path>,
    ) -> Result<()> {
        progress.lock().unwrap().hash = Some(hex::encode(torrent.hash()?));
        let mut time = time_path
            .map(SeedTime::load)
            .transpose()?
            .unwrap_or_default();
        if !self.seed || time.expired || time.remaining(current.max_upload_seconds).is_zero() {
            if self.seed && !time.expired {
                time.expired = true;
                if let Some(path) = time_path {
                    time.save(path)?;
                }
            }
            let mut p = progress.lock().unwrap();
            p.seed_time = time;
            p.phase = Phase::Ready;
            return Ok(());
        }

        // A new session only uploads after both the Hub digest and all pieces passed.
        let net = Network {
            public: self.public,
            peer: self.peer,
        };
        let mut swarm = Swarm::open(hub, &self.snapshot, &torrent, &files, Role::Seed, net).await?;
        let prior_upload = progress.lock().unwrap().uploaded;
        let started = Instant::now();
        let previous_ms = time.millis;
        let mut saved_at = started;
        loop {
            let new = settings.borrow_and_update().clone();
            if !Arc::ptr_eq(&new, &current) && new.trackers != current.trackers {
                torrent.replace_trackers(new.trackers.clone());
                swarm.update_trackers(&torrent)?;
            }
            current = new;
            let stats = swarm.stats()?;
            ensure!(
                stats.finished,
                "Seeding stopped because the local files changed"
            );
            let now = Instant::now();
            time.millis = previous_ms.saturating_add((now - started).as_millis() as u64);
            let remaining = time.remaining(current.max_upload_seconds);
            time.expired = remaining.is_zero();
            {
                let mut p = progress.lock().unwrap();
                p.uploaded = prior_upload + stats.uploaded;
                p.seed_time = time;
                if time.expired {
                    drop(swarm);
                    p.phase = Phase::Ready;
                    p.peers = 0;
                    p.port = None;
                    p.trackers.clear();
                    if let Some(path) = time_path {
                        time.save(path)?;
                    }
                    return Ok(());
                }
                p.phase = Phase::Seeding;
                p.seed_tick = Some(now);
                p.peers = stats.peers;
                p.trackers = swarm.trackers();
                p.port = Some(swarm.address().port());
                if let Some(path) = time_path
                    && saved_at.elapsed() >= Duration::from_secs(15)
                {
                    time.save(path)?;
                    saved_at = Instant::now();
                }
            }
            tokio::select! {
                _ = sleep(Duration::from_millis(400).min(remaining)) => {}
                changed = settings.changed() => {
                    if changed.is_err() { return Ok(()); }
                }
            }
        }
    }
}
