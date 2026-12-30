import AppKit
import SwiftUI
import UniformTypeIdentifiers

struct Weight: Decodable, Identifiable, Hashable, Sendable {
    let path: String
    let size: Int64
    let sha256: String
    var id: String { path }
    var format: String {
        switch (path as NSString).pathExtension.lowercased() {
        case "bin", "pt", "pth": "PyTorch"
        case "msgpack": "Flax"
        case "h5": "TensorFlow"
        case "safetensors": "Safetensors"
        default: (path as NSString).pathExtension.uppercased()
        }
    }
}

struct Snapshot: Decodable {
    let repo, commit: String
    let files: [Weight]
    var size: Int64 { files.reduce(0) { $0 + $1.size } }
    var shortCommit: String { String(commit.prefix(6)) }
    var weightCount: String { files.count == 1 ? "1 weight file" : "\(files.count) weight files" }
}

struct WebSeedInfo: Decodable {
    let name, url: String
}

struct Preview: Decodable {
    let id: String
    let snapshot: Snapshot
    let locked: Bool
    let torrentFiles: [[String]]
    let webseeds: [WebSeedInfo]
}

struct Job: Decodable {
    let id, dir, mode: String
    let peer, revision: String?
    let snapshot: Snapshot
    let seed, `public`: Bool
}

struct TransferSettings: Decodable, Equatable {
    var trackers: [String] = []
    var maxUploadSeconds = 0
}

struct TrackerPreview: Decodable {
    let trackers: [String]
    let skipped, duplicates: Int
}

struct SettingsReply: Decodable {
    let id: String
    let preview: TrackerPreview?
    let error: String?
}

struct TrackerStatus: Decodable, Identifiable {
    struct Report: Decodable {
        let at: TimeInterval
        let peers: Int?
        let error: String?
    }
    let url: String
    let report: Report?
    var id: String { url }
    var succeeded: Bool { report?.peers != nil }
}

struct SeedTime: Decodable {
    let millis: Int64
    let expired: Bool
}

struct Metrics: Decodable {
    let phase: String
    let transferred, checked, reused, http, hfMirror, modelscope, bt, uploaded: Int64
    let peers: Int
    let trackers: [TrackerStatus]
    let seedTime: SeedTime
    let port: Int?
    let hash, message: String?

    var title: String {
        switch phase {
        case "downloading": "Downloading"
        case "checking": "Checking Pieces"
        case "waiting": "Waiting for Shared Weights"
        case "checkingcache": "Checking Local Files"
        case "verifying": "Verifying Weights"
        case "seeding": "Seeding"
        case "paused": "Paused"
        case "ready": "Complete"
        case "failed": "Failed"
        default: "Preparing"
        }
    }

    var color: Color {
        switch phase {
        case "seeding", "ready": .green
        case "failed": .red
        case "paused": .secondary
        default: .ocean
        }
    }

    var finished: Bool { phase == "seeding" || phase == "ready" }
    var verifying: Bool { phase == "checking" || phase == "verifying" }
}

struct Transfer: Decodable, Identifiable {
    let job: Job
    let torrentFile, weightsDir: String
    let progress: Metrics
    var id: String { job.id }
    var amount: Int64 { progress.verifying ? progress.checked : progress.transferred }
    var ratio: Double { min(1, Double(amount) / Double(job.snapshot.size)) }
}

struct Dashboard: Decodable {
    var settings = TransferSettings()
    var settingsReply: SettingsReply?
    var trackerCount: Int { settings.trackers.count }
    var trackerSummary: String { trackerCount == 1 ? "1 tracker" : "\(trackerCount) trackers" }
    var rows: [Transfer] = []
    var busy = false
    var preview: Preview?
    var added, error: String?
    var seeding: Int { rows.filter { $0.progress.phase == "seeding" }.count }
    var matchingTransfer: Transfer? {
        guard let model = preview?.snapshot else { return nil }
        return rows.first {
            $0.job.snapshot.repo.caseInsensitiveCompare(model.repo) == .orderedSame &&
            $0.job.snapshot.commit == model.commit
        }
    }
}

func bytes(_ n: Int64) -> String {
    let value = Double(n)
    for (scale, unit) in [(1e12,"TB"), (1e9,"GB"), (1e6,"MB"), (1e3,"KB")] where value >= scale {
        return String(format: "%.1f %@", value / scale, unit)
    }
    return "\(n) B"
}

