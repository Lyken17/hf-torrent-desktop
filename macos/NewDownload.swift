import SwiftUI

struct NewDownload: View {
    @EnvironmentObject var store: Store
    @State private var showNetwork = false
    @State private var filter = ""
    @State private var local = Set<Weight>()

    private var startAction: (title: String, icon: String) {
        guard let row = store.state.matchingTransfer else { return ("Start Download", "arrow.down.circle.fill") }
        if !store.paths.isSubset(of: Set(row.job.snapshot.files.map(\.path))) {
            return ("Add to Transfer", "plus.circle.fill")
        }
        switch row.progress.phase {
        case "paused": return ("Resume Transfer", "play.circle.fill")
        case "failed": return ("Retry Transfer", "arrow.clockwise.circle.fill")
        default: return ("Show Transfer", "arrow.right.circle.fill")
        }
    }

    var body: some View {
        let choosingModel = !store.state.busy && store.state.preview == nil
        VStack(spacing: 0) {
            ScrollView {
                VStack(alignment: .leading, spacing: 22) {
                    HStack {
                        VStack(alignment: .leading, spacing: 6) {
                            Text("New Download").font(.system(size: 26, weight: .bold))
                            Text("Download model weights from Hugging Face").foregroundStyle(.secondary)
                        }
                        Spacer()
                        Button { store.chooseTorrent() } label: {
                            Label("Import Torrent…", systemImage: "doc.badge.plus")
                        }.controlSize(.large).help("Open an HF Torrent file (⌘O)")
                    }
                    HStack(alignment: .bottom, spacing: 12) {
                        VStack(alignment: .leading, spacing: 9) {
                            SectionTitle(title: "Model ID or URL")
                            TextField("owner/model-name or a Hugging Face or ModelScope URL", text: $store.repo)
                                .textFieldStyle(.roundedBorder).onSubmit { store.lookup() }
                        }
                        VStack(alignment: .leading, spacing: 9) {
                            SectionTitle(title: "Revision")
                            TextField("main", text: $store.revision)
                                .textFieldStyle(.roundedBorder).onSubmit { store.lookup() }
                        }.frame(width: 135)
                        Button { store.lookup() } label: {
                            Label("Load Files", systemImage: "magnifyingglass")
                        }.disabled(store.state.busy || store.repo.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                    }.controlSize(.large)

                    if store.state.busy {
                        Card {
                            HStack(spacing: 10) {
                                ProgressView().controlSize(.small)
                                Text("Loading files from Hugging Face…").foregroundStyle(.secondary)
                            }.frame(maxWidth: .infinity).padding(48)
                        }
                    } else if let p = store.state.preview {
                        weights(p)
                        settings(p)
                    } else {
                        ContentUnavailableView {
                            Label("Choose a Model", systemImage: "shippingbox")
                        } description: {
                            Text("""
                            Try **facebook/opt-125m** or **openai/whisper-tiny**.
                            Click **Load Files** or import a .torrent file.
                            """)
                            .lineSpacing(3)
                            .textSelection(.enabled)
                        }
                        .frame(maxWidth: .infinity, maxHeight: .infinity)
                    }
                }
                .padding(.horizontal, 32).padding(.top, 20).padding(.bottom, 24)
                .containerRelativeFrame(choosingModel ? .vertical : [])
            }
            Divider()
            HStack(spacing: 12) {
                VStack(alignment: .leading, spacing: 5) {
                    Text(store.paths.count == 1 ? "1 file selected" : "\(store.paths.count) files selected")
                        .foregroundStyle(.secondary).font(.callout)
                    HStack(spacing: 8) {
                        Text(bytes(store.chosen.reduce(0) { $0 + $1.size })).font(.title3.weight(.semibold))
                        let available = store.chosen.filter(local.contains).reduce(Int64(0)) { $0 + $1.size }
                        if available > 0 {
                            Text("·  \(bytes(available)) on disk").foregroundStyle(.secondary)
                        }
                    }.monospacedDigit()
                }
                Spacer()
                if !store.validSelection && store.state.preview != nil && !store.paths.isEmpty && !store.state.busy {
                    Text("Reload the file list").foregroundStyle(.secondary)
                }
                Button { store.start() } label: {
                    Label(startAction.title, systemImage: startAction.icon)
                        .fontWeight(.semibold).padding(.horizontal, 18)
                }
                .disabled(!store.validSelection || store.submitting)
                .buttonStyle(StartButton())
            }.padding(.horizontal, 32).padding(.vertical, 16)
        }
        .task(id: [store.state.preview?.id ?? "", store.transferFolder.path] +
              store.state.rows.filter { $0.progress.finished }.map(\.id)) {
            local.removeAll()
            guard let preview = store.state.preview else { return }
            let found = await store.localWeights(for: preview.snapshot)
            if !Task.isCancelled { local = found }
        }
        .onChange(of: store.previewID) { _, _ in filter = "" }
    }

    private func weights(_ p: Preview) -> some View {
        let included = Set(store.state.matchingTransfer?.job.snapshot.files.map(\.path) ?? [])
        let files = p.snapshot.files.filter { filter.isEmpty || $0.path.localizedCaseInsensitiveContains(filter) }
        return VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 9) {
                SectionTitle(title: "Weight Files")
                Button { copyText(p.snapshot.commit) } label: {
                    HStack(spacing: 4) {
                        Image(systemName: "point.topleft.down.to.point.bottomright.curvepath")
                        Text(String(p.snapshot.commit.prefix(8))).monospaced()
                    }.foregroundStyle(.secondary).font(.caption)
                }.buttonStyle(.plain).help("Copy commit ID")
                if p.locked { CapsuleLabel(title: "Imported Torrent") }
                Spacer()
                if !p.locked {
                    if p.snapshot.files.count > 5 {
                        TextField("Filter files", text: $filter).textFieldStyle(.roundedBorder).frame(width: 170)
                    }
                    Button("Select All") { store.paths.formUnion(files.map(\.path)) }.buttonStyle(.link)
                    Button("Clear") { store.paths.removeAll() }.buttonStyle(.link)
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
                            if included.contains(file.path) {
                                Text("In Transfer").font(.caption).foregroundStyle(Color.ocean)
                            }
                            if local.contains(file) {
                                Label("On Disk", systemImage: "internaldrive")
                                    .font(.caption).foregroundStyle(Color.ocean)
                                    .help("HF Torrent will verify and reuse the local file if its SHA-256 digest matches.")
                            }
                            Text(file.format).foregroundStyle(.secondary).font(.callout)
                            Text(bytes(file.size)).monospacedDigit().frame(width: 86, alignment: .trailing)
                        }
                        .frame(height: 43).padding(.horizontal, 16)
                        .background(store.paths.contains(file.path) ? Color.ocean.opacity(0.055) : .clear)
                        if file.id != files.last?.id { Divider().padding(.leading, 16) }
                    }
                }
                if files.count > 4 { ScrollView { rows }.frame(height: 176) }
                else if files.isEmpty { Text("No matching files").foregroundStyle(.secondary).padding() }
                else { rows }
            }.clipShape(RoundedRectangle(cornerRadius: 12))
        }
    }

    private func settings(_ preview: Preview) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            SectionTitle(title: "Transfer Settings")
            Card {
                VStack(alignment: .leading, spacing: 9) {
                    HStack {
                        Label("Download Mode", systemImage: "arrow.down.circle")
                        Spacer()
                        Picker("Download Mode", selection: $store.mode) {
                            Text("Hybrid").tag("hybrid")
                            Text("HTTPS").tag("http")
                            Text("BitTorrent Only").tag("peers")
                        }.labelsHidden().pickerStyle(.segmented).fixedSize()
                    }
                    Text(modeDescription).font(.callout).foregroundStyle(.secondary)
                }.padding(.horizontal, 16).padding(.vertical, 13)
                if store.mode == "hybrid" {
                    Divider().padding(.leading, 16)
                    webseedList(preview.webseeds)
                }
                Divider().padding(.leading, 16)
                HStack {
                    Label(store.state.matchingTransfer == nil ? "Save to" : "Transfer folder", systemImage: "folder")
                    Spacer()
                    Text((store.transferFolder.path as NSString).abbreviatingWithTildeInPath)
                        .lineLimit(1).truncationMode(.middle).foregroundStyle(.secondary)
                    if store.state.matchingTransfer == nil {
                        Button("Change…") { store.chooseFolder() }
                    }
                }.padding(.horizontal, 16).frame(height: 46)
                Divider().padding(.leading, 16)
                HStack {
                    Label("Seed after verification", systemImage: "arrow.up.circle")
                    Spacer()
                    Toggle("Keep seeding", isOn: $store.seed).toggleStyle(.switch).labelsHidden().controlSize(.small)
                }.padding(.horizontal, 16).frame(height: 46)
            }
            if store.mode != "http" || store.seed {
                DisclosureGroup(isExpanded: $showNetwork) {
                    VStack(alignment: .leading, spacing: 12) {
                        HStack {
                            Toggle(store.state.trackerCount > 0
                                   ? "Find peers using \(store.state.trackerSummary), DHT, and the local network"
                                   : "Find peers using DHT and the local network", isOn: $store.discovery)
                            Spacer()
                            SettingsLink { Text("Manage Global Trackers…") }
                        }
                        if store.mode != "http" {
                            HStack {
                                Text("Direct Peer")
                                TextField("Optional, e.g. 192.168.1.2:6881", text: $store.peer)
                                    .textFieldStyle(.roundedBorder)
                            }
                        }
                    }.padding(.vertical, 8)
                } label: {
                    Text(store.discovery ? "Peer Settings · Trackers and peers can see your IP. Only share weights you may redistribute." :
                         "Peer Settings · Discovery is off. You can add a peer manually. Seeding is local only.")
                        .font(.callout).foregroundStyle(.secondary)
                }
            }
        }
    }

    private func webseedList(_ seeds: [WebSeedInfo]) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: 24) {
            Label("WebSeeds", systemImage: "globe")
            Grid(alignment: .leading, horizontalSpacing: 14, verticalSpacing: 8) {
                ForEach(seeds, id: \.url) { seed in
                    GridRow {
                        Text(seed.name).fontWeight(.medium).fixedSize()
                        Text(verbatim: seed.url)
                            .foregroundStyle(.secondary).lineLimit(1).truncationMode(.middle)
                            .textSelection(.enabled).help(seed.url)
                            .frame(maxWidth: .infinity, alignment: .leading)
                        Button { copyText(seed.url) } label: { Image(systemName: "doc.on.doc") }
                            .buttonStyle(.plain)
                            .accessibilityLabel("Copy \(seed.name) WebSeed URL")
                            .help("Copy \(seed.name) WebSeed URL")
                    }
                }
            }.font(.callout)
        }.padding(.horizontal, 16).padding(.vertical, 12)
    }

    private var modeDescription: String {
        switch store.mode {
        case "hybrid" where !store.hasTorrent:
            return "Without a torrent, Hugging Face and ModelScope can share the download when file sizes and SHA-256 digests match."
        case "hybrid": return "Try peers first, then WebSeeds. ModelScope is used only when file sizes and SHA-256 digests match."
        case "peers" where !store.hasTorrent:
            return "Each missing file needs a matching torrent. Weights come only from peers, with no HTTPS fallback."
        case "peers": return "Download weights from BitTorrent peers only. The transfer waits until a peer is available."
        default: return "Download weights directly from Hugging Face and create a torrent to share."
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
