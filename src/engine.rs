//! Commands run on a single actor. Network and disk transfers stay off the UI thread.
use std::{
    collections::HashMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use tokio::{
    sync::{mpsc, watch},
    task::JoinHandle,
};

use crate::{
    hub::{Hub, Snapshot, WebSeedInfo},
    job::{Job, Meter, Mode, Phase, SeedTime, read_torrent},
    metainfo::Torrent,
    settings::{ImportPreview, SETTINGS_FILE, Settings},
};

mod transfers;

pub fn next_id() -> String {
    format!(
        "{:032x}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    )
}

pub fn save_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let tmp = path.with_file_name(format!(".{}.tmp", next_id()));
    let mut file = fs::File::create_new(&tmp)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    fs::rename(&tmp, path)?;
    Ok(())
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Command {
    ReadTrackers {
        id: String,
        url: Option<String>,
        text: Option<String>,
    },
    SaveSettings {
        id: String,
        settings: Settings,
    },
    Lookup {
        repo: String,
        #[serde(default)]
        revision: String,
    },
    Import {
        path: PathBuf,
    },
    Start(transfers::Start),
    Pause {
        id: String,
    },
    Resume {
        id: String,
    },
    UseWebseed {
        id: String,
    },
    Seed {
        id: String,
        enabled: bool,
    },
    Remove {
        id: String,
    },
}

#[derive(Serialize, Clone)]
struct Preview {
    id: String,
    snapshot: Snapshot,
    locked: bool,
    torrent_files: Vec<Vec<String>>,
    webseeds: Vec<WebSeedInfo>,
    #[serde(skip)]
    sources: Vec<Torrent>,
    #[serde(skip)]
    revision: Option<String>,
}

impl Preview {
    async fn lookup(hub: &Hub, repo: &str, revision: &str) -> Result<Self> {
        let revision = match revision.trim() {
            "" => "main",
            value => value,
        };
        let snapshot = hub.inspect(repo, revision).await?;
        // The first matching preset is the default selection. All matching
        // presets remain available as the user adds or removes files.
        let mut torrent_files = Vec::new();
        let mut sources = Vec::new();
        for torrent in Torrent::bundled()? {
            if let Ok(part) = torrent.selection(&snapshot) {
                torrent_files.push(part.files.into_iter().map(|f| f.path).collect());
                sources.push(torrent);
            }
        }
        Ok(Self {
            id: next_id(),
            webseeds: hub.preview_seeds(&snapshot.repo),
            snapshot,
            locked: false,
            revision: Some(revision.to_owned()),
            torrent_files,
            sources,
        })
    }

    async fn import(hub: &Hub, path: &Path) -> Result<Self> {
        let torrent = read_torrent(path).await?;
        let snapshot = torrent.inspect(hub).await?;
        let paths = snapshot.files.iter().map(|f| f.path.clone()).collect();
        Ok(Self {
            id: next_id(),
            webseeds: hub.preview_seeds(&snapshot.repo),
            snapshot,
            locked: true,
            revision: None,
            torrent_files: vec![paths],
            sources: vec![torrent],
        })
    }
}

#[derive(Serialize, Clone)]
struct Row {
    job: Job,
    torrent_file: PathBuf,
    weights_dir: PathBuf,
    progress: Meter,
}

impl Row {
    fn checkpoint(&self, library: &Path) -> Result<()> {
        let p = self.progress.lock().unwrap();
        if matches!(p.phase, Phase::Seeding) {
            let mut time = p.seed_time;
            if let Some(tick) = p.seed_tick {
                time.millis = time
                    .millis
                    .saturating_add(tick.elapsed().as_millis() as u64);
            }
            time.save(&self.job.time_file(library))?;
        }
        Ok(())
    }
}

#[derive(Serialize)]
struct SettingsReply {
    id: String,
    preview: Option<ImportPreview>,
    error: Option<String>,
}

#[derive(Default, Serialize)]
struct View {
    settings: Arc<Settings>,
    settings_reply: Option<SettingsReply>,
    busy: bool,
    preview: Option<Preview>,
    rows: Vec<Row>,
    error: Option<String>,
    added: Option<String>,
}

type Shared = Arc<Mutex<View>>;

pub struct Engine {
    state: Shared,
    tx: mpsc::UnboundedSender<Command>,
    library: PathBuf,
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.checkpoint();
    }
}

impl Engine {
    pub fn new(library: PathBuf, hub: Hub) -> Result<Self> {
        fs::create_dir_all(&library)?;
        let settings = Arc::new(Settings::load(&library).context("Could not load settings")?);
        let (preferences, _) = watch::channel(settings.clone());
        let state = Arc::new(Mutex::new(View {
            settings,
            ..Default::default()
        }));
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut actor = Actor {
            library: library.clone(),
            hub,
            preferences,
            tracker_import: None,
            state: state.clone(),
            tasks: HashMap::new(),
            query: None,
        };
        tokio::spawn(async move {
            if let Err(e) = actor.restore().await {
                actor.state.lock().unwrap().error = Some(format!("{e:#}"))
            }
            while let Some(cmd) = rx.recv().await {
                if let Err(e) = actor.dispatch(cmd).await {
                    actor.state.lock().unwrap().error = Some(format!("{e:#}"));
                }
            }
            if let Some(query) = actor.query {
                query.abort()
            }
            if let Some(task) = actor.tracker_import {
                task.abort()
            }
            for task in actor.tasks.into_values() {
                task.abort()
            }
        });
        Ok(Self { state, tx, library })
    }

    pub fn checkpoint(&self) {
        for row in &self.state.lock().unwrap().rows {
            let _ = row.checkpoint(&self.library);
        }
    }

    pub fn send(&self, command: &str) {
        match serde_json::from_str(command) {
            Ok(cmd) => {
                if self.tx.send(cmd).is_err() {
                    self.state.lock().unwrap().error =
                        Some("The transfer service is unavailable".into())
                }
            }
            Err(e) => {
                self.state.lock().unwrap().error = Some(format!("Could not read the command ({e})"))
            }
        }
    }

    pub fn poll(&self) -> String {
        let mut state = self.state.lock().unwrap();
        let json = serde_json::to_string(&*state).unwrap();
        state.error = None;
        state.added = None;
        state.settings_reply = None;
        json
    }
}

struct Actor {
    library: PathBuf,
    hub: Hub,
    state: Shared,
    tasks: HashMap<String, JoinHandle<()>>,
    query: Option<JoinHandle<()>>,
    preferences: watch::Sender<Arc<Settings>>,
    tracker_import: Option<JoinHandle<()>>,
}

pub(crate) fn read_job(path: &Path) -> Result<Job> {
    let job: Job = serde_json::from_slice(&fs::read(path)?)?;
    ensure!(
        crate::hub::valid_hex(&job.id, 32) && path.file_stem() == Some(job.id.as_ref()),
        "Invalid transfer ID"
    );
    job.snapshot.validate()?;
    Ok(job)
}

impl Actor {
    fn save(&self, job: &Job) -> Result<()> {
        save_atomic(
            &self.library.join(format!("{}.json", job.id)),
            &serde_json::to_vec(job)?,
        )
    }

    async fn restore(&mut self) -> Result<()> {
        let mut jobs = vec![];
        for entry in fs::read_dir(&self.library)? {
            let path = entry?.path();
            if path.ends_with(SETTINGS_FILE) || !path.extension().is_some_and(|ext| ext == "json") {
                continue;
            }
            match read_job(&path) {
                Ok(mut job) => {
                    if job.shared
                        && job.revision.is_none()
                        && let Some(name) =
                            crate::cache::cached_revision(&job.dir, &job.snapshot.commit)
                    {
                        job.revision = Some(name);
                        // Cache the historical label before the branch moves.
                        // A read-only library should still display the transfer.
                        let _ = self.save(&job);
                    }
                    jobs.push(job);
                }
                Err(e) => {
                    self.state.lock().unwrap().error =
                        Some(format!("Could not restore {} ({e:#})", path.display()))
                }
            }
        }
        jobs.sort_by(|a, b| a.id.cmp(&b.id));
        let settings = self.preferences.borrow().clone();
        for job in self.merge_saved(jobs) {
            // Paused jobs never enter the transfer loop. Repair older cached copies here too.
            if let Err(e) = job.sync_trackers(&self.library, None, &settings).await {
                self.state.lock().unwrap().error = Some(format!(
                    "Could not sync global trackers for {} ({e:#})",
                    job.snapshot.repo
                ));
            }
            self.activate(job);
        }
        Ok(())
    }

    fn activate(&mut self, job: Job) {
        let progress = Meter::default();
        let mut stopped_seeding = false;
        let mut state = self.state.lock().unwrap();
        let row = Row {
            torrent_file: job.torrent_file(),
            weights_dir: job.weights_dir(),
            job: job.clone(),
            progress: progress.clone(),
        };
        if let Some(old) = state.rows.iter_mut().find(|r| r.job.id == job.id) {
            let prior = old.progress.lock().unwrap();
            let unchanged = old.job.snapshot == job.snapshot;
            stopped_seeding = unchanged && !job.seed && matches!(prior.phase, Phase::Seeding);
            let mut p = progress.lock().unwrap();
            p.transferred = prior.transferred;
            if unchanged {
                p.reused = prior.reused;
                p.hash.clone_from(&prior.hash);
            }
            p.http = prior.http;
            p.hf_mirror = prior.hf_mirror;
            p.modelscope = prior.modelscope;
            p.bt = prior.bt;
            p.uploaded = prior.uploaded;
            p.seed_time = prior.seed_time;
            drop(prior);
            drop(p);
            *old = row;
        } else {
            state.rows.insert(0, row);
        }
        drop(state);
        if stopped_seeding {
            progress.lock().unwrap().phase = Phase::Ready;
            return;
        }
        if job.paused {
            progress.lock().unwrap().phase = Phase::Paused;
            return;
        }
        let hub = self.hub.clone();
        let library = self.library.clone();
        let settings = self.preferences.subscribe();
        self.tasks.insert(
            job.id.clone(),
            tokio::spawn(async move {
                if let Err(error) = job
                    .run_configured(&hub, &library, progress.clone(), settings)
                    .await
                {
                    let mut p = progress.lock().unwrap();
                    p.phase = Phase::Failed;
                    p.message = Some(format!("{error:#}"));
                    p.port = None;
                    p.peers = 0;
                    p.trackers.clear();
                }
            }),
        );
    }

    async fn stop(&mut self, id: &str) {
        if let Some(task) = self.tasks.remove(id) {
            task.abort();
            let _ = task.await;
        }
    }

    async fn configure(&mut self, settings: Settings) -> Result<()> {
        let settings = Arc::new(settings.validated()?);
        save_atomic(
            &self.library.join(SETTINGS_FILE),
            &serde_json::to_vec_pretty(&settings)?,
        )?;
        let previous = self.preferences.send_replace(settings.clone());
        let mut failures = Vec::new();
        if previous.trackers != settings.trackers {
            // Live swarms consume the watch update. Sync both on-disk copies before
            // acknowledging the save, regardless of phase or the discovery switch.
            let rows = self.state.lock().unwrap().rows.clone();
            for row in rows {
                let hash = row.progress.lock().unwrap().hash.clone();
                if let Err(e) = row
                    .job
                    .sync_trackers(&self.library, hash.as_deref(), &settings)
                    .await
                {
                    failures.push(format!("{} ({e:#})", row.job.snapshot.repo));
                }
            }
        }
        self.state.lock().unwrap().settings = settings;
        if let Some(first) = failures.first() {
            bail!(
                "Settings saved. Some torrents could not be updated ({} affected). {first}",
                failures.len()
            );
        }
        Ok(())
    }

    async fn dispatch(&mut self, cmd: Command) -> Result<()> {
        match cmd {
            Command::ReadTrackers { id, url, text } => {
                if let Some(task) = self.tracker_import.take() {
                    task.abort();
                    let _ = task.await;
                }
                let state = self.state.clone();
                self.tracker_import = Some(tokio::spawn(async move {
                    let result = match (url, text) {
                        (Some(url), _) => ImportPreview::fetch(&url).await,
                        (_, Some(text)) => ImportPreview::parse(&text),
                        _ => Ok(ImportPreview {
                            trackers: Settings::default().trackers,
                            ..Default::default()
                        }),
                    };
                    let mut reply = SettingsReply {
                        id,
                        preview: None,
                        error: None,
                    };
                    match result {
                        Ok(preview) => reply.preview = Some(preview),
                        Err(err) => reply.error = Some(format!("{err:#}")),
                    }
                    state.lock().unwrap().settings_reply = Some(reply);
                }));
            }
            Command::SaveSettings { id, settings } => {
                if let Some(task) = self.tracker_import.take() {
                    task.abort();
                    let _ = task.await;
                }
                let result = self.configure(settings).await;
                self.state.lock().unwrap().settings_reply = Some(SettingsReply {
                    id,
                    preview: None,
                    error: result.err().map(|e| format!("{e:#}")),
                });
            }
            cmd @ (Command::Lookup { .. } | Command::Import { .. }) => {
                if let Some(query) = self.query.take() {
                    query.abort();
                    let _ = query.await;
                }
                let hub = self.hub.clone();
                let state = self.state.clone();
                {
                    let mut s = state.lock().unwrap();
                    s.busy = true;
                    s.preview = None;
                }
                self.query = Some(tokio::spawn(async move {
                    let result = match cmd {
                        Command::Lookup { repo, revision } => {
                            Preview::lookup(&hub, &repo, &revision).await
                        }
                        Command::Import { path } => Preview::import(&hub, &path).await,
                        _ => unreachable!(),
                    };
                    let mut s = state.lock().unwrap();
                    s.busy = false;
                    match result {
                        Ok(p) => s.preview = Some(p),
                        Err(e) => s.error = Some(format!("{e:#}")),
                    }
                }));
            }
            Command::Start(request) => {
                let id = self.start(request).await?;
                self.state.lock().unwrap().added = Some(id);
            }
            cmd => {
                let id = match &cmd {
                    Command::Pause { id }
                    | Command::Resume { id }
                    | Command::UseWebseed { id }
                    | Command::Seed { id, .. }
                    | Command::Remove { id } => id.clone(),
                    _ => unreachable!(),
                };
                let row = self
                    .state
                    .lock()
                    .unwrap()
                    .rows
                    .iter()
                    .find(|r| r.job.id == id)
                    .context("Transfer not found")?
                    .clone();
                let mut job = row.job.clone();
                let mut reset_time = false;
                match cmd {
                    Command::Remove { .. } => {
                        self.stop(&id).await;
                        fs::remove_file(self.library.join(format!("{id}.json")))?;
                        self.remove_sources(&job);
                        let _ = fs::remove_file(job.time_file(&self.library));
                        self.state.lock().unwrap().rows.retain(|r| r.job.id != id);
                        return Ok(());
                    }
                    Command::Pause { .. } => job.paused = true,
                    Command::Resume { .. } => job.paused = false,
                    Command::UseWebseed { .. } => {
                        ensure!(
                            job.mode == Mode::Peers,
                            "This transfer cannot switch to WebSeed"
                        );
                        job.mode = Mode::Hybrid;
                        job.paused = false;
                    }
                    Command::Seed { enabled, .. } => {
                        if !job.torrent_file().is_file() {
                            bail!("Wait for the download and verification to finish")
                        }
                        job.seed = enabled;
                        reset_time = enabled;
                        job.paused = false;
                    }
                    _ => unreachable!(),
                }
                self.save(&job)?;
                self.stop(&id).await;
                if reset_time {
                    SeedTime::default().save(&job.time_file(&self.library))?;
                } else {
                    row.checkpoint(&self.library)?;
                }
                self.activate(job);
            }
        }
        Ok(())
    }
}
