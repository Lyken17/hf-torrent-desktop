# HF Torrent

HF Torrent downloads and shares public Hugging Face model weights from the **Linux and macOS command line** or the [native macOS app](#build-and-run-the-macos-app). Choose individual files, download them from the Hub or BitTorrent peers, and share a torrent after verification. In Hybrid mode, [Hugging Face](https://huggingface.co/) and [HF-Mirror](https://hf-mirror.com/) can supply missing pieces in parallel, even when no peers are available.

Both interfaces use the same Rust BitTorrent client, SHA-256 verification and repository cache. The CLI runs as a single foreground process. It needs no desktop session, Node.js, Python, or external torrent daemon.

## Linux and macOS CLI

From the repository root, use stable Rust with Cargo and a C toolchain (build-essential on Debian or Ubuntu, Command Line Tools on macOS).

```sh
cargo install --locked --path . --bin hf-torrent
hf-torrent --help
```

Cargo normally installs into `~/.cargo/bin`. To run from the checkout, use `cargo build --release --locked --bin hf-torrent` and `./target/release/hf-torrent`. This also lets you keep a separate installation of the [Python hf-torrent project](https://github.com/Lyken17/hf-torrent), which uses the same command name. The two CLIs have different options and sources for torrent metadata.

### Try a small download

This example lists the public weights, downloads two files totaling less than 1 MiB, and saves a shareable torrent. The final command reads the torrent offline.

```sh
hf-torrent list hf-internal-testing/tiny-random-bert
hf-torrent download hf-internal-testing/tiny-random-bert onnx/model.onnx pytorch_model.bin \
  --mode https -o ./models --export tiny.torrent
hf-torrent inspect tiny.torrent --json
```

`download` prints the verified snapshot path, cached torrent path and info hash, then exits. The default output root is the current directory. Use the same `-o` folder across runs to [reuse verified weights](#reuse-weights-across-transfers-and-commits). Each invocation exports exactly its own selection. It leaves the desktop task list and settings alone. `--export` accepts a path in an existing directory and refuses to replace a different file.

### Select files and sources

```sh
hf-torrent list facebook/opt-125m --revision main --json
hf-torrent download facebook/opt-125m -i '*.bin' -i '*.msgpack' -x 'optimizer*' -o ./models
hf-torrent download samples/opt-125m.torrent --mode hybrid -o ./models
```

- A model ID without filenames or filters selects **all listed weights**, which can include several formats of the same model. Use `list` first. Pass exact paths or repeat `--include` (`-i`) with quoted, case-sensitive globs. Globs match across directories. `--exclude` (`-x`) wins. Use `--revision` (`-r`) to pin a branch, tag or full commit. The default is `main`.
- A local HF Torrent `.torrent` file pins the model, commit and entire file list. Use `list FILE.torrent` to check against Hub metadata and see SHA-256 digests. Only `inspect` is offline. Even `seed` and `--mode peers` check the public Hub metadata before using the files.
- The default `--mode hybrid` searches the bundled samples and the selected cache for matching torrents. It uses peers and both WebSeeds for covered weights and direct HTTPS for the rest. Use `--mode https` for direct Hugging Face downloads, or `--mode peers` to require peers for missing data. A peer download needs matching torrent metadata and may wait for a seeder.
- Progress goes to stderr. Add `--quiet` to suppress it and `--json` for a single machine-readable result on stdout. A successful transfer reports `weights_dir`, `torrent_file`, `info_hash`, files and byte counts. When seeding, it prints the listening `port` as soon as the seed is ready. Errors go to stderr with a nonzero exit code.
- Press Ctrl+C to stop (exit 130). SIGTERM exits with 143. Rerun with the same cache and revision to resume. Use a full commit or the same torrent if a branch may have moved.

### Seed and connect directly

Use `download --seed` to keep serving after verification. Use `seed` to serve weights already in the cache. It fails if a weight is missing or corrupt. Either command accepts `--seed-seconds N` for a time limit starting after verification. On `download` this flag also enables seeding.

To try the small example in two terminals on the same computer, start a local seed and copy the printed TCP port.

```sh
hf-torrent seed tiny.torrent -o ./models --no-discovery
```

In the second terminal, replace `PORT` with that number. Use a fresh destination to see actual peer traffic.

```sh
hf-torrent download tiny.torrent --mode peers --no-discovery --peer 127.0.0.1:PORT -o ./copy
```

Discovery is enabled by default for BitTorrent sessions. Peers and trackers may see your IP address and info hash. Only seed files you may redistribute. `--no-discovery` disables trackers, DHT and LAN discovery, and limits incoming connections to loopback. Outgoing `--peer IPv4:port` connections still work. Repeating `--tracker URL` replaces the bundled tracker list for the invocation and its exports. Keep secrets out of those URLs.

The CLI uses IPv4 TCP. For [WebTorrent](https://github.com/webtorrent/webtorrent) on Node.js, point the CLI's `--peer` at the Node listening port. The [interop test](tests/webtorrent.mjs) verified uploads and downloads with WebTorrent 3.0.21 in this configuration. Connections initiated by that version of WebTorrent with its default handshake timed out in local testing. Browser WebRTC peers are unsupported.

### Package the CLI

`./scripts/package-cli.sh` creates a native `dist/hf-torrent-<host>.tar.gz` containing the standalone executable, sample torrents, README and notices. Extract into a new folder and run `./hf-torrent --help`. The CLI workflow tests Linux and macOS and uploads both archives as build artifacts.

## Build and run the macOS app

The app uses SwiftUI and AppKit for its interface.

You need macOS 14 or later, stable Rust with Cargo, and Xcode or the Command Line Tools with a SwiftUI SDK. The app has been tested on Apple silicon with Rust 1.98 and Swift 6.3.3.

```sh
./scripts/build.sh
open "dist/HF Torrent.app"
```

The build script selects the SDK for the active Apple toolchain, links the Rust static library into the app, and creates a ZIP for the current architecture in `dist/`. The local build uses an ad hoc signature. For distribution to other Macs, sign with Developer ID and notarize the app.

## Try OPT-125M

1. Click **New Download**. The app loads `facebook/opt-125m` at `main` by default. Select `pytorch_model.bin`. To use the exact revision tested here, press **⌘O** and open the [sample torrent](samples/opt-125m.torrent).
2. Select **Hybrid**, check the destination folder, and click **Start Download**.
3. After the app verifies the SHA-256 digest, click **Export Torrent…** or use the share button. Other users can import that file to join the same swarm. Keep the files and folder structure in place while seeding.

The bundled torrents contain only metadata. The single-file example describes the [OPT-125M PyTorch weights](https://huggingface.co/facebook/opt-125m/blob/27dcfa74d334bc871f3234de431e71c6eeba5dd6/pytorch_model.bin), a 250,540,281-byte file split into 60 pieces.

| Check | Expected value |
| --- | --- |
| Hub commit | `27dcfa74d334bc871f3234de431e71c6eeba5dd6` |
| SHA-256 | `2d74da6615135c58cf3cf9ad4cb11e7c613ff9e55fe658a47ab83b6c8d1174a9` |
| BitTorrent info hash | `2ae3c812091737d99c461f9604ddf21200f62800` |

To test a multi-file transfer, select both `pytorch_model.bin` and `flax_model.msgpack` in **New Download**. The app includes a [two-file torrent](samples/opt-125m-pytorch-flax.torrent) for this commit. Its info hash is `9f2cd52b44f9fb78fdb8413c9d40bb63aa0c3b1a`. This selection uses a different swarm from the PyTorch-only sample.

## Download other models

In **New Download**, enter a model ID such as `Qwen/Qwen3.5-0.8B` or paste its Hugging Face page URL `https://huggingface.co/Qwen/Qwen3.5-0.8B` into **Model ID or URL**. Both point to the same model and share the same local cache.

**Revision** defaults to `main` when you change models or leave the field blank. To load a different revision, enter a branch, tag, or full commit ID after choosing the model. Click **Load Files** to filter and select weights, such as all the safetensors shards for a model.

HF Torrent lists public weight files with LFS SHA-256 digests from the Hub API. It downloads only the weights you select. To run the model locally, obtain any required configuration files, tokenizer, or vocabulary separately.

**New Download** offers the same three modes for one file or several. Adding or removing files keeps your selected mode.

| Download mode | How it works |
| --- | --- |
| Hybrid | Give BitTorrent peers a head start, then fetch missing pieces from both WebSeeds. Files without a matching torrent use direct HTTPS from Hugging Face. |
| HTTPS | Download directly from Hugging Face. Interrupted transfers resume from the size of the partial file. Use this mode to create the first torrent for a set of weights. |
| BitTorrent Only | Reuse verified local files and download missing weights exclusively from peers. Each missing file needs a matching torrent. If no peers are available, the transfer waits. |

Both **Hybrid** and **BitTorrent Only** look for an exact torrent first, then for torrents covering separate subsets of the selection. HF Torrent checks bundled samples, exports in the repository cache, and previously managed transfers and imports. Each torrent must match the repository, commit, paths, and file sizes. The app uses one swarm at a time and combines traffic and progress in one transfer.

There is no public torrent index. If **BitTorrent Only** reports a file without a matching torrent, import a matching HF Torrent file and retry. To allow HTTPS downloads, choose **Enable WebSeed** in the transfer menu to switch to Hybrid. All modes retrieve a small amount of metadata from the Hub over HTTPS to check paths, sizes, and SHA-256 digests.

Select **Hybrid** to see the **WebSeeds** for the loaded model under **Download Mode**. Each row shows the provider and the base URL used in exported torrents. Use the copy button to copy the full URL.

Hybrid alternates new WebSeed pieces between Hugging Face and HF-Mirror. Each request uses the same pinned commit. If a request fails, returns an invalid byte range, or fails piece verification, the app retries the piece on the other site and directs new pieces there for 30 seconds. Each site can see the model and file paths requested from it. Choose **HTTPS** to download directly from Hugging Face without contacting the mirror.

After verification the app creates one torrent for the full selection. Its piece hashes follow the combined file order, including pieces that span file boundaries. Seeding uses this combined torrent. Exports include both WebSeeds in the BEP 19 `url-list`. The app also uses both sites for older single-source torrents. Changing the WebSeed list preserves the info hash and the swarm.

HF Torrent supports the BitTorrent v1 multi-file format it generates, with 4 MiB pieces and commit-specific paths. It uses TCP over IPv4 for peer connections. Arbitrary third-party torrents, magnet links, browser WebRTC peers, private models, and gated models are unsupported.

## Add files to an existing transfer

The sidebar and transfer details show the full model ID above the branch or tag, the first six characters of the commit, and the weight file count. **Pinned** appears when no branch or tag is known.

HF Torrent keeps one transfer per model and full commit ID. A branch, tag, or pinned revision that resolves to the same commit uses the same transfer and download folder. If `main` moves to a different commit, click **Load Files** again to start a separate transfer for that revision.

For example, download `pytorch_model.bin` from `facebook/opt-125m`. Open **New Download**, select just `flax_model.msgpack`, and click **Add to Transfer**. The original row now includes both files. Leaving a file unchecked keeps it in the existing transfer. Selecting only files marked **In Transfer** opens the current transfer without restarting a running download or seeder. Paused and failed transfers can be resumed or retried.

Adding files applies the displayed settings to the combined selection. The app rechecks local data, keeps the transfer's traffic counters and seeding timer, and creates a new torrent after verification. Seeding then uses the combined swarm. Previously exported torrents keep their original file lists and info hashes.

On launch, the app combines older duplicate records in the most recent transfer folder. It keeps previous files in place, verifies them before reuse, and archives superseded job records with the `.merged` extension. Files on the same volume can be hard-linked. Files on another volume are copied locally and verified.

## Reuse weights across transfers and commits

Each download folder is a separate cache. Within it, HF Torrent stores each verified SHA-256 digest once per repository. Selecting PyTorch first and then PyTorch plus Flax downloads only the missing Flax weights. A new commit can reuse unchanged weights, even if a file was renamed. Changing the contents of a file creates a new blob and preserves older snapshots.

The desktop app defaults to `~/Downloads/HF Torrent/`. The CLI defaults to the current directory. Both use the Hugging Face Hub layout inside the folder you choose and leave `~/.cache/huggingface/hub/` alone by default.

```text
models--facebook--opt-125m/
  blobs/<sha256>
  refs/main
  snapshots/<full-commit>/pytorch_model.bin -> ../../blobs/<sha256>
  snapshots/<full-commit>/flax_model.msgpack -> ../../blobs/<sha256>
  torrents/<transfer>.torrent
```

**Show in Finder** opens the commit snapshot when the transfer finishes. Files in a snapshot are relative symbolic links. Keep the repository tree together and treat the weights as read-only. Editing a linked file changes the shared contents. The **On Disk** hint uses file size. The transfer checks the SHA-256 digest before reuse and reports verified local bytes separately from network traffic.

- Concurrent requests for the same digest wait for the active download. Pausing that transfer releases the file for another request. Transfers for different commits can seed at the same time.
- The HTTP client resumes `blobs/<sha256>.incomplete` by byte offset. BitTorrent can start with an HTTP partial and rechecks pieces in `.partial/`. HTTP never resumes by the length of a preallocated BitTorrent file. WebSeed reads cached parts of a mixed piece locally. A BitTorrent peer can send a whole 4 MiB piece that spans a file boundary. The app counts the received bytes and keeps the cached file read-only.
- New transfers also check older `<repo>-<commit prefix>-<transfer suffix>/weights/` folders in the selected destination. A verified file is hard-linked into the cache, so the existing path and current seeds keep working. For HTTP, an older partial from the same commit prefix can supply a starting point. The app copies the prefix before resuming and checks the completed file against the Hub digest. If the digest is wrong, it retries from the beginning.

## Settings

Click the gear in the lower-left corner or press **⌘,**. Click **Save Changes** to apply the settings to running transfers.

### Seeding time limit

Seeding is unlimited by default. Turn on **Seeding Time Limit** to set a duration in seconds, minutes, hours, or days. Each transfer has its own timer. Waiting for peers counts toward the limit. The timer stops while a transfer is paused or the app is closed.

Shortening the limit affects active transfers. When a transfer reaches its limit, seeding stops and the files stay on disk. Clicking **Start Seeding** starts a new timer.

### Global trackers

The app writes every tracker in this list to every new and existing torrent it manages. Adding or removing a tracker updates both the cached copy and the shareable torrent, including for paused transfers, completed transfers, and transfers with discovery turned off. Files you originally imported and copies you previously exported or shared remain unchanged.

- **Add from Web** accepts an HTTP(S) URL. Choose a preset source or enter your own. The app reads UTF-8 text lists with one URL per line and extracts UDP URLs and HTTP(S) announce links from webpages. The maximum response size is 1 MiB.
- **Add Manually** accepts one URL per line. Include the port for each UDP tracker.

Both methods validate URLs, remove duplicates, and show a preview. You can search, edit, remove multiple entries, or restore the default list. The app stores up to 512 tracker URLs locally. Clearing the list leaves DHT and local peer discovery available when discovery is enabled.

**Keep private tokens out of tracker URLs.** Shared torrents include the full URLs. The app stores the list in the [BEP 12](https://www.bittorrent.org/beps/bep_0012.html) `announce-list` field and uses the first URL as `announce`. Updating trackers preserves the info hash. Imported and restored transfers use your global settings and ignore unfamiliar trackers in imported files.

The default [bundled list](resources/trackerslist/trackers_all.txt) is a snapshot of [ngosang/trackerslist](https://raw.githubusercontent.com/ngosang/trackerslist/master/trackers_all.txt) with 91 unique URLs (58 UDP, 18 HTTP, and 15 HTTPS). The app includes the [sources and checksum](resources/trackerslist/SOURCE.txt) and the [upstream license](resources/trackerslist/LICENSE). Use **Add from Web** to import newer entries between releases.

## Peer discovery and tracker responses

Automatic discovery is on by default. Hybrid downloads, BitTorrent Only downloads, and seeding use trackers, DHT, and local network discovery. Trackers exchange peer addresses. The weights travel between peers or come from the selected mode’s HTTP sources. HTTP(S) downloads contact trackers only if the app starts seeding afterward.

In the transfer view, **Trackers** sits next to **Connected Peers**. The first number counts trackers whose latest announce succeeded. The second is the number of trackers enabled for that transfer. Click the numbers to inspect response times, peer counts, and failures. Filter by URL or by status. A successful tracker may return zero peers, duplicate peers, or unreachable peers. **Connected Peers** shows the actual connection count.

To connect directly, copy the TCP listening port from the seeding Mac and enter its reachable `IPv4:port` under **Peer Settings** on the receiving Mac. Firewalls and NAT can prevent connections across networks. The listening port can change on restart. With discovery disabled, the app skips tracker requests and listens only on loopback. It can still initiate a connection to a peer you specify.

## Seeding and storage

- **Seed after verification** is on by default. Turn it off before downloading, or stop and restart seeding from the transfer view. Closing the main window keeps the app running in the menu bar. Quitting the app or putting the Mac to sleep stops transfers. On relaunch, active transfers resume and paused transfers stay paused.
- Other peers and trackers may see your IP address and the torrent's info hash. Only share weights you have permission to redistribute. For a direct Hub download without seeding, select **HTTPS** and turn off **Seed after verification**.
- Each transfer has its own shareable `.torrent` file and seeding timer. Removing a transfer stops it and removes its record while keeping the files and torrent on disk. Older `weights/` folders stay on disk when files are added to the shared cache.
- Transfer records, cached torrents, and `settings.json` live in `~/Library/Application Support/HF Torrent/Jobs/`. Each transfer's `.time` file records elapsed seeding time and whether the limit was reached. The app saves the timer every 15 seconds and on pause, stop, or normal exit. A forced quit or power loss may discard the latest interval.
- In Hybrid transfers, **HTTP sources** breaks down the **HTTP(S)** total by site. The Hugging Face count includes direct HTTPS transfers. Retries and overlapping peer requests can increase traffic beyond the verified file size. Counters reset when the app restarts.

## Tests

The CLI tests cover option validation, globs, offline inspection, safe exports, HTTP resume, cache-only seeding, time limits, mismatched torrents and peer-only delivery between isolated caches. Run the following on Linux or macOS.

```sh
cargo fmt --check
cargo clippy --release --locked --all-targets -- -D warnings
cargo test --release --locked
```

The optional CLI interoperability test requires Node.js 22 or later. It downloads about 1 MiB of pinned public weights from the Hub, sends them to WebTorrent and receives them back into a new cache. It checks each file's SHA-256 in both directions with discovery and WebSeeds disabled.

```sh
cargo build --release --locked --bin hf-torrent
npm install --prefix target/hf-cli-interop webtorrent@3.0.21
node tests/webtorrent.mjs
```

The standard Rust tests use local HTTP servers and isolated BitTorrent sessions. They cover transfer merging, commit changes, shared snapshots, concurrent requests, legacy folders, resume, piece boundaries, corrupt data, path validation, restart recovery, mixed sources, continuous seeding, time limits, and global tracker updates. The discovery test simulates 91 loopback trackers. Only the last tracker returns the seeder. The test checks announces from both sides and verifies the transfer with DHT, local discovery, manual peer addresses, and WebSeed disabled.

The following integration tests use the network. Run `opt_http` first to download about 250 MB from Hugging Face into `target/opt-125m/`. Subsequent runs reuse and verify the file. The `opt_reuse` test adds about 250 MB of Flax weights to `target/opt-125m/cache/` on the first run. Run `opt_multi_hybrid` after `opt_reuse` to test the combined selection using a local seeder and two local WebSeeds with real weights. The `opt_webseed` test downloads a complete copy from both public WebSeeds and reports the byte count for each site. The `opt_hybrid` test mixes peer and public WebSeed traffic. The HTTPS tracker-list test reads the upstream list. BitTorrent peers stay on loopback throughout the tests.

```sh
cargo test --release --locked opt_http -- --ignored --nocapture
cargo test --release --locked opt_reuse -- --ignored --nocapture
cargo test --release --locked opt_multi_hybrid -- --ignored --nocapture
cargo test --release --locked opt_resume_and_create -- --ignored --nocapture
cargo test --release --locked opt_peers -- --ignored --nocapture
cargo test --release --locked opt_tracker_discovery -- --ignored --nocapture
cargo test --release --locked tracker_list_https -- --ignored --nocapture
cargo test --release --locked opt_webseed -- --ignored --nocapture
cargo test --release --locked opt_hybrid -- --ignored --nocapture
./scripts/smoke.sh
```

The optional interoperability test requires Python 3.11 or newer and the libtorrent 2.x Python bindings. It closes the native window, downloads from the app with an independent client, and verifies each file's SHA-256 digest. With both OPT-125M fixtures available, it checks the combined PyTorch and Flax transfer. WebSeed and public discovery are disabled.

```sh
python3 -m pip install --target target/interop --only-binary=:all: libtorrent
PYTHON="$(command -v python3)" PYTHONPATH="$PWD/target/interop" ./scripts/smoke.sh --interop
```

## Implementation

- The [CLI](src/bin/hf-torrent) resolves a selection and runs one [foreground transfer](src/foreground.rs) using the same download, verification and seeding code as the app.
- The [Hub client](src/hub.rs) pins revisions to commits, checks HTTP byte ranges and response lengths, and rejects incomplete responses.
- The [repository cache](src/cache.rs) coordinates per-digest locks and publishes snapshot links. The [torrent storage backend](src/storage.rs) gives each swarm read-only access to verified blobs and write access only to missing files.
- The [torrent generator](src/metainfo.rs) follows the commit directory layout used by [hf-torrent](https://github.com/Lyken17/hf-torrent). It streams files in sorted path order to compute per-file SHA-256 digests and BitTorrent piece hashes across file boundaries. Torrents store permanent Hub URLs and omit temporary signed CDN links.
- [BitTorrent sessions](src/swarm.rs) use [librqbit](https://github.com/ikatson/rqbit). The [WebSeed adapter](src/webseed.rs) maps pieces to HTTP ranges following [BEP 19](https://www.bittorrent.org/beps/bep_0019.html). A loopback connection feeds these pieces into the same scheduler, verification, and disk writes as peer downloads.
- The [tracker module](vendor/tracker-comms/README.md) extends librqbit-tracker-comms 9.1.0 to report actual announce results for each transfer. Editing the list preserves existing peer connections and the announce schedules of unchanged trackers.
- The [transfer worker](src/job.rs) publishes the torrent and enables uploads only after all files pass Hub SHA-256 verification. The [transfer manager](src/engine.rs) serializes commands and handles pause, removal, and restart recovery. It [merges selections](src/engine/transfers.rs) by repository and resolved commit.
