import SwiftUI

extension Color {
    static let ocean = Color(nsColor: NSColor(name: nil) { appearance in
        appearance.bestMatch(from: [.aqua, .darkAqua]) == .darkAqua
            ? NSColor(red: 0.27, green: 0.84, blue: 0.79, alpha: 1)
            : NSColor(red: 0.015, green: 0.47, blue: 0.46, alpha: 1)
    })
    static let panel = Color(nsColor: .controlBackgroundColor)
}

struct Card<Content: View>: View {
    @ViewBuilder var content: Content
    var body: some View {
        VStack(alignment: .leading, spacing: 0) { content }
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(Color.panel, in: RoundedRectangle(cornerRadius: 12))
            .overlay(RoundedRectangle(cornerRadius: 12).stroke(.primary.opacity(0.09), lineWidth: 1))
    }
}

struct CapsuleLabel: View {
    var title: String
    var color: Color = .ocean
    var body: some View {
        Text(title).font(.system(size: 11, weight: .medium))
            .padding(.horizontal, 8).padding(.vertical, 4)
            .foregroundStyle(color).background(color.opacity(0.11), in: Capsule())
    }
}

struct SectionTitle: View {
    var title: String
    var body: some View {
        Text(title).font(.system(size: 14, weight: .semibold))
    }
}

final class Delegate: NSObject, NSApplicationDelegate {
    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool { false }
    func applicationWillTerminate(_ notification: Notification) { hf_checkpoint() }
}

@main
struct HFTorrent: App {
    @NSApplicationDelegateAdaptor(Delegate.self) var delegate
    @StateObject private var store = Store()

    var body: some Scene {
        Window("HF Torrent", id: "transfers") {
            MainView()
                .environmentObject(store)
                .tint(.ocean)
                .onAppear { store.begin() }
                .onOpenURL { store.loadTorrent($0) }
                .alert("HF Torrent", isPresented: Binding(
                    get: { store.error != nil }, set: { if !$0 { store.error = nil } }
                )) { Button("OK", role: .cancel) {} } message: { Text(store.error ?? "") }
                #if QA
                .modifier(QARunner(store: store))
                #endif
        }
        .defaultSize(width: 1020, height: 750)
        .windowStyle(.hiddenTitleBar)
        .commands {
            CommandGroup(replacing: .newItem) {
                Button("New Download") { store.selected = nil }.keyboardShortcut("n")
                Button("Import Torrent…") { store.chooseTorrent() }.keyboardShortcut("o")
            }
        }
        Settings {
            SettingsView().environmentObject(store).tint(.ocean)
        }.windowResizability(.contentSize)
        MenuBarExtra("HF Torrent", systemImage: "arrow.up.arrow.down.circle") {
            Tray(store: store)
        }
    }
}

struct Tray: View {
    @ObservedObject var store: Store
    @Environment(\.openWindow) private var openWindow
    var body: some View {
        Button("Open HF Torrent") {
            openWindow(id: "transfers")
            NSApp.activate(ignoringOtherApps: true)
        }
        Divider()
        if store.state.rows.isEmpty { Text("No transfers yet") }
        ForEach(store.state.rows) { row in
            Button("\(row.job.snapshot.repo) · \(row.job.snapshot.shortCommit) · \(row.progress.title)") {
                store.selected = row.id
                openWindow(id: "transfers")
                NSApp.activate(ignoringOtherApps: true)
            }
        }
        Divider()
        SettingsLink { Text("Settings…") }
        Button("Quit HF Torrent") { NSApp.terminate(nil) }.keyboardShortcut("q")
    }
}

