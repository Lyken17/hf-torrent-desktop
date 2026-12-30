use super::*;
use crate::foreground::{Fetch, Request, Settings, read_torrent};
use std::net::{Ipv4Addr, SocketAddrV4};

pub(super) fn request(snapshot: &Snapshot, root: &Path, fetch: Fetch) -> Request {
    Request {
        snapshot: snapshot.clone(),
        revision: Some("main".into()),
        torrent: None,
        directory: root.into(),
        fetch,
        public: false,
        peer: None,
        settings: Settings {
            trackers: vec!["http://127.0.0.1:1/announce".into()],
            max_upload_seconds: 2,
        },
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn foreground_resume_export_seed_and_receive() -> Result<()> {
    let source = tempfile::tempdir()?;
    let root = tempfile::tempdir()?;
    let copy = tempfile::tempdir()?;
    let (model, expected) = fixture(source.path(), &[PIECE - 20, 999]).await?;
    multi::write_model(source.path(), &model).await?;
    let hub = origin(source.path(), false).await?;
    let model = hub.inspect(&model.repo, "main").await?;
    let first = &model.files[0];
    let blobs = root.path().join("models--test--model/blobs");
    fs::create_dir_all(&blobs).await?;
    let prefix = &fs::read(source.path().join(&first.path)).await?[..4096];
    fs::write(blobs.join(format!("{}.incomplete", first.sha256)), prefix).await?;

    let meter = Meter::default();
    let initial = request(&model, root.path(), Fetch::Download(Mode::Hybrid))
        .run(&hub, &meter)
        .await?;
    assert_eq!(
        meter.lock().unwrap().http,
        model.total() - prefix.len() as u64
    );
    let export = initial.torrent_file();
    let torrent = read_torrent(&export).await?;
    assert_eq!(torrent.hash()?, expected.hash()?);
    assert_eq!(torrent.inspect(&hub).await?, model);
    let bytes = fs::read(&export).await?;
    assert_eq!(bytes, initial.torrent().encode()?);
    assert_eq!(
        initial.torrent().trackers().collect::<Vec<_>>(),
        ["http://127.0.0.1:1/announce"]
    );
    let hub = hub.clone().with_modelscope(&hub);
    let mut other = request(&model, root.path(), Fetch::Local);
    other.settings.trackers.clear();
    let other = other.run(&hub, &Meter::default()).await?;
    assert_ne!(other.torrent_file(), export);
    assert_eq!(other.torrent().hash()?, expected.hash()?);
    assert_eq!(fs::read(&export).await?, bytes);

    let mut local = request(&model, root.path(), Fetch::Local);
    local.torrent = Some(torrent.clone());
    let meter = Meter::default();
    let verified = local.run(&hub, &meter).await?;
    assert_eq!(verified.torrent_file(), export);
    assert_eq!(meter.lock().unwrap().reused, model.total());
    let sender = {
        let hub = hub.clone();
        let meter = meter.clone();
        tokio::spawn(async move { verified.seed(&hub, meter).await })
    };
    let port = timeout(Duration::from_secs(5), async {
        loop {
            if let Some(port) = meter.lock().unwrap().port {
                break port;
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await?;
    let mut receiver = request(&model, copy.path(), Fetch::Download(Mode::Peers));
    receiver.peer = Some(SocketAddrV4::new(Ipv4Addr::LOCALHOST, port));
    receiver.torrent = Some(torrent);
    let traffic = Meter::default();
    let received = timeout(Duration::from_secs(10), receiver.run(&hub, &traffic)).await??;
    assert_eq!(traffic.lock().unwrap().http, 0);
    assert_eq!(traffic.lock().unwrap().bt, model.total());
    for f in &model.files {
        assert_eq!(
            fs::read(received.weights_dir().join(&f.path)).await?,
            fs::read(source.path().join(&f.path)).await?
        );
    }
    timeout(Duration::from_secs(5), sender).await???;
    assert!(!source.path().join("scope-hit").exists());
    let state = meter.lock().unwrap();
    assert!(state.seed_time.expired && state.port.is_none());
    assert!(state.uploaded >= model.total());
    Ok(())
}

#[tokio::test]
async fn seeding_never_fetches_payloads_or_accepts_wrong_pieces() -> Result<()> {
    let source = tempfile::tempdir()?;
    let root = tempfile::tempdir()?;
    let (model, mut torrent) = fixture(source.path(), &[4096]).await?;
    let hub = origin(source.path(), false).await?;
    let meter = Meter::default();
    let mut missing = request(&model, root.path(), Fetch::Local);
    missing.torrent = Some(torrent.clone());
    let error = missing.run(&hub, &meter).await.err().unwrap();
    assert!(
        error
            .to_string()
            .contains("Missing or corrupt cached weight")
    );
    assert_eq!(meter.lock().unwrap().http, 0);
    assert_eq!(meter.lock().unwrap().bt, 0);

    // The Hub digest is correct. Mismatched imported piece hashes must
    // still block publication for HTTPS downloads and subsequent seeding.
    torrent.info.pieces[0] ^= 1;
    for fetch in [Fetch::Download(Mode::Http), Fetch::Local] {
        let mut req = request(&model, root.path(), fetch);
        req.torrent = Some(torrent.clone());
        let error = req.run(&hub, &Meter::default()).await.err().unwrap();
        assert!(
            error
                .to_string()
                .contains("do not match the source torrent")
        );
    }
    let repo = root.path().join("models--test--model");
    assert_eq!(repo.join("torrents").read_dir()?.count(), 0);
    assert_eq!(
        repo.join("snapshots")
            .join(&model.commit)
            .read_dir()?
            .count(),
        0
    );
    Ok(())
}
