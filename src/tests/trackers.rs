use super::*;
use crate::metainfo::TRACKERS;
use std::collections::HashSet;

#[test]
fn bundled_trackers_are_unique_and_supported() -> Result<()> {
    let urls = TRACKERS
        .iter()
        .map(|url| reqwest::Url::parse(url))
        .collect::<Result<HashSet<_>, _>>()?;
    assert_eq!(urls.len(), TRACKERS.len());
    assert_eq!(urls.len(), 91);
    for (scheme, expected) in [("udp", 58), ("http", 18), ("https", 15)] {
        assert_eq!(
            urls.iter().filter(|url| url.scheme() == scheme).count(),
            expected
        );
    }
    assert!(
        urls.iter()
            .all(|url| url.host().is_some() && url.port_or_known_default().is_some())
    );
    let sample = include_bytes!("../../samples/opt-125m.torrent");
    let torrent = Torrent::parse(sample)?;
    assert_eq!(&torrent.encode()?, sample);
    assert_eq!(
        hex::encode(torrent.hash()?),
        "2ae3c812091737d99c461f9604ddf21200f62800"
    );
    Ok(())
}

#[tokio::test]
async fn restore_upgrades_legacy_export_and_ignores_untrusted_trackers() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (snapshot, mut torrent) = fixture(&dir.path().join("weights"), &[1024]).await?;
    let job = test_job(snapshot, dir.path(), Mode::Peers);
    let bundled = torrent.encode()?;
    torrent.remove_announce_list();
    let legacy = torrent.encode()?;
    assert!(legacy.len() < bundled.len());
    assert_eq!(Torrent::parse(&legacy)?.encode()?, bundled);
    fs::write(job.torrent_file(), legacy).await?;
    job.run(&Hub::new()?, dir.path(), Meter::default()).await?;
    assert_eq!(fs::read(job.torrent_file()).await?, bundled);

    torrent.replace_trackers(vec!["http://127.0.0.1:1234/untrusted".into()]);
    assert_eq!(Torrent::parse(&torrent.encode()?)?.encode()?, bundled);
    torrent.info.pieces[0] ^= 1;
    let unrelated = torrent.encode()?;
    fs::write(job.torrent_file(), &unrelated).await?;
    assert!(
        job.run(&Hub::new()?, dir.path(), Meter::default())
            .await
            .is_err()
    );
    assert_eq!(fs::read(job.torrent_file()).await?, unrelated);
    Ok(())
}

// Each tier has a separate loopback endpoint. Only the last tier returns a peer.
async fn announces(listener: &TcpListener, left: u64, seed: Option<u16>) -> Result<u16> {
    let mut seen = HashSet::new();
    let mut port = None;
    for _ in 0..TRACKERS.len() {
        let (socket, _) = listener.accept().await?;
        let mut reader = BufReader::new(socket);
        let mut line = String::new();
        reader.read_line(&mut line).await?;
        let path = line.split_whitespace().nth(1).unwrap();
        let url = reqwest::Url::parse(&format!("http://localhost{path}"))?;
        let query = |key: &str| url.query_pairs().find(|(name, _)| name == key).unwrap().1;
        assert_eq!(query("left"), left.to_string());
        assert!(!query("info_hash").is_empty());
        let p = query("port").parse::<u16>()?;
        assert_eq!(*port.get_or_insert(p), p);
        assert!(seen.insert(url.path().to_owned()));
        loop {
            line.clear();
            if reader.read_line(&mut line).await? == 0 || line == "\r\n" {
                break;
            }
        }
        let mut body = b"d8:intervali600e5:peers".to_vec();
        if let Some(p) = seed.filter(|_| url.path() == format!("/{}/announce", TRACKERS.len())) {
            body.extend_from_slice(b"6:\x7f\x00\x00\x01");
            body.extend_from_slice(&p.to_be_bytes());
        } else {
            body.extend_from_slice(b"0:");
        }
        body.push(b'e');
        let header = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        reader.get_mut().write_all(header.as_bytes()).await?;
        reader.get_mut().write_all(&body).await?;
    }
    Ok(port.unwrap())
}

