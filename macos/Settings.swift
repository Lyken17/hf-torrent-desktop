import SwiftUI

private enum TrackerEditor: Identifiable {
    case web, manual, edit(String), restore
    var id: String { title }
    var title: String {
        switch self {
        case .web: "Add from Web"
        case .manual: "Add Manually"
        case .edit: "Edit Tracker"
        case .restore: "Restore Default Trackers"
        }
    }
    var original: String? {
        if case .edit(let url) = self { return url }
        return nil
    }
    var isWeb: Bool { if case .web = self { true } else { false } }
    var isRestore: Bool { if case .restore = self { true } else { false } }
}

struct SettingsView: View {
    @EnvironmentObject private var store: Store
    @State private var trackers: [String] = []
    @State private var selected = Set<String>()
    @State private var query = ""
    @State private var limited = false
    @State private var amount = "24"
    @State private var unit = 3600
    @State private var editor: TrackerEditor?
    @State private var saving: String?
    @State private var message: String?
    @State private var saved = false

    private var seconds: Int? {
        guard limited else { return 0 }
        guard let n = Int(amount), n > 0, n <= Int(UInt32.max) / unit else { return nil }
        return n * unit
    }

    private var changed: Bool {
        trackers != store.state.settings.trackers || seconds != store.state.settings.maxUploadSeconds
    }

