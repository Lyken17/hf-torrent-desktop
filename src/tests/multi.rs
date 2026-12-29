use super::*;
use crate::{cache::repository, storage::Files};
use std::net::SocketAddr;

pub(super) async fn write_model(source: &Path, model: &Snapshot) -> Result<()> {
    let siblings: Vec<_> = model
        .files
        .iter()
        .map(|f| {
            json!({
                "rfilename": f.path, "lfs": {"size":f.size,"sha256": f.sha256}
            })
        })
        .collect();
    fs::write(
        source.join("model.json"),
        serde_json::to_vec(&json!({
            "sha": model.commit, "private": false, "gated": false, "siblings": siblings
        }))?,
    )
    .await?;
    Ok(())
}

// Exercise the same lookup and start commands as New Download. Serve both
// metadata and byte ranges locally, with public peer discovery disabled.
async fn start(
    source: &Path,
    root: &Path,
    library: &Path,
    model: &Snapshot,
    mode: Mode,
    peer: Option<SocketAddr>,
) -> Result<Engine> {
    write_model(source, model).await?;
    let hub = origin(source, false)
        .await?
        .with_mirror(&origin(source, false).await?);
    let engine = Engine::new(library.to_owned(), hub)?;
    engine.send(&json!({"kind":"lookup", "repo": model.repo, "revision":"main"}).to_string());
    let preview = timeout(Duration::from_secs(5), async {
        loop {
            let state: Value = serde_json::from_str(&engine.poll()).unwrap();
            assert!(state["error"].is_null(), "{state}");
            if !state["preview"].is_null() {
                break state["preview"]["id"].clone();
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await?;
    let paths: Vec<_> = model.files.iter().rev().map(|f| f.path.clone()).collect();
    engine.send(
        &json!({
            "kind":"start", "preview":preview, "paths":paths, "folder": root,
            "mode":mode, "seed": false, "public":false, "peer":peer.map(|addr|addr.to_string())
        })
        .to_string(),
    );
    Ok(engine)
}

async fn check_export(engine: &Engine, expected: &Torrent, mode: Mode) -> Result<()> {
    let state: Value = serde_json::from_str(&engine.poll())?;
    assert_eq!(state["rows"].as_array().unwrap().len(), 1);
    let row = &state["rows"][0];
    assert_eq!(row["job"]["mode"], json!(mode));
    let export = Path::new(row["torrent_file"].as_str().unwrap());
    assert_eq!(fs::read(export).await?, expected.encode()?);
    assert_eq!(export.parent().unwrap().read_dir()?.count(), 1);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn hybrid_combines_a_peer_subset_and_http_in_one_restartable_job() -> Result<()> {
    let source = tempfile::tempdir()?;
    let root = tempfile::tempdir()?;
    let library = tempfile::tempdir()?;
    let (model, combined) = fixture(source.path(), &[888, PIECE + 47, 345]).await?;
    let subset = model.select(&[model.files[1].path.clone()])?;
    let torrent = Torrent::verify(&subset, source.path(), |_| {}).await?;
    fs::write(library.path().join("cached.source"), torrent.encode()?).await?;
    let seed = Swarm::open(
        &Hub::new()?,
        &subset,
        &torrent,
        &test_files(&subset, source.path(), true)?,
        Role::Seed,
        Network::default(),
    )
    .await?;
    let engine = start(
        source.path(),
        root.path(),
        library.path(),
        &model,
        Mode::Hybrid,
        Some(seed.address()),
    )
    .await?;
    let p = until(&engine, "ready").await?;
    assert_eq!(p["bt"], subset.total());
    assert_eq!(p["http"], model.total() - subset.total());
    check_export(&engine, &combined, Mode::Hybrid).await?;
    drop(engine);
    drop(seed);
    let restored = Engine::new(library.path().to_owned(), Hub::at("http://127.0.0.1:1/")?)?;
    let p = until(&restored, "ready").await?;
    assert_eq!(p["bt"], 0);
    assert_eq!(p["http"], 0);
    check_export(&restored, &combined, Mode::Hybrid).await
}

#[tokio::test(flavor = "multi_thread")]
async fn hybrid_uses_https_when_no_torrent_matches_the_commit() -> Result<()> {
    let source = tempfile::tempdir()?;
    let root = tempfile::tempdir()?;
    let library = tempfile::tempdir()?;
    let (mut model, stale) = fixture(source.path(), &[43, 2048]).await?;
    model.commit = "d".repeat(40);
    let expected = Torrent::verify(&model, source.path(), |_| {}).await?;
    fs::write(library.path().join("stale.source"), stale.encode()?).await?;
    fs::write(library.path().join("invalid.source"), b"bad").await?;
    let engine = start(
        source.path(),
        root.path(),
        library.path(),
        &model,
        Mode::Hybrid,
        None,
    )
    .await?;
    let p = until(&engine, "ready").await?;
    assert_eq!(p["bt"], 0);
    assert_eq!(p["http"], model.total());
    assert_eq!(p["hf_mirror"], 0);
    check_export(&engine, &expected, Mode::Hybrid).await
}

#[tokio::test(flavor = "multi_thread")]
async fn hybrid_prefers_the_full_torrent_and_rechecks_a_legacy_http_prefix() -> Result<()> {
    let source = tempfile::tempdir()?;
    let root = tempfile::tempdir()?;
    let library = tempfile::tempdir()?;
    let (model, combined) = fixture(source.path(), &[PIECE + 777, 2185]).await?;
    let subset = model.select(&[model.files[1].path.clone()])?;
    let previous = Torrent::verify(&subset, source.path(), |_| {}).await?;
    fs::write(library.path().join("subset.source"), previous.encode()?).await?;
    fs::write(library.path().join("full.source"), combined.encode()?).await?;
    let path = &model.files[0].path;
    let old = root
        .path()
        .join("test--model-aaaaaaaa-12345678/.partial")
        .join(path);
    fs::create_dir_all(old.parent().unwrap()).await?;
    fs::write(
        &old,
        &fs::read(source.path().join(path)).await?[..PIECE + 45],
    )
    .await?;
    let seed = Swarm::open(
        &Hub::new()?,
        &model,
        &combined,
        &test_files(&model, source.path(), true)?,
        Role::Seed,
        Network::default(),
    )
    .await?;
    let engine = start(
        source.path(),
        root.path(),
        library.path(),
        &model,
        Mode::Hybrid,
        Some(seed.address()),
    )
    .await?;
    let p = until(&engine, "ready").await?;
    assert_eq!(p["http"], 0);
    assert_eq!(p["bt"], model.total() - PIECE as u64);
    assert_eq!(fs::metadata(old).await?.len(), PIECE as u64 + 45);
    check_export(&engine, &combined, Mode::Hybrid).await
}

#[tokio::test(flavor = "multi_thread")]
async fn peers_only_reuses_a_cached_file_and_fetches_the_other_from_a_peer() -> Result<()> {
    let source = tempfile::tempdir()?;
    let root = tempfile::tempdir()?;
    let library = tempfile::tempdir()?;
    let (model, combined) = fixture(source.path(), &[888, PIECE + 47]).await?;
    let cached = &model.files[0];
    let repo = repository(&root.path().canonicalize()?, &model, None)?;
    let blobs = repo.join("blobs");
    fs::create_dir(&blobs).await?;
    fs::copy(source.path().join(&cached.path), blobs.join(&cached.sha256)).await?;

    let subset = model.select(&[model.files[1].path.clone()])?;
    let torrent = Torrent::verify(&subset, source.path(), |_| {}).await?;
    fs::write(library.path().join("subset.source"), torrent.encode()?).await?;
    let seed = Swarm::open(
        &Hub::new()?,
        &subset,
        &torrent,
        &test_files(&subset, source.path(), true)?,
        Role::Seed,
        Network::default(),
    )
    .await?;
    let engine = start(
        source.path(),
        root.path(),
        library.path(),
        &model,
        Mode::Peers,
        Some(seed.address()),
    )
    .await?;
    let p = until(&engine, "ready").await?;
    assert_eq!(p["reused"], cached.size);
    assert_eq!(p["bt"], subset.total());
    assert_eq!(p["http"], 0);
    check_export(&engine, &combined, Mode::Peers).await
}

#[tokio::test(flavor = "multi_thread")]
async fn peers_only_requires_coverage_until_the_user_enables_webseed() -> Result<()> {
    for sizes in [&[43][..], &[43, 2048][..]] {
        let source = tempfile::tempdir()?;
        let root = tempfile::tempdir()?;
        let library = tempfile::tempdir()?;
        let (model, expected) = fixture(source.path(), sizes).await?;
        if sizes.len() > 1 {
            // The first file has a torrent but no seeder. Report the missing
            // metadata for the second file before waiting for the first.
            let first = model.select(&[model.files[0].path.clone()])?;
            let torrent = Torrent::verify(&first, source.path(), |_| {}).await?;
            fs::write(library.path().join("first.source"), torrent.encode()?).await?;
        }
        let engine = start(
            source.path(),
            root.path(),
            library.path(),
            &model,
            Mode::Peers,
            None,
        )
        .await?;
        let p = until(&engine, "failed").await?;
        let missing = &model.files.last().unwrap().path;
        assert!(
            p["message"]
                .as_str()
                .unwrap()
                .contains(&format!("No matching torrent for {missing}"))
        );
        assert_eq!(p["http"], 0);
        assert_eq!(p["bt"], 0);
        let view: Value = serde_json::from_str(&engine.poll())?;
        let job = &view["rows"][0]["job"];
        assert_eq!(job["mode"], "peers");
        assert_eq!(
            Path::new(job["dir"].as_str().unwrap())
                .join("blobs")
                .read_dir()?
                .count(),
            0
        );

        engine.send(&json!({"kind":"use_webseed", "id":job["id"]}).to_string());
        timeout(Duration::from_secs(5), async {
            loop {
                let state: Value = serde_json::from_str(&engine.poll()).unwrap();
                assert!(state["error"].is_null(), "{state}");
                if state["rows"][0]["job"]["mode"] == "hybrid" {
                    break;
                }
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await?;
        let p = until(&engine, "ready").await?;
        assert_eq!(p["http"], model.total());
        assert_eq!(p["bt"], 0);
        check_export(&engine, &expected, Mode::Hybrid).await?;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "uses opt_reuse and pinned Hub metadata, payloads stay on loopback"]
async fn opt_multi_hybrid() -> Result<()> {
    let hub = Hub::new()?;
    let model = hub
        .inspect("facebook/opt-125m", OPT_COMMIT)
        .await?
        .select(&[WEIGHT.into(), "flax_model.msgpack".into()])?;
    let repo = Path::new("target/opt-125m/cache/models--facebook--opt-125m");
    let files = Files::blobs(&model, repo);
    let combined = Torrent::verify_files(&model, &files, |_| {}).await?;
    assert_eq!(
        combined.encode()?,
        include_bytes!("../../samples/opt-125m-pytorch-flax.torrent")
    );
    let seed = Swarm::open(
        &hub,
        &model,
        &combined,
        &files,
        Role::Seed,
        Network::default(),
    )
    .await?;
    seed.throttle_upload(16 * 1024 * 1024);
    let source = tempfile::tempdir()?;
    let root = tempfile::tempdir()?;
    let library = tempfile::tempdir()?;
    fs::create_dir(source.path().join("weights")).await?;
    for (weight, file) in model.files.iter().zip(&files.entries) {
        std::os::unix::fs::symlink(
            file.path.canonicalize()?,
            source.path().join("weights").join(&weight.path),
        )?;
    }
    let engine = start(
        source.path(),
        root.path(),
        library.path(),
        &model,
        Mode::Hybrid,
        Some(seed.address()),
    )
    .await?;
    let p = until(&engine, "ready").await?;
    println!(
        "OPT PyTorch + Flax: total {}, BT {}, HTTP {}, HF-Mirror {}, hash {}",
        model.total(),
        p["bt"],
        p["http"],
        p["hf_mirror"],
        p["hash"]
    );
    assert!(p["bt"].as_u64().unwrap() > 0);
    let mirror = p["hf_mirror"].as_u64().unwrap();
    assert!(mirror > 0 && mirror < p["http"].as_u64().unwrap());
    assert_eq!(p["reused"], 0);
    check_export(&engine, &combined, Mode::Hybrid).await?;
    let target = repository(&root.path().canonicalize()?, &model, None)?;
    assert_eq!(target.join("blobs").read_dir()?.count(), 2);
    drop(engine);
    drop(seed);

    // Repeat with a verified PyTorch file and an interrupted Flax download.
    // Only complete v1 pieces of the unverified prefix can be reused.
    let other = tempfile::tempdir()?;
    let jobs = tempfile::tempdir()?;
    let legacy = other
        .path()
        .join("facebook--opt-125m-27dcfa74-11111111/weights");
    let partial = other
        .path()
        .join("facebook--opt-125m-27dcfa74-22222222/.partial");
    fs::create_dir_all(&legacy).await?;
    fs::create_dir_all(&partial).await?;
    fs::hard_link(&files.entries[1].path, legacy.join(WEIGHT)).await?;
    let prefix = 186_142_366;
    let mut input = fs::File::open(&files.entries[0].path).await?.take(prefix);
    let mut output = fs::File::create(partial.join("flax_model.msgpack")).await?;
    tokio::io::copy(&mut input, &mut output).await?;
    output.flush().await?;
    drop(output);
    fs::remove_file(source.path().join("weights").join(WEIGHT)).await?;
    let resumed = start(
        source.path(),
        other.path(),
        jobs.path(),
        &model,
        Mode::Hybrid,
        None,
    )
    .await?;
    let p = until(&resumed, "ready").await?;
    println!(
        "Resumed pair: reused {}, BT {}, WebSeed {}",
        p["reused"], p["bt"], p["http"]
    );
    assert_eq!(p["reused"], model.files[1].size);
    assert_eq!(p["bt"], 0);
    assert_eq!(
        p["http"],
        model.files[0].size - prefix / PIECE as u64 * PIECE as u64
    );
    check_export(&resumed, &combined, Mode::Hybrid).await
}
