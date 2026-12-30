use super::{
    hub::{Hub, Snapshot},
    metainfo::Torrent,
};
use anyhow::Result;
use std::path::Path;
use tokio::fs;

mod cache;
mod foreground;
mod modelscope;
mod multi;
mod trackers;
mod transfers;

fn test_files(snapshot: &Snapshot, dir: &Path, read_only: bool) -> Result<crate::storage::Files> {
    crate::job::prepare_files(dir, snapshot, read_only)?;
    Ok(crate::storage::Files::in_dir(snapshot, dir, read_only))
}

const OPT_SHA: &str = "2d74da6615135c58cf3cf9ad4cb11e7c613ff9e55fe658a47ab83b6c8d1174a9";
const OPT_COMMIT: &str = "27dcfa74d334bc871f3234de431e71c6eeba5dd6";
const WEIGHT: &str = "pytorch_model.bin";

async fn opt(hub: &Hub) -> Result<Snapshot> {
    let model = hub.inspect("facebook/opt-125m", OPT_COMMIT).await?;
    let selected = model.select(&[WEIGHT.into()])?;
    assert_eq!(selected.files[0].sha256, OPT_SHA);
    assert_eq!(selected.total(), 250540281);
    Ok(selected)
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "downloads the 250 MB OPT-125M weight from Hugging Face"]
async fn opt_http() -> Result<()> {
    let hub = Hub::new()?;
    let model = opt(&hub).await?;
    let dir = Path::new("target/opt-125m");
    fs::create_dir_all(dir).await?;
    println!("Hub {:?}", model);
    let last = std::cell::Cell::new(0u64);
    hub.download(&model, dir, |n, _| {
        if n >= last.get() + 16 * 1024 * 1024 || n == model.total() {
            println!("HTTP {n}");
            last.set(n)
        }
    })
    .await?;
    let torrent = Torrent::verify(&model, dir, |_| {}).await?;
    let bytes = torrent.encode()?;
    assert_eq!(Torrent::parse(&bytes)?.inspect(&hub).await?, model);
    assert_eq!(&bytes, include_bytes!("../samples/opt-125m.torrent"));
    println!("SHA-256 {OPT_SHA}, BTIH {}", hex::encode(torrent.hash()?));
    fs::write(dir.join("opt-125m.torrent"), bytes).await?;
    Ok(())
}

use super::{
    hub::{Site, Weight},
    metainfo::PIECE,
    swarm::{Network, Role, Stats, Swarm},
};
use sha2::{Digest, Sha256};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncSeekExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    time::{Duration, Instant, sleep, timeout},
};

async fn fixture(dir: &Path, sizes: &[usize]) -> Result<(Snapshot, Torrent)> {
    let mut files = vec![];
    for (i, n) in sizes.iter().enumerate() {
        let data: Vec<u8> = (0..*n).map(|b| ((b * 7 + i + 1) % 251) as u8).collect();
        let path = format!("weights/part-{i}.safetensors");
        fs::create_dir_all(dir.join("weights")).await?;
        fs::write(dir.join(&path), &data).await?;
        files.push(Weight {
            path,
            size: *n as u64,
            sha256: hex::encode(Sha256::digest(&data)),
        });
    }
    let snapshot = Snapshot {
        repo: "test/model".into(),
        commit: "a".repeat(40),
        files,
    };
    let torrent = Torrent::verify(&snapshot, dir, |_| {}).await?;
    Ok((snapshot, torrent))
}

async fn wait_download(swarm: &Swarm, seconds: u64) -> Result<Stats> {
    let start = Instant::now();
    let mut count = 0;
    loop {
        let stats = swarm.stats()?;
        if stats.done != count || stats.finished {
            println!("received {stats:?}");
            count = stats.done;
        }
        if stats.finished {
            return Ok(stats);
        }
        anyhow::ensure!(start.elapsed().as_secs() < seconds, "stalled {stats:?}");
        sleep(Duration::from_millis(100)).await;
    }
}