    private var filtered: [String] {
        query.isEmpty ? trackers : trackers.filter { $0.localizedCaseInsensitiveContains(query) }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 18) {
            VStack(alignment: .leading, spacing: 9) {
                SectionTitle(title: "Seeding")
                Card {
                    VStack(alignment: .leading, spacing: 9) {
                        HStack(spacing: 10) {
                            Label("Seeding Time Limit", systemImage: "timer")
                            Spacer()
                            if limited {
                                TextField("Duration", text: $amount)
                                    .multilineTextAlignment(.trailing).frame(width: 74)
                                    .accessibilityLabel("Seeding Time Limit")
                                Picker("Unit", selection: $unit) {
                                    Text(Int(amount) == 1 ? "second" : "seconds").tag(1)
                                    Text(Int(amount) == 1 ? "minute" : "minutes").tag(60)
                                    Text(Int(amount) == 1 ? "hour" : "hours").tag(3600)
                                    Text(Int(amount) == 1 ? "day" : "days").tag(86400)
                                }.labelsHidden().fixedSize()
                            } else {
                                Text("Unlimited").foregroundStyle(.secondary)
                            }
                            Toggle("Limit seeding time", isOn: $limited)
                                .labelsHidden().toggleStyle(.switch).controlSize(.small)
                        }
                        Text("Each transfer stops seeding at its limit. Time spent waiting for peers counts. The timer stops when you pause the transfer or quit the app.")
                            .font(.callout).foregroundStyle(.secondary)
                            .fixedSize(horizontal: false, vertical: true)
                    }.padding(15)
                }
            }
            VStack(alignment: .leading, spacing: 10) {
                HStack(spacing: 9) {
                    SectionTitle(title: "Global Trackers")
                    CapsuleLabel(title: trackers.count == 1 ? "1 URL" : "\(trackers.count) URLs")
                    Spacer()
                    Button { editor = .web } label: { Label("Add from Web", systemImage: "globe") }
                    Button { editor = .manual } label: { Label("Add Manually", systemImage: "plus") }
                }
                Card {
                    HStack(spacing: 8) {
                        Image(systemName: "magnifyingglass").foregroundStyle(.secondary)
                        TextField("Search by URL or protocol", text: $query).textFieldStyle(.plain)
                        if !query.isEmpty {
                            Button { query = "" } label: { Image(systemName: "xmark.circle.fill") }
                                .buttonStyle(.plain).foregroundStyle(.secondary)
                        }
                    }.padding(.horizontal, 13).frame(height: 36)
                    Divider()
                    List(filtered, id: \.self, selection: $selected) { url in
                        HStack(spacing: 12) {
                            Text(url.prefix(while: { $0 != ":" }).uppercased())
                                .font(.system(size: 10, weight: .semibold, design: .monospaced))
                                .foregroundStyle(.secondary).frame(width: 40, alignment: .leading)
                            Text(url).lineLimit(1).truncationMode(.middle).help(url)
                            Spacer()
                        }.contentShape(Rectangle())
                            .contextMenu {
                                Button("Edit…") { editor = .edit(url) }
                                Button("Copy URL") { copyText(url) }
                                Divider()
                                Button("Remove", role: .destructive) { remove([url]) }
                            }
                    }.listStyle(.inset).scrollContentBackground(.hidden)
                        .frame(height: 228).onDeleteCommand { remove(selected) }
                        .onChange(of: query) { _, _ in selected.formIntersection(filtered) }
                        .overlay {
                            if filtered.isEmpty {
                                Text(trackers.isEmpty ? "No trackers configured" : "No matching URLs")
                                    .foregroundStyle(.secondary)
                            }
                        }
                    Divider()
                    HStack(spacing: 14) {
                        Button { if let url = selected.first { editor = .edit(url) } } label: {
                            Label("Edit", systemImage: "pencil")
                        }.disabled(selected.count != 1)
                        Button { remove(selected) } label: {
                            Label(selected.isEmpty ? "Remove" : "Remove (\(selected.count))", systemImage: "minus.circle")
                        }.disabled(selected.isEmpty)
                        Spacer()
                        Button("Restore Default Trackers…") { editor = .restore }
                    }.buttonStyle(.borderless).padding(.horizontal, 14).frame(height: 36)
                }
                Text("Every new and existing torrent includes all these URLs. With discovery off, the app skips tracker requests but keeps the URLs in the torrent. Keep private tokens out of this list.")
                    .font(.callout).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
            }
            Divider()
            HStack {
                if seconds == nil {
                    Text("Enter a whole number greater than zero.").foregroundStyle(.red)
                } else if let message {
                    Text(message).foregroundStyle(.red).lineLimit(2)
                } else if changed {
                    Text("Unsaved changes").foregroundStyle(.secondary)
                } else if saved {
                    Label("Saved", systemImage: "checkmark.circle").foregroundStyle(Color.ocean)
                }
                Spacer()
                Button("Revert Changes") { reload() }.disabled(!changed)
                Button("Save Changes") { save() }.buttonStyle(.borderedProminent)
                    .keyboardShortcut("s").disabled(!changed || seconds == nil)
            }.frame(height: 24)
        }
        .padding(22).frame(width: 604)
        .disabled(saving != nil)
        .onAppear { reload() }
        .onChange(of: store.settingsReply?.id) { _, id in
            guard let result = store.settingsReply, id == saving else { return }
            saving = nil
            if let error = result.error { message = error }
            else { reload(); saved = true }
        }
        .sheet(item: $editor) { mode in
            TrackerImportView(mode: mode, existing: trackers) { urls in
                query = ""
                selected.removeAll()
                if mode.isRestore {
                    trackers = urls
                } else if let old = mode.original, let index = trackers.firstIndex(of: old) {
                    trackers[index] = urls[0]
                    selected.insert(urls[0])
                } else {
                    trackers.insert(contentsOf: urls, at: 0)
                }
                message = nil
            }
        }
    }

    private func reload() {
        let settings = store.state.settings
        trackers = settings.trackers
        let limit = settings.maxUploadSeconds
        limited = limit > 0
        unit = limited ? [86400, 3600, 60, 1].first { limit % $0 == 0 }! : 3600
        amount = limited ? String(limit / unit) : "24"
        selected.removeAll()
        query = ""
        message = nil
        saved = false
    }

    private func remove(_ urls: Set<String>) {
        trackers.removeAll { urls.contains($0) }
        selected.subtract(urls)
        message = nil
    }

    private func save() {
        guard let seconds else { return }
        let id = UUID().uuidString
        saving = id
        store.send("save_settings", ["id": id, "settings": [
            "trackers": trackers, "max_upload_seconds": seconds
        ] as [String: Any]])
    }
}

private struct TrackerImportView: View {
    let mode: TrackerEditor
    let existing: [String]
    let apply: ([String]) -> Void
    @Environment(\.dismiss) private var dismiss
    @EnvironmentObject private var store: Store
    @State private var source = ""
    @State private var request: String?
    @State private var preview: TrackerPreview?
    @State private var error: String?

    private static let lists = [
        "https://raw.githubusercontent.com/ngosang/trackerslist/master/trackers_all.txt",
        "https://ngosang.github.io/trackerslist/trackers_all.txt",
        "https://cdn.jsdelivr.net/gh/ngosang/trackerslist@master/trackers_all.txt"
    ]

