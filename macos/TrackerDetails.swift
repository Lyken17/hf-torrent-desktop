import SwiftUI

private extension TrackerStatus {
    var result: String {
        if let n = report?.peers { return n == 1 ? "1 peer returned" : "\(n) peers returned" }
        switch report?.error {
        case "timeout": return "Request timed out"
        case "connect": return "Connection failed"
        case "dns": return "DNS lookup failed"
        case "http": return "HTTP error"
        case "response": return "Announce rejected or invalid response"
        case "udp": return "UDP request failed"
        default: return "Waiting for a response"
        }
    }

    var color: Color {
        succeeded ? .green : report == nil ? .secondary : .orange
    }
}

struct TrackerDetails: View {
    let id: String
    @EnvironmentObject private var store: Store
    @State private var filter = 0
    @State private var search = ""

    var body: some View {
        let all = store.state.rows.first { $0.id == id }?.progress.trackers ?? []
        let success = all.filter(\.succeeded).count
        let pending = all.filter { $0.report == nil }.count
        let visible = all.filter { tracker in
            guard search.isEmpty || tracker.url.localizedCaseInsensitiveContains(search) else { return false }
            switch filter {
            case 1: return tracker.succeeded
            case 2: return tracker.report == nil
            case 3: return tracker.report?.error != nil
            default: return true
            }
        }
        VStack(alignment: .leading, spacing: 12) {
            HStack {
                SectionTitle(title: "Tracker Responses")
                Spacer()
                SettingsLink { Label("Manage Global Trackers", systemImage: "gearshape") }
                    .buttonStyle(.borderless)
            }
            Text("These are the latest responses for this transfer. Trackers may return duplicate or unreachable peers.")
                .font(.callout).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
            Picker("Status", selection: $filter) {
                Text("All \(all.count)").tag(0)
                Text("Success \(success)").tag(1)
                Text("Pending \(pending)").tag(2)
                Text("Failed \(all.count - success - pending)").tag(3)
            }.pickerStyle(.segmented).labelsHidden()
            TextField("Filter by URL", text: $search).textFieldStyle(.roundedBorder)
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 0) {
                    ForEach(visible) { item in
                        HStack(spacing: 10) {
                            Circle().fill(item.color).frame(width: 7, height: 7)
                            VStack(alignment: .leading, spacing: 4) {
                                Text(item.url).lineLimit(1).truncationMode(.middle).help(item.url)
                                HStack(spacing: 6) {
                                    Text(item.result)
                                    if let report = item.report {
                                        Text("·")
                                        Text(Date(timeIntervalSince1970: report.at), format: .dateTime.hour().minute().second())
                                    }
                                }.font(.caption).monospacedDigit().foregroundStyle(.secondary)
                            }
                            Spacer()
                            Button { copyText(item.url) } label: { Image(systemName: "doc.on.doc") }
                                .buttonStyle(.plain).help("Copy tracker URL")
                        }.padding(.vertical, 9)
                        Divider()
                    }
                }
            }.overlay {
                if visible.isEmpty { Text("No matching trackers").foregroundStyle(.secondary) }
            }
        }.padding(18).frame(width: 460, height: 442)
    }
}
