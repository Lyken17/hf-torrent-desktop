mod args;
mod output;

use std::{fs, io::Write, path::Path, process::ExitCode, time::Duration};

use anyhow::{Context, Result, ensure};
use clap::Parser;
use hf_torrent::foreground::{Fetch, Hub, Meter, Mode, Request, Snapshot, Torrent, read_torrent};
use tokio::signal::unix::{SignalKind, signal};

use args::{Cli, Command, Selection};
use output::{Progress, Receipt};

#[tokio::main(worker_threads = 4)]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli).await {
        Ok(code) => code,
        Err(error) => {
            eprintln!("error: {error:#}");
            ExitCode::FAILURE
        }
    }
}

async fn run(cli: Cli) -> Result<ExitCode> {
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    tokio::select! {
        result = execute(cli) => {
            result?;
            Ok(ExitCode::SUCCESS)
        }
        _ = interrupt.recv() => Ok(ExitCode::from(130)),
        _ = terminate.recv() => Ok(ExitCode::from(143)),
    }
}

async fn resolve(selection: &Selection, hub: &Hub) -> Result<(Snapshot, Option<Torrent>)> {
    let path = Path::new(&selection.source);
    if path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("torrent"))
    {
        selection.validate_import()?;
        let torrent = read_torrent(path)
            .await
            .with_context(|| format!("Cannot open {}", path.display()))?;
        Ok((torrent.inspect(hub).await?, Some(torrent)))
    } else {
        let revision = selection.revision.as_deref().unwrap_or("main");
        let snapshot = hub.inspect(&selection.source, revision).await?;
        Ok((selection.filter(snapshot)?, None))
    }
}

// Keep the user-supplied path separate from the managed cache. Even a
// concurrent writer or a symlink must never be overwritten by an export.
fn export_torrent(path: &Path, torrent: &Torrent) -> Result<()> {
    let bytes = torrent.encode()?;
    if let Ok(meta) = path.symlink_metadata() {
        ensure!(
            meta.is_file() && meta.len() == bytes.len() as u64 && fs::read(path)? == bytes,
            "Refusing to overwrite {}",
            path.display()
        );
        return Ok(());
    }
    let mut file =
        tempfile::NamedTempFile::new_in(path.parent().context("Missing export directory")?)?;
    file.write_all(&bytes)?;
    file.persist_noclobber(path)?;
    Ok(())
}

