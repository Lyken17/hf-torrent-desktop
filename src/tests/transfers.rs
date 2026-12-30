use super::*;
use crate::{cache::repository, engine::read_job};

fn state(engine: &Engine) -> Value {
    let view: Value = serde_json::from_str(&engine.poll()).unwrap();
    assert!(view["error"].is_null(), "{}", view["error"]);
    view
}

// Wait for the actor to acknowledge a new preview or selection. An existing
// row may already be ready, so waiting only on its phase is insufficient.
async fn command(engine: &Engine, mut request: Value) -> Result<Value> {
    let old = state(engine)["preview"]["id"].clone();
    let start = request["kind"] == "start";
    if start {
        request["preview"] = old.clone();
        request["seed"] = false.into();
        request["public"] = false.into();
    }
    engine.send(&request.to_string());
    Ok(timeout(Duration::from_secs(5), async {
        loop {
            let view = state(engine);
            let id = &view["preview"]["id"];
            if (start && !view["added"].is_null()) || (!start && id.is_string() && *id != old) {
                break view;
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await?)
}

#[test]
fn model_input_accepts_ids_and_hugging_face_or_modelscope_pages() -> Result<()> {
    use crate::hub::model_id;
    let repo = "Qwen/Qwen3.5-0.8B";
    for input in [
        repo,
        "https://huggingface.co/Qwen/Qwen3.5-0.8B",
        "https://www.modelscope.ai/models/Qwen/Qwen3.5-0.8B",
        "https://modelscope.ai/models/Qwen/Qwen3.5-0.8B/?ref=share#usage",
        "  https://huggingface.co/Qwen/Qwen3.5-0.8B/?ref=share#usage  ",
    ] {
        assert_eq!(model_id(input)?, repo);
    }
    for input in [
        "https://huggingface.co/",
        "https://huggingface.co.example.org/team/model",
        "https://huggingface.co@example.org/team/model",
        "https://huggingface.co/datasets/example",
        "https://huggingface.co/spaces/example",
        "https://huggingface.co/team/model/blob/main/config.json",
        "https://huggingface.co/team/../model",
        "https://huggingface.co/team%2Fmodel",
        "https://www.modelscope.ai.example.org/models/team/model",
        "https://www.modelscope.ai/models/team",
        "https://www.modelscope.ai/models/team/model/files",
        "https://www.modelscope.ai/models/../model",
    ] {
        assert!(model_id(input).is_err(), "{input}");
    }
    Ok(())
}

#[tokio::test]
async fn model_id_and_url_share_the_main_revision_and_transfer() -> Result<()> {
    let source = tempfile::tempdir()?;
    let library = tempfile::tempdir()?;
    let root = tempfile::tempdir()?;
    let (model, _) = fixture(source.path(), &[357]).await?;
    multi::write_model(source.path(), &model).await?;
    let engine = Engine::new(library.path().into(), origin(source.path(), false).await?)?;
    let start =
        json!({"kind":"start","folder":root.path(),"mode":"http","paths":[model.files[0].path]});
    let by_url = command(
        &engine,
        json!({
            "kind":"lookup","repo":"https://huggingface.co/test/model","revision":"  "
        }),
    )
    .await?;
    assert_eq!(by_url["preview"]["snapshot"], json!(model));
    let first = command(&engine, start.clone()).await?;
    assert_eq!(first["rows"][0]["job"]["revision"], "main");
    until(&engine, "ready").await?;
    let by_id = command(&engine, json!({"kind":"lookup","repo":model.repo})).await?;
    assert_eq!(by_id["preview"]["webseeds"], by_url["preview"]["webseeds"]);
    let scope = command(
        &engine,
        json!({"kind":"lookup","repo":"https://www.modelscope.ai/models/test/model"}),
    )
    .await?;
    assert_eq!(scope["preview"]["snapshot"], by_id["preview"]["snapshot"]);
    let repeated = command(&engine, start).await?;
    assert_eq!(repeated["added"], first["added"]);
    assert_eq!(repeated["rows"].as_array().unwrap().len(), 1);
    Ok(())
}

#[tokio::test]
async fn webseed_previews_follow_the_loaded_repository_and_import() -> Result<()> {
    let source = tempfile::tempdir()?;
    let library = tempfile::tempdir()?;
    let (model, torrent) = fixture(source.path(), &[357, 701]).await?;
    multi::write_model(source.path(), &model).await?;
    let path = source.path().join("sample.torrent");
    fs::write(&path, torrent.encode()?).await?;
    let host = origin(source.path(), false).await?;
    let engine = Engine::new(library.path().into(), host.clone().with_modelscope(&host))?;

    let lookup = json!({"kind":"lookup","repo":"https://www.modelscope.ai/models/other/model","revision":"main"});
    let preview = command(&engine, lookup).await?;
    assert_eq!(preview["preview"]["torrent_files"], json!([]));
    assert_eq!(
        preview["preview"]["webseeds"],
        json!([
            {"name":"Hugging Face","url":"https://huggingface.co/other/model/resolve/"},
            {"name":"HF-Mirror","url":"https://hf-mirror.com/other/model/resolve/"},
            {"name":"ModelScope","url":"https://www.modelscope.ai/models/other/model/resolve/"}
        ])
    );

    let imported = command(&engine, json!({"kind":"import","path":path})).await?;
    assert_eq!(
        imported["preview"]["webseeds"],
        json!([
            {"name":"Hugging Face","url":"https://huggingface.co/test/model/resolve/"},
            {"name":"HF-Mirror","url":"https://hf-mirror.com/test/model/resolve/"},
            {"name":"ModelScope","url":"https://www.modelscope.ai/models/test/model/resolve/"}
        ])
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn same_commit_grows_one_transfer_and_a_new_main_commit_stays_separate() -> Result<()> {
    let source = tempfile::tempdir()?;
    let library = tempfile::tempdir()?;
    let root = tempfile::tempdir()?;
    let (mut model, combined) = fixture(source.path(), &[357, 701]).await?;
    let engine = Engine::new(library.path().into(), origin(source.path(), false).await?)?;
    multi::write_model(source.path(), &model).await?;
    let lookup = json!({"kind":"lookup","repo":model.repo,"revision":"main"});
    command(&engine, lookup.clone()).await?;
    let first =
        json!({"kind":"start","folder":root.path(),"mode":"http","paths":[model.files[1].path]});
    let id = command(&engine, first.clone()).await?["added"].clone();
    assert_eq!(until(&engine, "ready").await?["http"], 701);
    let initial = state(&engine)["rows"][0].clone();
    assert_eq!(initial["job"]["revision"], "main");
    let old_export = Path::new(initial["torrent_file"].as_str().unwrap());
    let original = fs::read(old_export).await?;
    fs::remove_file(source.path().join(&model.files[1].path)).await?;

    // A different spelling and a full revision resolve to the same selection.
    command(
        &engine,
        json!({"kind":"lookup","repo":"Test/Model","revision":model.commit}),
    )
    .await?;
    let other = root.path().join("changed-default");
    let add = json!({"kind":"start","folder":other,"mode":"http","paths":[model.files[0].path]});
    assert_eq!(command(&engine, add).await?["added"], id);
    let p = until(&engine, "ready").await?;
    assert_eq!(p["reused"], 701);
    assert_eq!(p["http"], model.total());
    assert_eq!(p["hash"], hex::encode(combined.hash()?));
    assert!(!other.exists());
    let view = state(&engine);
    assert_eq!(view["rows"].as_array().unwrap().len(), 1);
    let row = &view["rows"][0];
    assert_eq!(row["job"]["snapshot"], json!(model));
    assert_eq!(row["job"]["revision"], "main");
    assert_eq!(fs::read(old_export).await?, original);
    assert_eq!(
        fs::read(row["torrent_file"].as_str().unwrap()).await?,
        combined.encode()?
    );

    // Neither a subset nor the whole set should create another record or
    // overwrite the combined torrent and its traffic counters.
    assert_eq!(command(&engine, first.clone()).await?["rows"], view["rows"]);
    let repeat = json!({"kind":"start","folder":root.path(),"mode":"peers",
        "paths":[model.files[1].path,model.files[0].path]});
    assert_eq!(command(&engine, repeat).await?["rows"], view["rows"]);
    drop(engine);

    let engine = Engine::new(library.path().into(), origin(source.path(), false).await?)?;
    assert_eq!(until(&engine, "ready").await?["http"], 0);
    assert_eq!(state(&engine)["rows"][0]["job"], row["job"]);
    model.commit.replace_range(39.., "b"); // Identical eight-character prefix.
    multi::write_model(source.path(), &model).await?;
    command(&engine, lookup).await?;
    let changed = command(&engine, first.clone()).await?;
    assert_ne!(changed["added"], id);
    assert_eq!(changed["rows"].as_array().unwrap().len(), 2);
    assert_eq!(until(&engine, "ready").await?["http"], 0);
    assert_eq!(
        fs::read_to_string(Path::new(row["job"]["dir"].as_str().unwrap()).join("refs/main"))
            .await?,
        model.commit
    );
    command(
        &engine,
        json!({"kind":"lookup","repo":"other/model","revision":"main"}),
    )
    .await?;
    let third =
        json!({"kind":"start","folder":root.path(),"mode":"http","paths":[model.files[0].path]});
    assert_eq!(
        command(&engine, third).await?["rows"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    until(&engine, "ready").await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn imported_subset_uses_its_own_swarm_within_the_existing_transfer() -> Result<()> {
    let source = tempfile::tempdir()?;
    let root = tempfile::tempdir()?;
    let library = tempfile::tempdir()?;
    let (model, combined) = fixture(source.path(), &[250, PIECE + 123]).await?;
    multi::write_model(source.path(), &model).await?;
    let subset = model.select(&[model.files[1].path.clone()])?;
    let torrent = Torrent::verify(&subset, source.path(), |_| {}).await?;
    let import = source.path().join("second.torrent");
    fs::write(&import, torrent.encode()?).await?;
    let seed = Swarm::open(
        &Hub::new()?,
        &subset,
        &torrent,
        &test_files(&subset, source.path(), true)?,
        Role::Seed,
        Network::default(),
    )
    .await?;
    let engine = Engine::new(library.path().into(), origin(source.path(), false).await?)?;
    command(
        &engine,
        json!({"kind":"lookup","repo":model.repo,"revision":"main"}),
    )
    .await?;
    let first =
        json!({"kind":"start","folder":root.path(),"mode":"http","paths":[model.files[0].path]});
    let id = command(&engine, first).await?["added"].clone();
    until(&engine, "ready").await?;
    let repo = repository(&root.path().canonicalize()?, &model, None)?;
    // The larger swarm has no seeder. Explicitly importing the smaller one
    // should still work and its info hash must not leak into the final export.
    fs::write(repo.join("torrents/whole.torrent"), combined.encode()?).await?;
    command(&engine, json!({"kind":"import","path":import})).await?;
    let second = json!({"kind":"start","folder":root.path(),"mode":"peers",
        "paths":[model.files[1].path],"peer":seed.address().to_string()});
    assert_eq!(command(&engine, second).await?["added"], id);
    let p = until(&engine, "ready").await?;
    assert_eq!(p["http"], 250);
    assert_eq!(p["bt"], subset.total());
    assert_eq!(p["hash"], hex::encode(combined.hash()?));
    drop(engine);
    drop(seed);
    let engine = Engine::new(library.path().into(), Hub::at("http://127.0.0.1:1/")?)?;
    assert_eq!(until(&engine, "ready").await?["hash"], p["hash"]);
    assert_eq!(state(&engine)["rows"].as_array().unwrap().len(), 1);
    engine.send(&json!({"kind":"remove","id":id}).to_string());
    until(&engine, "removed").await?;
    assert_eq!(fs::read(import).await?, torrent.encode()?);
    assert_eq!(library.path().read_dir()?.count(), 0);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn saved_selections_are_consolidated_before_restore_and_stay_removed() -> Result<()> {
    let source = tempfile::tempdir()?;
    let root = tempfile::tempdir()?;
    let library = tempfile::tempdir()?;
    let (model, combined) = fixture(source.path(), &[512, 328]).await?;
    let hub = origin(source.path(), false).await?;
    let other = tempfile::tempdir()?;
    let mut exports = vec![];
    for (file, folder) in model.files.iter().zip([&root, &other]) {
        let repo = repository(&folder.path().canonicalize()?, &model, None)?;
        let mut job = test_job(
            model.select(std::slice::from_ref(&file.path))?,
            &repo,
            Mode::Http,
        );
        job.shared = true;
        job.run(&hub, library.path(), Meter::default()).await?;
        exports.push(job.torrent_file());
        let record = library.path().join(format!("{}.json", job.id));
        fs::write(&record, serde_json::to_vec(&job)?).await?;
        assert_eq!(read_job(&record)?.id, job.id);
    }
    let open = || Engine::new(library.path().into(), Hub::at("http://127.0.0.1:1/")?);
    for _ in 0..2 {
        let engine = open()?;
        let p = until(&engine, "ready").await?;
        assert_eq!(p["hash"], hex::encode(combined.hash()?));
        assert_eq!(p["http"], 0);
        let view = state(&engine);
        assert_eq!(view["rows"].as_array().unwrap().len(), 1);
        assert_eq!(view["rows"][0]["job"]["snapshot"], json!(model));
    }
    assert!(exports.iter().all(|p| p.is_file()));
    let engine = open()?;
    until(&engine, "ready").await?;
    let id = state(&engine)["rows"][0]["job"]["id"].clone();
    engine.send(&json!({"kind":"remove","id":id}).to_string());
    until(&engine, "removed").await?;
    drop(engine);
    let engine = open()?;
    // A command reply establishes that the actor finished restoring records.
    engine.send(r#"{"kind":"read_trackers","id":"restore"}"#);
    timeout(Duration::from_secs(3), async {
        loop {
            let view = state(&engine);
            if !view["settings_reply"].is_null() {
                assert_eq!(view["rows"], json!([]));
                break;
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn adding_files_to_a_running_transfer_releases_the_previous_worker() -> Result<()> {
    let source = tempfile::tempdir()?;
    let root = tempfile::tempdir()?;
    let library = tempfile::tempdir()?;
    let (model, combined) = fixture(source.path(), &[1144, 2049]).await?;
    multi::write_model(source.path(), &model).await?;
    let first = model.select(&[model.files[0].path.clone()])?;
    let torrent = Torrent::verify(&first, source.path(), |_| {}).await?;
    let import = source.path().join("first.torrent");
    fs::write(&import, torrent.encode()?).await?;
    let engine = Engine::new(library.path().into(), origin(source.path(), false).await?)?;
    command(&engine, json!({"kind":"import","path":import})).await?;
    let start =
        json!({"kind":"start","folder":root.path(),"mode":"peers","paths":[model.files[0].path]});
    let id = command(&engine, start).await?["added"].clone();
    until(&engine, "downloading").await?;
    command(
        &engine,
        json!({"kind":"lookup","repo":model.repo,"revision":"main"}),
    )
    .await?;
    let duplicate =
        json!({"kind":"start","folder":root.path(),"mode":"http","paths":[model.files[0].path]});
    let unchanged = command(&engine, duplicate).await?;
    assert_eq!(unchanged["added"], id);
    assert_eq!(unchanged["rows"][0]["job"]["mode"], "peers");
    let add = json!({"kind":"start","folder":root.path(),"mode":"http",
        "paths":[model.files[0].path,model.files[1].path]});
    let updated = command(&engine, add).await?;
    assert_eq!(updated["added"], id);
    assert_eq!(updated["rows"].as_array().unwrap().len(), 1);
    let p = until(&engine, "ready").await?;
    assert_eq!(p["hash"], hex::encode(combined.hash()?));
    assert_eq!(p["http"], model.total());
    assert_eq!(p["bt"], 0);
    assert_eq!(fs::read(import).await?, torrent.encode()?);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn retry_over_https_keeps_subset_metadata_separate_on_restart() -> Result<()> {
    let source = tempfile::tempdir()?;
    let root = tempfile::tempdir()?;
    let library = tempfile::tempdir()?;
    let (model, combined) = fixture(source.path(), &[1090, 2189]).await?;
    multi::write_model(source.path(), &model).await?;
    let engine = Engine::new(library.path().into(), origin(source.path(), false).await?)?;
    command(
        &engine,
        json!({"kind":"lookup","repo":model.repo,"revision":"main"}),
    )
    .await?;
    let first =
        json!({"kind":"start","folder":root.path(),"mode":"http","paths":[model.files[0].path]});
    let id = command(&engine, first).await?["added"].clone();
    until(&engine, "ready").await?;
    let added = model.select(&[model.files[1].path.clone()])?;
    let import = source.path().join("second.torrent");
    let subset = Torrent::verify(&added, source.path(), |_| {}).await?;
    fs::write(&import, subset.encode()?).await?;
    command(&engine, json!({"kind":"import","path":import})).await?;
    let mut start =
        json!({"kind":"start","folder":root.path(),"mode":"peers","paths":[model.files[1].path]});
    assert_eq!(command(&engine, start.clone()).await?["added"], id);
    until(&engine, "downloading").await?;
    engine.send(&json!({"kind":"pause","id":id}).to_string());
    until(&engine, "paused").await?;
    start["mode"] = json!("http");
    assert_eq!(command(&engine, start).await?["added"], id);
    let hash = hex::encode(combined.hash()?);
    assert_eq!(until(&engine, "ready").await?["hash"], hash);
    drop(engine);

    let engine = Engine::new(library.path().into(), Hub::at("http://127.0.0.1:1/")?)?;
    assert_eq!(until(&engine, "ready").await?["hash"], hash);
    assert_eq!(state(&engine)["rows"].as_array().unwrap().len(), 1);
    assert_eq!(fs::read(import).await?, subset.encode()?);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn restore_recovers_a_matching_ref_and_keeps_it_after_the_branch_moves() -> Result<()> {
    let source = tempfile::tempdir()?;
    let root = tempfile::tempdir()?;
    let library = tempfile::tempdir()?;
    let (model, _) = fixture(source.path(), &[300]).await?;
    let repo = repository(&root.path().canonicalize()?, &model, Some("release/fp16"))?;
    let mut job = test_job(model, &repo, Mode::Http);
    job.shared = true;
    job.paused = true;
    let path = library.path().join(format!("{}.json", job.id));
    fs::write(&path, serde_json::to_vec(&job)?).await?;
    let refs = repo.join("refs");
    let other_commit = "d".repeat(40);
    fs::write(refs.join("main"), &other_commit).await?;
    std::os::unix::fs::symlink("release/fp16", refs.join("linked"))?;
    for _ in 0..2 {
        let engine = Engine::new(library.path().into(), Hub::at("http://127.0.0.1:1/")?)?;
        until(&engine, "paused").await?;
        assert_eq!(state(&engine)["rows"][0]["job"]["revision"], "release/fp16");
        assert_eq!(read_job(&path)?.revision.as_deref(), Some("release/fp16"));
        drop(engine);
        fs::write(refs.join("release/fp16"), &other_commit).await?;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_named_lookup_adds_a_label_to_a_pinned_transfer_without_restarting() -> Result<()> {
    let source = tempfile::tempdir()?;
    let root = tempfile::tempdir()?;
    let library = tempfile::tempdir()?;
    let (model, _) = fixture(source.path(), &[480]).await?;
    multi::write_model(source.path(), &model).await?;
    let engine = Engine::new(library.path().into(), origin(source.path(), false).await?)?;
    command(
        &engine,
        json!({"kind":"lookup","repo":model.repo,"revision":model.commit}),
    )
    .await?;
    let start =
        json!({"kind":"start","folder":root.path(),"mode":"http","paths":[model.files[0].path]});
    let first = command(&engine, start.clone()).await?;
    assert!(first["rows"][0]["job"]["revision"].is_null());
    let before = until(&engine, "ready").await?;
    command(
        &engine,
        json!({"kind":"lookup","repo":model.repo,"revision":"release/v2"}),
    )
    .await?;
    let updated = command(&engine, start).await?;
    assert_eq!(updated["added"], first["added"]);
    assert_eq!(updated["rows"][0]["job"]["revision"], "release/v2");
    assert_eq!(updated["rows"][0]["progress"], before);
    Ok(())
}
