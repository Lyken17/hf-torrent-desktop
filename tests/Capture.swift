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
    let hasPair = ProcessInfo.processInfo.environment["HF_QA_MULTI"] == "yes"
    await waitFor("restored seeder") { store.state.seeding == 1 }
    guard store.state.rows.count == 1, let heading = store.state.rows.first?.job,
          heading.snapshot.repo == "facebook/opt-125m", heading.revision == "main",
          heading.snapshot.shortCommit == "27dcfa" else { exit(22) }
    if ProcessInfo.processInfo.environment["HF_QA_INTEROP"] == "yes" {
        let seed = store.state.rows[0]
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
        guard store.state.rows[0].job.snapshot.files.count == (hasPair ? 2 : 1),
              store.state.settings.maxUploadSeconds == 7200,
              store.state.rows.contains(where: { $0.progress.seedTime.millis >= 1000 })
        else { exit(12) }
        print("Restored one transfer, its files, settings and elapsed seeding time")
        exit(0)
    }
    let first = store.state.rows[0]
    guard first.job.snapshot.weightCount == "1 weight file" else { exit(24) }
    store.selected = first.id
    await save("one-file")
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
    store.selected = nil
    await save("choose-model")
    store.revision = first.job.snapshot.commit
    store.repo = "https://huggingface.co/facebook/opt-125m"
    guard store.revision == "main" else { exit(25) }
    store.revision = "  "
    store.lookup()
    await waitFor("model") { store.validSelection && store.hasTorrent }
    guard store.revision == "main", store.state.preview?.snapshot.repo == first.job.snapshot.repo else { exit(26) }
    print("PASS model URL and default main revision")
    guard store.mode == first.job.mode, store.state.matchingTransfer?.id == first.id else { exit(16) }
    store.mode = "hybrid"
    guard store.state.preview?.webseeds.map(\.name) == ["Hugging Face", "HF-Mirror", "ModelScope"] else { exit(28) }
    print("PASS Hybrid WebSeed list")
    await save("modes")
    guard await store.localWeights(for: store.state.preview!.snapshot).count == 1 else { exit(15) }
    store.paths.insert("flax_model.msgpack")
    await waitFor("overlapping selection") { store.mode == "hybrid" && store.chosen.count == 2 }
    store.mode = "http"
    guard store.mode == "http" else { exit(17) }
    await save("https")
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
    if hasPair {
        // Only the new file is selected. The existing PyTorch seeder must
        // become a two-file transfer, including when turning seeding off.
        store.paths = ["flax_model.msgpack"]
        store.discovery = false
        store.seed = false
        await save("add")
        store.start()
        await waitFor("merged multi-file Hybrid") { store.current?.progress.phase == "ready" }
        guard store.state.rows.count == 1, let pair = store.current, pair.id == first.id,
              pair.job.mode == "hybrid", pair.job.snapshot.files.count == 2,
              pair.job.revision == "main", pair.job.snapshot.weightCount == "2 weight files",
              pair.weightsDir.contains("/models--facebook--opt-125m/snapshots/"),
              pair.progress.reused == 501025722, pair.progress.bt == 0, pair.progress.http == 0,
              pair.progress.hash == "9f2cd52b44f9fb78fdb8413c9d40bb63aa0c3b1a" else { exit(19) }
        await save("pair")
        store.send("seed", ["id": pair.id, "enabled": true])
        await waitFor("combined seed") { store.current?.progress.phase == "seeding" }
        print("PASS PyTorch + Flax merged into one legacy transfer + verified local reuse")
    }
    let before = store.state.rows[0]
    store.loadTorrent(URL(fileURLWithPath: first.torrentFile))
    await waitFor("import") { store.state.preview?.locked == true && store.validSelection }
    guard store.revision == first.job.snapshot.commit else { exit(27) }
    store.mode = "hybrid"
    await save("imported-hybrid")
    store.peer = "127.0.0.1:\(port)"
    store.discovery = false
    store.mode = "peers"
    store.start()
    await waitFor("existing seeder") { !store.submitting && store.current?.id == first.id }
    let result = store.current!
    guard store.state.rows.count == 1, result.progress.port == before.progress.port,
          result.job.snapshot.files == before.job.snapshot.files, result.progress.hash == before.progress.hash,
          result.progress.bt == 0, result.progress.http == 0 else { exit(6) }
    await save("seed")
    print("PASS importing an existing subset kept the same transfer, swarm and listening port")
    store.send("seed", ["id":result.id,"enabled":false])
    await waitFor("stop seeding") { store.current?.progress.phase == "ready" }
    let defaults = store.state.settings.trackers
    let additions = ["https://qa-one.invalid/announce", "udp://qa-two.invalid:8080/announce"]
    let sources = try! FileManager.default.contentsOfDirectory(atPath: "\(root)/Jobs")
        .filter { $0.hasSuffix(".source") }.map { "\(root)/Jobs/\($0)" }
    guard !hasPair || sources.count == 1 else { exit(23) }
    for (id, urls) in [("global-add", additions + defaults), ("global-restore", defaults)] {
        store.send("save_settings", ["id": id, "settings": [
            "trackers": urls, "max_upload_seconds": 7200
        ] as [String:Any]])
        await waitFor(id) { store.settingsReply?.id == id }
        guard store.settingsReply?.error == nil, store.state.settings.trackers == urls,
              store.state.rows.allSatisfy({ $0.progress.trackers.isEmpty }) else { exit(13) }
        for path in [result.torrentFile] + sources {
            guard let data = try? Data(contentsOf: URL(fileURLWithPath: path)),
                  urls.allSatisfy({ data.range(of: Data($0.utf8)) != nil }),
                  additions.allSatisfy({ (data.range(of: Data($0.utf8)) != nil) == urls.contains($0) })
            else { exit(14) }
        }
    }
    print("PASS global trackers on the current export and cached source")
    store.send("seed", ["id":result.id,"enabled":true])
    await waitFor("start seeding") { store.current?.progress.phase == "seeding" }
    // Give the persisted timer a full second after the explicit reset.
    await waitFor("elapsed seeding time") { (store.current?.progress.seedTime.millis ?? 0) >= 1000 }
    print("PASS verify + share + restart seeding")
    NSApp.terminate(nil)
}
