import SwiftUI

struct NewDownload: View {
    @EnvironmentObject var store: Store
    @State private var showNetwork = false
    @State private var filter = ""

    var body: some View {
        VStack(spacing: 0) {
            ScrollView {
                VStack(alignment: .leading, spacing: 22) {
                    HStack {
                        VStack(alignment: .leading, spacing: 6) {
                            Text("新建下载").font(.system(size: 26, weight: .bold))
                            Text("从 Hugging Face 获取模型权重").foregroundStyle(.secondary)
                        }
                        Spacer()
                        Button { store.chooseTorrent() } label: {
                            Label("导入种子…", systemImage: "doc.badge.plus")
                        }.controlSize(.large).help("打开 HF Torrent 文件 (⌘O)")
                    }
                    HStack(alignment: .bottom, spacing: 12) {
                        VStack(alignment: .leading, spacing: 9) {
                            SectionTitle(title: "模型仓库")
                            TextField("组织 / 模型名称", text: $store.repo)
                                .textFieldStyle(.roundedBorder).onSubmit { store.lookup() }
                        }
                        VStack(alignment: .leading, spacing: 9) {
                            SectionTitle(title: "版本")
                            TextField("main", text: $store.revision)
                                .textFieldStyle(.roundedBorder).onSubmit { store.lookup() }
                        }.frame(width: 135)
                        Button { store.lookup() } label: {
                            Label("读取文件", systemImage: "magnifyingglass")
                        }.disabled(store.state.busy || store.repo.isEmpty || store.revision.isEmpty)
                    }.controlSize(.large)

                    if store.state.busy {
                        Card {
                            HStack(spacing: 10) {
                                ProgressView().controlSize(.small)
                                Text("正在读取 Hugging Face 文件清单…").foregroundStyle(.secondary)
                            }.frame(maxWidth: .infinity).padding(48)
                        }
                    } else if let p = store.state.preview {
                        weights(p)
                        settings
                    } else {
                        ContentUnavailableView("选择模型", systemImage: "shippingbox",
                                               description: Text("输入模型 ID 并读取文件，或导入 .torrent 文件。"))
                    }
                }.padding(.horizontal, 32).padding(.top, 20).padding(.bottom, 24)
            }
            Divider()
            HStack(spacing: 12) {
                VStack(alignment: .leading, spacing: 5) {
                    Text("已选 \(store.paths.count) 个文件").foregroundStyle(.secondary).font(.callout)
                    Text(bytes(store.chosen.reduce(0) { $0 + $1.size })).font(.title3.weight(.semibold)).monospacedDigit()
                }
                Spacer()
                if !store.validSelection && store.state.preview != nil && !store.paths.isEmpty && !store.state.busy {
                    Text("请重新读取文件").foregroundStyle(.secondary)
                }
                Button { store.start() } label: {
                    Label("开始下载", systemImage: "arrow.down.circle.fill")
                        .fontWeight(.semibold).padding(.horizontal, 18)
                }
                .disabled(!store.validSelection || store.submitting)
                .buttonStyle(StartButton())
            }.padding(.horizontal, 32).padding(.vertical, 16)
        }
        .onChange(of: store.paths) { _, _ in
            if !store.hasTorrent { store.mode = "http" }
        }
        .onChange(of: store.previewID) { _, _ in filter = "" }
    }