struct MainView: View {
    @EnvironmentObject var store: Store
    var body: some View {
        HStack(spacing: 0) {
            Sidebar().frame(width: 230)
            Divider()
            Group {
                if let row = store.current {
                    DetailView(row: row).id(row.id)
                } else {
                    NewDownload()
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .background(Color(nsColor: .windowBackgroundColor))
        }
        .frame(minWidth: 925, minHeight: 650)
    }
}

struct Sidebar: View {
    @EnvironmentObject var store: Store
    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 8) {
                Image(nsImage: NSApp.applicationIconImage)
                    .resizable().frame(width: 40, height: 40)
                Text("HF Torrent").font(.system(size: 18, weight: .bold))
            }.padding(.top, 14).padding(.leading, 14).padding(.bottom, 23)
            Button { store.selected = nil } label: {
                HStack {
                    Image(systemName: "plus.circle.fill").font(.system(size: 17))
                    Text("New Download").fontWeight(.semibold)
                    Spacer()
                    Text("⌘N").font(.caption).foregroundStyle(.secondary)
                }.padding(.horizontal, 12).frame(height: 38)
                    .foregroundStyle(store.current == nil ? Color.ocean : .primary)
                    .background(store.current == nil ? Color.ocean.opacity(0.13) : .clear,
                                in: RoundedRectangle(cornerRadius: 8))
                    .contentShape(Rectangle())
            }.buttonStyle(.plain).padding(.horizontal, 12)

            HStack {
                Text("Transfers")
                Spacer()
                Text("\(store.state.rows.count)").monospacedDigit()
            }.font(.system(size: 12, weight: .medium)).foregroundStyle(.secondary)
                .padding(.horizontal, 22).padding(.top, 28).padding(.bottom, 10)
            ScrollView {
                if store.state.rows.isEmpty {
                    VStack(spacing: 10) {
                        Image(systemName: "tray").font(.system(size: 25, weight: .light))
                        Text("No transfers yet").font(.callout)
                    }.frame(maxWidth: .infinity).padding(.vertical, 38).foregroundStyle(.tertiary)
                } else {
                    LazyVStack(spacing: 6) {
                        ForEach(store.state.rows) { row in
                            Button { store.selected = row.id } label: {
                                SidebarRow(row: row, selected: store.selected == row.id)
                            }.buttonStyle(.plain)
                        }
                    }.padding(.horizontal, 12)
                }
            }
            Divider().padding(.horizontal, 16)
            HStack {
                Image(systemName: "antenna.radiowaves.left.and.right")
                    .foregroundStyle(store.state.seeding > 0 ? Color.ocean : .secondary)
                Text(store.state.seeding == 1 ? "Seeding 1 torrent" : "Seeding \(store.state.seeding) torrents")
                    .font(.callout)
                Spacer()
                SettingsLink {
                    Image(systemName: "gearshape").font(.system(size: 16))
                }.buttonStyle(.plain).help("Settings  ⌘,").accessibilityLabel("Settings")
            }.padding(20).foregroundStyle(.secondary)
        }
        .background(.regularMaterial)
    }
}

struct TransferHeading: View {
    let job: Job
    var compact = false

    var body: some View {
        let model = job.snapshot
        let revision = job.revision ?? "Pinned"
        VStack(alignment: .leading, spacing: compact ? 5 : 7) {
            Text(model.repo)
                .font(compact ? .system(size: 14, weight: .semibold) : .system(size: 26, weight: .bold))
                .lineLimit(1).truncationMode(.middle).help(model.repo)
            HStack(spacing: compact ? 4 : 6) {
                Text(revision).lineLimit(1).truncationMode(.middle)
                Text("·")
                Text(model.shortCommit).monospaced().fixedSize()
                Text("·")
                Text(model.weightCount).fixedSize()
            }
            .font(compact ? .caption : .body).foregroundStyle(.secondary)
            .help("\(revision) · \(model.commit) · \(model.weightCount)")
        }
    }
}

struct SidebarRow: View {
    let row: Transfer
    let selected: Bool
    var body: some View {
        let p = row.progress
        VStack(alignment: .leading, spacing: 7) {
            TransferHeading(job: row.job, compact: true)
            if !p.finished { ProgressView(value: row.ratio).controlSize(.small) }
            HStack(spacing: 5) {
                Image(systemName: p.phase == "seeding" ? "arrow.up.circle.fill" : "shippingbox.fill")
                    .foregroundStyle(p.color)
                Text(p.title).foregroundStyle(p.color)
                Spacer()
                Text(p.finished ? bytes(row.job.snapshot.size) : row.ratio.formatted(.percent))
                    .monospacedDigit().foregroundStyle(.secondary)
            }.font(.caption)
        }
        .padding(12)
        .background(selected ? Color.ocean.opacity(0.12) : .clear, in: RoundedRectangle(cornerRadius: 9))
        .contentShape(Rectangle())
    }
}
