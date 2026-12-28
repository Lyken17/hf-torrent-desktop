import SwiftUI

private extension TrackerStatus {
    var result: String {
        if let n = report?.peers { return "返回 \(n) 个节点" }
        switch report?.error {
        case "timeout": return "请求超时"
        case "connect": return "连接失败"
        case "dns": return "解析失败"
        case "http": return "HTTP 错误"
        case "response": return "通告被拒或响应无效"
        case "udp": return "UDP 请求失败"
        default: return "等待响应"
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
                SectionTitle(title: "Tracker 连接信息")
                Spacer()
                SettingsLink { Label("管理全局列表", systemImage: "gearshape") }
                    .buttonStyle(.borderless)
            }
            Text("显示本任务每个 Tracker 最近一次通告的结果。返回的节点可能重复或无法连接。")
                .font(.callout).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
            Picker("状态", selection: $filter) {
                Text("全部 \(all.count)").tag(0)
                Text("成功 \(success)").tag(1)
                Text("等待 \(pending)").tag(2)
                Text("失败 \(all.count - success - pending)").tag(3)
            }.pickerStyle(.segmented).labelsHidden()
            TextField("按地址筛选", text: $search).textFieldStyle(.roundedBorder)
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
                                .buttonStyle(.plain).help("复制 Tracker 地址")
                        }.padding(.vertical, 9)
                        Divider()
                    }
                }
            }.overlay {
                if visible.isEmpty { Text("没有匹配的 Tracker").foregroundStyle(.secondary) }
            }
        }.padding(18).frame(width: 460, height: 442)
    }
}
