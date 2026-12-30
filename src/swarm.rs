//! One cancellable rqbit session per job, with its own file selection and port.
use std::{
    net::{Ipv4Addr, SocketAddr},
    sync::{Arc, atomic::Ordering},
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use librqbit::storage::StorageFactoryExt;
use librqbit::{
    AddTorrent, AddTorrentOptions, DhtSessionConfig, ListenerOptions, ManagedTorrent,
    PeerConnectionOptions, Session, SessionOptions, TorrentStatsState,
};
use librqbit_tracker_comms::{AnnounceReport, TrackerMonitor};
use reqwest::Url;
use serde::Serialize;
use tokio_util::sync::{CancellationToken, DropGuard};

use crate::{
    hub::{Hub, Snapshot},
    metainfo::Torrent,
    storage::Files,
    webseed::{Counters, MAX_WORKERS, WebSeed},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Seed,
    Hybrid,
    Peers,
}

#[derive(Default, Clone, Copy)]
pub struct Network {
    pub public: bool,
    pub peer: Option<SocketAddr>,
}

impl Network {
    pub fn options(self) -> SessionOptions {
        let ip = if self.public {
            Ipv4Addr::UNSPECIFIED
        } else {
            Ipv4Addr::LOCALHOST
        };
        SessionOptions {
            listen: Some(ListenerOptions {
                listen_addr: (ip, 0).into(),
                ipv4_only: true,
                ..Default::default()
            }),
            ipv4_only: true,
            disable_trackers: !self.public,
            disable_local_service_discovery: !self.public,
            dht: self.public.then_some(DhtSessionConfig {
                persistence: None,
                ..Default::default()
            }),
            ..Default::default()
        }
    }
}

pub struct Swarm {
    session: Arc<Session>,
    handle: Arc<ManagedTorrent>,
    counters: Arc<Counters>,
    monitor: Option<TrackerMonitor>,
    urls: Vec<(String, Url)>,
    _guard: DropGuard,
}

#[derive(Clone, Serialize, Debug)]
pub struct TrackerState {
    pub url: String,
    pub report: Option<AnnounceReport>,
}

fn tracker_urls(torrent: &Torrent) -> Result<Vec<(String, Url)>> {
    torrent
        .trackers()
        .map(|s| Ok((s.clone(), Url::parse(s)?)))
        .collect()
}

#[derive(Default, Debug)]
pub struct Stats {
    pub checking: bool,
    pub done: u64,
    pub uploaded: u64,
    pub peers: u32,
    pub http: u64,
    pub hf_mirror: u64,
    pub modelscope: u64,
    pub bt: u64,
    pub finished: bool,
    pub warning: Option<String>,
}

impl Swarm {
    pub async fn open(
        hub: &Hub,
        snapshot: &Snapshot,
        torrent: &Torrent,
        files: &Files,
        role: Role,
        net: Network,
    ) -> Result<Self> {
        Self::open_with_options(hub, snapshot, torrent, files, role, net.peer, net.options()).await
    }

    pub async fn open_with_options(
        hub: &Hub,
        snapshot: &Snapshot,
        torrent: &Torrent,
        files: &Files,
        role: Role,
        peer: Option<SocketAddr>,
        options: SessionOptions,
    ) -> Result<Self> {
        torrent.matches(snapshot)?;
        let dir = &files.root;
        let cancel = CancellationToken::new();
        let guard = cancel.clone().drop_guard();
        let id = librqbit::generate_azereus_style(*b"HF", (0, 1, 0, 0));
        let disable_trackers = options.disable_trackers;
        let session = Session::new_with_opts(
            dir.to_owned(),
            SessionOptions {
                peer_id: Some(id),
                disable_upload: role != Role::Seed,
                cancellation_token: Some(cancel.clone()),
                client_name_and_version: Some("HF Torrent/0.1".into()),
                ..options
            },
        )
        .await?;
        let counters = Arc::<Counters>::default();
        let mut peers: Vec<_> = peer.into_iter().collect();
        if role == Role::Hybrid {
            let worker = Arc::new(WebSeed::new(
                hub,
                snapshot,
                files,
                torrent,
                id.0,
                counters.clone(),
            ));
            let count = (torrent.info.pieces.len() / 20).min(MAX_WORKERS);
            // Let real peers start first, then release one worker per origin.
            let origins = worker.origins();
            for i in 0..count {
                let delay = Duration::from_millis(1500 + (i / origins) as u64 * 350);
                peers.push(worker.listen(cancel.child_token(), delay).await?);
            }
        }
        let monitor = (!disable_trackers).then(TrackerMonitor::default);
        let urls = tracker_urls(torrent)?;
        let start = async {
            let handle = session
                .add_torrent(
                    AddTorrent::from_bytes(torrent.encode()?),
                    Some(AddTorrentOptions {
                        output_folder: Some(
                            dir.to_str()
                                .context("The download path must use UTF-8")?
                                .into(),
                        ),
                        storage_factory: Some(files.clone().boxed()),
                        overwrite: true,
                        initial_peers: Some(peers),
                        disable_trackers,
                        paused: role == Role::Seed,
                        peer_opts: Some(PeerConnectionOptions {
                            read_write_timeout: Some(Duration::from_secs(150)),
                            ..Default::default()
                        }),
                        ..Default::default()
                    }),
                )
                .await?
                .into_handle()
                .context("Could not start the BitTorrent transfer")?;
            ensure!(
                handle.info_hash().0 == torrent.hash()?,
                "Torrent info hash mismatch"
            );
            if role == Role::Seed {
                handle.wait_until_initialized().await?;
                let stats = handle.stats();
                ensure!(
                    stats.finished && stats.progress_bytes == snapshot.total(),
                    "Piece verification failed before seeding"
                );
                session.unpause(&handle).await?;
            }
            Ok::<_, anyhow::Error>(handle)
        };
        let handle = match &monitor {
            Some(m) => m.scope(start).await?,
            None => start.await?,
        };
        Ok(Self {
            session,
            handle,
            counters,
            monitor,
            urls,
            _guard: guard,
        })
    }

    pub fn update_trackers(&mut self, torrent: &Torrent) -> Result<()> {
        if let Some(m) = &self.monitor {
            self.urls = tracker_urls(torrent)?;
            m.set_trackers(self.urls.iter().map(|(_, url)| url.clone()).collect());
        }
        Ok(())
    }

    pub fn trackers(&self) -> Vec<TrackerState> {
        let Some(monitor) = &self.monitor else {
            return Vec::new();
        };
        let mut reports = monitor.reports();
        self.urls
            .iter()
            .map(|(url, parsed)| TrackerState {
                url: url.clone(),
                report: reports.remove(parsed),
            })
            .collect()
    }

    pub fn address(&self) -> SocketAddr {
        self.session.listen_addr().expect("listener was configured")
    }

    pub fn stats(&self) -> Result<Stats> {
        let stats = self.handle.stats();
        if let Some(e) = stats.error {
            anyhow::bail!("BitTorrent transfer failed ({e})")
        }
        let delivered = self.counters.delivered.load(Ordering::Relaxed);
        let hf_mirror = self.counters.hf_mirror.load(Ordering::Relaxed);
        let modelscope = self.counters.modelscope.load(Ordering::Relaxed);
        let http = self.counters.hugging_face.load(Ordering::Relaxed) + hf_mirror + modelscope;
        let (peers, bt) = stats
            .live
            .map(|live| {
                (
                    live.snapshot
                        .peer_stats
                        .live
                        .saturating_sub(self.counters.live.load(Ordering::Relaxed)),
                    live.snapshot.fetched_bytes.saturating_sub(delivered),
                )
            })
            .unwrap_or_default();
        Ok(Stats {
            done: stats.progress_bytes,
            uploaded: stats.uploaded_bytes,
            finished: stats.finished,
            checking: matches!(stats.state, TorrentStatsState::Initializing { .. }),
            http,
            hf_mirror,
            modelscope,
            bt,
            peers,
            warning: self.counters.error.lock().unwrap().clone(),
        })
    }
}

#[cfg(test)]
impl Swarm {
    pub fn tracker_count(&self) -> usize {
        self.handle.shared().trackers.len()
    }

    pub fn throttle_upload(&self, bytes_per_second: u32) {
        self.session
            .ratelimits
            .set_upload_bps(std::num::NonZeroU32::new(bytes_per_second))
    }
}
