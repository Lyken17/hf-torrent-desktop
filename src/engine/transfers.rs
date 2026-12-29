//! One transfer per repository and resolved commit. All changes are serialized
//! by the engine actor, including clicks that arrive before the next UI poll.
use std::net::SocketAddr;

use super::*;

#[derive(Deserialize)]
pub(super) struct Start {
    preview: String,
    paths: Vec<String>,
    folder: PathBuf,
    mode: Mode,
    seed: bool,
    public: bool,
    peer: Option<String>,
}

impl Actor {
    pub(super) async fn start(&mut self, request: Start) -> Result<String> {
        let selected = self
            .state
            .lock()
            .unwrap()
            .preview
            .clone()
            .filter(|p| p.id == request.preview)
            .context("The model revision changed. Load the files again.")?;
        let requested = selected.snapshot.select(&request.paths)?;
        let existing = self
            .state
            .lock()
            .unwrap()
            .rows
            .iter()
            .find(|row| row.job.snapshot.same_revision(&requested))
            .cloned();
        // Imports and pinned commits have no branch of their own. Keep a
        // known name even when subsequent requests use the commit ID.
        let revision = existing
            .as_ref()
            .and_then(|r| r.job.revision.clone())
            .or_else(|| {
                selected
                    .revision
                    .clone()
                    .filter(|r| !crate::hub::valid_hex(r, 40))
            });
        let (id, snapshot, folder, generation) = if let Some(row) = &existing {
            let job = &row.job;
            let snapshot = job.snapshot.union(&requested)?;
            let expanded = snapshot != job.snapshot;
            if !expanded
                && !matches!(
                    row.progress.lock().unwrap().phase,
                    Phase::Failed | Phase::Paused
                )
            {
                // Re-selecting a running or completed subset should not
                // disconnect peers, reset the timer or change privacy settings.
                if revision != job.revision {
                    let mut updated = job.clone();
                    updated.revision = revision;
                    self.save(&updated)?;
                    if let Some(row) = self
                        .state
                        .lock()
                        .unwrap()
                        .rows
                        .iter_mut()
                        .find(|r| r.job.id == job.id)
                    {
                        row.job = updated;
                    }
                }
                return Ok(job.id.clone());
            }
            let folder = job.dir.parent().context("Missing transfer folder")?;
            let generation = job
                .generation
                .checked_add(u32::from(expanded))
                .context("Too many revisions of this transfer")?;
            (job.id.clone(), snapshot, folder.to_owned(), generation)
        } else {
            (next_id(), requested, request.folder, 0)
        };
        let peer = request
            .peer
            .filter(|s| !s.trim().is_empty())
            .map(|s| s.trim().parse::<SocketAddr>())
            .transpose()
            .context("Enter an IPv4 address and port, such as 192.168.1.2:6881")?;
        if let Some(addr) = peer {
            ensure!(
                addr.is_ipv4() && addr.port() > 0,
                "Enter a valid IPv4 address and a nonzero port"
            )
        }
        ensure!(folder.is_absolute(), "Choose an absolute download path");
        fs::create_dir_all(&folder)?;
        let dir = crate::cache::repository(
            &folder.canonicalize()?,
            &snapshot,
            selected.revision.as_deref(),
        )?;

        // A locked import can supply a subset of an expanded selection.
        // Never apply its piece hashes to the entire combined file list.
        let source = selected
            .sources
            .into_iter()
            .find(|t| selected.locked || t.matches(&snapshot).is_ok());
        let auto_sources = request.mode != Mode::Http
            && !source
                .as_ref()
                .is_some_and(|t| t.matches(&snapshot).is_ok());
        let job = Job {
            id: id.clone(),
            snapshot,
            revision,
            shared: true,
            dir,
            generation,
            previous_dirs: existing
                .as_ref()
                .map(|r| r.job.previous_dirs.clone())
                .unwrap_or_default(),
            auto_sources,
            mode: request.mode,
            seed: request.seed,
            paused: false,
            public: request.public,
            peer,
        };
        if let Some(row) = &existing {
            row.checkpoint(&self.library)?;
        }
        if job.mode != Mode::Http
            && let Some(mut torrent) = source
        {
            torrent.selection(&job.snapshot)?;
            torrent.replace_trackers(self.preferences.borrow().trackers.clone());
            save_atomic(&job.source_file(&self.library), &torrent.encode()?)?;
        }
        // Commit the replacement before stopping the old worker. A failed
        // write leaves the current download or seeder running.
        self.save(&job)?;
        self.stop(&id).await;
        self.activate(job);
        Ok(id)
    }

    // Older versions saved one record for each selection. Combine them before
    // starting any workers. Use the most recent destination and keep
    // earlier folders available for verified local reuse.
    pub(super) fn merge_saved(&self, jobs: Vec<Job>) -> Vec<Job> {
        let mut merged: Vec<Job> = Vec::new();
        for older in jobs.into_iter().rev() {
            let Some(current) = merged
                .iter_mut()
                .find(|j| j.snapshot.same_revision(&older.snapshot))
            else {
                merged.push(older);
                continue;
            };
            match self.merge_saved_pair(current, &older) {
                Ok(job) => *current = job,
                Err(e) => {
                    self.state.lock().unwrap().error = Some(format!(
                        "Could not combine saved transfers for {} ({e:#})",
                        older.snapshot.repo
                    ));
                    merged.push(older);
                }
            }
        }
        merged.reverse();
        merged
    }

    fn merge_saved_pair(&self, current: &Job, older: &Job) -> Result<Job> {
        let mut job = current.clone();
        let snapshot = job.snapshot.union(&older.snapshot)?;
        if job.revision.is_none() {
            job.revision.clone_from(&older.revision);
        }
        if snapshot != job.snapshot {
            let root = job.dir.parent().context("Missing transfer folder")?;
            job.dir = crate::cache::repository(root, &snapshot, None)?;
            job.shared = true;
            job.snapshot = snapshot;
            // Automatic recovery must not unpause a selection or publish
            // files whose owner chose not to seed them.
            job.paused |= older.paused;
            job.seed &= older.seed;
            job.public &= older.public;
            if older.mode == Mode::Peers && !older.torrent_file().is_file() {
                job.mode = Mode::Peers;
            }
            job.generation = job
                .generation
                .checked_add(1)
                .context("Too many revisions of this transfer")?;
            job.auto_sources = job.mode != Mode::Http;
        }
        for dir in std::iter::once(&older.dir).chain(&older.previous_dirs) {
            if dir != &job.dir && !job.previous_dirs.contains(dir) {
                job.previous_dirs.push(dir.clone());
            }
        }
        self.save(&job)?;
        // Archive only after the union is durable. An interrupted migration
        // can safely run again without shrinking the saved selection.
        let old = self.library.join(format!("{}.json", older.id));
        fs::rename(&old, old.with_extension("merged"))?;
        Ok(job)
    }

    pub(super) fn remove_sources(&self, job: &Job) {
        let _ = fs::remove_file(job.source_file(&self.library));
        if job.generation == 0 {
            return;
        }
        let _ = fs::remove_file(self.library.join(format!("{}.source", job.id)));
        let prefix = format!("{}-", job.id);
        if let Ok(files) = fs::read_dir(&self.library) {
            for item in files.flatten() {
                let path = item.path();
                if path.extension().is_some_and(|ext| ext == "source")
                    && let Some(stem) = path.file_stem().and_then(|n| n.to_str())
                    && stem
                        .strip_prefix(&prefix)
                        .is_some_and(|n| n.parse::<u32>().is_ok())
                {
                    let _ = fs::remove_file(path);
                }
            }
        }
    }
}