    private func weights(_ p: Preview) -> some View {
        let files = p.snapshot.files.filter { filter.isEmpty || $0.path.localizedCaseInsensitiveContains(filter) }
        return VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 9) {
                SectionTitle(title: "权重文件")
                Button { copyText(p.snapshot.commit) } label: {
                    HStack(spacing: 4) {
                        Image(systemName: "point.topleft.down.to.point.bottomright.curvepath")
                        Text(String(p.snapshot.commit.prefix(8))).monospaced()
                    }.foregroundStyle(.secondary).font(.caption)
                }.buttonStyle(.plain).help("复制提交 ID")
                if p.locked { CapsuleLabel(title: "已导入种子") }
                Spacer()
                if !p.locked {
                    if p.snapshot.files.count > 5 {
                        TextField("筛选文件", text: $filter).textFieldStyle(.roundedBorder).frame(width: 170)
                    }
                    Button("全选") { store.paths.formUnion(files.map(\.path)) }.buttonStyle(.link)
                    Button("清空") { store.paths.removeAll() }.buttonStyle(.link)
                }
            }
            Card {
                let rows = LazyVStack(spacing: 0) {
                    ForEach(files) { file in
                        HStack(spacing: 12) {
                            Toggle(isOn: Binding(get: {store.paths.contains(file.path)}, set: { on in
                                if on { store.paths.insert(file.path) } else { store.paths.remove(file.path) }
                            })) {
                                Text(file.path).lineLimit(1).truncationMode(.middle).help(file.path)
                            }.toggleStyle(.checkbox).disabled(p.locked)
                            Spacer()
                            Text(file.format).foregroundStyle(.secondary).font(.callout)
                            Text(bytes(file.size)).monospacedDigit().frame(width: 86, alignment: .trailing)
                        }
                        .frame(height: 43).padding(.horizontal, 16)
                        .background(store.paths.contains(file.path) ? Color.ocean.opacity(0.055) : .clear)
                        if file.id != files.last?.id { Divider().padding(.leading, 16) }
                    }
                }
                if files.count > 4 { ScrollView { rows }.frame(height: 176) }
                else if files.isEmpty { Text("没有匹配文件").foregroundStyle(.secondary).padding() }
                else { rows }
            }.clipShape(RoundedRectangle(cornerRadius: 12))
        }
    }

    private var settings: some View {
        VStack(alignment: .leading, spacing: 10) {
            SectionTitle(title: "传输设置")
            Card {
                VStack(alignment: .leading, spacing: 9) {
                    HStack {
                        Label("下载方式", systemImage: "arrow.down.circle")
                        Spacer()
                        if store.hasTorrent {
                            Picker("下载方式", selection: $store.mode) {
                                Text("HTTP(S)").tag("http")
                                Text("混合下载").tag("hybrid")
                                Text("仅 BT").tag("peers")
                            }.labelsHidden().pickerStyle(.segmented).fixedSize()
                        } else { CapsuleLabel(title: "HTTP(S)") }
                    }
                    Text(modeDescription).font(.callout).foregroundStyle(.secondary)
                }.padding(.horizontal, 16).padding(.vertical, 13)
                Divider().padding(.leading, 16)
                HStack {
                    Label("保存到", systemImage: "folder")
                    Spacer()
                    Text((store.directory.path as NSString).abbreviatingWithTildeInPath)
                        .lineLimit(1).truncationMode(.middle).foregroundStyle(.secondary)
                    Button("更改…") { store.chooseFolder() }
                }.padding(.horizontal, 16).frame(height: 46)
                Divider().padding(.leading, 16)
                HStack {
                    Label("校验通过后持续做种", systemImage: "arrow.up.circle")
                    Spacer()
                    Toggle("持续做种", isOn: $store.seed).toggleStyle(.switch).labelsHidden().controlSize(.small)
                }.padding(.horizontal, 16).frame(height: 46)
            }
            if store.mode != "http" || store.seed {
                DisclosureGroup(isExpanded: $showNetwork) {
                    VStack(alignment: .leading, spacing: 12) {
                        HStack {
                            Toggle(store.state.trackerCount > 0
                                   ? "通过 \(store.state.trackerCount) 个 Tracker、DHT 和局域网发现节点"
                                   : "通过 DHT 和局域网发现节点", isOn: $store.discovery)
                            Spacer()
                            SettingsLink { Text("管理全局 Tracker…") }
                        }
                        if store.mode != "http" {
                            HStack {
                                Text("直连节点")
                                TextField("可选，例如 192.168.1.2:6881", text: $store.peer)
                                    .textFieldStyle(.roundedBorder)
                            }
                        }
                    }.padding(.vertical, 8)
                } label: {
                    Text(store.discovery ? "节点设置 · Tracker 和其他节点可见你的 IP 地址，请确认有权分享权重。" :
                         "节点设置 · 已关闭自动发现，可指定下载节点，做种仅监听本机。")
                        .font(.callout).foregroundStyle(.secondary)
                }
            }
        }
    }

    private var modeDescription: String {
        if !store.hasTorrent { return "从 Hugging Face 下载并生成种子。已有对应种子时，可导入后使用 BT。" }
        switch store.mode {
        case "hybrid": return "优先连接 BT 节点，同时用 Hugging Face WebSeed 补充分片。"
        case "peers": return "仅从 BT 节点下载权重。没有在线做种者时会等待连接。"
        default: return "直接从 Hugging Face 下载权重，完成后生成可分享的种子。"
        }
    }
}


private struct StartButton: ButtonStyle {
    @Environment(\.isEnabled) var enabled
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .foregroundStyle(.white)
            .padding(.horizontal, 8).frame(height: 38)
            .background(Color(red: 0.015, green: 0.46, blue: 0.45), in: Capsule())
            .brightness(configuration.isPressed ? -0.08 : 0)
            .opacity(enabled ? 1 : 0.45)
            .contentShape(Capsule())
    }
}
