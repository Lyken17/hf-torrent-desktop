import SwiftUI

struct DetailView: View {
    let row: Transfer
    @EnvironmentObject private var store: Store
    @State private var confirmRemove = false
    @State private var copied = false
    @State private var showingTrackers = false

    private var p: Metrics { row.progress }
    private var model: Snapshot { row.job.snapshot }
    private var speed: Int64 { store.speeds[row.id] ?? 0 }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 22) {
                HStack(spacing: 12) {
                    TransferHeading(job: row.job).textSelection(.enabled)
                    Spacer()
                    controls
                    Menu {
                        if row.job.mode == "peers", !p.finished {
                            Button("Enable WebSeed") { store.send("use_webseed", ["id": row.id]) }
                        }
                        Button("Show in Finder") { reveal() }
                        Button("Remove Transfer…", role: .destructive) { confirmRemove = true }
                    } label: {
                        Image(systemName: "ellipsis.circle")
                    }.menuStyle(.borderlessButton).menuIndicator(.hidden).fixedSize()
                }.controlSize(.large)
                Card {
                    VStack(alignment: .leading, spacing: 14) {
                        HStack {
                            CapsuleLabel(title: p.title, color: p.color)
                            Text(transferMode).foregroundStyle(.secondary)
                            Spacer()
                            Text(row.ratio.formatted(.percent.precision(.fractionLength(1))))
                                .font(.title2.weight(.semibold)).monospacedDigit()
                        }
                        ProgressView(value: row.ratio).tint(p.color)
                        HStack {
                            Text("\(bytes(row.amount)) / \(bytes(model.size))")
                            Spacer()
                            if let port = p.port, p.phase == "seeding" {
                                Text("↑ \(bytes(speed))/s  ·  TCP")
                                Button { copyText(String(port)) } label: {
                                    Label(String(port), systemImage: "doc.on.doc").labelStyle(.titleAndIcon)
                                }.buttonStyle(.plain).help("Copy listening port")
                            }
                            if p.phase == "downloading" { Text("↓ \(bytes(speed))/s") }
                            if p.phase == "verifying" { Text("Verifying SHA-256 against the Hub") }
                        }.foregroundStyle(.secondary).monospacedDigit()
                        if p.reused > 0 {
                            Label("\(bytes(p.reused)) reused from verified local files", systemImage: "internaldrive")
                                .foregroundStyle(.secondary).font(.callout)
                        }
                        if let message = p.message {
                            Text(message).foregroundStyle(p.phase == "failed" ? .red : Color.secondary)
                                .textSelection(.enabled).fixedSize(horizontal: false, vertical: true)
                        }
                        if p.phase == "seeding" || (p.phase == "ready" && p.seedTime.expired) {
                            HStack(spacing: 6) {
                                Image(systemName: "timer")
                                Text("Seeded for \(duration(Int(p.seedTime.millis / 1000)))")
                                if p.seedTime.expired {
                                    Text("· Time limit reached. Start seeding again to reset the timer.")
                                } else if store.state.settings.maxUploadSeconds > 0 {
                                    Text("· Limit \(duration(store.state.settings.maxUploadSeconds))")
                                } else {
                                    Text("· No time limit")
                                }
                            }.font(.callout).monospacedDigit().foregroundStyle(.secondary)
                                .frame(maxWidth: .infinity, alignment: .leading)
                        }
                        Divider()
                        HStack {
                            metric("HTTP(S)", "globe", bytes(p.http))
                            metric("BitTorrent", "network", bytes(p.bt))
                            metric("Uploaded", "arrow.up", bytes(p.uploaded))
                            metric("Connected Peers", "person.2", String(p.peers))
                            Button { showingTrackers.toggle() } label: {
                                VStack(alignment: .leading, spacing: 7) {
                                    HStack(spacing: 5) {
                                        Image(systemName: "antenna.radiowaves.left.and.right")
                                        Text("Trackers")
                                        if !p.trackers.isEmpty { Image(systemName: "chevron.down").font(.caption2) }
                                    }.font(.callout).foregroundStyle(.secondary)
                                    Text(trackerLabel).font(.title3.weight(.semibold)).monospacedDigit()
                                        .foregroundStyle(p.trackers.isEmpty ? Color.secondary : Color.ocean)
                                }.frame(maxWidth: .infinity, alignment: .leading).contentShape(Rectangle())
                            }.buttonStyle(.plain).allowsHitTesting(!p.trackers.isEmpty)
                                .help("Successful tracker responses / total trackers for this transfer")
                                .popover(isPresented: $showingTrackers) {
                                    TrackerDetails(id: row.id).environmentObject(store)
                                }
                        }
                        if row.job.mode == "hybrid" || p.hfMirror > 0 || p.modelscope > 0 {
                            ViewThatFits(in: .horizontal) {
                                HStack(spacing: 8) {
                                    Label("HTTP sources", systemImage: "arrow.triangle.branch").fixedSize()
                                    Spacer()
                                    sourceTotals.fixedSize()
                                }
                                VStack(alignment: .leading, spacing: 6) {
                                    Label("HTTP sources", systemImage: "arrow.triangle.branch")
                                    sourceTotals
                                }
                            }.font(.callout).foregroundStyle(.secondary).monospacedDigit()
                        }
                    }.padding(20)
                }
                if let hash = p.hash, p.finished {
                    VStack(alignment: .leading, spacing: 10) {
                        SectionTitle(title: "Share Torrent")
                        Card {
                            HStack(spacing: 12) {
                                Image(systemName: "doc.badge.arrow.up").font(.title).foregroundStyle(Color.ocean)
                                VStack(alignment: .leading, spacing: 6) {
                                    Text((row.torrentFile as NSString).lastPathComponent)
                                        .lineLimit(1).truncationMode(.middle).fontWeight(.medium)
                                    Text("BT v1  ·  4 MiB pieces  ·  \(store.state.trackerSummary)  ·  2 embedded WebSeeds")
                                        .font(.caption).foregroundStyle(.secondary)
                                    .help("Torrents include Hugging Face and HF-Mirror. HF Torrent also checks for matching ModelScope weights in Hybrid mode.")
                                }
                                Spacer()
                                Button("Export Torrent…") { store.export(row) }
                                ShareLink(item: URL(fileURLWithPath: row.torrentFile)) {
                                    Image(systemName: "square.and.arrow.up")
                                }.help("Share .torrent file")
                            }.padding(16)
                            Divider().padding(.leading, 16)
                            HStack {
                                Text("Info Hash").foregroundStyle(.secondary)
                                Text(hash).font(.system(.callout, design: .monospaced))
                                    .lineLimit(1).truncationMode(.middle).textSelection(.enabled)
                                Spacer()
                                Button {
                                    copyText(hash)
                                    copied = true
                                    DispatchQueue.main.asyncAfter(deadline: .now() + 1.5) { copied = false }
                                } label: { Image(systemName: copied ? "checkmark" : "doc.on.doc") }
                                .buttonStyle(.plain).help("Copy info hash")
                            }.padding(16)
                        }
                        if p.phase == "seeding" {
                            Text(row.job.public
                                 ? "Seeding continues in the menu bar when you close this window. Quit the app to stop and reopen it to resume."
                                 : "Listening on 127.0.0.1 only. Seeding continues when you close this window and stops when you quit.")
                                .font(.callout).foregroundStyle(.secondary)
                        }
                    }
                }
                VStack(alignment: .leading, spacing: 10) {
                    HStack {
                        SectionTitle(title: "Weight Files")
                        Spacer()
                        Button { reveal() } label: { Label("Show in Finder", systemImage: "folder") }
                    }
                    Card {
                        ForEach(model.files) { file in
                            HStack {
                                Image(systemName: p.finished ? "checkmark.seal.fill" : "doc")
                                    .foregroundStyle(p.finished ? Color.green : .secondary)
                                VStack(alignment: .leading, spacing: 6) {
                                    Text(file.path).lineLimit(1).truncationMode(.middle).textSelection(.enabled)
                                    Text("SHA-256  " + file.sha256)
                                        .font(.system(size: 10, design: .monospaced))
                                        .foregroundStyle(.secondary).lineLimit(1).truncationMode(.middle)
                                        .textSelection(.enabled)
                                }
                                Spacer()
                                Text(bytes(file.size)).monospacedDigit()
                                Button { copyText(file.sha256) } label: { Image(systemName: "doc.on.doc") }
                                    .buttonStyle(.plain).help("Copy SHA-256")
                            }.padding(16)
                            if file.id != model.files.last?.id { Divider().padding(.leading, 16) }
                        }
                    }
                    Text(row.weightsDir).font(.callout).foregroundStyle(.secondary).textSelection(.enabled)
                }
            }.padding(.horizontal, 32).padding(.top, 20).padding(.bottom, 32)
        }.alert("Remove this transfer?", isPresented: $confirmRemove) {
            Button("Cancel", role: .cancel) {}
            Button("Remove", role: .destructive) {
                store.send("remove", ["id": row.id])
                store.selected = nil
            }
        } message: { Text("This stops the transfer and keeps the downloaded files and torrent on disk.") }
    }

    private var sourceTotals: some View {
        HStack(spacing: 8) {
            Text("Hugging Face  \(bytes(p.http - p.hfMirror - p.modelscope))")
            Text("·")
            Text("HF-Mirror  \(bytes(p.hfMirror))")
            if model.repo.contains("/") || p.modelscope > 0 {
                Text("·")
                Text("ModelScope  \(bytes(p.modelscope))")
            }
        }
    }

    private func metric(_ title: String, _ icon: String, _ value: String) -> some View {
        VStack(alignment: .leading, spacing: 7) {
            Label(title, systemImage: icon).font(.callout).foregroundStyle(.secondary)
            Text(value).font(.title3.weight(.semibold)).monospacedDigit()
        }.frame(maxWidth: .infinity, alignment: .leading)
    }

    private var trackerLabel: String {
        if !p.trackers.isEmpty {
            return "\(p.trackers.filter(\.succeeded).count) / \(p.trackers.count)"
        }
        if !row.job.public { return "Off" }
        if store.state.trackerCount == 0 { return "None" }
        if p.phase == "paused" { return "Paused" }
        if p.phase == "ready" || p.phase == "failed" { return "Stopped" }
        if row.job.mode == "http" { return "Inactive" }
        return "Waiting"
    }

    private func duration(_ seconds: Int) -> String {
        String(format: "%02d:%02d:%02d", seconds / 3600, seconds % 3600 / 60, seconds % 60)
    }

    private var transferMode: String {
        switch row.job.mode {
        case "hybrid": "Hybrid"
        case "peers": "BitTorrent Only"
        default: "HTTPS"
        }
    }

    private func reveal() {
        NSWorkspace.shared.open(URL(fileURLWithPath: p.finished ? row.weightsDir : row.job.dir))
    }

    @ViewBuilder private var controls: some View {
        switch p.phase {
        case "seeding":
            Button("Stop Seeding") { store.send("seed", ["id": row.id, "enabled": false]) }
        case "ready":
            Button("Start Seeding") { store.send("seed", ["id": row.id, "enabled": true]) }
                .buttonStyle(.borderedProminent)
        case "paused", "failed":
            Button(p.phase == "paused" ? "Resume" : "Retry") { store.send("resume", ["id": row.id]) }
                .buttonStyle(.borderedProminent)
        default:
            Button("Pause") { store.send("pause", ["id": row.id]) }
        }
    }
}
