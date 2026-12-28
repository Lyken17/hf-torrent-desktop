use super::*;
use crate::cache::repository;
use std::os::unix::fs::{MetadataExt, symlink};

fn cached(snapshot: &Snapshot, root: &Path, mode: Mode) -> Result<Job> {
    let dir = repository(&root.canonicalize()?, snapshot, Some("main"))?;
    let mut job = test_job(snapshot.clone(), &dir, mode);
    job.shared = true;
    Ok(job)
}

async fn run(job: &Job, hub: &Hub, library: &Path) -> Result<(u64, u64, u64)> {
    let meter = Meter::default();
    job.run(hub, library, meter.clone()).await?;
    let p = meter.lock().unwrap();
    assert_eq!(p.transferred, job.snapshot.total());
    Ok((p.reused, p.http, p.bt))
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "uses opt_http and downloads the missing Flax bytes from Hugging Face"]
async fn opt_reuse() -> Result<()> {
    let hub = Hub::new()?;
    let model = hub.inspect("facebook/opt-125m", OPT_COMMIT).await?;
    let torch = opt(&hub).await?;
    let both = model.select(&[WEIGHT.into(), "flax_model.msgpack".into()])?;
    let root = Path::new("target/opt-125m/cache");
    let old = root.join("facebook--opt-125m-27dcfa74-11111111/weights");
    fs::create_dir_all(&old).await?;
    if !old.join(WEIGHT).exists() {
        fs::hard_link(Path::new("target/opt-125m").join(WEIGHT), old.join(WEIGHT)).await?;
    }
    let first = cached(&torch, root, Mode::Http)?;
    assert_eq!(run(&first, &hub, root).await?, (torch.total(), 0, 0));
    let second = cached(&both, root, Mode::Http)?;
    let flax = &both.files[0];
    let blob = second.dir.join("blobs").join(&flax.sha256);
    let missing = if blob.exists() {
        0
    } else {
        flax.size
            - fs::metadata(blob.with_extension("incomplete"))
                .await
                .map(|m| m.len())
                .unwrap_or(0)
    };
    let stats = run(&second, &hub, root).await?;
    println!(
        "PyTorch + Flax: reused {}, HTTP {}, BT {}",
        stats.0, stats.1, stats.2
    );
    assert_eq!(stats.1, missing);
    assert_eq!(stats.2, 0);
    assert!(stats.0 >= torch.total());
    let third = cached(&both, root, Mode::Http)?;
    let again = run(&third, &hub, root).await?;
    assert_eq!(again, (both.total(), 0, 0));
    println!(
        "Repeat: reused {}, HTTP {}, BT {}",
        again.0, again.1, again.2
    );
    assert_eq!(
        fs::metadata(old.join(WEIGHT)).await?.ino(),
        fs::metadata(third.weights_dir().join(WEIGHT)).await?.ino()
    );
    assert_eq!(
        fs::read(first.torrent_file()).await?,
        include_bytes!("../../samples/opt-125m.torrent")
    );
    assert_eq!(
        fs::read(second.torrent_file()).await?,
        fs::read(third.torrent_file()).await?
    );
    Ok(())
}

