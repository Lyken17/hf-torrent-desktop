# HF Torrent

用 macOS 原生窗口选择 Hugging Face 模型权重，下载后生成带 HTTP WebSeed 的 BitTorrent v1 种子。Rust 负责访问 Hub、传输、校验和持久化，SwiftUI / AppKit 负责窗口、文件选择器、分享面板和菜单栏。运行时无需另装下载器。

## 直接试用 OPT-125M

1. 打开 `dist/HF Torrent.app`。当前构建适用于 Apple Silicon 和 macOS 14 或以上版本，采用本地临时签名，未做 Apple 公证。
2. 默认查询 `facebook/opt-125m` 的 `main`，选择 `pytorch_model.bin`。也可以按 ⌘O 打开 [示例种子](samples/opt-125m.torrent)，固定使用测试过的提交。
3. 选择“混合下载”，核对保存路径，单击“开始下载”。没有其他节点时，WebSeed 可以独立提供全部分片。
4. SHA-256 校验通过后，在详情中点“导出种子…”或系统分享按钮。对方导入这个文件即可加入相同的 BT 网络。做种时请保留原始文件和目录结构。

内置种子只包含元数据。它对应 [OPT-125M 的 PyTorch 权重](https://huggingface.co/facebook/opt-125m/blob/27dcfa74d334bc871f3234de431e71c6eeba5dd6/pytorch_model.bin)，大小为 250,540,281 字节，分为 60 片。

| 校验项 | 值 |
| --- | --- |
| Hub 提交 | `27dcfa74d334bc871f3234de431e71c6eeba5dd6` |
| SHA-256 | `2d74da6615135c58cf3cf9ad4cb11e7c613ff9e55fe658a47ab83b6c8d1174a9` |
| BT Info Hash | `2ae3c812091737d99c461f9604ddf21200f62800` |

## 下载其他权重

输入模型 ID 和分支、标签或完整提交，点“读取文件”。可按名称筛选并多选，例如选择同一格式的全部 safetensors 分片。文件清单来自公开 Hub API，支持带 LFS SHA-256 的常见权重格式。仅下载所选权重。需要本地加载模型时，请另行准备配置、词表等文件。

| 方式 | 适用场景 |
| --- | --- |
| HTTP(S) | 首位分享者直接从 Hugging Face 下载。支持按实际文件长度续传。 |
| 混合下载 | 导入已有种子，先连接 BT 节点，随后允许 WebSeed 同时补充分片。 |
| 仅 BT | 权重只从其他 BT 节点获取。找不到节点时可在任务菜单中启用 WebSeed。 |

一个种子对应固定提交下的一组确定文件。除了示例模型，其他文件组合第一次使用 BT 需要导入对应的 HF Torrent 种子。应用不依赖公共种子目录。导入时仍会通过 HTTPS 请求 Hub 的小型元数据以核对文件路径、长度和 SHA-256。支持本应用生成的 4 MiB 多文件种子，不接受任意第三方种子、磁力链接、私有或需授权的模型。BT 使用 TCP/IPv4，不包含浏览器 WebRTC 协议。

## 设置

点左下角齿轮，或按 `⌘,` 打开设置。修改后点「保存更改」，运行中的任务会应用新设置。

- **最大上传时间**默认不限。开启后可选择秒、分钟、小时或天。每个任务分别累计做种时间，包括在线等待节点的时间，暂停和退出期间不累计。缩短时限会作用于当前任务。到时自动停止做种，文件和种子仍然保留。手动点击「开始做种」会从零开始计时。
- **从网页添加**可输入 HTTP(S) 网址，或从常用来源选择上游清单及镜像。支持每行一个地址的 UTF-8 文本，以及网页中的 UDP 地址和 HTTP(S) announce 链接。每次读取最多 1 MiB，导入后保留本地副本。
- **手动添加**可一次粘贴多行。两种方式都先检查地址、过滤重复项并预览，再添加到列表。支持搜索、编辑、多选移除和恢复内置清单。最多保存 512 个地址。清空列表后，开启自动发现的任务仍可通过 DHT 和局域网发现节点。
- 设置保存在 `~/Library/Application Support/HF Torrent/Jobs/settings.json`。每个任务的 `.time` 文件记录累计时长和到期状态。运行期间每 15 秒保存一次，暂停、停止和正常退出时也会保存。意外断电或强制退出可能丢失最后几秒的计时。

## 全局 Tracker 和节点发现

所有任务共用设置中的一份列表。保存后，应用会把每个地址写入所有任务的缓存种子和分享种子，包括暂停、已完成和关闭自动发现的任务。移除地址也会全局生效。新下载、导入和恢复的任务始终使用当前列表。修改只影响应用管理的副本，原始导入文件和先前另存或分享出去的副本保持原样。

应用内置 [ngosang/trackerslist 的 trackers_all](https://raw.githubusercontent.com/ngosang/trackerslist/master/trackers_all.txt) [快照](resources/trackerslist/trackers_all.txt)，含 91 个不同地址，分别为 58 个 UDP、18 个 HTTP 和 15 个 HTTPS。清单随应用版本更新。[来源和校验值](resources/trackerslist/SOURCE.txt)及[上游许可](resources/trackerslist/LICENSE)随应用分发。

默认开启自动发现。仅 BT 下载、混合下载及校验后的持续做种都用这份清单查找或公布节点。Tracker 交换节点地址，权重数据在节点之间传输。混合模式也可通过 Hugging Face WebSeed 下载。纯 HTTP(S) 下载只访问源站，启用做种后才会使用 Tracker。Tracker 数量代表配置的地址数，实际可达性取决于网络、服务状态和节点端口。

任务详情中「已连接节点」右侧的「Tracker 响应」显示最近一次通告成功的地址数和本任务启用的地址总数。点击数字查看每个地址的最近响应时间、返回节点数或失败原因，可按成功、等待、失败状态或地址筛选。成功响应可能返回零个节点。不同 Tracker 返回的节点可能重复，实际的 BT 连接数请看「已连接节点」。

应用导出的种子通过 [BEP 12](https://www.bittorrent.org/beps/bep_0012.html) 的 `announce-list` 携带当前清单，并保留首个地址作为 `announce`。导入或恢复时统一使用设置里的清单，忽略种子自带的陌生 Tracker。保存更改后会更新任务目录中已校验的种子，Info Hash 保持不变。关闭自动发现后，应用不会联系 Tracker，导出文件仍带有清单。请勿加入包含私人访问令牌的地址。

## 做种和数据位置

- 默认启用校验后做种。可在下载前取消勾选，或在任务详情随时停止、重新开始。关闭主窗口时菜单栏保持运行，退出整个应用或电脑睡眠时停止传输。重新启动应用会恢复此前运行的任务，已暂停的任务保持暂停。
- 使用 BT 时，其他节点和 Tracker 可能看到你的 IP 地址及种子标识。请确认对所选权重有再分发权限。只想直连 Hub 时选择 HTTP(S) 并取消做种。
- 默认启用 Tracker、DHT 和局域网发现。详情中可复制做种端的 TCP 端口，接收端可在“节点设置”输入可达的 `IPv4:端口`。跨网络连接取决于防火墙和 NAT。端口可能在重启后改变。关闭自动发现时，应用只在本机回环地址监听，接收端仍能向手工指定的节点发起连接。
- 下载目录默认为 `~/Downloads/HF Torrent/`。每个任务有独立目录，内含 `weights/` 和可分享的 `.torrent`。未校验的数据写入 `.partial/`。移除任务只清除记录并停止传输，保留磁盘文件。
- 任务记录和导入种子保存在 `~/Library/Application Support/HF Torrent/Jobs/`。流量按应用本次运行累计，重启后重新统计。混合模式可能存在重复请求，传输量与已校验的文件大小有时不同。

## 构建

需要 Rust 稳定版、Cargo 和带 SwiftUI SDK 的 Xcode 或 Command Line Tools。本机验证使用 Rust 1.98、Swift 6.3.3。构建脚本优先使用当前 Apple 工具链配套的 SDK。

```sh
./scripts/build.sh
open "dist/HF Torrent.app"
```

脚本编译 Rust 静态库并链接到 SwiftUI 程序，同时构建本机架构的 ZIP。发布到其他设备前可自行使用 Developer ID 签名并公证。

## 验证

先加载构建环境。常规 Rust 测试使用本地 HTTP 和隔离的 BT 会话，覆盖续传、分片边界、坏数据、路径检查、重启恢复、混合来源和连续做种。Tracker 测试用 91 个回环地址模拟清单，只有最后一项返回做种者。测试会检查双方的全部通告，并在禁用 DHT、局域网发现、直连和 WebSeed 的条件下验证 BT 传输。

```sh
source scripts/env.sh
cargo fmt --check
cargo clippy --release --locked --all-targets -- -D warnings
cargo test --release --locked
```

以下测试会实际请求 Hugging Face。首次运行 `opt_http` 下载约 250 MB 至 `target/opt-125m/`，之后会复用并重新校验它。WebSeed 测试另取一个完整副本，混合测试消耗部分源站流量。BT 节点限于本机，不向公网发布测试种子。

```sh
cargo test --release --locked opt_http -- --ignored --nocapture
cargo test --release --locked opt_resume_and_create -- --ignored --nocapture
cargo test --release --locked opt_peers -- --ignored --nocapture
cargo test --release --locked opt_tracker_discovery -- --ignored --nocapture
cargo test --release --locked tracker_list_https -- --ignored --nocapture
cargo test --release --locked opt_webseed -- --ignored --nocapture
cargo test --release --locked opt_hybrid -- --ignored --nocapture
./scripts/smoke.sh
```

可选的独立客户端测试需要 Python 3.11+ 和 libtorrent 2.x 的 Python 绑定。它会关闭原生窗口，使用独立接收端读取生成的种子，禁用 WebSeed 和公网发现，验证完整文件的 SHA-256。

```sh
python3 -m pip install --target target/interop --only-binary=:all: libtorrent
PYTHON="$(command -v python3)" PYTHONPATH="$PWD/target/interop" ./scripts/smoke.sh --interop
```

## 实现

- [Tracker 通信模块](vendor/tracker-comms/README.md) 基于 librqbit-tracker-comms 9.1.0，按任务记录真实通告结果。列表变动时保留未改动 Tracker 的通告周期和已建立的 BT 连接。
- [Hub 客户端](src/hub.rs) 固定提交，检查 HTTP Range 和响应长度，拒绝不完整的响应。
- [种子生成](src/metainfo.rs) 参考 [hf-torrent](https://github.com/Lyken17/hf-torrent) 的提交目录布局，按排序后的路径流式计算每个文件的 SHA-256 和跨文件的 BT 分片摘要。种子包含永久的 Hub 地址，临时 CDN 签名链接不会被写进种子。
- [BT 会话](src/swarm.rs) 使用 [librqbit](https://github.com/ikatson/rqbit)。[WebSeed 适配器](src/webseed.rs) 根据 [BEP 19](https://www.bittorrent.org/beps/bep_0019.html) 将分片映射到 HTTP 区间，通过仅本机可达的连接接入同一调度器。HTTP 和真实节点共用分片校验及磁盘写入逻辑。
- [任务执行](src/job.rs) 在全部文件通过 Hub SHA-256 校验后才发布并启用上传。[任务管理](src/engine.rs) 串行处理用户操作，支持暂停、移除和重启恢复。
