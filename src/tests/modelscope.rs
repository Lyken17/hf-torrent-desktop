use super::foreground::request;
use super::*;
use crate::foreground::Fetch;

async fn listing(path: &Path, snapshot: &Snapshot) -> Result<()> {
    let entries: Vec<_> = snapshot
        .files
        .iter()
        .map(|file| {
            json!({
                "Path":file.path, "Size":file.size, "Sha256":file.sha256,
                "Revision":"b".repeat(40)
            })
        })
        .collect();
    fs::write(
        path.join("modelscope.json"),
        serde_json::to_vec(&json!({
            "Code":200, "Data":{"Files":entries}
        }))?,
    )
    .await?;
    Ok(())
}

#[tokio::test]
async fn matches_paths_sizes_and_digests_and_pins_independent_revisions() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (model, _) = fixture(dir.path(), &[111, 222, 333, 444, 555]).await?;
    let mut other = model.clone();
    other.files[1].size += 1;
    other.files[2].sha256 = "0".repeat(64);
    other.files[3].path = "another.bin".into();
    listing(dir.path(), &other).await?;
    let file = dir.path().join("modelscope.json");
    let mut data: Value = serde_json::from_slice(&fs::read(&file).await?)?;
    data["Data"]["Files"][4]["Revision"] = "../main".into();
    fs::write(&file, serde_json::to_vec(&data)?).await?;
    let host = origin(dir.path(), false).await?;
    let hub = host.clone().with_modelscope(&host);
    let scope = hub.modelscope(&model).await;
    assert_eq!(scope.len(), 1);
    assert_eq!(
        scope[&model.files[0].path].path(),
        format!(
            "/models/test/model/resolve/{}/weights/part-0.safetensors",
            "b".repeat(40)
        )
    );
    fs::write(&file, b"not a model").await?;
    assert!(hub.modelscope(&model).await.is_empty());
    let offline = Hub::at("http://127.0.0.1:1/")?;
    assert!(
        host.with_modelscope(&offline)
            .modelscope(&model)
            .await
            .is_empty()
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn three_webseeds_share_a_torrent_and_recover_from_a_bad_modelscope_piece() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let secondary = tempfile::tempdir()?;
    let (model, torrent) = fixture(dir.path(), &[3 * PIECE]).await?;
    fixture(secondary.path(), &[3 * PIECE]).await?;
    listing(secondary.path(), &model).await?;
    let hub = origin(dir.path(), false)
        .await?
        .with_mirror(&origin(dir.path(), false).await?)
        .with_modelscope(&origin(secondary.path(), false).await?);
    let stats = download_with_webseeds(&hub, &model, &torrent).await?;
    assert_eq!(stats.http, model.total());
    assert_eq!(
        (stats.hf_mirror, stats.modelscope),
        (PIECE as u64, PIECE as u64)
    );
    fs::write(
        secondary.path().join(&model.files[0].path),
        vec![0; 3 * PIECE],
    )
    .await?;
    let stats = download_with_webseeds(&hub, &model, &torrent).await?;
    assert_eq!(stats.modelscope, PIECE as u64);
    assert_eq!(stats.http - stats.modelscope, model.total());
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn both_pieces_skip_modelscope_when_they_span_an_unmatched_file() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (model, torrent) = fixture(dir.path(), &[PIECE - 1, 2, PIECE - 1]).await?;
    let mut other = model.clone();
    other.files[1].sha256 = "0".repeat(64);
    listing(dir.path(), &other).await?;
    let host = origin(dir.path(), false).await?;
    let hub = host.clone().with_modelscope(&host);
    let stats = download_with_webseeds(&hub, &model, &torrent).await?;
    assert_eq!(stats.modelscope, 0);
    assert_eq!(stats.http, model.total());
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn first_hybrid_resumes_and_uses_modelscope_only_for_identical_weights() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = tempfile::tempdir()?;
    let (model, expected) = fixture(dir.path(), &[PIECE * 2 + 64, 817]).await?;
    let mut other = model.clone();
    other.files[1].sha256 = "1".repeat(64);
    listing(dir.path(), &other).await?;
    let host = origin(dir.path(), false).await?;
    let hub = host.clone().with_modelscope(&host);
    let first = &model.files[0];
    let blobs = root.path().join("models--test--model/blobs");
    fs::create_dir_all(&blobs).await?;
    let prefix = &fs::read(dir.path().join(&first.path)).await?[..64];
    fs::write(blobs.join(format!("{}.incomplete", first.sha256)), prefix).await?;
    let meter = Meter::default();
    let result = request(&model, root.path(), Fetch::Download(Mode::Hybrid))
        .run(&hub, &meter)
        .await?;
    assert_eq!(result.torrent().hash()?, expected.hash()?);
    let p = meter.lock().unwrap();
    assert_eq!(p.http, model.total() - 64);
    assert_eq!(p.modelscope, PIECE as u64);
    assert_eq!(p.bt, 0);
    Ok(())
}

