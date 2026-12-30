use std::{net::SocketAddrV4, num::NonZeroU32, path::PathBuf};

use anyhow::{Result, ensure};
use clap::{Args, Parser, Subcommand, ValueEnum};
use globset::{Glob, GlobSet, GlobSetBuilder};
use hf_torrent::foreground::{Mode, Settings, Snapshot};

#[derive(Parser)]
#[command(
    name = "hf-torrent",
    version,
    about = "Download, verify and seed public Hugging Face model weights",
    after_help = "Examples:
  hf-torrent list facebook/opt-125m
  hf-torrent download facebook/opt-125m pytorch_model.bin -o ./models
  hf-torrent download samples/opt-125m.torrent --mode https --seed-seconds 600
  hf-torrent seed samples/opt-125m.torrent -o ./models"
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
    /// Print one JSON result on stdout.
    #[arg(long, global = true)]
    pub json: bool,
    /// Suppress progress on stderr.
    #[arg(short, long, global = true)]
    pub quiet: bool,
}

#[derive(Subcommand)]
pub enum Command {
    /// List available weights, sizes and SHA-256 digests from the Hub.
    #[command(visible_alias = "ls")]
    List(Selection),
    /// Show the contents and info hash of a local HF Torrent file offline.
    Inspect { torrent: PathBuf },
    /// Fetch and verify weights. Without filters, download all listed weights.
    Download {
        #[command(flatten)]
        transfer: Transfer,
        /// Choose how to fetch missing weights. All modes check Hub metadata.
        #[arg(long, value_enum, default_value_t = DownloadMode::Hybrid)]
        mode: DownloadMode,
        /// Keep seeding after verification until interrupted.
        #[arg(long)]
        seed: bool,
    },
    /// Verify and seed cached weights without downloading missing files.
    Seed(Transfer),
}

#[derive(Clone, Copy, ValueEnum)]
pub enum DownloadMode {
    /// Use peers and WebSeeds. Without a torrent, use the Hub and matching ModelScope files.
    Hybrid,
    /// Fetch weights directly from Hugging Face.
    #[value(alias = "http")]
    Https,
    /// Fetch weights only from BitTorrent peers.
    Peers,
}

impl From<DownloadMode> for Mode {
    fn from(mode: DownloadMode) -> Self {
        match mode {
            DownloadMode::Hybrid => Self::Hybrid,
            DownloadMode::Https => Self::Http,
            DownloadMode::Peers => Self::Peers,
        }
    }
}

#[derive(Args)]
pub struct Selection {
    /// Model ID, Hugging Face or ModelScope page URL, or a local .torrent file.
    pub source: String,
    /// Exact repository-relative filenames. Omit to select all weights.
    #[arg(conflicts_with = "include")]
    files: Vec<String>,
    /// Hub branch, tag or full commit ID (default main).
    #[arg(long, short)]
    pub revision: Option<String>,
    /// Include paths matching any of these quoted globs. Repeatable.
    #[arg(long, short, value_name = "GLOB")]
    include: Vec<Glob>,
    /// Exclude matching paths after inclusion. Repeatable.
    #[arg(long, short = 'x', value_name = "GLOB")]
    exclude: Vec<Glob>,
}

impl Selection {
    pub fn validate_import(&self) -> Result<()> {
        ensure!(
            self.revision.is_none()
                && self.files.is_empty()
                && self.include.is_empty()
                && self.exclude.is_empty(),
            "A .torrent pins the revision and file list. Use a model ID to change the selection."
        );
        Ok(())
    }

    pub fn filter(&self, mut snapshot: Snapshot) -> Result<Snapshot> {
        if !self.files.is_empty() {
            snapshot = snapshot.select(&self.files)?;
        }
        let build = |globs: &[Glob]| -> Result<GlobSet> {
            let mut builder = GlobSetBuilder::new();
            for glob in globs {
                builder.add(glob.clone());
            }
            Ok(builder.build()?)
        };
        let include = build(&self.include)?;
        let exclude = build(&self.exclude)?;
        snapshot.files.retain(|f| {
            (include.is_empty() || include.is_match(&f.path)) && !exclude.is_match(&f.path)
        });
        ensure!(
            !snapshot.files.is_empty(),
            "No weights match the requested filters"
        );
        Ok(snapshot)
    }
}

#[derive(Args)]
pub struct Transfer {
    #[command(flatten)]
    pub selection: Selection,
    /// Root of the models--... cache (created if missing).
    #[arg(short, long, value_name = "DIR", default_value = ".")]
    pub output: PathBuf,
    /// Also write a shareable .torrent here, without replacing a different file.
    #[arg(long, value_name = "PATH")]
    pub export: Option<PathBuf>,
    /// Connect directly to a BitTorrent peer.
    #[arg(long, value_name = "IPV4:PORT", value_parser = parse_peer)]
    pub peer: Option<SocketAddrV4>,
    /// Disable trackers, DHT and LAN discovery. Listen on loopback only.
    #[arg(long)]
    pub no_discovery: bool,
    /// Replace the bundled trackers with these UDP or HTTP(S) URLs. Repeatable.
    #[arg(long, value_name = "URL")]
    tracker: Vec<String>,
    /// Seed for this many seconds after verification. Implies --seed on download.
    #[arg(long, value_name = "N")]
    pub seed_seconds: Option<NonZeroU32>,
}

fn parse_peer(value: &str) -> Result<SocketAddrV4> {
    let addr: SocketAddrV4 = value.parse()?;
    ensure!(addr.port() > 0, "Peer port must be nonzero");
    Ok(addr)
}

impl Transfer {
    pub fn settings(&self) -> Result<Settings> {
        let mut settings = Settings {
            max_upload_seconds: self.seed_seconds.map_or(0, |n| u64::from(n.get())),
            ..Settings::default()
        };
        if !self.tracker.is_empty() {
            settings.trackers.clone_from(&self.tracker);
        }
        settings.validated()
    }
}