func copyText(_ string: String) {
    NSPasteboard.general.clearContents()
    NSPasteboard.general.setString(string, forType: .string)
}

@MainActor
final class Store: ObservableObject {
    @Published var state = Dashboard()
    @Published var settingsReply: SettingsReply?
    @Published var selected: String?
    @Published var error: String?
    @Published var repo = "facebook/opt-125m" {
        didSet {
            // A revision from an earlier model or torrent belongs to that model.
            if repo != oldValue && revision != "main" { revision = "main" }
        }
    }
    @Published var revision = "main"
    @Published var paths = Set<String>()
    @Published var mode = "hybrid"
    @Published var seed = true
    @Published var discovery = true
    @Published var peer = ""
    @Published var directory: URL
    @Published var speeds: [String: Int64] = [:]
    @Published var submitting = false
    @Published var previewID: String?
    private var timer: Timer?
    private var activity: NSObjectProtocol?
    private var lastSample = Date()
    private var lastBytes: [String: Int64] = [:]
    private var lastJSON = ""
    private var began = false
    private var lastQuery = ""
    private let decoder: JSONDecoder = {
        let d = JSONDecoder()
        d.keyDecodingStrategy = .convertFromSnakeCase
        return d
    }()

    init() {
        let files = FileManager.default
        let defaults = UserDefaults.standard
        directory = defaults.url(forKey: "downloadFolder") ??
            files.urls(for: .downloadsDirectory, in: .userDomainMask)[0].appendingPathComponent("HF Torrent")
        var library = files.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
            .appendingPathComponent("HF Torrent/Jobs")
        #if QA
        if let root = ProcessInfo.processInfo.environment["HF_QA_ROOT"] {
            library = URL(fileURLWithPath: root).appendingPathComponent("Jobs")
            directory = URL(fileURLWithPath: root).appendingPathComponent("Downloads")
        }
        #endif
        if let message = hf_start(library.path) {
            error = String(cString: message)
            hf_free(message)
            return
        }
        poll()
        timer = Timer.scheduledTimer(withTimeInterval: 0.35, repeats: true) { [weak self] _ in
            Task { @MainActor in self?.poll() }
        }
    }

    var current: Transfer? { state.rows.first { $0.id == selected } }
    var chosen: [Weight] { state.preview?.snapshot.files.filter { paths.contains($0.path) } ?? [] }

    var transferFolder: URL {
        guard let row = state.matchingTransfer else { return directory }
        return URL(fileURLWithPath: row.job.dir).deletingLastPathComponent()
    }

    // Size is only a preview hint. Rust checks each digest before reuse.
    func localWeights(for snapshot: Snapshot) async -> Set<Weight> {
        let folder = transferFolder
        let blobs = folder.appendingPathComponent("models--" + snapshot.repo.replacingOccurrences(of: "/", with: "--"))
            .appendingPathComponent("blobs")
        let previous = state.rows.filter { row in
            row.progress.finished && row.job.snapshot.repo.caseInsensitiveCompare(snapshot.repo) == .orderedSame &&
            URL(fileURLWithPath: row.job.dir).deletingLastPathComponent().path == folder.path
        }.map { URL(fileURLWithPath: $0.weightsDir) }
        let files = snapshot.files
        return await Task.detached(priority: .utility) {
            Set(files.filter { file in
                let candidates = [blobs.appendingPathComponent(file.sha256)] +
                    previous.map { $0.appendingPathComponent(file.path) }
                return candidates.contains { url in
                    guard let info = try? url.resourceValues(forKeys: [.isRegularFileKey, .fileSizeKey]),
                          info.isRegularFile == true, let size = info.fileSize else { return false }
                    return Int64(size) == file.size
                }
            })
        }.value
    }

    var hasTorrent: Bool {
        guard let preview = state.preview, !paths.isEmpty else { return false }
        let existing = state.matchingTransfer?.job.snapshot.files.map(\.path) ?? []
        let selection = preview.locked ? paths : paths.union(existing)
        return preview.torrentFiles.contains { Set($0) == selection }
    }
    var validSelection: Bool {
        previewID == state.preview?.id && lastQuery == query && !state.busy && !paths.isEmpty
    }
    var query: String { repo + "\n" + revision }

    func begin() {
        guard !began else { return }
        began = true
        poll()
        if let first = state.rows.first { selected = first.id }
        else if lastQuery.isEmpty { lookup() }
    }