#[tokio::test]
async fn invalid_modelscope_range_keeps_the_other_hub_range() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = tempfile::tempdir()?;
    let (model, expected) = fixture(dir.path(), &[PIECE * 2]).await?;
    listing(dir.path(), &model).await?;
    let hub = origin(dir.path(), false)
        .await?
        .with_modelscope(&origin(dir.path(), true).await?);
    let meter = Meter::default();
    let result = request(&model, root.path(), Fetch::Download(Mode::Hybrid))
        .run(&hub, &meter)
        .await?;
    assert_eq!(result.torrent().hash()?, expected.hash()?);
    assert!(dir.path().join("scope-hit").exists());
    let p = meter.lock().unwrap();
    assert_eq!(p.http, model.total());
    assert_eq!(p.modelscope, 0);
    Ok(())
}

#[tokio::test]
async fn mismatched_bootstrap_digest_retries_on_the_hub_and_https_skips_modelscope() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let secondary = tempfile::tempdir()?;
    let (model, expected) = fixture(dir.path(), &[4121]).await?;
    listing(secondary.path(), &model).await?;
    fs::create_dir_all(secondary.path().join("weights")).await?;
    fs::write(secondary.path().join(&model.files[0].path), vec![0; 4121]).await?;
    let hub = origin(dir.path(), false)
        .await?
        .with_modelscope(&origin(secondary.path(), false).await?);
    for mode in [Mode::Http, Mode::Hybrid] {
        let root = tempfile::tempdir()?;
        let meter = Meter::default();
        let result = request(&model, root.path(), Fetch::Download(mode))
            .run(&hub, &meter)
            .await?;
        assert_eq!(result.torrent().hash()?, expected.hash()?);
        let p = meter.lock().unwrap();
        assert_eq!(
            secondary.path().join("scope-hit").exists(),
            mode == Mode::Hybrid
        );
        assert_eq!(p.modelscope, if mode == Mode::Hybrid { 4121 } else { 0 });
        assert_eq!(p.http - p.modelscope, 4121);
    }
    Ok(())
}

#[tokio::test]
#[ignore = "compares a public Qwen weight range with ModelScope"]
async fn qwen_asr_modelscope() -> Result<()> {
    let hub = Hub::new()?;
    let model = hub
        .inspect(
            "https://www.modelscope.ai/models/Qwen/Qwen3-ASR-0.6B",
            "main",
        )
        .await?;
    let scope = hub.modelscope(&model).await;
    let file = model
        .files
        .iter()
        .find(|f| f.path == "model.safetensors")
        .unwrap();
    let hf = hub.webseed_url(Site::HuggingFace, &model, file, &scope)?;
    let ms = hub.webseed_url(Site::ModelScope, &model, file, &scope)?;
    let range = PIECE as u64..=(2 * PIECE - 1) as u64;
    let (a, b) = tokio::try_join!(
        hub.range(&hf, file.size, range.clone(), |_| {}),
        hub.range(&ms, file.size, range, |_| {})
    )?;
    anyhow::ensure!(a == b, "Qwen ranges differ");
    println!("Matched {} bytes from {} and {}", b.len(), hf, ms);
    Ok(())
}