async fn transfer_twice(hub: &Hub, model: &Snapshot, torrent: &Torrent, dir: &Path) -> Result<()> {
    let seeder = Swarm::open(
        hub,
        model,
        torrent,
        &test_files(model, dir, true)?,
        Role::Seed,
        Network::default(),
    )
    .await?;
    assert_eq!(seeder.tracker_count(), 91);
    println!("seed {:?}", seeder.address());
    for n in 1..=2 {
        let dest = tempfile::tempdir()?;
        let downloader = Swarm::open(
            hub,
            model,
            torrent,
            &test_files(model, dest.path(), false)?,
            Role::Peers,
            Network {
                peer: Some(seeder.address()),
                public: false,
            },
        )
        .await?;
        assert_eq!(downloader.tracker_count(), 91);
        let stats = wait_download(&downloader, 30).await?;
        assert_eq!(stats.http, 0);
        assert_eq!(stats.bt, model.total());
        assert_eq!(stats.uploaded, 0);
        assert_eq!(
            Torrent::verify(model, dest.path(), |_| {}).await?.hash()?,
            torrent.hash()?
        );
        let sent = seeder.stats()?.uploaded;
        println!("round {n}: seed sent {sent}");
        assert!(sent >= n * model.total());
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn peers_and_continuous_seeding() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (model, torrent) = fixture(dir.path(), &[PIECE + 1, PIECE - 1]).await?;
    assert_eq!(torrent.info.pieces.len(), 40);
    transfer_twice(&Hub::new()?, &model, &torrent, dir.path()).await
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "uses the verified model from opt_http"]
async fn opt_peers() -> Result<()> {
    let dir = Path::new("target/opt-125m");
    let hub = Hub::new()?;
    let torrent = Torrent::parse(&fs::read(dir.join("opt-125m.torrent")).await?)?;
    transfer_twice(&hub, &opt(&hub).await?, &torrent, dir).await
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "downloads 250 MB through the Hugging Face and HF-Mirror WebSeeds"]
async fn opt_webseed() -> Result<()> {
    let hub = Hub::new()?;
    let dir = tempfile::tempdir()?;
    let torrent = Torrent::parse(&fs::read("target/opt-125m/opt-125m.torrent").await?)?;
    let model = torrent.inspect(&hub).await?;
    let swarm = Swarm::open(
        &hub,
        &model,
        &torrent,
        &test_files(&model, dir.path(), false)?,
        Role::Hybrid,
        Network::default(),
    )
    .await?;
    let stats = wait_download(&swarm, 600).await?;
    assert_eq!(stats.bt, 0);
    println!(
        "Hugging Face {}, HF-Mirror {}, ModelScope {}, BT {}",
        stats.http - stats.hf_mirror - stats.modelscope,
        stats.hf_mirror,
        stats.modelscope,
        stats.bt
    );
    assert_eq!(stats.http, model.total());
    assert!(stats.hf_mirror > 0 && stats.hf_mirror < stats.http);
    assert_eq!(
        Torrent::verify(&model, dir.path(), |_| {}).await?.hash()?,
        torrent.hash()?
    );
    Ok(())
}

// Small deterministic range origin. A request touching just byte zero is deliberate.
async fn origin(root: &Path, wrong_range: bool) -> Result<Hub> {
    range_origin(root, wrong_range, None).await
}

async fn range_origin(
    root: &Path,
    wrong_range: bool,
    mut first_request: Option<std::sync::Arc<tokio::sync::Barrier>>,
) -> Result<Hub> {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    let hub = Hub::at(&format!("http://{}/", listener.local_addr()?))?;
    let base = root.to_owned();
    tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            let base = base.clone();
            let gate = first_request.take();
            tokio::spawn(async move {
                let mut buf = BufReader::new(socket);
                let mut line = String::new();
                buf.read_line(&mut line).await.unwrap();
                let target = line.split(' ').nth(1).unwrap();
                let path = if target.starts_with("/api/v1/models/") {
                    assert_eq!(
                        target,
                        "/api/v1/models/test/model/repo/files?Recursive=true&Revision=master"
                    );
                    fs::write(base.join("scope-hit"), b"").await.unwrap();
                    base.join("modelscope.json")
                } else if target.starts_with("/api/models/") {
                    base.join("model.json")
                } else {
                    if target.starts_with("/models/") {
                        assert!(target.starts_with(&format!(
                            "/models/test/model/resolve/{}/weights/",
                            "b".repeat(40)
                        )));
                    }
                    base.join("weights")
                        .join(target.rsplit('/').next().unwrap())
                };
                let mut file = fs::File::open(path).await.unwrap();
                let size = file.metadata().await.unwrap().len() as usize;
                let mut range = None;
                loop {
                    line.clear();
                    if buf.read_line(&mut line).await.unwrap() == 0 || line == "\r\n" {
                        break;
                    }
                    if let Some(s) = line
                        .trim()
                        .to_ascii_lowercase()
                        .strip_prefix("range: bytes=")
                    {
                        let (start, end) = s.split_once('-').unwrap();
                        range = Some((
                            start.parse::<usize>().unwrap(),
                            end.parse::<usize>().unwrap(),
                        ));
                    }
                }
                let (start, end) = range.unwrap_or((0, size - 1));
                if let Some(gate) = gate {
                    gate.wait().await;
                }
                let first = if wrong_range { start + 1 } else { start };
                let header = format!(
                    "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {first}-{end}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    size,
                    end - start + 1
                );
                let mut socket = buf.into_inner();
                socket.write_all(header.as_bytes()).await.unwrap();
                file.seek(std::io::SeekFrom::Start(start as u64))
                    .await
                    .unwrap();
                let _ =
                    tokio::io::copy(&mut file.take((end - start + 1) as u64), &mut socket).await;
            });
        }
    });
    Ok(hub)
}