    private var additions: [String] {
        guard let preview else { return [] }
        if mode.isRestore { return preview.trackers }
        let known = Set(existing.filter { $0 != mode.original }.map(key))
        return preview.trackers.filter { !known.contains(key($0)) }
    }

    private func key(_ value: String) -> String {
        guard var c = URLComponents(string: value) else { return value }
        c.scheme = c.scheme?.lowercased()
        c.host = c.host?.lowercased()
        if (c.scheme == "http" && c.port == 80) || (c.scheme == "https" && c.port == 443) {
            c.port = nil
        }
        if c.path.isEmpty && c.scheme != "udp" { c.path = "/" }
        return c.string ?? value
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text(mode.title).font(.title2.bold())
            if mode.isRestore {
                Text("Replace the current list with the trackers bundled with HF Torrent. Click Save Changes to apply the list.")
            } else if mode.isWeb {
                Text("Enter the URL of a text list or webpage. HF Torrent looks for UDP URLs and HTTP(S) announce links on webpages.")
                    .foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
                HStack {
                    TextField("https://…/trackers.txt", text: $source).textFieldStyle(.roundedBorder)
                    Menu("Sources") {
                        ForEach(Self.lists, id: \.self) { url in
                            Button(URL(string: url)?.host ?? url) { source = url }
                        }
                    }.fixedSize()
                }
            } else if mode.original != nil {
                TextField("Tracker URL", text: $source).textFieldStyle(.roundedBorder)
            } else {
                Text("Enter one UDP, HTTP, or HTTPS URL per line. Include a port in each UDP URL.")
                    .foregroundStyle(.secondary)
                TextEditor(text: $source)
                    .font(.system(.body, design: .monospaced))
                    .padding(6).frame(height: 125)
                    .background(Color.panel, in: RoundedRectangle(cornerRadius: 6))
                    .overlay(RoundedRectangle(cornerRadius: 6).stroke(.secondary.opacity(0.3)))
                Text("udp://tracker.opentrackr.org:1337/announce")
                    .font(.caption).foregroundStyle(.secondary)
            }
            if let preview {
                let count = additions.count
                let duplicates = preview.duplicates + preview.trackers.count - count
                HStack {
                    CapsuleLabel(title: mode.isRestore ? "\(count) bundled" : "\(count) to add")
                    Text("Duplicates \(duplicates)  ·  Invalid lines \(preview.skipped)").foregroundStyle(.secondary)
                }
                if count > 0 {
                    List(additions, id: \.self) { Text($0).lineLimit(1).help($0) }
                        .frame(height: min(170, CGFloat(count) * 28 + 12))
                        .clipShape(RoundedRectangle(cornerRadius: 6))
                } else {
                    Text("All these URLs are already on the list.").foregroundStyle(.secondary)
                }
            }
            if let error { Text(error).foregroundStyle(.red).fixedSize(horizontal: false, vertical: true) }
            HStack {
                if request != nil {
                    ProgressView().controlSize(.small)
                    Text("Loading trackers…").foregroundStyle(.secondary)
                }
                Spacer()
                Button("Cancel") { dismiss() }.keyboardShortcut(.cancelAction)
                if preview == nil {
                    Button(mode.isWeb ? "Load List" : "Check URLs") { read() }
                        .disabled(request != nil || (!mode.isRestore && source.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty))
                        .keyboardShortcut(.defaultAction)
                } else {
                    Button(mode.isRestore ? "Replace List" : mode.original == nil ? "Add to List" : "Apply Edit") {
                        apply(additions)
                        dismiss()
                    }.disabled(additions.isEmpty).keyboardShortcut(.defaultAction)
                }
            }
        }.padding(22).frame(width: 510)
            .onAppear {
                if mode.isRestore { read() }
                else { source = mode.isWeb ? Self.lists[0] : (mode.original ?? "") }
            }
            .onChange(of: source) { _, _ in preview = nil; error = nil; request = nil }
            .onChange(of: store.settingsReply?.id) { _, id in
                guard let reply = store.settingsReply, request == id else { return }
                request = nil
                preview = reply.preview
                error = reply.error
            }
    }

    private func read() {
        let id = UUID().uuidString
        request = id
        error = nil
        var args = ["id": id]
        if !mode.isRestore { args[mode.isWeb ? "url" : "text"] = source }
        store.send("read_trackers", args)
    }
}
