// Compiled only into target/ with --qa. Exercise the native UI state, including Rust FFI,
// without connecting to the public swarm. Capture only the QA window owned by this process.
import SwiftUI
import ScreenCaptureKit

struct QARunner: ViewModifier {
    let store: Store
    @Environment(\.openSettings) var openSettings
    func body(content: Content) -> some View {
        content.task { await captureQA(store, openSettings) }
    }
}

@MainActor
func captureQA(_ store: Store, _ openSettings: OpenSettingsAction) async {
    guard let root = ProcessInfo.processInfo.environment["HF_QA_ROOT"] else { return }
    func waitFor(_ description: String, _ condition: () -> Bool) async {
        for _ in 0..<300 {
            if condition() { return }
            if let e = store.error { print("ERROR \(e)"); exit(2) }
            if let f = store.state.rows.first(where: { $0.progress.phase == "failed" }) {
                print("FAILED \(f.progress.message ?? "")"); exit(3)
            }
            try? await Task.sleep(for: .milliseconds(200))
        }
        print("Timeout waiting for \(description)")
        exit(4)
    }
    func save(_ name: String, window: NSWindow? = nil) async {
        try? await Task.sleep(for: .milliseconds(550))
        guard #available(macOS 14.4, *) else { return }
        guard let own = window ?? NSApp.windows.first(where: { $0.title == "HF Torrent" }) else { exit(5) }
        do {
            let windows = try await SCShareableContent.currentProcess.windows
            guard let sc = windows.first(where: { $0.windowID == own.windowNumber }) else { exit(5) }
            let filter = SCContentFilter(desktopIndependentWindow: sc)
            let config = SCStreamConfiguration()
            config.width = Int(own.frame.width)
            config.height = Int(own.frame.height)
            config.showsCursor = false
            config.ignoreShadowsSingleWindow = true
            let cg = try await SCScreenshotManager.captureImage(contentFilter: filter, configuration: config)
            let png = NSBitmapImageRep(cgImage: cg).representation(using: .png, properties: [:])
            try png?.write(to: URL(fileURLWithPath: "\(root)/\(name).png"))
        } catch { print("Could not capture app window: \(error)") }
    }
    await waitFor("restored seeder") { store.state.seeding >= 1 }
    if ProcessInfo.processInfo.environment["HF_QA_INTEROP"] == "yes" {
        await waitFor("shared cache seeder") { store.state.seeding == 2 }
        let seed = store.state.rows.first { $0.weightsDir.contains("/snapshots/") }!
        guard let window = NSApp.windows.first(where: { $0.title == "HF Torrent" }) else { exit(5) }
        window.close()
        DispatchQueue.main.asyncAfter(deadline: .now() + 1) {
            guard !window.isVisible else { exit(7) }
            let text = "\(seed.progress.port!)\n\(seed.torrentFile)"
            try! text.write(toFile: "\(root)/listener", atomically: true, encoding: .utf8)
        }
        DispatchQueue.main.asyncAfter(deadline: .now() + 90) { exit(8) }
        return
    }
    if ProcessInfo.processInfo.environment["HF_QA_RESTORE"] == "yes" {
        await waitFor("both seeds") { store.state.seeding == 2 }
        guard store.state.settings.maxUploadSeconds == 7200,
              store.state.rows.contains(where: { $0.progress.seedTime.millis >= 1000 })
        else { exit(12) }
        print("Restored two active seeds, settings and elapsed seeding time")
        exit(0)
    }
    let first = store.state.rows[0]
    let port = first.progress.port!
    guard store.state.trackerCount == 91, first.progress.trackers.isEmpty else { exit(9) }
    store.send("read_trackers", ["id": "manual", "text": "udp://localhost:9999/announce\nbad"])
    await waitFor("manual tracker preview") { store.settingsReply?.id == "manual" }
    guard store.settingsReply?.preview?.trackers.count == 1,
          store.settingsReply?.preview?.skipped == 1 else { exit(10) }
    store.send("save_settings", ["id": "timed", "settings": [
        "trackers": store.state.settings.trackers, "max_upload_seconds": 7200
    ] as [String:Any]])
    await waitFor("saved upload limit") { store.state.settings.maxUploadSeconds == 7200 }
    let main = NSApp.windows.first { $0.title == "HF Torrent" }
    openSettings()
    await waitFor("settings window") { NSApp.windows.contains { $0.isVisible && $0 !== main && $0.frame.width > 500 } }
    guard let settings = NSApp.windows.first(where: { $0.isVisible && $0 !== main && $0.frame.width > 500 }) else { exit(11) }
    await save("settings", window: settings)
    settings.close()
    print("PASS native settings + manual tracker preview + timed seeding")
    store.lookup()
    await waitFor("model") { store.validSelection && store.hasTorrent }
    guard store.mode == "hybrid" else { exit(16) }
    await save("modes")
    guard await store.localWeights(for: store.state.preview!.snapshot).count == 1 else { exit(15) }
    store.paths.insert("flax_model.msgpack")
    await waitFor("overlapping selection") { store.mode == "hybrid" && store.chosen.count == 2 }
    store.mode = "http"
    guard store.mode == "http" else { exit(17) }
    store.mode = "hybrid"
    await save("new")
    store.mode = "peers"
    store.paths.insert("tf_model.h5")
    guard !store.hasTorrent, store.mode == "peers" else { exit(18) }
    await save("multi")
    store.paths = ["tf_model.h5"]
    guard !store.hasTorrent, store.mode == "peers" else { exit(20) }
    await save("single")
    store.paths = ["pytorch_model.bin", "flax_model.msgpack"]
    guard store.hasTorrent, store.mode == "peers" else { exit(21) }
    store.mode = "hybrid"
    print("PASS same download modes for single and multiple files")
    if ProcessInfo.processInfo.environment["HF_QA_MULTI"] == "yes" {
        store.discovery = false
        store.seed = false
        store.start()
        await waitFor("multi-file Hybrid") { store.current?.progress.phase == "ready" }
        guard let pair = store.current, pair.job.mode == "hybrid", pair.job.snapshot.files.count == 2,
              pair.progress.reused == 501025722, pair.progress.bt == 0, pair.progress.http == 0,
              pair.progress.hash == "9f2cd52b44f9fb78fdb8413c9d40bb63aa0c3b1a" else { exit(19) }
        await save("pair")
        store.send("remove", ["id": pair.id])
        await waitFor("remove verified pair") { store.state.rows.count == 1 }
        store.seed = true
        print("PASS New Download + multi-file Hybrid + verified local reuse")
    }
    store.loadTorrent(URL(fileURLWithPath: first.torrentFile))
    await waitFor("import") { store.state.preview?.locked == true && store.validSelection }
    store.peer = "127.0.0.1:\(port)"
    store.discovery = false
    store.mode = "peers"
    store.start()
    await waitFor("verified local reuse") { store.state.seeding == 2 && store.current?.id != first.id }
    let result = store.current!
    guard result.progress.reused == 250540281, result.progress.bt == 0, result.progress.http == 0,
          result.weightsDir.contains("/models--facebook--opt-125m/snapshots/"),
          result.progress.hash == "2ae3c812091737d99c461f9604ddf21200f62800" else { exit(6) }
    await save("seed")
    store.send("seed", ["id":result.id,"enabled":false])
    await waitFor("stop seeding") { store.current?.progress.phase == "ready" }
    let defaults = store.state.settings.trackers
    let additions = ["https://qa-one.invalid/announce", "udp://qa-two.invalid:8080/announce"]
    for (id, urls) in [("global-add", additions + defaults), ("global-restore", defaults)] {
        store.send("save_settings", ["id": id, "settings": [
            "trackers": urls, "max_upload_seconds": 7200
        ] as [String:Any]])
        await waitFor(id) { store.settingsReply?.id == id }
        guard store.settingsReply?.error == nil, store.state.settings.trackers == urls,
              store.state.rows.allSatisfy({ $0.progress.trackers.isEmpty }),
              store.state.rows.first(where: { $0.id == first.id })?.progress.port == port else { exit(13) }
        for path in [first.torrentFile, result.torrentFile, "\(root)/Jobs/\(result.id).source"] {
            guard let data = try? Data(contentsOf: URL(fileURLWithPath: path)),
                  urls.allSatisfy({ data.range(of: Data($0.utf8)) != nil }),
                  additions.allSatisfy({ (data.range(of: Data($0.utf8)) != nil) == urls.contains($0) })
            else { exit(14) }
        }
    }
    print("PASS global trackers on both OPT-125M exports and the cached torrent")
    store.send("seed", ["id":result.id,"enabled":true])
    await waitFor("start seeding") { store.current?.progress.phase == "seeding" }
    print("PASS import + reuse \(result.progress.reused) + BT \(result.progress.bt) + verify + share + restart seeding")
    NSApp.terminate(nil)
}
