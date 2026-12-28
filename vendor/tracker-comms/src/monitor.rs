//! HF Torrent extension. Capture a monitor when rqbit creates its peer stream.
//! No global info-hash registry: two tasks for the same torrent stay independent.
use std::{
    collections::{HashMap, HashSet},
    future::Future,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

use parking_lot::Mutex;
use serde_derive::Serialize;
use tokio::sync::watch;
use url::Url;

tokio::task_local! { static CURRENT: TrackerMonitor; }

#[derive(Clone, Debug, Serialize)]
pub struct AnnounceReport {
    pub at: u64,
    pub peers: Option<usize>,
    pub error: Option<&'static str>,
}

#[derive(Clone, Default)]
pub struct TrackerMonitor {
    updates: watch::Sender<Option<HashSet<Url>>>,
    results: Arc<Mutex<HashMap<Url, AnnounceReport>>>,
}

impl TrackerMonitor {
    pub async fn scope<F: Future>(&self, future: F) -> F::Output {
        CURRENT.scope(self.clone(), future).await
    }

    pub fn set_trackers(&self, trackers: HashSet<Url>) {
        self.results.lock().retain(|url, _| trackers.contains(url));
        self.updates.send_replace(Some(trackers));
    }

    pub fn reports(&self) -> HashMap<Url, AnnounceReport> {
        self.results.lock().clone()
    }

    pub(crate) fn current() -> Option<Self> {
        CURRENT.try_with(Clone::clone).ok()
    }

    pub(crate) fn subscribe(&self) -> watch::Receiver<Option<HashSet<Url>>> {
        self.updates.subscribe()
    }

    pub(crate) fn record(&self, url: &Url, outcome: Result<usize, &'static str>) {
        self.results.lock().insert(
            url.clone(),
            AnnounceReport {
                at: SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs(),
                peers: outcome.ok(),
                error: outcome.err(),
            },
        );
    }
}
