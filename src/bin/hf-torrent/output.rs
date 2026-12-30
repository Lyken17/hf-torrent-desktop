use std::{
    io::{self, IsTerminal, Write},
    path::PathBuf,
    time::{Duration, Instant},
};

use anyhow::Result;
use hf_torrent::foreground::{Meter, Phase, Snapshot, Torrent, Verified};
use serde_json::{Value, json};

fn write_json(value: impl serde::Serialize) -> Result<()> {
    let mut out = io::stdout().lock();
    serde_json::to_writer(&mut out, &value)?;
    writeln!(out)?;
    Ok(())
}

pub fn list(model: &Snapshot, json: bool) -> Result<()> {
    if json {
        return write_json(model);
    }
    let mut out = io::stdout().lock();
    writeln!(out, "{} @ {}", model.repo, model.commit)?;
    writeln!(out, "{:>14}  {:64}  PATH", "BYTES", "SHA-256")?;
    for f in &model.files {
        writeln!(
            out,
            "{:>14}  {}  {}",
            f.size,
            f.sha256,
            f.path.escape_default()
        )?;
    }
    Ok(())
}

pub fn inspect(torrent: Torrent, json: bool) -> Result<()> {
    let hash = hex::encode(torrent.hash()?);
    let repo = torrent.repo()?;
    if json {
        let files: Vec<Value> = torrent
            .files()
            .map(|(path, size)| json!({ "path": path, "size": size }))
            .collect();
        return write_json(json!({
            "repo": repo, "commit": torrent.commit(), "info_hash": hash, "files": files,
        }));
    }
    let mut out = io::stdout().lock();
    writeln!(out, "{repo} @ {}", torrent.commit())?;
    writeln!(out, "Info hash  {hash}")?;
    for (path, size) in torrent.files() {
        writeln!(out, "{size:>14}  {path}")?;
    }
    Ok(())
}

#[derive(serde::Serialize)]
pub struct Receipt {
    #[serde(flatten)]
    snapshot: Snapshot,
    weights_dir: PathBuf,
    torrent_file: PathBuf,
    export: Option<PathBuf>,
    info_hash: String,
    reused_bytes: u64,
    http_bytes: u64,
    hf_mirror_bytes: u64,
    modelscope_bytes: u64,
    bt_bytes: u64,
    port: Option<u16>,
}

impl Receipt {
    pub fn new(verified: &Verified, export: Option<PathBuf>, meter: &Meter) -> Result<Self> {
        let p = meter.lock().unwrap();
        Ok(Self {
            snapshot: verified.snapshot().clone(),
            weights_dir: verified.weights_dir(),
            torrent_file: verified.torrent_file(),
            export,
            info_hash: hex::encode(verified.torrent().hash()?),
            reused_bytes: p.reused,
            http_bytes: p.http,
            hf_mirror_bytes: p.hf_mirror,
            modelscope_bytes: p.modelscope,
            bt_bytes: p.bt,
            port: None,
        })
    }

    pub fn print(mut self, port: Option<u16>, json: bool) -> Result<()> {
        if json {
            self.port = port;
            return write_json(self);
        }
        let mut out = io::stdout().lock();
        writeln!(out, "Weights    {}", self.weights_dir.display())?;
        writeln!(out, "Torrent    {}", self.torrent_file.display())?;
        if let Some(path) = self.export {
            writeln!(out, "Export     {}", path.display())?;
        }
        writeln!(out, "Info hash  {}", self.info_hash)?;
        if let Some(port) = port {
            writeln!(out, "TCP port   {port}")?;
        }
        Ok(())
    }
}

pub struct Progress {
    quiet: bool,
    terminal: bool,
    last: Instant,
    bytes: u64,
    phase: &'static str,
}

impl Progress {
    pub fn new(quiet: bool) -> Self {
        Self {
            quiet,
            terminal: io::stderr().is_terminal(),
            last: Instant::now(),
            bytes: 0,
            phase: "",
        }
    }

    pub fn show(&mut self, meter: &Meter, total: u64) {
        if self.quiet {
            return;
        }
        let elapsed = self.last.elapsed();
        let p = meter.lock().unwrap();
        let (phase, done) = match p.phase {
            Phase::Waiting => ("Waiting for cache lock", p.transferred),
            Phase::CheckingCache => ("Checking cache", p.transferred),
            Phase::Checking => ("Checking pieces", p.checked),
            Phase::Downloading => ("Downloading", p.transferred),
            Phase::Verifying => ("Verifying", p.checked),
            Phase::Seeding => ("Seeding", total),
            _ => return,
        };
        let interval = if self.terminal {
            Duration::from_millis(500)
        } else {
            Duration::from_secs(10)
        };
        if phase == self.phase && elapsed < interval {
            return;
        }
        let seeding = matches!(p.phase, Phase::Seeding);
        let bytes = if seeding { p.uploaded } else { p.bt + p.http };
        let rate = bytes.saturating_sub(self.bytes) as f64 / elapsed.as_secs_f64().max(0.001);
        let mib = 1024.0 * 1024.0;
        let mut line = if seeding {
            format!(
                "Seeding  uploaded {:.1} MiB  {:.1} MiB/s  {} peers",
                p.uploaded as f64 / mib,
                rate / mib,
                p.peers
            )
        } else {
            format!(
                "{phase} {:5.1}%  {:.1}/{:.1} MiB  {:.1} MiB/s  {} peers",
                100.0 * done as f64 / total as f64,
                done as f64 / mib,
                total as f64 / mib,
                rate / mib,
                p.peers
            )
        };
        if let Some(message) = &p.message {
            line.push_str("  ");
            line.push_str(message);
        }
        drop(p);
        if self.terminal {
            eprint!("\r\x1b[K{line}");
        } else {
            eprintln!("{line}");
        }
        self.last = Instant::now();
        self.phase = phase;
        self.bytes = bytes;
    }

    pub fn finish(&mut self) {
        if self.terminal && !self.phase.is_empty() {
            eprintln!();
        }
        self.phase = "";
        self.bytes = 0;
        self.last = Instant::now();
    }
}

impl Drop for Progress {
    fn drop(&mut self) {
        self.finish();
    }
}