    func send(_ kind: String, _ options: [String: Any] = [:]) {
        var command = options
        command["kind"] = kind
        do {
            let data = try JSONSerialization.data(withJSONObject: command)
            hf_send(String(decoding: data, as: UTF8.self))
        } catch { self.error = error.localizedDescription }
    }

    private func poll() {
        guard let c = hf_poll() else { return }
        defer { hf_free(c) }
        let json = String(cString: c)
        if json != lastJSON || submitting {
            lastJSON = json
            do {
                let next = try decoder.decode(Dashboard.self, from: Data(json.utf8))
                if let result = next.settingsReply { settingsReply = result }
                if let message = next.error {
                    submitting = false
                    self.error = message
                }
                if let id = next.added { selected = id; submitting = false }
                if let p = next.preview, p.id != previewID {
                    if p.locked {
                        repo = p.snapshot.repo
                        revision = p.snapshot.commit
                        lastQuery = query
                    }
                    let safetensors = p.snapshot.files.map(\.path).filter { $0.hasSuffix(".safetensors") }
                    if let first = p.torrentFiles.first { paths = Set(first) }
                    else if !safetensors.isEmpty { paths = Set(safetensors) }
                    else { paths = Set(p.snapshot.files.prefix(1).map(\.path)) }
                    mode = next.matchingTransfer?.job.mode ?? "hybrid"
                    peer = next.matchingTransfer?.job.peer ?? ""
                    if let previous = next.matchingTransfer?.job {
                        seed = previous.seed
                        discovery = previous.public
                    }
                    previewID = p.id
                }
                let active = next.rows.contains { !["ready", "failed", "paused"].contains($0.progress.phase) }
                if active && activity == nil {
                    activity = ProcessInfo.processInfo.beginActivity(
                        options: [.userInitiatedAllowingIdleSystemSleep, .automaticTerminationDisabled],
                        reason: "Transferring and seeding model weights")
                } else if !active, let activity {
                    ProcessInfo.processInfo.endActivity(activity)
                    self.activity = nil
                }
                state = next
            } catch { self.error = "Could not read transfer status (\(error))" }
        }
        let now = Date()
        let elapsed = now.timeIntervalSince(lastSample)
        if elapsed >= 1 {
            var rates: [String: Int64] = [:]
            for row in state.rows {
                let m = row.progress
                let count = m.finished ? m.uploaded : m.http + m.bt
                let delta = max(0, count - (lastBytes[row.id] ?? count))
                rates[row.id] = Int64(Double(delta) / elapsed)
                lastBytes[row.id] = count
            }
            if speeds != rates { speeds = rates }
            lastSample = now
        }
    }

    func lookup() {
        let ref = revision.trimmingCharacters(in: .whitespacesAndNewlines)
        revision = ref.isEmpty ? "main" : ref
        selected = nil
        lastQuery = query
        paths.removeAll()
        send("lookup", ["repo": repo, "revision": revision])
    }

    func loadTorrent(_ url: URL) {
        selected = nil
        lastQuery = "import"
        paths.removeAll()
        send("import", ["path": url.path])
    }

    func chooseTorrent() {
        let panel = NSOpenPanel()
        panel.title = "Import HF Torrent File"
        panel.allowedContentTypes = [UTType(filenameExtension: "torrent") ?? .data]
        if panel.runModal() == .OK, let url = panel.url { loadTorrent(url) }
    }

    func chooseFolder() {
        let panel = NSOpenPanel()
        panel.canChooseDirectories = true
        panel.canChooseFiles = false
        panel.canCreateDirectories = true
        panel.directoryURL = directory
        if panel.runModal() == .OK, let url = panel.url {
            directory = url
            UserDefaults.standard.set(url, forKey: "downloadFolder")
        }
    }

    func start() {
        guard let p = state.preview, validSelection, !submitting else { return }
        submitting = true
        send("start", ["preview": p.id, "paths": Array(paths), "folder": transferFolder.path,
                       "mode": mode, "seed": seed,
                       "public": discovery, "peer": mode == "http" ? "" : peer])
    }

    func export(_ row: Transfer) {
        let source = URL(fileURLWithPath: row.torrentFile)
        let panel = NSSavePanel()
        panel.nameFieldStringValue = source.lastPathComponent
        panel.title = "Export Torrent"
        guard panel.runModal() == .OK, let url = panel.url else { return }
        do { try Data(contentsOf: source).write(to: url, options: .atomic) }
        catch { self.error = error.localizedDescription }
    }
}
