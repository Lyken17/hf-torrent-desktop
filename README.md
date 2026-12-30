# HF Torrent _(hf-torrent)_

![HF Torrent assembles pieces from BitTorrent peers, Hugging Face, HF-Mirror and ModelScope, then verifies the weight file.](resources/hf-torrent.svg)

Download model weights from Hugging Face and share them over BitTorrent.

Say you have a model on your Mac and need it on a Linux server. Leave the Mac seeding,
copy the small `.torrent` file to the server and open it with `hf-torrent`. The server can
get pieces from your Mac, other peers, [Hugging Face](https://huggingface.co/),
[HF-Mirror](https://hf-mirror.com/) and [ModelScope](https://www.modelscope.ai/).
With no peers online, the HTTP WebSeeds can supply the whole file.

## Table of Contents

- [Background](#background)
- [Install](#install)
- [Usage](#usage)
- [Contributing](#contributing)

## Background

Two people who ask for `main` a day apart can get different weights. HF Torrent resolves
the revision to a commit and puts that commit and the selected file paths in the torrent.
Anyone who opens it gets the same selection, even after `main` moves. The native
[macOS app](#build-and-run-the-macos-app) and the [CLI](#linux-and-macos-cli) use the same
Rust client to check each file against the SHA-256 digest published by the Hub.

HF Torrent works with public weights that have Git LFS digests. Private and gated models
are unsupported. If you plan to run the model, fetch its configuration, tokenizer and
vocabulary separately.

## Install

### Build and run the macOS app

On macOS 14 or later, install stable Rust with Cargo and Xcode or the Command Line Tools
with a SwiftUI SDK. Build and open the app from the repository root.

```sh
./scripts/build.sh
open "dist/HF Torrent.app"
```

The script also writes a ZIP for your Mac's architecture to `dist/`. The local build uses
an ad hoc signature. For distribution to other Macs, sign with Developer ID and notarize it.

### Linux and macOS CLI

Download the archive for your machine from the
[latest release](https://github.com/Lyken17/hf-torrent-desktop/releases/latest).
Choose `aarch64` for Apple silicon or ARM64 Linux and `x86_64` for Intel or AMD.
Check the archive against `SHA256SUMS`, unpack it into an empty directory and run
`./hf-torrent --help`. Use `./hf-torrent` in the examples if the binary is outside your
`PATH`.

Or build from the repository root with stable Rust, Cargo and a C toolchain
(`build-essential` on Debian or Ubuntu, Command Line Tools on macOS).

```sh
cargo install --locked --path . --bin hf-torrent
hf-torrent --help
```

Cargo normally installs into `~/.cargo/bin`. If you also use the
[Python hf-torrent](https://github.com/Lyken17/hf-torrent), the two commands share a
name and take different options. You can keep both by building this one with
`cargo build --release --locked --bin hf-torrent` and running `./target/release/hf-torrent`.

## Usage

### Try OPT-125M

In the macOS app, open **New Download**, enter `facebook/opt-125m` and click **Load Files**.
Select `pytorch_model.bin`, leave **Hybrid** selected and click **Start Download**.
You can also press **⌘O** to open the [sample torrent](samples/opt-125m.torrent) at a
fixed commit.

Once the file passes verification, use **Export Torrent…** to share it. The app seeds by
default and keeps running in the menu bar when you close the window. Only seed weights you
have permission to redistribute. Peers and trackers can see your IP address and the torrent's
info hash. For a direct download without sharing, choose **HTTPS** and turn off
**Seed after verification**.

On a second machine, copy the exported file to the current directory as `opt.torrent`.
Start the same download from the terminal with `hf-torrent download opt.torrent -o ./models`.

To add the Flax weights, select `flax_model.msgpack` at the same commit in **New Download**
and click **Add to Transfer**. The app [reuses the PyTorch file](#reuse-weights-across-transfers-and-commits)
and downloads just the Flax weights. Both files appear in one transfer.

<details>
<summary>Check the OPT-125M samples</summary>

Both torrents contain metadata only. The [PyTorch file](https://huggingface.co/facebook/opt-125m/blob/27dcfa74d334bc871f3234de431e71c6eeba5dd6/pytorch_model.bin)
is 250,540,281 bytes in 60 pieces. Adding Flax creates a [different torrent](samples/opt-125m-pytorch-flax.torrent)
with its own swarm.

| Check | Expected value |
| --- | --- |
| Hub commit | `27dcfa74d334bc871f3234de431e71c6eeba5dd6` |
| PyTorch SHA-256 | `2d74da6615135c58cf3cf9ad4cb11e7c613ff9e55fe658a47ab83b6c8d1174a9` |
| PyTorch info hash | `2ae3c812091737d99c461f9604ddf21200f62800` |
| PyTorch and Flax info hash | `9f2cd52b44f9fb78fdb8413c9d40bb63aa0c3b1a` |

</details>

### Download other models

Enter a model ID or paste its Hugging Face or ModelScope page URL. For example,
`Qwen/Qwen3-ASR-0.6B`, its [Hugging Face page](https://huggingface.co/Qwen/Qwen3-ASR-0.6B)
and its [ModelScope page](https://www.modelscope.ai/models/Qwen/Qwen3-ASR-0.6B) all use the
same Hugging Face repository and cache. The model must be public on Hugging Face.

**Revision** defaults to `main` when you change models or leave it blank. To pin another
revision, enter a Hugging Face branch, tag or full commit. Click **Load Files** to select
the weights. The CLI accepts the same inputs.

```sh
hf-torrent list https://www.modelscope.ai/models/Qwen/Qwen3-ASR-0.6B
```

### Try a small download

From the command line, list the available weights first. Without filenames or filters,
`download` selects **all listed weights**, which can include several copies of a model in
different formats. These two files together come to less than 1 MiB.

```sh
hf-torrent list hf-internal-testing/tiny-random-bert
hf-torrent download hf-internal-testing/tiny-random-bert onnx/model.onnx pytorch_model.bin \
  --mode https -o ./models --export tiny.torrent
hf-torrent inspect tiny.torrent --json
```

`download` prints the verified snapshot path, torrent path and info hash, then exits.
`inspect` reads the torrent offline. Even in peers-only mode, downloading and seeding
contact the Hub over HTTPS to check file paths, sizes and digests.

### Seed and connect directly

Try both ends of a transfer on one computer. In the first terminal, start a seed and
copy the TCP port it prints. Leave the command running.

```sh
hf-torrent seed tiny.torrent -o ./models --no-discovery
```

In a second terminal in the same directory, replace `PORT` with that number. Use an empty
destination so the receiver has to fetch the weights.

```sh
hf-torrent download tiny.torrent --mode peers --no-discovery \
  --peer 127.0.0.1:PORT -o ./copy --json
```

On the first run, `bt_bytes` should equal the combined file size and `http_bytes` should
be zero. Repeat the command and look for the same total in `reused_bytes`. Press Ctrl+C
in the first terminal to stop seeding.

For a new download, add `--seed` to keep serving after verification, or `--seed-seconds 600`
to serve for ten minutes. The CLI runs in the foreground and leaves the app's transfers
and settings alone.

<details>
<summary>Select files, resume a download or use the CLI in a script</summary>

```sh
hf-torrent list facebook/opt-125m --revision main --json
hf-torrent download facebook/opt-125m -i '*.bin' -i '*.msgpack' -x 'optimizer*' -o ./models
hf-torrent download samples/opt-125m.torrent --mode hybrid -o ./models
```

Pass exact paths or repeat `--include` (`-i`) with quoted, case-sensitive globs. They match
across directories. `--exclude` (`-x`) wins. `--revision` (`-r`) accepts a branch, tag or
full commit and defaults to `main`. A local HF Torrent file fixes the whole selection.
`list FILE.torrent` checks it against the Hub and shows the SHA-256 digests.

Each `--export` writes the current selection to an existing directory and refuses to replace
a different file. `seed` checks the cached files and fails if any are missing or corrupt.
Both `seed` and `download` start the `--seed-seconds` timer after verification.

Progress goes to stderr. Use `--quiet` to hide it. With `--json`, stdout holds a single
result including `weights_dir`, `torrent_file`, `info_hash`, files and byte counts.
A seed also reports `port` when ready. Errors go to stderr with a nonzero exit code.

Ctrl+C exits with 130 and SIGTERM with 143. To resume, repeat the command with the same
`-o` directory and commit. Use a full commit or the same torrent if the branch may move.

</details>

### Download modes

| Mode | CLI flag | Where the weights come from |
| --- | --- | --- |
| Hybrid (default) | `--mode hybrid` | Peers get a head start. Hugging Face, HF-Mirror and matching ModelScope files fill gaps. |
| HTTPS | `--mode https` | Hugging Face only. Use this to make the first torrent for a selection. |
| BitTorrent Only | `--mode peers` | Peers supply all missing data. Each missing file needs a matching torrent and a reachable seeder. |

In **Hybrid**, the app lists candidate WebSeeds under **Download Mode**. For a model
with an `owner/name` ID, HF Torrent checks the same repository on ModelScope at download
time. It uses a file only if its path, size and SHA-256 match the selected Hugging Face
revision. Without a torrent, Hugging Face and ModelScope can download different ranges
of a matching file in parallel. If there’s no match, Hugging Face supplies the file.
HTTPS and BitTorrent Only skip ModelScope.

Open a transfer to see the peer and HTTP totals. **HTTP sources** shows each site's share.
In the CLI's JSON output, `http_bytes` includes `hf_mirror_bytes` and `modelscope_bytes`.

<details>
<summary>How HF Torrent finds a torrent and fills in missing pieces</summary>

HF Torrent looks for an exact match in the bundled samples and the selected cache, then for
torrents covering parts of the selection. The app also checks managed transfers and imports.
Repository, commit, paths and sizes must match. The app uses one swarm at a time and combines
progress in one transfer. There is no public torrent index. If **BitTorrent Only** reports a
missing torrent, import a matching one or choose **Enable WebSeed** to switch to Hybrid.

Hybrid rotates torrent pieces across available WebSeeds. If a request fails, a range is
wrong or a piece fails verification, the client tries another source and gives it priority
over the failed site for 30 seconds. Each site sees the paths requested from it. Retries and
overlapping requests can bring the total above the file size. The app resets traffic
counters on restart.

HF Torrent uses its own BitTorrent v1 multi-file layout with 4 MiB pieces. A piece can span
two files. After verification, the client seeds the combined selection if seeding is enabled.
Exports list Hugging Face and HF-Mirror in the [BEP 19](https://www.bittorrent.org/beps/bep_0019.html)
`url-list`. Those URLs use the Hugging Face commit. ModelScope has its own commit history,
so HF Torrent checks its `master` file list and pins each matching file to its ModelScope
revision. This works with older torrents and preserves the info hash. Arbitrary torrents
and magnet links are unsupported.

</details>

### Reuse weights across transfers and commits

Use the same download folder each time. Within a repository, HF Torrent stores a single
copy of each file by SHA-256 digest, even across commits and file renames. The app defaults to
`~/Downloads/HF Torrent/` and the CLI to the current directory. Both follow the Hugging
Face Hub cache layout and leave `~/.cache/huggingface/hub/` alone by default.

<details>
<summary>Snapshots, partial files and older downloads</summary>

```text
models--facebook--opt-125m/
  blobs/<sha256>
  refs/main
  snapshots/<full-commit>/pytorch_model.bin -> ../../blobs/<sha256>
  snapshots/<full-commit>/flax_model.msgpack -> ../../blobs/<sha256>
  torrents/<transfer>.torrent
```

**Show in Finder** opens the completed snapshot. Keep the tree together and treat the files
as read-only. Editing a symbolic link's target changes the contents for every snapshot that
uses it. **On Disk** checks size. Before reuse the client verifies the digest. Concurrent
requests for the same digest wait until the active download finishes or pauses.

The app keeps one transfer per repository and commit. **Pinned** means the branch or tag
is unknown. If `main` moves, click **Load Files** again to start a separate transfer.
Unchecking a file leaves it in the existing transfer. Selecting only files marked **In
Transfer** opens that transfer. Adding files applies the displayed settings, keeps the
counters and seeding timer, and creates a new torrent. Previous exports keep their original
file lists and info hashes.

HTTPS resumes `blobs/<sha256>.incomplete` at the last byte written. BitTorrent can reuse
that prefix and checks pieces in `.partial/`. HTTPS ignores the length of preallocated
BitTorrent files when resuming. For a piece spanning files, a WebSeed request
skips cached data. A peer can send the full piece. The client counts those bytes and
leaves verified files untouched.

On launch the app combines duplicate records in the newest transfer folder and archives
old records as `.merged`. It can reuse verified files from older
`<repo>-<commit prefix>-<transfer suffix>/weights/` directories, using hard links on the
same volume or copies across volumes. Original files stay in place. For an older HTTP
partial with a matching commit prefix, the app copies the prefix, resumes and retries
from scratch if the final digest fails.

</details>

### Settings

On macOS, press **⌘,** to change **Global Trackers** or set a **Seeding Time Limit**.
Click **Save Changes** to apply them to running transfers. Seeding is unlimited by default.

<details>
<summary>Find peers, read tracker responses and connect across machines</summary>

Discovery is on by default for peer downloads and seeding. Trackers, DHT and local network
discovery help peers find each other. The weights travel between peers or come from HTTP
sources. In a transfer, **Trackers** shows successful announces out of enabled trackers.
Click the counts to see response times, returned peers and failures. A tracker can return
zero peers, duplicates or unreachable addresses. **Connected Peers** counts live connections.

For a direct connection, enter the seeder's reachable `IPv4:port` under **Peer Settings**
or pass `--peer IPv4:port` on the CLI. The TCP port can change after a restart. Firewalls
and NAT can block incoming connections. Disabling discovery (`--no-discovery`) turns off
trackers, DHT and LAN discovery and restricts incoming connections to loopback. Outbound
connections to a specified peer still work.

For [WebTorrent](https://github.com/webtorrent/webtorrent) on Node.js, point `--peer` at
the Node listening port. With WebTorrent 3.0.21 this worked in both transfer directions.
Connections initiated by that version with its default handshake timed out in local tests.
Browser WebRTC peers are unsupported.

</details>

<details>
<summary>Edit trackers and manage seeding time</summary>

**Add from Web** reads up to 1 MiB from an HTTP(S) URL. Choose a preset or enter a URL for
a UTF-8 list or a webpage with UDP trackers and HTTP(S) announce links. **Add Manually**
takes one URL per line. Include ports for UDP. Both methods validate and deduplicate entries
before preview. Search, edit, remove or restore up to 512 entries. An empty list still allows
DHT and local discovery when enabled.

The app applies the list to every managed torrent, including imports and paused transfers,
even with discovery off. It ignores unfamiliar trackers in imported files and leaves original
imports and previous exports untouched. In the CLI, repeat `--tracker URL` to replace the
bundled list for that run and its exports. **Keep tokens out of tracker URLs.** Shared
torrents include the full URLs in the [BEP 12](https://www.bittorrent.org/beps/bep_0012.html)
`announce-list` and the first URL in `announce`. Tracker edits preserve the info hash.

Each transfer's timer counts time spent waiting for peers. It stops while paused or while
the app is closed. Shortening the limit applies immediately on save. **Start Seeding** starts
a fresh timer. Quitting the app or putting the Mac to sleep stops transfers. On relaunch,
active transfers resume and paused ones stay paused. Removing a transfer leaves its files
and shareable torrent on disk.

The app stores records, cached torrents, `settings.json` and per-transfer `.time` files in
`~/Library/Application Support/HF Torrent/Jobs/`. It saves timers every 15 seconds and on
pause, stop or normal exit. A forced quit can lose the last interval.

</details>

## Contributing

Run the checks from the repository root on Linux or macOS. The tests use local HTTP
servers and isolated BitTorrent sessions. One test starts 91 loopback trackers and has
only the last one return the seeder.

```sh
cargo fmt --check
cargo clippy --release --locked --all-targets -- -D warnings
cargo test --release --locked
```

Run `./scripts/package-cli.sh` to build `dist/hf-torrent-<host>.tar.gz` with the executable,
sample torrents, README and notices. Cargo remaps local paths in compiled code, and the
packaging scripts check the executables before distribution. Run `python3 tests/check_packages.py`
to check the CLI archive and, on macOS, the app ZIP built by `./scripts/build.sh`.

<details>
<summary>Run the network and interoperability tests</summary>

The [WebTorrent test](tests/webtorrent.mjs) requires Node.js 22 or later. It downloads
about 1 MiB of public weights, transfers them in both directions with discovery and
WebSeeds disabled, and checks the digests.

```sh
cargo build --release --locked --bin hf-torrent
npm install --prefix target/hf-cli-interop webtorrent@3.0.21
node tests/webtorrent.mjs
```

To check ModelScope, compare the same 4 MiB range of a Qwen weight on both sites.

```sh
cargo test --release --locked qwen_asr_modelscope -- --ignored --nocapture
```

Run the OPT tests in order. `opt_http` downloads about 250 MB into `target/opt-125m/`.
`opt_reuse` adds about 250 MB of Flax weights under `target/opt-125m/cache/`.
`opt_multi_hybrid` uses both files with a local seed and two local WebSeeds.
`opt_webseed` fetches a full copy from public WebSeeds and reports each site's
contribution. `opt_hybrid` mixes public WebSeeds with peer traffic. The tracker list
test reads the upstream list. All BitTorrent peers stay on loopback.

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
```

On macOS, `./scripts/smoke.sh` exercises the native app. To download from it with an
independent client, use Python 3.11 or newer and the libtorrent 2.x bindings. This check
closes the app window and verifies the weights with discovery and WebSeeds disabled.
With both fixtures available it checks the combined PyTorch and Flax transfer.

```sh
python3 -m pip install --target target/interop --only-binary=:all: libtorrent
PYTHON="$(command -v python3)" PYTHONPATH="$PWD/target/interop" ./scripts/smoke.sh --interop
```

</details>

<details>
<summary>Find the code and third-party notices</summary>

The [CLI](src/bin/hf-torrent) runs a [foreground transfer](src/foreground.rs). The
[macOS app](macos) uses a [transfer manager](src/engine.rs) that
[merges selections](src/engine/transfers.rs) by commit. The [worker](src/job.rs)
checks the files before publishing a torrent or seeding.

The [Hub client](src/hub.rs) pins revisions and checks HTTP ranges and lengths.
The [cache](src/cache.rs) locks each digest and links snapshots. [Storage](src/storage.rs)
gives swarms read-only access to verified blobs. The [torrent generator](src/metainfo.rs)
hashes files in sorted path order and stores permanent Hub URLs.

[Peer sessions](src/swarm.rs) use [librqbit](https://github.com/ikatson/rqbit). The
[WebSeed adapter](src/webseed.rs) maps pieces to HTTP ranges and feeds them into the same
scheduler over loopback. The [tracker module](vendor/tracker-comms/README.md) reports
each announce and keeps active connections when the list changes.

The [bundled list](resources/trackerslist/trackers_all.txt) contains 91 trackers from
[ngosang/trackerslist](https://raw.githubusercontent.com/ngosang/trackerslist/master/trackers_all.txt)
(58 UDP, 18 HTTP and 15 HTTPS). See the [sources and checksum](resources/trackerslist/SOURCE.txt),
[upstream license](resources/trackerslist/LICENSE) and
[tracker module license](vendor/tracker-comms/LICENSE-APACHE).

</details>
