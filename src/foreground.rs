//! Single transfers for command-line callers. Only the cache is shared with
//! the desktop app. No job records are loaded, merged or resumed here.
use std::{fs, net::SocketAddrV4, path::PathBuf, sync::Arc};

use anyhow::{Context, Result};
use sha2::{Digest, Sha256};
use tokio::sync::watch;

use crate::{
    cache,
    engine::next_id,
    job::{Job, save_export},
    storage::Files,
};

pub use crate::{
    hub::{Hub, Snapshot},
    job::{Meter, Mode, Phase, read_torrent},
    metainfo::Torrent,
    settings::Settings,
};

#[derive(Clone, Copy)]
pub enum Fetch {
    Download(Mode),
    Local,
}

pub struct Request {
    pub snapshot: Snapshot,
    pub revision: Option<String>,
    pub torrent: Option<Torrent>,
    pub directory: PathBuf,
    pub fetch: Fetch,
    pub public: bool,
    pub peer: Option<SocketAddrV4>,
    pub settings: Settings,
}

/// Only a verified selection can be exported or served to peers.
pub struct Verified {
    job: Job,
    torrent: Torrent,
    files: Files,
    settings: Arc<Settings>,
}

impl Request {
    pub async fn run(self, hub: &Hub, meter: &Meter) -> Result<Verified> {
        self.snapshot.validate()?;
        if let Some(torrent) = &self.torrent {
            torrent.matches(&self.snapshot)?;
        }
        let settings = Arc::new(self.settings.validated()?);
        let (_sender, rx) = watch::channel(settings.clone());
        fs::create_dir_all(&self.directory)
            .with_context(|| format!("Cannot create {}", self.directory.display()))?;
        let dir = cache::repository(
            &self.directory.canonicalize()?,
            &self.snapshot,
            self.revision.as_deref(),
        )?;
        let mut job = Job {
            id: next_id(),
            snapshot: self.snapshot,
            revision: self.revision,
            dir,
            shared: true,
            auto_sources: self.torrent.is_none()
                && matches!(self.fetch, Fetch::Download(Mode::Peers | Mode::Hybrid)),
            generation: 0,
            previous_dirs: vec![],
            mode: match self.fetch {
                Fetch::Download(mode) => mode,
                Fetch::Local => Mode::Peers,
            },
            public: self.public,
            peer: self.peer.map(Into::into),
            seed: true,
            paused: false,
        };
        let (mut torrent, files) = if job.auto_sources {
            crate::sources::download(&job, hub, None, meter, rx).await?
        } else {
            job.download(
                hub,
                meter,
                rx,
                self.torrent,
                matches!(self.fetch, Fetch::Local),
            )
            .await?
        };
        torrent.replace_trackers(settings.trackers.clone());
        // Include the tracker list in the filename's digest. Concurrent runs
        // with different trackers must never rewrite each other's exports.
        let digest = Sha256::digest(torrent.encode()?);
        job.id = format!("cli-{}", hex::encode(&digest[..10]));
        save_export(&job.torrent_file(), &torrent).await?;
        Ok(Verified {
            job,
            torrent,
            files,
            settings,
        })
    }
}

impl Verified {
    pub fn snapshot(&self) -> &Snapshot {
        &self.job.snapshot
    }

    pub fn weights_dir(&self) -> PathBuf {
        self.job.weights_dir()
    }

    pub fn torrent_file(&self) -> PathBuf {
        self.job.torrent_file()
    }

    pub fn torrent(&self) -> &Torrent {
        &self.torrent
    }

    pub async fn seed(self, hub: &Hub, meter: Meter) -> Result<()> {
        let (_sender, rx) = watch::channel(self.settings.clone());
        self.job
            .seed_verified(
                hub,
                meter,
                rx,
                self.settings,
                (self.torrent, self.files),
                None,
            )
            .await
    }
}