#[tokio::test]
async fn overlapping_selections_share_one_commit_and_blobs_across_revisions() -> Result<()> {
    let source = tempfile::tempdir()?;
    let root = tempfile::tempdir()?;
    let (model, expected) = fixture(source.path(), &[357, 701]).await?;
    let hub = origin(source.path(), false).await?;
    let selected = &model.files[1];
    let subset = model.select(std::slice::from_ref(&selected.path))?;
    let first = cached(&subset, root.path(), Mode::Http)?;
    assert_eq!(run(&first, &hub, root.path()).await?, (0, 701, 0));
    let link = first.weights_dir().join(&selected.path);
    let old = fs::metadata(&link).await?.ino();
    assert_eq!(
        link.read_link()?,
        Path::new("../../../blobs").join(&selected.sha256)
    );
    fs::remove_file(source.path().join(&selected.path)).await?;

    let second = cached(&model, root.path(), Mode::Http)?;
    assert_eq!(run(&second, &hub, root.path()).await?, (701, 357, 0));
    assert_eq!(first.weights_dir(), second.weights_dir());
    assert_ne!(first.torrent_file(), second.torrent_file());
    assert_eq!(fs::read(second.torrent_file()).await?, expected.encode()?);
    assert_eq!(fs::metadata(&link).await?.ino(), old);
    assert_eq!(first.dir.join("blobs").read_dir()?.count(), 2);

    let mut other = subset.clone();
    other.commit = "b".repeat(40);
    other.files[0].path = "renamed.bin".into();
    let third = cached(&other, root.path(), Mode::Http)?;
    let offline = Hub::at("http://127.0.0.1:1/")?;
    assert_eq!(run(&third, &offline, root.path()).await?, (701, 0, 0));
    assert_eq!(
        fs::metadata(third.weights_dir().join("renamed.bin"))
            .await?
            .ino(),
        old
    );
    assert_eq!(
        fs::read_to_string(first.dir.join("refs/main")).await?,
        other.commit
    );

    let mut changed = subset;
    changed.commit = "c".repeat(40);
    let replacement = vec![5u8; 701];
    changed.files[0].sha256 = hex::encode(Sha256::digest(&replacement));
    fs::write(source.path().join(&selected.path), &replacement).await?;
    let fourth = cached(&changed, root.path(), Mode::Http)?;
    assert_eq!(run(&fourth, &hub, root.path()).await?, (0, 701, 0));
    assert_eq!(fs::metadata(&link).await?.ino(), old);
    assert_ne!(fs::read(&link).await?, replacement);
    assert_eq!(
        fs::read(fourth.weights_dir().join(&selected.path)).await?,
        replacement
    );
    assert_eq!(first.dir.join("blobs").read_dir()?.count(), 3);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn concurrent_requests_download_once_and_resume_the_same_partial() -> Result<()> {
    let source = tempfile::tempdir()?;
    let root = tempfile::tempdir()?;
    let (model, _) = fixture(source.path(), &[PIECE, 128]).await?;
    let hub = origin(source.path(), false).await?;
    let file = &model.files[0];
    let first = cached(
        &model.select(std::slice::from_ref(&file.path))?,
        root.path(),
        Mode::Http,
    )?;
    let second = cached(&model, root.path(), Mode::Http)?;
    fs::create_dir(first.dir.join("blobs")).await?;
    let partial = first
        .dir
        .join("blobs")
        .join(&file.sha256)
        .with_extension("incomplete");
    let bytes = fs::read(source.path().join(&file.path)).await?;
    fs::write(&partial, &bytes[..4096]).await?;
    let (a, b) = timeout(Duration::from_secs(10), async {
        tokio::try_join!(
            run(&first, &hub, root.path()),
            run(&second, &hub, root.path())
        )
    })
    .await??;
    assert_eq!(a.1 + b.1, model.total() - 4096);
    assert_eq!(a.0 + b.0, file.size);
    assert!(!partial.exists());
    assert_eq!(fs::read(first.weights_dir().join(&file.path)).await?, bytes);
    Ok(())
}

#[tokio::test]
async fn corrupt_blobs_are_repaired_and_unsafe_links_are_rejected() -> Result<()> {
    let source = tempfile::tempdir()?;
    let root = tempfile::tempdir()?;
    let (model, _) = fixture(source.path(), &[321]).await?;
    let hub = origin(source.path(), false).await?;
    let job = cached(&model, root.path(), Mode::Http)?;
    let file = &model.files[0];
    let blob = job.dir.join("blobs").join(&file.sha256);
    fs::create_dir(blob.parent().unwrap()).await?;
    fs::write(&blob, vec![0; 321]).await?;
    assert_eq!(run(&job, &hub, root.path()).await?, (0, 321, 0));
    assert_eq!(
        fs::read(&blob).await?,
        fs::read(source.path().join(&file.path)).await?
    );
    fs::remove_file(&blob).await?;
    let outside = source.path().join(&file.path);
    symlink(&outside, &blob)?;
    assert!(run(&job, &hub, root.path()).await.is_err());
    fs::remove_file(&blob).await?;
    fs::hard_link(&outside, blob.with_extension("incomplete")).await?;
    assert!(run(&job, &hub, root.path()).await.is_err());
    let unsafe_root = tempfile::tempdir()?;
    let other = cached(&model, unsafe_root.path(), Mode::Http)?;
    symlink(source.path(), other.dir.join("snapshots"))?;
    assert!(run(&other, &hub, unsafe_root.path()).await.is_err());
    assert!(!source.path().join(&model.commit).exists());
    assert_eq!(fs::metadata(&outside).await?.len(), 321);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn hybrid_reads_the_cached_side_of_a_shared_piece_without_http() -> Result<()> {
    let source = tempfile::tempdir()?;
    let root = tempfile::tempdir()?;
    let (model, torrent) = fixture(source.path(), &[321, PIECE + 4]).await?;
    let file = &model.files[1];
    let hub = origin(source.path(), false).await?;
    let first = cached(
        &model.select(std::slice::from_ref(&file.path))?,
        root.path(),
        Mode::Http,
    )?;
    run(&first, &hub, root.path()).await?;
    fs::remove_file(source.path().join(&file.path)).await?;
    let second = cached(&model, root.path(), Mode::Hybrid)?;
    fs::write(second.source_file(root.path()), torrent.encode()?).await?;
    let stats = timeout(Duration::from_secs(15), run(&second, &hub, root.path())).await??;
    assert_eq!(stats, (file.size, 321, 0));
    assert_eq!(fs::read(second.torrent_file()).await?, torrent.encode()?);
    let third = cached(&model, root.path(), Mode::Peers)?;
    fs::write(third.source_file(root.path()), torrent.encode()?).await?;
    let stats = timeout(Duration::from_secs(5), run(&third, &hub, root.path())).await??;
    assert_eq!(stats, (model.total(), 0, 0));
    Ok(())
}

#[tokio::test]
async fn legacy_weights_and_partial_are_reused_without_editing_either() -> Result<()> {
    let source = tempfile::tempdir()?;
    let root = tempfile::tempdir()?;
    let (model, expected) = fixture(source.path(), &[4096, 2080]).await?;
    let hub = origin(source.path(), false).await?;
    let previous = root.path().join("test--model-aaaaaaaa-11111111");
    let interrupted = root.path().join("test--model-aaaaaaaa-22222222");
    let a = &model.files[0];
    let b = &model.files[1];
    let prefix = interrupted.join(".partial").join(&a.path);
    let complete = previous.join("weights").join(&b.path);
    fs::create_dir_all(prefix.parent().unwrap()).await?;
    fs::create_dir_all(complete.parent().unwrap()).await?;
    fs::write(
        &prefix,
        &fs::read(source.path().join(&a.path)).await?[..3000],
    )
    .await?;
    fs::rename(source.path().join(&b.path), &complete).await?;
    let job = cached(&model, root.path(), Mode::Http)?;
    assert_eq!(run(&job, &hub, root.path()).await?, (2080, 1096, 0));
    assert_eq!(fs::metadata(prefix).await?.len(), 3000);
    assert_eq!(
        fs::metadata(complete).await?.ino(),
        fs::metadata(job.weights_dir().join(&b.path)).await?.ino()
    );
    assert_eq!(fs::read(job.torrent_file()).await?, expected.encode()?);
    let old = test_job(
        model.select(std::slice::from_ref(&b.path))?,
        &previous,
        Mode::Http,
    );
    assert_eq!(run(&old, &hub, root.path()).await?, (0, 0, 0));
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn peers_only_verify_cached_pieces_and_keep_the_shared_blob_read_only() -> Result<()> {
    let source = tempfile::tempdir()?;
    let root = tempfile::tempdir()?;
    let (model, torrent) = fixture(source.path(), &[PIECE + 33, PIECE]).await?;
    let file = &model.files[0];
    let hub = origin(source.path(), false).await?;
    let first = cached(
        &model.select(std::slice::from_ref(&file.path))?,
        root.path(),
        Mode::Http,
    )?;
    run(&first, &hub, root.path()).await?;
    let blob = first.dir.join("blobs").join(&file.sha256);
    let initial = fs::metadata(&blob).await?;
    let seed = Swarm::open(
        &hub,
        &model,
        &torrent,
        &test_files(&model, source.path(), true)?,
        Role::Seed,
        Network::default(),
    )
    .await?;
    let mut second = cached(&model, root.path(), Mode::Peers)?;
    second.peer = Some(seed.address());
    fs::write(second.source_file(root.path()), torrent.encode()?).await?;
    let stats = timeout(Duration::from_secs(15), run(&second, &hub, root.path())).await??;
    // A peer sends the full v1 boundary piece, including the last 33 bytes of the first file.
    assert_eq!(stats, (file.size, 0, PIECE as u64 + 33));
    let after = fs::metadata(blob).await?;
    assert_eq!(initial.ino(), after.ino());
    assert_eq!(initial.modified()?, after.modified()?);
    assert_eq!(fs::read(second.torrent_file()).await?, torrent.encode()?);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn pausing_a_peer_download_releases_its_blob_for_http() -> Result<()> {
    let source = tempfile::tempdir()?;
    let root = tempfile::tempdir()?;
    let (model, torrent) = fixture(source.path(), &[1200]).await?;
    let hub = origin(source.path(), false).await?;
    let peer = cached(&model, root.path(), Mode::Peers)?;
    fs::write(peer.source_file(root.path()), torrent.encode()?).await?;
    let waiting = Meter::default();
    let peer_progress = Meter::default();
    let http = cached(&model, root.path(), Mode::Http)?;
    timeout(Duration::from_secs(8), async {
        let bt = peer.run(&hub, root.path(), peer_progress.clone());
        tokio::pin!(bt);
        tokio::select! {
            result = &mut bt => panic!("Unexpected peer result {result:?}"),
            _ = async {
                while !matches!(peer_progress.lock().unwrap().phase, crate::job::Phase::Downloading) {
                    sleep(Duration::from_millis(20)).await;
                }
            } => {}
        }
        let download = http.run(&hub, root.path(), waiting.clone());
        tokio::pin!(download);
        tokio::select! {
            result = &mut download => panic!("Unexpected HTTP result {result:?}"),
            _ = async {
                while !matches!(waiting.lock().unwrap().phase, crate::job::Phase::Waiting) {
                    sleep(Duration::from_millis(20)).await;
                }
            } => {}
        }
    }).await?;
    assert_eq!(run(&http, &hub, root.path()).await?, (0, 1200, 0));
    assert!(
        !peer
            .dir
            .join(".partial")
            .join(&model.files[0].sha256)
            .exists()
    );
    assert_eq!(run(&peer, &hub, root.path()).await?, (1200, 0, 0));
    Ok(())
}