#[tokio::test(flavor = "multi_thread")]
async fn webseeds_share_pieces_across_files_and_handle_one_byte() -> Result<()> {
    let source = tempfile::tempdir()?;
    let (model, torrent) = fixture(source.path(), &[PIECE - 1, PIECE + 2]).await?;
    // Neither site can send its first response until both have received a request.
    let gate = std::sync::Arc::new(tokio::sync::Barrier::new(2));
    let primary = range_origin(source.path(), false, Some(gate.clone())).await?;
    let mirror = range_origin(source.path(), false, Some(gate)).await?;
    let hub = primary.with_mirror(&mirror);
    let stats = download_with_webseeds(&hub, &model, &torrent).await?;
    assert_eq!(stats.http, model.total());
    assert!(stats.hf_mirror > 0 && stats.hf_mirror < stats.http);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn corrupt_mirror_piece_is_counted_and_retried_on_hugging_face() -> Result<()> {
    let source = tempfile::tempdir()?;
    let mirror = tempfile::tempdir()?;
    let (model, torrent) = fixture(source.path(), &[2 * PIECE]).await?;
    fs::create_dir(mirror.path().join("weights")).await?;
    fs::write(mirror.path().join(&model.files[0].path), vec![0; 2 * PIECE]).await?;
    let hub = origin(source.path(), false)
        .await?
        .with_mirror(&origin(mirror.path(), false).await?);
    let stats = download_with_webseeds(&hub, &model, &torrent).await?;
    assert_eq!(stats.hf_mirror, PIECE as u64);
    assert_eq!(stats.http - stats.hf_mirror, model.total());
    Ok(())
}

async fn download_with_webseeds(hub: &Hub, model: &Snapshot, torrent: &Torrent) -> Result<Stats> {
    let dir = tempfile::tempdir()?;
    let swarm = Swarm::open(
        hub,
        model,
        torrent,
        &test_files(model, dir.path(), false)?,
        Role::Hybrid,
        Network::default(),
    )
    .await?;
    let stats = wait_download(&swarm, 15).await?;
    assert_eq!(stats.bt, 0);
    assert_eq!(stats.peers, 0);
    assert_eq!(
        Torrent::verify(model, dir.path(), |_| {}).await?.hash()?,
        torrent.hash()?
    );
    Ok(stats)
}

#[tokio::test]
async fn direct_resume_and_invalid_source() -> Result<()> {
    let source = tempfile::tempdir()?;
    let (model, torrent) = fixture(source.path(), &[8001]).await?;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join(&model.files[0].path);
    fs::create_dir_all(path.parent().unwrap()).await?;
    fs::write(
        &path,
        &fs::read(source.path().join(&model.files[0].path)).await?[..22],
    )
    .await?;
    let first_byte = async |hub: &Hub| {
        let file = &model.files[0];
        let url = hub.webseed_url(Site::HuggingFace, &model, file, &Default::default())?;
        hub.range(&url, file.size, 0..=0, |_| {}).await
    };
    let bad = origin(source.path(), true).await?;
    assert!(first_byte(&bad).await.is_err());
    let hub = origin(source.path(), false).await?;
    assert_eq!(first_byte(&hub).await?, vec![1]);
    timeout(
        Duration::from_secs(3),
        hub.download(&model, dir.path(), |_, _| {}),
    )
    .await??;
    assert_eq!(
        Torrent::verify(&model, dir.path(), |_| {}).await?.hash()?,
        torrent.hash()?
    );
    fs::write(&path, vec![0; 8001]).await?;
    assert!(Torrent::verify(&model, dir.path(), |_| {}).await.is_err());
    fs::remove_file(&path).await?;
    assert!(Torrent::verify(&model, dir.path(), |_| {}).await.is_err());
    Ok(())
}

async fn hybrid(hub: Hub, dir: &Path, model: Snapshot, torrent: Torrent) -> Result<()> {
    let sender = Swarm::open(
        &hub,
        &model,
        &torrent,
        &test_files(&model, dir, true)?,
        Role::Seed,
        Network::default(),
    )
    .await?;
    sender.throttle_upload(4 * 1024 * 1024);
    let output = tempfile::tempdir()?;
    let receiver = Swarm::open(
        &hub,
        &model,
        &torrent,
        &test_files(&model, output.path(), false)?,
        Role::Hybrid,
        Network {
            peer: Some(sender.address()),
            public: false,
        },
    )
    .await?;
    assert_eq!(receiver.tracker_count(), 91);
    let stats = wait_download(&receiver, 150).await?;
    let sent = sender.stats()?.uploaded;
    println!("hybrid peer uploaded {sent} bytes, receiver {stats:?}");
    assert!(sent > 0 && stats.bt > 0 && stats.http > 0);
    assert!(stats.http + stats.bt >= model.total());
    assert_eq!(
        Torrent::verify(&model, output.path(), |_| {})
            .await?
            .hash()?,
        torrent.hash()?
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "combines a local OPT-125M seed with real Hub Range requests"]
async fn opt_hybrid() -> Result<()> {
    let dir = Path::new("target/opt-125m");
    let hub = Hub::new()?;
    let model = opt(&hub).await?;
    let torrent = Torrent::parse(include_bytes!("../samples/opt-125m.torrent"))?;
    hybrid(hub, dir, model, torrent).await
}

#[tokio::test(flavor = "multi_thread")]
async fn hybrid_sources() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (model, torrent) = fixture(dir.path(), &[PIECE * 7 + 95]).await?;
    hybrid(origin(dir.path(), false).await?, dir.path(), model, torrent).await
}

use crate::{
    engine::Engine,
    job::{Job, Meter, Mode},
};
use serde_json::{Value, json};

fn test_job(snapshot: Snapshot, dir: &Path, mode: Mode) -> Job {
    Job {
        revision: None,
        shared: false,
        auto_sources: false,
        generation: 0,
        previous_dirs: vec![],
        id: crate::engine::next_id(),
        snapshot,
        dir: dir.to_owned(),
        mode,
        seed: false,
        public: false,
        paused: false,
        peer: None,
    }
}

async fn until(engine: &Engine, phase: &str) -> Result<Value> {
    let started = Instant::now();
    loop {
        let view: Value = serde_json::from_str(&engine.poll())?;
        let status = &view["rows"][0]["progress"];
        anyhow::ensure!(
            view["error"].is_null() && (phase == "failed" || status["phase"] != "failed"),
            "{view}"
        );
        if status["phase"] == phase || (phase == "removed" && view["rows"] == json!([])) {
            return Ok(status.clone());
        }
        anyhow::ensure!(
            started.elapsed().as_secs() < 15,
            "waiting for {phase}: {view}"
        );
        sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn paused_job_restores_then_webseed_fills_only_missing_pieces() -> Result<()> {
    let source = tempfile::tempdir()?;
    let (model, torrent) = fixture(source.path(), &[PIECE, PIECE + 1]).await?;
    let folder = tempfile::tempdir()?;
    let library = tempfile::tempdir()?;
    // The primary returns an invalid Content-Range. Only the mirror can fill the gaps.
    let hub = origin(source.path(), true)
        .await?
        .with_mirror(&origin(source.path(), false).await?);
    let job = test_job(model, folder.path(), Mode::Peers);
    let id = job.id.clone();
    let record = library.path().join(format!("{id}.json"));
    fs::write(&record, serde_json::to_vec(&job)?).await?;
    fs::write(
        library.path().join(format!("{id}.source")),
        torrent.encode()?,
    )
    .await?;
    let valid = &job.snapshot.files[0].path;
    fs::create_dir_all(folder.path().join(".partial/weights")).await?;
    fs::copy(
        source.path().join(valid),
        folder.path().join(".partial").join(valid),
    )
    .await?;
    let engine = Engine::new(library.path().into(), hub.clone())?;
    let status = until(&engine, "downloading").await?;
    assert_eq!(status["transferred"], PIECE);
    assert_eq!(status["http"], 0);
    assert_eq!(status["hf_mirror"], 0);
    engine.send(&json!({"kind":"pause","id":id}).to_string());
    until(&engine, "paused").await?;
    drop(engine);
    let engine = Engine::new(library.path().into(), hub)?;
    until(&engine, "paused").await?;
    engine.send(&json!({"kind":"use_webseed","id":id}).to_string());
    let status = until(&engine, "ready").await?;
    assert_eq!(status["http"], PIECE + 1);
    assert_eq!(status["hf_mirror"], PIECE + 1);
    assert_eq!(status["hash"], hex::encode(torrent.hash()?));
    engine.send(&json!({"kind":"remove","id":id}).to_string());
    until(&engine, "removed").await?;
    assert!(!record.exists());
    assert_eq!(fs::read(job.torrent_file()).await?, torrent.encode()?);
    assert!(job.dir.join("weights").join(valid).exists());
    Ok(())
}

#[tokio::test]
async fn wrong_hub_digest_never_publishes_or_seeds() -> Result<()> {
    let source = tempfile::tempdir()?;
    let (mut model, _) = fixture(source.path(), &[100]).await?;
    model.files[0].sha256 = "0".repeat(64);
    let folder = tempfile::tempdir()?;
    let hub = origin(source.path(), false).await?;
    let mut job = test_job(model, folder.path(), Mode::Http);
    job.seed = true;
    let progress = Meter::default();
    let error = job
        .run(&hub, source.path(), progress.clone())
        .await
        .unwrap_err();
    assert!(error.to_string().contains("SHA-256"));
    assert!(progress.lock().unwrap().port.is_none());
    assert!(!job.torrent_file().exists());
    assert!(!folder.path().join("weights").exists());
    Ok(())
}

#[tokio::test]
async fn reject_unsafe_paths_malformed_torrents_and_symlinks() -> Result<()> {
    use crate::hub::{validate_path, validate_repo};
    use std::os::unix::fs::symlink;
    for repo in ["../bad", "a/b/c", "ab?", "//evil", "http://bad"] {
        assert!(validate_repo(repo).is_err())
    }
    for path in ["/root", "../file", "x/../y", "a//b", "abc\\def", "a:b"] {
        assert!(validate_path(path).is_err())
    }
    let valid = include_bytes!("../samples/opt-125m.torrent");
    assert!(Torrent::parse(&valid[..valid.len() - 1]).is_err());
    let mut extra = valid.to_vec();
    extra.push(b'e');
    assert!(Torrent::parse(&extra).is_err());
    let mut bad = valid.to_vec();
    let start = bad
        .windows(WEIGHT.len())
        .position(|w| w == WEIGHT.as_bytes())
        .unwrap();
    bad[start..start + 3].copy_from_slice(b"../");
    assert!(Torrent::parse(&bad).is_err());
    let source = tempfile::tempdir()?;
    let (model, _) = fixture(source.path(), &[20]).await?;
    let folder = tempfile::tempdir()?;
    let job = test_job(model, folder.path(), Mode::Http);
    fs::create_dir(folder.path().join(".partial")).await?;
    symlink(source.path(), folder.path().join(".partial/weights"))?;
    assert!(
        job.run(&Hub::new()?, source.path(), Meter::default())
            .await
            .is_err()
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "uses opt_http and resumes the last MiB of a real Hugging Face download"]
async fn opt_resume_and_create() -> Result<()> {
    let hub = Hub::new()?;
    let model = opt(&hub).await?;
    let dest = tempfile::tempdir()?;
    let job = test_job(model, dest.path(), Mode::Http);
    let staging = dest.path().join(".partial");
    fs::create_dir_all(&staging).await?;
    let partial = staging.join(WEIGHT);
    fs::copy(Path::new("target/opt-125m").join(WEIGHT), &partial).await?;
    let missing = 1024 * 1024;
    fs::OpenOptions::new()
        .write(true)
        .open(&partial)
        .await?
        .set_len(job.snapshot.total() - missing)
        .await?;
    let progress = Meter::default();
    job.run(&hub, dest.path(), progress.clone()).await?;
    assert_eq!(progress.lock().unwrap().http, missing);
    assert_eq!(
        fs::read(job.torrent_file()).await?,
        include_bytes!("../samples/opt-125m.torrent")
    );
    assert_eq!(
        fs::metadata(dest.path().join("weights").join(WEIGHT))
            .await?
            .len(),
        job.snapshot.total()
    );
    Ok(())
}
