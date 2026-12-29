"""Optional cross-client check using a separate libtorrent 2.x receiver."""
import hashlib
import os
from pathlib import Path
import subprocess
import tempfile
import time

import libtorrent as lt

root = Path(os.environ["HF_QA_ROOT"])
ready = root / "listener"
assert not ready.exists()
app = subprocess.Popen(
    ["target/HF Torrent QA.app/Contents/MacOS/HF Torrent", "-ApplePersistenceIgnoreState", "YES"],
    env=dict(os.environ, HF_QA_INTEROP="yes"),
)
try:
    deadline = time.monotonic() + 60
    while not ready.exists():
        assert app.poll() is None, "seeder quit when closing the window"
        assert time.monotonic() < deadline, "no local seeder"
        time.sleep(0.2)
    port, path = ready.read_text().splitlines()
    params = lt.load_torrent_file(path)
    metadata = lt.bdecode(Path(path).read_bytes())
    trackers = Path("resources/trackerslist/trackers_all.txt").read_bytes().split()
    urls = [f"https://{site}/facebook/opt-125m/resolve/" for site in ("huggingface.co", "hf-mirror.com")]
    assert metadata[b"url-list"] == [url.encode() for url in urls]
    assert params.url_seeds == urls
    assert b"httpseeds" not in metadata
    assert metadata[b"announce"] == trackers[0]
    assert metadata[b"announce-list"] == [[url] for url in trackers]
    assert params.trackers == [url.decode() for url in trackers]
    assert len(params.trackers) == 91
    pair = os.environ.get("HF_QA_MULTI") == "yes"
    expected = {"pytorch_model.bin": "2d74da6615135c58cf3cf9ad4cb11e7c613ff9e55fe658a47ab83b6c8d1174a9"}
    if pair:
        expected["flax_model.msgpack"] = "61c60ec52ed43038fff0fbbd68b080c94b0d94b4c8458dbd65965f9b17631c89"
    info_hash = "9f2cd52b44f9fb78fdb8413c9d40bb63aa0c3b1a" if pair else "2ae3c812091737d99c461f9604ddf21200f62800"
    assert str(params.ti.info_hashes().v1) == info_hash
    params.flags |= lt.torrent_flags.override_trackers | lt.torrent_flags.override_web_seeds
    params.trackers = []
    params.tracker_tiers = []
    params.url_seeds = []
    params.flags &= ~(lt.torrent_flags.auto_managed | lt.torrent_flags.paused)
    with tempfile.TemporaryDirectory() as folder:
        params.save_path = folder
        ses = lt.session(dict(enable_dht=False, enable_lsd=False, enable_upnp=False,
                              enable_natpmp=False, listen_interfaces="127.0.0.1:0",
                              outgoing_interfaces="127.0.0.1", enable_outgoing_utp=False))
        handle = ses.add_torrent(params)
        assert not handle.trackers() and not handle.url_seeds()
        handle.connect_peer(("127.0.0.1", int(port)))
        while not handle.status().is_seeding:
            assert app.poll() is None
            assert time.monotonic() < deadline, handle.status().progress
            time.sleep(0.2)
        size = handle.status().total_payload_download
        assert size == (501025722 if pair else 250540281)
        for name, digest in expected.items():
            with (Path(folder) / params.ti.name() / name).open("rb") as weight:
                assert hashlib.file_digest(weight, "sha256").hexdigest() == digest
        print(f"PASS window closed, libtorrent {lt.version}, BT {size}, {len(expected)} verified files")
        ses.remove_torrent(handle)
finally:
    app.terminate()
    app.wait(timeout=10)