async fn execute(cli: Cli) -> Result<()> {
    let (transfer, fetch, seed) = match cli.command {
        Command::Inspect { torrent } => {
            return output::inspect(read_torrent(&torrent).await?, cli.json);
        }
        Command::List(selection) => {
            let (model, _) = resolve(&selection, &Hub::new()?).await?;
            return output::list(&model, cli.json);
        }
        Command::Download {
            transfer,
            mode,
            seed,
        } => (transfer, Fetch::Download(mode.into()), seed),
        Command::Seed(transfer) => (transfer, Fetch::Local, true),
    };
    let seed = seed || transfer.seed_seconds.is_some();
    ensure!(
        !matches!(fetch, Fetch::Download(Mode::Http)) || seed || transfer.peer.is_none(),
        "--peer requires a BitTorrent download or seeding"
    );
    ensure!(
        !matches!(fetch, Fetch::Download(Mode::Peers))
            || !transfer.no_discovery
            || transfer.peer.is_some(),
        "Supply --peer IPv4:port for a peers-only download with discovery disabled"
    );
    let settings = transfer.settings()?;
    let hub = Hub::new()?;
    let (snapshot, torrent) = resolve(&transfer.selection, &hub).await?;
    let revision = if torrent.is_none() {
        Some(transfer.selection.revision.unwrap_or_else(|| "main".into()))
    } else {
        None
    };
    snapshot.validate()?;
    let total = snapshot.total();
    if !cli.quiet {
        eprintln!(
            "{} @ {}  {} file(s), {} bytes",
            snapshot.repo,
            snapshot.commit,
            snapshot.files.len(),
            total
        );
    }
    let request = Request {
        snapshot,
        revision,
        torrent,
        directory: transfer.output,
        fetch,
        public: !transfer.no_discovery,
        peer: transfer.peer,
        settings,
    };
    let meter = Meter::default();
    let mut progress = Progress::new(cli.quiet);
    let mut timer = tokio::time::interval(Duration::from_millis(200));
    let fetch = request.run(&hub, &meter);
    tokio::pin!(fetch);
    let verified = loop {
        tokio::select! {
            result = &mut fetch => break result?,
            _ = timer.tick() => progress.show(&meter, total),
        }
    };
    progress.finish();
    if let Some(path) = &transfer.export {
        export_torrent(path, verified.torrent())
            .with_context(|| format!("Cannot export {}", path.display()))?;
    }
    let receipt = Receipt::new(&verified, transfer.export, &meter)?;
    if !cli.quiet {
        let p = meter.lock().unwrap();
        eprintln!(
            "Verified {total} bytes  cache {}  HTTP {}  BT {}",
            p.reused, p.http, p.bt
        );
    }
    if !seed {
        return receipt.print(None, cli.json);
    }

    let mut receipt = Some(receipt);
    let seeder = verified.seed(&hub, meter.clone());
    tokio::pin!(seeder);
    loop {
        tokio::select! {
            result = &mut seeder => {
                result?;
                if let Some(receipt) = receipt {
                    receipt.print(None, cli.json)?;
                }
                return Ok(());
            }
            _ = timer.tick() => {
                let port = meter.lock().unwrap().port;
                if port.is_some() && let Some(receipt) = receipt.take() {
                    receipt.print(port, cli.json)?;
                }
                progress.show(&meter, total);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;
    use std::os::unix::fs::symlink;

    #[test]
    fn exact_paths_and_case_sensitive_globs_select_in_hub_order() -> Result<()> {
        Cli::command().debug_assert();
        let files = ["a.bin", "b.BIN", "dir/c.bin", "dir/d.pt"]
            .map(|path| serde_json::json!({"path":path,"size":4,"sha256":"b".repeat(64)}));
        let model: Snapshot = serde_json::from_value(serde_json::json!({
            "repo": "demo/model",
            "commit": "a".repeat(40),
            "files": files
        }))?;
        let select = |args: &[&str]| -> Result<Vec<String>> {
            let args = ["hf-torrent", "list", "demo/model"]
                .into_iter()
                .chain(args.iter().copied());
            let Command::List(selection) = Cli::try_parse_from(args)?.command else {
                unreachable!()
            };
            Ok(selection
                .filter(model.clone())?
                .files
                .into_iter()
                .map(|f| f.path)
                .collect())
        };
        assert_eq!(select(&[])?.len(), 4);
        assert_eq!(select(&["dir/d.pt", "a.bin"])?, ["a.bin", "dir/d.pt"]);
        assert_eq!(
            select(&["-i", "*.bin", "-i", "*.pt", "-x", "a*"])?,
            ["dir/c.bin", "dir/d.pt"]
        );
        assert!(select(&["-x", "*"]).is_err());
        assert!(select(&["missing.bin"]).is_err());
        assert!(select(&["a.bin", "-i", "*"]).is_err());
        Ok(())
    }

    #[test]
    fn explicit_export_does_not_clobber_other_files_or_follow_links() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("model.torrent");
        let link = dir.path().join("link.torrent");
        let [single, pair] = Torrent::bundled()?;
        export_torrent(&path, &single)?;
        export_torrent(&path, &single)?;
        assert!(export_torrent(&path, &pair).is_err());
        symlink(&path, &link)?;
        assert!(export_torrent(&link, &single).is_err());
        assert_eq!(fs::read(path)?, single.encode()?);
        Ok(())
    }
}