async fn via_trackers(model: &Snapshot, mut torrent: Torrent, dir: &Path) -> Result<()> {
    let tracker = TcpListener::bind(("127.0.0.1", 0)).await?;
    let addr = tracker.local_addr()?;
    torrent.replace_trackers(
        (1..=TRACKERS.len())
            .map(|i| format!("http://{addr}/{i}/announce"))
            .collect(),
    );
    let hub = Hub::new()?;
    let out = tempfile::tempdir()?;
    let offline = Swarm::open(
        &hub,
        model,
        &torrent,
        &test_files(model, dir, true)?,
        Role::Seed,
        Network::default(),
    )
    .await?;
    assert!(offline.trackers().is_empty());
    assert!(
        timeout(Duration::from_millis(250), tracker.accept())
            .await
            .is_err()
    );
    drop(offline);

    let options = || -> Result<_> {
        let mut opts = Network {
            public: true,
            peer: None,
        }
        .options();
        opts.dht = None;
        opts.disable_local_service_discovery = true;
        // rqbit otherwise omits the listening port for loopback-only sessions.
        let addr = std::net::TcpListener::bind(("127.0.0.1", 0))?.local_addr()?;
        let listen = opts.listen.as_mut().unwrap();
        listen.listen_addr = addr;
        listen.announce_port = Some(addr.port());
        Ok(opts)
    };
    let seed = Swarm::open_with_options(
        &hub,
        model,
        &torrent,
        &test_files(model, dir, true)?,
        Role::Seed,
        None,
        options()?,
    )
    .await?;
    let port = timeout(Duration::from_secs(10), announces(&tracker, 0, None)).await??;
    assert_eq!(port, seed.address().port());
    let client = Swarm::open_with_options(
        &hub,
        model,
        &torrent,
        &test_files(model, out.path(), false)?,
        Role::Peers,
        None,
        options()?,
    )
    .await?;
    let receiver = timeout(
        Duration::from_secs(10),
        announces(&tracker, model.total(), Some(port)),
    )
    .await??;
    assert_eq!(receiver, client.address().port());
    let stats = wait_download(&client, 30).await?;
    for (swarm, peers) in [(&seed, 0), (&client, 1)] {
        timeout(Duration::from_secs(3), async {
            while swarm.trackers().iter().any(|t| t.report.is_none()) {
                sleep(Duration::from_millis(20)).await;
            }
        })
        .await?;
        let statuses = swarm.trackers();
        assert_eq!(statuses.len(), TRACKERS.len());
        assert!(
            statuses
                .iter()
                .all(|t| t.report.as_ref().unwrap().error.is_none())
        );
        assert_eq!(
            statuses.last().unwrap().report.as_ref().unwrap().peers,
            Some(peers)
        );
    }
    assert_eq!(stats.http, 0);
    assert_eq!(stats.bt, model.total());
    assert!(seed.stats()?.uploaded >= model.total());
    assert_eq!(
        Torrent::verify(model, out.path(), |_| {}).await?.hash()?,
        torrent.hash()?
    );
    println!(
        "{} local trackers per side, {} BT bytes, {} WebSeed bytes",
        TRACKERS.len(),
        stats.bt,
        stats.http
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn tracker_discovery_without_dht_or_initial_peers() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (model, torrent) = fixture(dir.path(), &[PIECE + 1]).await?;
    via_trackers(&model, torrent, dir.path()).await
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "uses the verified OPT-125M from opt_http with loopback trackers"]
async fn opt_tracker_discovery() -> Result<()> {
    let torrent = Torrent::parse(include_bytes!("../../samples/opt-125m.torrent"))?;
    via_trackers(
        &opt(&Hub::new()?).await?,
        torrent,
        Path::new("target/opt-125m"),
    )
    .await
}

use crate::settings::{ImportPreview, Settings};
use tokio::net::UdpSocket;

async fn serve_once(listener: TcpListener, status: &str, body: &str) -> Result<()> {
    let (socket, _) = listener.accept().await?;
    let mut buf = BufReader::new(socket);
    let mut line = String::new();
    loop {
        line.clear();
        if buf.read_line(&mut line).await? == 0 || line == "\r\n" {
            break;
        }
    }
    let reply = format!(
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    buf.get_mut().write_all(reply.as_bytes()).await?;
    Ok(())
}

#[tokio::test]
async fn import_text_and_web_list() -> Result<()> {
    let body = "\u{feff}# comments\r\n udp://localhost:123/announce \r\n\nhttps://Tracker.local:443/announce\nhttps://tracker.local/announce\nudp://missing-port/announce\nfile:///tmp/tracker\nhttps://user:pass@host/announce\n";
    let server = TcpListener::bind(("127.0.0.1", 0)).await?;
    let url = format!("http://{}/trackers.txt", server.local_addr()?);
    tokio::spawn(serve_once(server, "200 OK", body));
    for preview in [
        ImportPreview::parse(body)?,
        ImportPreview::fetch(&url).await?,
    ] {
        assert_eq!(
            preview.trackers,
            [
                "udp://localhost:123/announce",
                "https://Tracker.local:443/announce"
            ]
        );
        assert_eq!(preview.duplicates, 1);
        assert_eq!(preview.skipped, 3);
    }
    assert!(ImportPreview::parse("xxx").is_err());
    assert!(ImportPreview::fetch("file:///tmp/data").await.is_err());
    let server = TcpListener::bind(("127.0.0.1", 0)).await?;
    let page = format!("http://{}/page", server.local_addr()?);
    tokio::spawn(serve_once(
        server,
        "200 OK",
        r#"<a href="https://site.local/about">about</a>
       <a href="https://host.local/announce.php?a=1&amp;b=2">Tracker</a><pre>udp://host.local:77/announce</pre>"#,
    ));
    assert_eq!(
        ImportPreview::fetch(&page).await?.trackers,
        [
            "https://host.local/announce.php?a=1&b=2",
            "udp://host.local:77/announce"
        ]
    );
    Ok(())
}

#[tokio::test]
#[ignore = "reads the upstream tracker list over HTTPS"]
async fn tracker_list_https() -> Result<()> {
    let preview = ImportPreview::fetch(
        "https://raw.githubusercontent.com/ngosang/trackerslist/master/trackers_all.txt",
    )
    .await?;
    assert!(!preview.trackers.is_empty());
    println!(
        "HTTPS tracker list: {} valid entries",
        preview.trackers.len()
    );
    Ok(())
}

async fn udp_tracker(socket: UdpSocket) -> Result<()> {
    let mut bytes = [0u8; 256];
    for action in [0u32, 1] {
        let (n, peer) = socket.recv_from(&mut bytes).await?;
        assert!(n >= 16);
        assert_eq!(&bytes[8..12], &action.to_be_bytes());
        let mut reply = bytes[8..16].to_vec();
        if action == 0 {
            reply.extend_from_slice(&77u64.to_be_bytes());
        } else {
            reply.extend_from_slice(&120u32.to_be_bytes());
            reply.extend_from_slice(&[0; 8]);
        }
        socket.send_to(&reply, peer).await?;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn changing_trackers_keeps_swarm_and_reports_http_failure_and_udp_success() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (snapshot, mut torrent) = fixture(dir.path(), &[256]).await?;
    torrent.replace_trackers(vec![]);
    let mut options = Network::default().options();
    options.disable_trackers = false;
    let mut seed = Swarm::open_with_options(
        &Hub::new()?,
        &snapshot,
        &torrent,
        &test_files(&snapshot, dir.path(), true)?,
        Role::Seed,
        None,
        options,
    )
    .await?;
    let port = seed.address();
    assert!(seed.trackers().is_empty());
    let http = TcpListener::bind(("127.0.0.1", 0)).await?;
    let udp = UdpSocket::bind(("127.0.0.1", 0)).await?;
    let urls = vec![
        format!("http://{}/announce", http.local_addr()?),
        format!("udp://{}/announce", udp.local_addr()?),
    ];
    let http_task = tokio::spawn(serve_once(http, "503 Unavailable", "down"));
    let udp_task = tokio::spawn(udp_tracker(udp));
    torrent.replace_trackers(urls.clone());
    seed.update_trackers(&torrent)?;
    timeout(Duration::from_secs(5), async {
        while seed.trackers().iter().any(|t| t.report.is_none()) {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await?;
    http_task.await??;
    udp_task.await??;
    let statuses = seed.trackers();
    assert_eq!(statuses[0].report.as_ref().unwrap().error, Some("http"));
    assert_eq!(statuses[1].report.as_ref().unwrap().peers, Some(0));
    torrent.replace_trackers(vec![urls[1].clone()]);
    seed.update_trackers(&torrent)?;
    assert_eq!(seed.trackers()[0].report.as_ref().unwrap().peers, Some(0));
    assert_eq!(seed.address(), port);
    assert!(seed.stats()?.finished);
    Ok(())
}

async fn settings_reply(engine: &Engine, command: Value) -> Result<Value> {
    engine.send(&command.to_string());
    Ok(timeout(Duration::from_secs(3), async {
        loop {
            let view: Value = serde_json::from_str(&engine.poll()).unwrap();
            assert!(view["error"].is_null(), "{view}");
            if view["settings_reply"]["id"] == command["id"] {
                return view;
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await?)
}

#[tokio::test(flavor = "multi_thread")]
async fn seed_limit_persists_and_resets_only_on_manual_start() -> Result<()> {
    let library = tempfile::tempdir()?;
    let dir = tempfile::tempdir()?;
    let (model, mut torrent) = fixture(&dir.path().join("weights"), &[4096]).await?;
    let mut job = test_job(model, dir.path(), Mode::Http);
    job.seed = true;
    fs::write(
        library.path().join(format!("{}.json", job.id)),
        serde_json::to_vec(&job)?,
    )
    .await?;
    let open = || Engine::new(library.path().into(), Hub::new()?);
    let engine = open()?;
    let original = until(&engine, "seeding").await?;
    let urls = vec!["udp://127.0.0.1:9999/announce".to_string()];
    let configure = |limit: u64, trackers: &[String]| json!({"kind":"save_settings","id":crate::engine::next_id(),"settings":{"trackers":trackers,"max_upload_seconds":limit}});
    let view = settings_reply(&engine, configure(2, &urls)).await?;
    assert_eq!(view["settings"]["trackers"], json!(urls));
    assert!(view["settings_reply"]["error"].is_null());
    let bad = settings_reply(&engine, configure(1, &["udp://missing".into()])).await?;
    assert!(!bad["settings_reply"]["error"].is_null());
    assert_eq!(Settings::load(library.path())?.max_upload_seconds, 2);
    sleep(Duration::from_millis(940)).await;
    let partial = until(&engine, "seeding").await?;
    assert_eq!(original["port"], partial["port"]);
    assert!(partial["seed_time"]["millis"].as_u64().unwrap() >= 400);
    assert_eq!(partial["trackers"], json!([]));
    torrent.replace_trackers(urls.clone());
    assert_eq!(fs::read(job.torrent_file()).await?, torrent.encode()?);
    engine.checkpoint();
    drop(engine);
    sleep(Duration::from_millis(60)).await;
    let engine = open()?;
    let resumed = until(&engine, "seeding").await?;
    assert!(resumed["seed_time"]["millis"].as_u64() >= partial["seed_time"]["millis"].as_u64());
    let completed = until(&engine, "ready").await?;
    assert_eq!(completed["seed_time"]["expired"], true);
    assert!(completed["port"].is_null());
    drop(engine);
    let engine = open()?;
    assert_eq!(until(&engine, "ready").await?["seed_time"]["expired"], true);
    let view = settings_reply(&engine, configure(0, &[])).await?;
    assert!(view["settings_reply"]["error"].is_null());
    torrent.replace_trackers(vec![]);
    assert_eq!(fs::read(job.torrent_file()).await?, torrent.encode()?);
    engine.send(&json!({"kind":"seed","id":job.id,"enabled":true}).to_string());
    let fresh = until(&engine, "seeding").await?;
    assert_eq!(fresh["seed_time"]["expired"], false);
    assert!(fresh["seed_time"]["millis"].as_u64().unwrap() < 400);
    engine.send(&json!({"kind":"seed","id":job.id,"enabled":false}).to_string());
    until(&engine, "ready").await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn global_list_syncs_all_managed_seeds_including_paused_and_offline() -> Result<()> {
    let library = tempfile::tempdir()?;
    let root = tempfile::tempdir()?;
    let mut tasks = Vec::new();
    for (i, phase) in ["ready", "seeding", "paused", "downloading"]
        .into_iter()
        .enumerate()
    {
        let dir = root.path().join(phase);
        fs::create_dir(&dir).await?;
        let data = if phase == "downloading" {
            root.path().join("remote")
        } else {
            dir.join("weights")
        };
        let (mut model, _) = fixture(&data, &[1024 + i]).await?;
        // Distinct commits keep the four lifecycle states independent.
        model.commit = format!("{i:040x}");
        let mut torrent = Torrent::verify(&model, &data, |_| {}).await?;
        let mode = if phase == "ready" {
            Mode::Http
        } else {
            Mode::Peers
        };
        let mut job = test_job(model, &dir, mode);
        job.paused = phase == "paused";
        job.seed = phase == "seeding";
        fs::write(
            library.path().join(format!("{}.json", job.id)),
            serde_json::to_vec(&job)?,
        )
        .await?;
        let mut copies = Vec::new();
        if mode != Mode::Http {
            copies.push(job.source_file(library.path()));
        }
        if phase != "downloading" {
            copies.push(job.torrent_file());
        }
        torrent.remove_announce_list();
        for path in &copies {
            fs::write(path, torrent.encode()?).await?;
        }
        tasks.push((job.id, phase, torrent, copies));
    }

    let open = || Engine::new(library.path().into(), Hub::new()?);
    let engine = open()?;
    let all_running = |view: &Value| {
        tasks.iter().all(|(id, phase, _, _)| {
            view["rows"].as_array().unwrap().iter().any(|row| {
                row["job"]["id"] == *id
                    && row["progress"]["phase"] == *phase
                    && row["progress"]["trackers"] == json!([])
            })
        })
    };
    timeout(Duration::from_secs(5), async {
        loop {
            let view = serde_json::from_str(&engine.poll()).unwrap();
            if all_running(&view) {
                break;
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await?;
    let verify_files = |urls: &[String]| -> Result<()> {
        for (_, _, original, paths) in &tasks {
            let mut expected = original.clone();
            expected.replace_trackers(urls.to_owned());
            for path in paths {
                // Inspect the actual stored bytes. Parsing an import alone normalizes its trackers.
                let raw = std::fs::read(path)?;
                assert_eq!(
                    raw,
                    expected.encode()?,
                    "stale trackers at {}",
                    path.display()
                );
                assert_eq!(Torrent::parse(&raw)?.hash()?, original.hash()?);
            }
        }
        Ok(())
    };
    verify_files(&Settings::default().trackers)?;
    let urls = vec![
        "udp://127.0.0.1:10101/announce".to_string(),
        "https://two.invalid/announce".to_string(),
        "http://three.invalid/announce".to_string(),
    ];
    for trackers in [&urls[..], &urls[1..], &[], &urls[..]] {
        let cmd = json!({"kind":"save_settings","id":crate::engine::next_id(),
            "settings":{"trackers":trackers,"max_upload_seconds":0}});
        let view = settings_reply(&engine, cmd).await?;
        assert!(view["settings_reply"]["error"].is_null(), "{view}");
        assert!(all_running(&view));
        verify_files(trackers)?;
    }
    drop(engine);
    // Simulate a stale library copy left behind by an older build.
    let (_, _, old, paths) = &tasks[2];
    fs::write(&paths[0], old.encode()?).await?;
    let engine = open()?;
    let view = settings_reply(&engine, json!({"kind":"read_trackers","id":"restored"})).await?;
    assert_eq!(view["settings"]["trackers"], json!(urls));
    verify_files(&urls)?;
    Ok(())
}
