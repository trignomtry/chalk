import SwiftUI
import Charts

// Chalk Build and Chalk Canvas for the native clients.
//
// This file is identical in the iPhone and Mac targets. It only draws a *resolved* Chalk Canvas
// tree (protocol version 1) with native SwiftUI components: the server has already bound the
// application's data into it, and nothing in a tree can run. Anything with an unknown type
// draws nothing, so a newer server never breaks an older client.

// MARK: - JSON

enum JSONValue: Codable, Equatable {
    case null
    case bool(Bool)
    case number(Double)
    case string(String)
    case array([JSONValue])
    case object([String: JSONValue])

    init(from decoder: Decoder) throws {
        let c = try decoder.singleValueContainer()
        if c.decodeNil() { self = .null }
        else if let v = try? c.decode(Bool.self) { self = .bool(v) }
        else if let v = try? c.decode(Double.self) { self = .number(v) }
        else if let v = try? c.decode(String.self) { self = .string(v) }
        else if let v = try? c.decode([JSONValue].self) { self = .array(v) }
        else if let v = try? c.decode([String: JSONValue].self) { self = .object(v) }
        else { self = .null }
    }

    func encode(to encoder: Encoder) throws {
        var c = encoder.singleValueContainer()
        switch self {
        case .null: try c.encodeNil()
        case .bool(let v): try c.encode(v)
        case .number(let v): try c.encode(v)
        case .string(let v): try c.encode(v)
        case .array(let v): try c.encode(v)
        case .object(let v): try c.encode(v)
        }
    }

    subscript(key: String) -> JSONValue {
        if case .object(let o) = self { return o[key] ?? .null }
        return .null
    }

    var string: String? { if case .string(let s) = self { return s }; return nil }
    var double: Double? { if case .number(let n) = self { return n }; return nil }
    var bool: Bool? { if case .bool(let b) = self { return b }; return nil }
    var items: [JSONValue] { if case .array(let a) = self { return a }; return [] }
    var isNull: Bool { if case .null = self { return true }; return false }

    /// Text for display: strings as they are, numbers without a trailing ".0".
    var text: String {
        switch self {
        case .string(let s): return s
        case .number(let n): return n.rounded() == n && abs(n) < 1e15 ? String(Int64(n)) : String(n)
        case .bool(let b): return b ? "true" : "false"
        default: return ""
        }
    }

    /// A Foundation object for `JSONSerialization`.
    var any: Any {
        switch self {
        case .null: return NSNull()
        case .bool(let b): return b
        case .number(let n): return n
        case .string(let s): return s
        case .array(let a): return a.map { $0.any }
        case .object(let o): return o.mapValues { $0.any }
        }
    }
}

// MARK: - API models

struct BuildPermission: Codable, Equatable, Identifiable {
    let id: String
    let label: String
}

struct BuildApp: Decodable, Identifiable, Equatable {
    let id: String
    let name: String
    let description: String?
    let icon: String?
    let accent: String?
    let status: String
    let lastError: String?
    let permissions: [BuildPermission]?
    let logicVersion: Int?
    let uiVersion: Int?
    let storageBytes: Int?
}

struct BuildProposal: Codable, Identifiable, Equatable {
    let id: String
    let kind: String?
    let appId: String?
    let name: String
    let description: String?
    let why: String?
    let permissions: [BuildPermission]?
    let status: String?
    let error: String?
}

struct BuildJob: Decodable, Identifiable, Equatable {
    let id: String
    let appId: String?
    let stage: String?
    let message: String?
    let attempt: Int?
    let attempts: Int?
    let done: Bool
    let ok: Bool
    let error: String?
}

struct BuildStatus: Decodable, Equatable {
    let available: Bool
    let reason: String?
    let mode: String?
}

struct AppsPayload: Decodable {
    let build: BuildStatus
    let apps: [BuildApp]
    let proposals: [BuildProposal]
    let jobs: [BuildJob]
    let capabilities: [BuildPermission]
}

struct CanvasReply: Decodable {
    let ok: Bool?
    let app: BuildApp?
    let canvas: JSONValue?
    let toast: String?
    let error: String?
}

struct AppSource: Decodable {
    let source: String?
    let app: BuildApp?
}

struct UsageMeter: Decodable, Identifiable, Equatable {
    let id: String
    let label: String
    let window: String
    let used: Int
    let limit: Int?
    let resetsAt: Int?
}

struct UsagePayload: Decodable {
    let unlimited: Bool
    let meters: [UsageMeter]
}

// MARK: - Store

@MainActor
final class BuildStore: ObservableObject {
    typealias Requester = (_ path: String, _ method: String, _ body: Any?) async throws -> Data

    @Published var payload: AppsPayload?
    @Published var loading = false
    @Published var error: String?
    @Published var usage: UsagePayload?
    @Published var usageError: String?

    private let requester: Requester
    private var watching: Set<String> = []
    var notify: (String) -> Void = { _ in }

    init(requester: @escaping Requester) {
        self.requester = requester
    }

    private func decode<T: Decodable>(_ type: T.Type, _ data: Data) throws -> T {
        try JSONDecoder().decode(T.self, from: data)
    }

    func load(quiet: Bool = false) async {
        if !quiet { loading = payload == nil }
        do {
            let data = try await requester("/api/apps", "GET", nil)
            let p = try decode(AppsPayload.self, data)
            payload = p
            error = nil
            for job in p.jobs where !job.done { watch(job.id) }
        } catch {
            if !quiet { self.error = error.localizedDescription }
        }
        loading = false
    }

    func create(name: String, description: String, permissions: [String]) async -> Bool {
        do {
            let data = try await requester("/api/apps", "POST", ["name": name, "description": description, "permissions": permissions])
            if let job = (try? JSONSerialization.jsonObject(with: data) as? [String: Any])?["job"] as? [String: Any], let id = job["id"] as? String {
                watch(id)
            }
            notify("Chalk is building it")
            await load(quiet: true)
            return true
        } catch {
            notify(error.localizedDescription)
            return false
        }
    }

    func approve(_ proposalID: String) async -> Bool {
        do {
            let data = try await requester("/api/apps/proposals/\(proposalID)/approve", "POST", [String: Any]())
            if let job = (try? JSONSerialization.jsonObject(with: data) as? [String: Any])?["job"] as? [String: Any], let id = job["id"] as? String {
                watch(id)
            }
            notify("Chalk is building it")
            await load(quiet: true)
            return true
        } catch {
            notify(error.localizedDescription)
            return false
        }
    }

    func dismiss(_ proposalID: String) async -> Bool {
        do {
            _ = try await requester("/api/apps/proposals/\(proposalID)/dismiss", "POST", [String: Any]())
            await load(quiet: true)
            return true
        } catch {
            notify(error.localizedDescription)
            return false
        }
    }

    func change(appID: String, instruction: String, interfaceOnly: Bool) async -> Bool {
        do {
            let data = try await requester("/api/apps/\(appID)/change", "POST", ["instruction": instruction, "scope": interfaceOnly ? "ui" : "both"])
            if let job = (try? JSONSerialization.jsonObject(with: data) as? [String: Any])?["job"] as? [String: Any], let id = job["id"] as? String {
                watch(id)
            }
            notify("Working on the change")
            await load(quiet: true)
            return true
        } catch {
            notify(error.localizedDescription)
            return false
        }
    }

    func delete(_ appID: String) async -> Bool {
        do {
            _ = try await requester("/api/apps/\(appID)", "DELETE", nil)
            await load(quiet: true)
            return true
        } catch {
            notify(error.localizedDescription)
            return false
        }
    }

    func canvas(_ appID: String) async throws -> CanvasReply {
        try decode(CanvasReply.self, try await requester("/api/apps/\(appID)/canvas", "GET", nil))
    }

    func source(_ appID: String) async -> AppSource? {
        try? decode(AppSource.self, try await requester("/api/apps/\(appID)/source", "GET", nil))
    }

    /// Sends one event to an application and returns its new screen.
    func event(appID: String, action: String, payload: JSONValue, inputs: [String: JSONValue]) async -> CanvasReply {
        let body: [String: Any] = ["action": action, "payload": payload.any, "inputs": JSONValue.object(inputs).any]
        do {
            let data = try await requester("/api/apps/\(appID)/event", "POST", body)
            let reply = try decode(CanvasReply.self, data)
            if reply.ok == false, let e = reply.error { notify(e) }
            if let t = reply.toast, !t.isEmpty { notify(t) }
            return reply
        } catch {
            notify(error.localizedDescription)
            return CanvasReply(ok: false, app: nil, canvas: nil, toast: nil, error: error.localizedDescription)
        }
    }

    func loadUsage() async {
        do {
            usage = try decode(UsagePayload.self, try await requester("/api/usage", "GET", nil))
            usageError = nil
        } catch {
            usageError = error.localizedDescription
        }
    }

    private func watch(_ jobID: String) {
        guard !watching.contains(jobID) else { return }
        watching.insert(jobID)
        Task { [weak self] in
            guard let self else { return }
            while true {
                try? await Task.sleep(nanoseconds: 1_800_000_000)
                guard let data = try? await self.requester("/api/apps/jobs/\(jobID)", "GET", nil),
                      let job = try? self.decode(BuildJob.self, data) else { break }
                if job.done {
                    self.notify(job.ok ? (job.message ?? "Your Bit is ready") : "Couldn't build it: \(job.message ?? "")")
                    break
                }
                await self.load(quiet: true)
            }
            self.watching.remove(jobID)
            await self.load(quiet: true)
        }
    }
}

// MARK: - Styling used only by this file

private extension Color {
    static func buildAccent(_ name: String?) -> Color {
        switch name {
        case "coral": return ChalkTheme.coral
        case "lilac": return ChalkTheme.lilac
        case "sun": return ChalkTheme.sun
        default: return ChalkTheme.mint
        }
    }

    static func buildTone(_ name: String?) -> Color {
        switch name {
        case "good": return ChalkTheme.mintDeep
        case "warn": return ChalkTheme.sun
        case "bad": return ChalkTheme.coral
        case "muted": return ChalkTheme.muted
        default: return ChalkTheme.ink
        }
    }
}

private struct BuildButtonStyle: ButtonStyle {
    enum Kind { case primary, soft, danger }
    var kind: Kind = .soft

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(.system(size: 13, weight: .semibold))
            .padding(.horizontal, 14)
            .padding(.vertical, 9)
            .foregroundStyle(kind == .primary ? ChalkTheme.bg : (kind == .danger ? ChalkTheme.coral : ChalkTheme.ink))
            .background(
                RoundedRectangle(cornerRadius: 11, style: .continuous)
                    .fill(kind == .primary ? ChalkTheme.ink : ChalkTheme.panel3)
            )
            .overlay(
                RoundedRectangle(cornerRadius: 11, style: .continuous)
                    .strokeBorder(kind == .danger ? ChalkTheme.coral.opacity(0.4) : ChalkTheme.lineStrong, lineWidth: 1)
            )
            .opacity(configuration.isPressed ? 0.8 : 1)
    }
}

private struct BuildSurface: ViewModifier {
    var accent: Color? = nil
    func body(content: Content) -> some View {
        content
            .padding(16)
            .background(RoundedRectangle(cornerRadius: 18, style: .continuous).fill(ChalkTheme.panel))
            .overlay(RoundedRectangle(cornerRadius: 18, style: .continuous).strokeBorder(ChalkTheme.line, lineWidth: 1))
            .overlay(alignment: .top) {
                if let accent {
                    Rectangle().fill(accent).frame(height: 2).clipShape(RoundedRectangle(cornerRadius: 18, style: .continuous))
                }
            }
    }
}

// MARK: - Canvas runtime

/// The state of one open canvas: what the person typed, and how events leave.
@MainActor
final class CanvasContext: ObservableObject {
    @Published var values: [String: JSONValue] = [:]
    @Published var busy = false
    private var serverValues: [String: JSONValue] = [:]
    private var liveTask: Task<Void, Never>?
    var send: (_ action: String, _ payload: JSONValue, _ inputs: [String: JSONValue]) async -> CanvasReply? = { _, _, _ in nil }
    var onTree: (JSONValue) -> Void = { _ in }

    /// Adopts a new tree: values the app changed win, everything the person typed stays.
    func adopt(_ tree: JSONValue, resetting names: Set<String> = []) {
        var seen: [String: JSONValue] = [:]
        Self.collectInputs(tree["root"], into: &seen)
        var next: [String: JSONValue] = [:]
        for (name, server) in seen {
            if let typed = values[name], serverValues[name] == server, !names.contains(name) {
                next[name] = typed
            } else {
                next[name] = server
            }
        }
        serverValues = seen
        values = next
    }

    nonisolated static func collectInputs(_ node: JSONValue, into out: inout [String: JSONValue]) {
        switch node["type"].string {
        case "input", "select":
            out[node["name"].text] = .string(node["value"].text)
        case "toggle":
            out[node["name"].text] = .bool(node["value"].bool ?? false)
        case "slider":
            out[node["name"].text] = .number(node["value"].double ?? 0)
        default: break
        }
        for child in node["children"].items { collectInputs(child, into: &out) }
        for tab in node["tabs"].items { for child in tab["children"].items { collectInputs(child, into: &out) } }
    }

    func inputs(named names: Set<String>? = nil) -> [String: JSONValue] {
        guard let names else { return values }
        return values.filter { names.contains($0.key) }
    }

    func fire(_ event: JSONValue, names: Set<String>? = nil, resetting: Set<String> = []) {
        guard !busy else { return }
        let action = event["action"].text
        guard !action.isEmpty else { return }
        busy = true
        Task {
            let reply = await send(action, event["payload"], inputs(named: names))
            if let tree = reply?.canvas {
                adopt(tree, resetting: reply?.ok == true ? resetting : [])
                onTree(tree)
            }
            busy = false
        }
    }

    /// Live inputs send a moment after the person stops typing.
    func fireLive(_ event: JSONValue) {
        liveTask?.cancel()
        liveTask = Task { [weak self] in
            try? await Task.sleep(nanoseconds: 350_000_000)
            guard !Task.isCancelled else { return }
            if self?.busy == true { return }
            self?.fire(event)
        }
    }
}

private func inputNames(in node: JSONValue) -> Set<String> {
    var found: [String: JSONValue] = [:]
    CanvasContext.collectInputs(node, into: &found)
    return Set(found.keys)
}

// MARK: - Canvas views

struct CanvasView: View {
    let tree: JSONValue
    @ObservedObject var context: CanvasContext

    var body: some View {
        CanvasNodeView(node: tree["root"], context: context)
            .disabled(context.busy)
            .opacity(context.busy ? 0.75 : 1)
            .animation(.easeOut(duration: 0.12), value: context.busy)
    }
}

private struct CanvasNodeView: View {
    let node: JSONValue
    @ObservedObject var context: CanvasContext

    var body: some View {
        content
    }

    private func children(_ list: [JSONValue]) -> some View {
        ForEach(Array(list.enumerated()), id: \.offset) { _, child in
            CanvasNodeView(node: child, context: context)
        }
    }

    private var gap: CGFloat { CGFloat(node["gap"].double ?? 12) }

    @ViewBuilder
    private var content: some View {
        switch node["type"].string ?? "" {
        case "column":
            VStack(alignment: horizontalAlignment(node["align"].string), spacing: gap) {
                children(node["children"].items)
            }
            .frame(maxWidth: .infinity, alignment: frameAlignment(node["align"].string))
        case "row":
            if node["wrap"].bool == true {
                FlowLayout(spacing: gap, lineSpacing: gap) { children(node["children"].items) }
            } else {
                HStack(spacing: gap) { children(node["children"].items) }
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
        case "grid":
            LazyVGrid(
                columns: [GridItem(.adaptive(minimum: CGFloat(min(node["min"].double ?? 220, 360))), spacing: gap, alignment: .top)],
                alignment: .leading,
                spacing: gap
            ) { children(node["children"].items) }
        case "card":
            VStack(alignment: .leading, spacing: 12) {
                if let title = node["title"].string, !title.isEmpty {
                    VStack(alignment: .leading, spacing: 2) {
                        Text(title).font(.system(size: 16, weight: .semibold)).foregroundStyle(ChalkTheme.ink)
                        if let sub = node["subtitle"].string, !sub.isEmpty {
                            Text(sub).font(.system(size: 12.5)).foregroundStyle(ChalkTheme.muted)
                        }
                    }
                }
                children(node["children"].items)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .modifier(BuildSurface(accent: .buildAccent(node["accent"].string)))
        case "section":
            VStack(alignment: .leading, spacing: 8) {
                Text(node["title"].text.uppercased())
                    .font(.system(size: 11.5, weight: .semibold)).tracking(0.8).foregroundStyle(ChalkTheme.faint)
                children(node["children"].items)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
        case "tabs":
            CanvasTabs(node: node, context: context)
        case "divider":
            Rectangle().fill(ChalkTheme.line).frame(height: 1)
        case "spacer":
            Color.clear.frame(height: CGFloat(node["size"].double ?? 12))
        case "text":
            Text(node["text"].text)
                .font(textFont(node["style"].string))
                .foregroundStyle(node["style"].string == "muted" || node["style"].string == "caption" ? ChalkTheme.muted : Color.buildTone(node["tone"].string))
                .multilineTextAlignment(node["align"].string == "center" ? .center : node["align"].string == "end" ? .trailing : .leading)
                .frame(maxWidth: .infinity, alignment: node["align"].string == "center" ? .center : node["align"].string == "end" ? .trailing : .leading)
                .textSelection(.enabled)
        case "stat":
            VStack(alignment: .leading, spacing: 2) {
                Text(node["label"].text).font(.system(size: 12)).foregroundStyle(ChalkTheme.muted)
                Text(node["value"].text).font(.system(size: 22, weight: .semibold)).monospacedDigit().foregroundStyle(Color.buildTone(node["tone"].string))
                if let hint = node["hint"].string, !hint.isEmpty { Text(hint).font(.system(size: 12)).foregroundStyle(ChalkTheme.faint) }
            }
            .padding(12)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(RoundedRectangle(cornerRadius: 14, style: .continuous).fill(ChalkTheme.panel2))
            .overlay(RoundedRectangle(cornerRadius: 14, style: .continuous).strokeBorder(ChalkTheme.line, lineWidth: 1))
        case "progress":
            VStack(alignment: .leading, spacing: 5) {
                HStack {
                    Text(node["label"].text).font(.system(size: 13)).foregroundStyle(ChalkTheme.ink)
                    Spacer()
                    Text("\(Int(((node["value"].double ?? 0) * 100).rounded()))%").font(.system(size: 12.5)).foregroundStyle(ChalkTheme.muted)
                }
                GeometryReader { geo in
                    ZStack(alignment: .leading) {
                        Capsule().fill(ChalkTheme.panel3)
                        Capsule().fill(ChalkTheme.mint).frame(width: geo.size.width * CGFloat(max(0, min(1, node["value"].double ?? 0))))
                    }
                }
                .frame(height: 8)
                if let caption = node["caption"].string, !caption.isEmpty { Text(caption).font(.system(size: 12)).foregroundStyle(ChalkTheme.muted) }
            }
        case "badge":
            Text(node["text"].text)
                .font(.system(size: 11.5, weight: .medium))
                .foregroundStyle(Color.buildTone(node["tone"].string))
                .padding(.horizontal, 9).padding(.vertical, 3)
                .background(Capsule().fill(ChalkTheme.panel3))
                .overlay(Capsule().strokeBorder(ChalkTheme.lineStrong, lineWidth: 1))
        case "link":
            if let url = URL(string: node["url"].text), ["http", "https"].contains(url.scheme?.lowercased() ?? "") {
                Link(node["text"].text, destination: url).font(.system(size: 13.5)).foregroundStyle(ChalkTheme.mint)
            }
        case "list":
            CanvasList(node: node, context: context)
        case "table":
            CanvasTable(node: node)
        case "chart":
            CanvasChart(node: node)
        case "input":
            CanvasInput(node: node, context: context)
        case "select":
            CanvasSelect(node: node, context: context)
        case "toggle":
            CanvasToggle(node: node, context: context)
        case "slider":
            CanvasSlider(node: node, context: context)
        case "button":
            CanvasButton(node: node, context: context, names: nil, resetting: [])
        case "form":
            CanvasForm(node: node, context: context)
        default:
            EmptyView()
        }
    }

    private func horizontalAlignment(_ a: String?) -> HorizontalAlignment {
        switch a {
        case "center": return .center
        case "end": return .trailing
        default: return .leading
        }
    }

    private func frameAlignment(_ a: String?) -> Alignment {
        switch a {
        case "center": return .center
        case "end": return .trailing
        default: return .leading
        }
    }

    private func textFont(_ style: String?) -> Font {
        switch style {
        case "title": return .system(size: 26, weight: .medium, design: .serif)
        case "heading": return .system(size: 18, weight: .semibold)
        case "subheading": return .system(size: 15, weight: .semibold)
        case "caption", "muted": return .system(size: 12.5)
        case "code": return .system(size: 12.5, design: .monospaced)
        default: return .system(size: 14)
        }
    }
}

private struct CanvasTabs: View {
    let node: JSONValue
    @ObservedObject var context: CanvasContext
    @State private var selected = 0

    var body: some View {
        let tabs = node["tabs"].items
        VStack(alignment: .leading, spacing: 12) {
            Picker("", selection: $selected) {
                ForEach(Array(tabs.enumerated()), id: \.offset) { index, tab in
                    Text(tab["label"].text).tag(index)
                }
            }
            .pickerStyle(.segmented)
            .labelsHidden()
            if tabs.indices.contains(selected) {
                VStack(alignment: .leading, spacing: 12) {
                    ForEach(Array(tabs[selected]["children"].items.enumerated()), id: \.offset) { _, child in
                        CanvasNodeView(node: child, context: context)
                    }
                }
            }
        }
    }
}

private struct CanvasList: View {
    let node: JSONValue
    @ObservedObject var context: CanvasContext

    var body: some View {
        let items = node["items"].items
        VStack(spacing: 0) {
            if items.isEmpty {
                Text(node["empty"].string ?? "Nothing here yet.")
                    .font(.system(size: 13)).foregroundStyle(ChalkTheme.muted)
                    .frame(maxWidth: .infinity, alignment: .leading).padding(.vertical, 10)
            }
            ForEach(Array(items.enumerated()), id: \.offset) { index, item in
                HStack(spacing: 12) {
                    if let icon = item["icon"].string, !icon.isEmpty { Text(icon).font(.system(size: 18)) }
                    VStack(alignment: .leading, spacing: 1) {
                        Text(item["title"].text).font(.system(size: 14)).foregroundStyle(Color.buildTone(item["tone"].string))
                        if let sub = item["subtitle"].string, !sub.isEmpty { Text(sub).font(.system(size: 12)).foregroundStyle(ChalkTheme.muted) }
                    }
                    Spacer(minLength: 8)
                    if let trailing = item["trailing"].string, !trailing.isEmpty {
                        Text(trailing).font(.system(size: 13.5)).monospacedDigit().foregroundStyle(ChalkTheme.inkSoft)
                    }
                    if !item["event"].isNull {
                        Button {
                            context.fire(item["event"])
                        } label: {
                            Image(systemName: "xmark").font(.system(size: 11, weight: .semibold)).foregroundStyle(ChalkTheme.faint).padding(6)
                        }
                        .buttonStyle(.plain)
                        .accessibilityLabel(item["event"]["action"].text.replacingOccurrences(of: "_", with: " "))
                    }
                }
                .padding(.vertical, 9)
                if index < items.count - 1 { Rectangle().fill(ChalkTheme.line).frame(height: 1) }
            }
        }
    }
}

private struct CanvasTable: View {
    let node: JSONValue

    var body: some View {
        let columns = node["columns"].items
        let rows = node["rows"].items
        if rows.isEmpty {
            Text(node["empty"].string ?? "No rows yet.").font(.system(size: 13)).foregroundStyle(ChalkTheme.muted)
        } else {
            ScrollView(.horizontal, showsIndicators: false) {
                Grid(alignment: .leading, horizontalSpacing: 16, verticalSpacing: 8) {
                    GridRow {
                        ForEach(Array(columns.enumerated()), id: \.offset) { _, c in
                            Text(c["label"].text).font(.system(size: 12, weight: .semibold)).foregroundStyle(ChalkTheme.muted)
                                .gridColumnAlignment(c["align"].string == "end" ? .trailing : .leading)
                        }
                    }
                    Divider().overlay(ChalkTheme.lineStrong)
                    ForEach(Array(rows.enumerated()), id: \.offset) { _, row in
                        GridRow {
                            ForEach(Array(row.items.enumerated()), id: \.offset) { _, cell in
                                Text(cell.text).font(.system(size: 13)).monospacedDigit().foregroundStyle(ChalkTheme.ink)
                            }
                        }
                    }
                }
            }
        }
    }
}

private struct ChartPoint: Identifiable {
    let id = UUID()
    let label: String
    let series: String
    let value: Double
}

private struct PieSlice: Shape {
    var start: Angle
    var end: Angle

    func path(in rect: CGRect) -> Path {
        var p = Path()
        let center = CGPoint(x: rect.midX, y: rect.midY)
        p.move(to: center)
        p.addArc(center: center, radius: min(rect.width, rect.height) / 2, startAngle: start, endAngle: end, clockwise: false)
        p.closeSubpath()
        return p
    }
}

/// A pie drawn with plain shapes so it works on every OS version Chalk supports.
private struct CanvasPie: View {
    let points: [(String, Double)]
    private let palette = [ChalkTheme.mint, ChalkTheme.coral, ChalkTheme.lilac, ChalkTheme.sun, Color(hex: 0x8fb7e8), Color(hex: 0xd6a0c8), Color(hex: 0xa8c97f), Color(hex: 0xe0b48a)]

    var body: some View {
        let values = points.map { max(0, $0.1) }
        let total = max(values.reduce(0, +), 0.000001)
        HStack(alignment: .top, spacing: 18) {
            ZStack {
                ForEach(Array(values.enumerated()), id: \.offset) { i, v in
                    let before = values.prefix(i).reduce(0, +)
                    PieSlice(start: .degrees(-90 + 360 * before / total), end: .degrees(-90 + 360 * (before + v) / total))
                        .fill(palette[i % palette.count])
                        .overlay(PieSlice(start: .degrees(-90 + 360 * before / total), end: .degrees(-90 + 360 * (before + v) / total)).stroke(ChalkTheme.panel, lineWidth: 2))
                }
            }
            .frame(width: 160, height: 160)
            VStack(alignment: .leading, spacing: 5) {
                ForEach(Array(points.prefix(10).enumerated()), id: \.offset) { i, p in
                    HStack(spacing: 7) {
                        RoundedRectangle(cornerRadius: 3).fill(palette[i % palette.count]).frame(width: 10, height: 10)
                        Text("\(p.0) · \(JSONValue.number(p.1).text)").font(.system(size: 12)).foregroundStyle(ChalkTheme.inkSoft)
                    }
                }
            }
        }
    }
}

private struct CanvasChart: View {
    let node: JSONValue

    private var points: [ChartPoint] {
        let labels = node["labels"].items.map { $0.text }
        var out: [ChartPoint] = []
        for (si, s) in node["series"].items.enumerated() {
            let name = s["name"].string?.isEmpty == false ? s["name"].text : "Series \(si + 1)"
            for (i, v) in s["values"].items.enumerated() {
                out.append(ChartPoint(label: i < labels.count ? labels[i] : String(i + 1), series: name, value: v.double ?? 0))
            }
        }
        return out
    }

    var body: some View {
        let pts = points
        let kind = node["kind"].string ?? "bar"
        VStack(alignment: .leading, spacing: 8) {
            if let title = node["title"].string, !title.isEmpty {
                Text(title).font(.system(size: 13)).foregroundStyle(ChalkTheme.inkSoft)
            }
            if pts.isEmpty {
                Text("No data yet.").font(.system(size: 13)).foregroundStyle(ChalkTheme.muted)
            } else if kind == "pie" {
                CanvasPie(points: pts.filter { $0.series == pts[0].series }.map { ($0.label, $0.value) })
            } else {
                Chart(pts) { p in
                    switch kind {
                    case "line":
                        LineMark(x: .value("Label", p.label), y: .value("Value", p.value)).foregroundStyle(by: .value("Series", p.series))
                        PointMark(x: .value("Label", p.label), y: .value("Value", p.value)).foregroundStyle(by: .value("Series", p.series))
                    case "area":
                        AreaMark(x: .value("Label", p.label), y: .value("Value", p.value)).foregroundStyle(by: .value("Series", p.series)).opacity(0.5)
                    default:
                        BarMark(x: .value("Label", p.label), y: .value("Value", p.value)).foregroundStyle(by: .value("Series", p.series))
                    }
                }
                .chartForegroundStyleScale(range: [ChalkTheme.mint, ChalkTheme.coral, ChalkTheme.lilac, ChalkTheme.sun])
                .frame(height: 220)
            }
        }
        .accessibilityElement(children: .combine)
        .accessibilityLabel(node["title"].string ?? "Chart")
    }
}

private struct CanvasInput: View {
    let node: JSONValue
    @ObservedObject var context: CanvasContext

    var body: some View {
        let name = node["name"].text
        let binding = Binding<String>(
            get: { context.values[name]?.text ?? "" },
            set: { newValue in
                context.values[name] = .string(newValue)
                if node["live"].bool == true, !node["event"].isNull { context.fireLive(node["event"]) }
            }
        )
        VStack(alignment: .leading, spacing: 5) {
            Text(node["label"].text).font(.system(size: 12.5)).foregroundStyle(ChalkTheme.muted)
            Group {
                if node["multiline"].bool == true {
                    TextField(node["placeholder"].string ?? "", text: binding, axis: .vertical).lineLimit(3...8)
                } else {
                    TextField(node["placeholder"].string ?? "", text: binding)
                }
            }
            .textFieldStyle(.plain)
            .font(.system(size: 14))
            .padding(.horizontal, 12).padding(.vertical, 10)
            .background(RoundedRectangle(cornerRadius: 12, style: .continuous).fill(ChalkTheme.panel2))
            .overlay(RoundedRectangle(cornerRadius: 12, style: .continuous).strokeBorder(ChalkTheme.lineStrong, lineWidth: 1))
            #if os(iOS)
            .keyboardType(node["kind"].string == "number" ? .decimalPad : node["kind"].string == "email" ? .emailAddress : .default)
            .textInputAutocapitalization(.never)
            .autocorrectionDisabled()
            #endif
        }
    }
}

private struct CanvasSelect: View {
    let node: JSONValue
    @ObservedObject var context: CanvasContext

    var body: some View {
        let name = node["name"].text
        let options = node["options"].items
        let binding = Binding<String>(
            get: { context.values[name]?.text ?? options.first?["value"].text ?? "" },
            set: { newValue in
                context.values[name] = .string(newValue)
                if !node["event"].isNull { context.fire(node["event"]) }
            }
        )
        VStack(alignment: .leading, spacing: 5) {
            Text(node["label"].text).font(.system(size: 12.5)).foregroundStyle(ChalkTheme.muted)
            Picker("", selection: binding) {
                ForEach(Array(options.enumerated()), id: \.offset) { _, o in Text(o["label"].text).tag(o["value"].text) }
            }
            .labelsHidden()
            .tint(ChalkTheme.mint)
        }
    }
}

private struct CanvasToggle: View {
    let node: JSONValue
    @ObservedObject var context: CanvasContext

    var body: some View {
        let name = node["name"].text
        let binding = Binding<Bool>(
            get: { context.values[name]?.bool ?? false },
            set: { newValue in
                context.values[name] = .bool(newValue)
                if !node["event"].isNull { context.fire(node["event"]) }
            }
        )
        Toggle(node["label"].text, isOn: binding).tint(ChalkTheme.mint).font(.system(size: 14))
    }
}

private struct CanvasSlider: View {
    let node: JSONValue
    @ObservedObject var context: CanvasContext

    var body: some View {
        let name = node["name"].text
        let lo = node["min"].double ?? 0
        let hi = max(node["max"].double ?? 100, lo + 0.000001)
        let binding = Binding<Double>(
            get: { context.values[name]?.double ?? lo },
            set: { context.values[name] = .number($0) }
        )
        VStack(alignment: .leading, spacing: 5) {
            HStack {
                Text(node["label"].text).font(.system(size: 12.5)).foregroundStyle(ChalkTheme.muted)
                Spacer()
                Text(JSONValue.number(binding.wrappedValue).text).font(.system(size: 12.5, weight: .semibold)).monospacedDigit().foregroundStyle(ChalkTheme.ink)
            }
            Slider(value: binding, in: lo...hi, step: node["step"].double ?? 1) { editing in
                if !editing, !node["event"].isNull { context.fire(node["event"]) }
            }
            .tint(ChalkTheme.mint)
        }
    }
}

private struct CanvasButton: View {
    let node: JSONValue
    @ObservedObject var context: CanvasContext
    let names: Set<String>?
    let resetting: Set<String>
    @State private var confirming = false

    var body: some View {
        Button(node["label"].text) {
            if node["confirm"].string?.isEmpty == false { confirming = true } else { context.fire(node["event"], names: names, resetting: resetting) }
        }
        .buttonStyle(BuildButtonStyle(kind: node["style"].string == "primary" ? .primary : node["style"].string == "danger" ? .danger : .soft))
        .confirmationDialog(node["confirm"].text, isPresented: $confirming, titleVisibility: .visible) {
            Button(node["label"].text, role: .destructive) { context.fire(node["event"], names: names, resetting: resetting) }
            Button("Cancel", role: .cancel) {}
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}

private struct CanvasForm: View {
    let node: JSONValue
    @ObservedObject var context: CanvasContext

    var body: some View {
        let names = inputNames(in: node)
        VStack(alignment: .leading, spacing: 12) {
            ForEach(Array(node["children"].items.enumerated()), id: \.offset) { _, child in
                CanvasNodeView(node: child, context: context)
            }
            Button(node["submit"]["label"].text) {
                context.fire(node["submit"]["event"], names: names, resetting: names)
            }
            .buttonStyle(BuildButtonStyle(kind: .primary))
        }
    }
}

// MARK: - Screens

/// One application: opens its canvas and carries events.
struct AppScreen: View {
    @EnvironmentObject private var build: BuildStore
    let app: BuildApp
    var onClose: () -> Void

    @StateObject private var context = CanvasContext()
    @State private var tree: JSONValue?
    @State private var failure: String?
    @State private var showDetails = false
    @State private var showChange = false

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack(spacing: 10) {
                Button { onClose() } label: { Label("Bits", systemImage: "chevron.left") }
                    .buttonStyle(.plain).foregroundStyle(ChalkTheme.muted).font(.system(size: 13, weight: .medium))
                Spacer()
                Button("Change…") { showChange = true }.buttonStyle(BuildButtonStyle())
                Button("Details") { showDetails = true }.buttonStyle(BuildButtonStyle())
            }
            HStack(spacing: 10) {
                Text(app.icon ?? "✨").font(.system(size: 24))
                Text(app.name).font(.chalkSerif(26, weight: .medium)).foregroundStyle(ChalkTheme.ink)
            }
            if let tree {
                CanvasView(tree: tree, context: context)
            } else if let failure {
                Text(failure).font(.system(size: 13)).foregroundStyle(ChalkTheme.coral)
            } else {
                ProgressView().tint(ChalkTheme.mint)
            }
        }
        .task(id: app.id) { await open() }
        .sheet(isPresented: $showChange) { ChangeSheet(app: app, isPresented: $showChange).environmentObject(build) }
        .sheet(isPresented: $showDetails) { AppDetailsSheet(app: app, isPresented: $showDetails, onDeleted: onClose).environmentObject(build) }
    }

    private func open() async {
        context.send = { action, payload, inputs in
            await build.event(appID: app.id, action: action, payload: payload, inputs: inputs)
        }
        context.onTree = { tree = $0 }
        do {
            let reply = try await build.canvas(app.id)
            if let canvas = reply.canvas {
                context.adopt(canvas)
                tree = canvas
            }
        } catch {
            failure = error.localizedDescription
        }
    }
}

struct ProposalCardView: View {
    @EnvironmentObject private var build: BuildStore
    let proposal: BuildProposal
    var compact = false
    @State private var status: String
    @State private var busy = false

    init(proposal: BuildProposal, compact: Bool = false) {
        self.proposal = proposal
        self.compact = compact
        _status = State(initialValue: proposal.status ?? "pending")
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            Text(proposal.kind == "new" ? "CHALK SUGGESTS A BIT" : "CHALK SUGGESTS A CHANGE")
                .font(.system(size: 10.5, weight: .semibold)).tracking(0.8).foregroundStyle(ChalkTheme.mint)
            Text(proposal.name).font(.system(size: 17, weight: .semibold)).foregroundStyle(ChalkTheme.ink)
            if let why = proposal.why, !why.isEmpty { Text(why).font(.system(size: 13.5)).foregroundStyle(ChalkTheme.inkSoft) }
            if let d = proposal.description, !d.isEmpty { Text(d).font(.system(size: 13)).foregroundStyle(ChalkTheme.muted) }
            VStack(alignment: .leading, spacing: 2) {
                Text("It would be allowed to:").font(.system(size: 12)).foregroundStyle(ChalkTheme.faint)
                ForEach(proposal.permissions ?? []) { p in
                    Text("• \(p.label)").font(.system(size: 12.5)).foregroundStyle(ChalkTheme.inkSoft)
                }
                if (proposal.permissions ?? []).isEmpty {
                    Text("• Works on its own. Nothing extra.").font(.system(size: 12.5)).foregroundStyle(ChalkTheme.inkSoft)
                }
            }
            if status == "pending" {
                HStack(spacing: 8) {
                    Button("Build it") {
                        busy = true
                        Task {
                            let ok = await build.approve(proposal.id)
                            status = ok ? "building" : "pending"
                            busy = false
                        }
                    }
                    .buttonStyle(BuildButtonStyle(kind: .primary))
                    Button("Not now") {
                        busy = true
                        Task {
                            let ok = await build.dismiss(proposal.id)
                            status = ok ? "dismissed" : "pending"
                            busy = false
                        }
                    }
                    .buttonStyle(BuildButtonStyle())
                    Spacer()
                }
                .disabled(busy)
            } else {
                Text(statusText).font(.system(size: 12.5)).foregroundStyle(ChalkTheme.muted)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .modifier(BuildSurface(accent: ChalkTheme.mint))
    }

    private var statusText: String {
        switch status {
        case "building": return "Building… you can keep chatting."
        case "built": return "Built. Find it in Bits."
        case "failed": return proposal.error ?? "Could not be built."
        case "dismissed": return "Dismissed."
        default: return status
        }
    }
}

struct NewAppSheet: View {
    @EnvironmentObject private var build: BuildStore
    @Binding var isPresented: Bool
    @State private var name = ""
    @State private var description = ""
    @State private var selected: Set<String> = ["storage"]
    @State private var busy = false

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 12) {
                Text("New Bit").font(.chalkSerif(26, weight: .medium)).foregroundStyle(ChalkTheme.ink)
                Text("Describe what it should do. Chalk writes it, checks it and tests it in a sandbox before you see it.")
                    .font(.system(size: 13)).foregroundStyle(ChalkTheme.muted)
                TextField("Name (optional)", text: $name).textFieldStyle(.roundedBorder)
                TextField("e.g. A mortgage calculator with a chart of interest over time", text: $description, axis: .vertical)
                    .lineLimit(4...10).textFieldStyle(.roundedBorder)
                Text("What may it do?").font(.system(size: 12)).foregroundStyle(ChalkTheme.faint)
                ForEach(build.payload?.capabilities ?? []) { cap in
                    Toggle(cap.label, isOn: Binding(
                        get: { selected.contains(cap.id) },
                        set: { on in if on { selected.insert(cap.id) } else { selected.remove(cap.id) } }
                    ))
                    .tint(ChalkTheme.mint).font(.system(size: 13.5))
                }
                HStack {
                    Spacer()
                    Button("Cancel") { isPresented = false }.buttonStyle(BuildButtonStyle())
                    Button("Build it") {
                        busy = true
                        Task {
                            if await build.create(name: name, description: description, permissions: Array(selected)) { isPresented = false }
                            busy = false
                        }
                    }
                    .buttonStyle(BuildButtonStyle(kind: .primary))
                    .disabled(busy || description.trimmingCharacters(in: .whitespacesAndNewlines).count < 10)
                }
            }
            .padding(22)
        }
        .background(ChalkTheme.bg)
        #if os(macOS)
        .frame(width: 520, height: 520)
        #endif
    }
}

struct ChangeSheet: View {
    @EnvironmentObject private var build: BuildStore
    let app: BuildApp
    @Binding var isPresented: Bool
    @State private var text = ""
    @State private var interfaceOnly = false
    @State private var busy = false

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("Change \(app.name)").font(.chalkSerif(24, weight: .medium)).foregroundStyle(ChalkTheme.ink)
            Text("If the change fails, the version you have now keeps working.").font(.system(size: 13)).foregroundStyle(ChalkTheme.muted)
            TextField("e.g. Add a monthly chart, or make the layout simpler", text: $text, axis: .vertical)
                .lineLimit(3...8).textFieldStyle(.roundedBorder)
            Toggle("Layout only (instant, no rebuild)", isOn: $interfaceOnly).tint(ChalkTheme.mint).font(.system(size: 13.5))
            HStack {
                Spacer()
                Button("Cancel") { isPresented = false }.buttonStyle(BuildButtonStyle())
                Button("Build the change") {
                    busy = true
                    Task {
                        if await build.change(appID: app.id, instruction: text, interfaceOnly: interfaceOnly) { isPresented = false }
                        busy = false
                    }
                }
                .buttonStyle(BuildButtonStyle(kind: .primary))
                .disabled(busy || text.trimmingCharacters(in: .whitespacesAndNewlines).count < 4)
            }
        }
        .padding(22)
        .background(ChalkTheme.bg)
        #if os(macOS)
        .frame(width: 480)
        #endif
    }
}

struct AppDetailsSheet: View {
    @EnvironmentObject private var build: BuildStore
    let app: BuildApp
    @Binding var isPresented: Bool
    var onDeleted: () -> Void
    @State private var source = ""
    @State private var confirmDelete = false

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 10) {
                Text(app.name).font(.chalkSerif(24, weight: .medium)).foregroundStyle(ChalkTheme.ink)
                if let d = app.description, !d.isEmpty { Text(d).font(.system(size: 13)).foregroundStyle(ChalkTheme.muted) }
                Text("Permissions").font(.system(size: 12)).foregroundStyle(ChalkTheme.faint)
                ForEach(app.permissions ?? []) { p in Text("• \(p.label)").font(.system(size: 13)).foregroundStyle(ChalkTheme.inkSoft) }
                if (app.permissions ?? []).isEmpty { Text("• Works on its own. Nothing extra.").font(.system(size: 13)).foregroundStyle(ChalkTheme.inkSoft) }
                Text("Logic v\(app.logicVersion ?? 0) · interface v\(app.uiVersion ?? 0) · \((app.storageBytes ?? 0) / 1024) KB stored")
                    .font(.system(size: 12)).foregroundStyle(ChalkTheme.faint)
                if let e = app.lastError, !e.isEmpty { Text(e).font(.system(size: 12.5)).foregroundStyle(ChalkTheme.coral) }
                Text(source.isEmpty ? "Loading source…" : source)
                    .font(.system(size: 11.5, design: .monospaced)).foregroundStyle(ChalkTheme.inkSoft)
                    .padding(12).frame(maxWidth: .infinity, alignment: .leading)
                    .background(RoundedRectangle(cornerRadius: 12, style: .continuous).fill(ChalkTheme.bg2))
                    .textSelection(.enabled)
                HStack {
                    Button("Delete Bit") { confirmDelete = true }.buttonStyle(BuildButtonStyle(kind: .danger))
                    Spacer()
                    Button("Done") { isPresented = false }.buttonStyle(BuildButtonStyle(kind: .primary))
                }
                .padding(.top, 6)
            }
            .padding(22)
        }
        .background(ChalkTheme.bg)
        .task { source = await build.source(app.id)?.source ?? "" }
        .confirmationDialog("Delete \(app.name) and everything it stored? This can't be undone.", isPresented: $confirmDelete, titleVisibility: .visible) {
            Button("Delete", role: .destructive) {
                Task {
                    if await build.delete(app.id) { isPresented = false; onDeleted() }
                }
            }
            Button("Cancel", role: .cancel) {}
        }
        #if os(macOS)
        .frame(width: 560, height: 560)
        #endif
    }
}

/// The Bits tab / section.
struct AppsView: View {
    @EnvironmentObject private var build: BuildStore
    @State private var open: BuildApp?
    @State private var showNew = false

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 18) {
                if let app = open {
                    AppScreen(app: app) { open = nil; Task { await build.load(quiet: true) } }
                } else {
                    list
                }
            }
            .padding(20)
            .frame(maxWidth: 900, alignment: .leading)
            .frame(maxWidth: .infinity)
        }
        .background(ChalkTheme.bg)
        .task { await build.load() }
        .refreshable { await build.load(quiet: true) }
        .sheet(isPresented: $showNew) { NewAppSheet(isPresented: $showNew).environmentObject(build) }
    }

    @ViewBuilder
    private var list: some View {
        HStack(alignment: .bottom) {
            VStack(alignment: .leading, spacing: 4) {
                Text("CHALK BUILD").font(.system(size: 11, weight: .semibold)).tracking(1).foregroundStyle(ChalkTheme.mint)
                Text("Bits").font(.chalkSerif(32, weight: .medium)).foregroundStyle(ChalkTheme.ink)
                Text("Little pieces of Chalk: small tools it builds for you. Each runs in a locked-down sandbox and keeps its own data.")
                    .font(.system(size: 13)).foregroundStyle(ChalkTheme.muted)
            }
            Spacer()
            Button("New Bit") { showNew = true }
                .buttonStyle(BuildButtonStyle(kind: .primary))
                .disabled(build.payload?.build.available == false)
        }
        if let payload = build.payload {
            if !payload.build.available {
                Text(payload.build.reason ?? "Chalk Build isn't available on this server.")
                    .font(.system(size: 13)).foregroundStyle(ChalkTheme.inkSoft)
                    .modifier(BuildSurface())
            }
            ForEach(payload.jobs.filter { !$0.done }) { job in
                VStack(alignment: .leading, spacing: 2) {
                    Text("Building…").font(.system(size: 13.5, weight: .semibold)).foregroundStyle(ChalkTheme.ink)
                    Text(job.message ?? "").font(.system(size: 12.5)).foregroundStyle(ChalkTheme.muted)
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .modifier(BuildSurface())
            }
            if !payload.proposals.isEmpty {
                Text("SUGGESTED FOR YOU").font(.system(size: 11, weight: .semibold)).tracking(0.8).foregroundStyle(ChalkTheme.faint)
                ForEach(payload.proposals) { p in ProposalCardView(proposal: p) }
            }
            if payload.apps.isEmpty {
                Text("No Bits yet. Ask Chalk for a calculator or tracker in chat, or tap New Bit.")
                    .font(.system(size: 13.5)).foregroundStyle(ChalkTheme.muted)
                    .frame(maxWidth: .infinity).padding(.vertical, 30)
            } else {
                LazyVGrid(columns: [GridItem(.adaptive(minimum: 220), spacing: 12, alignment: .top)], spacing: 12) {
                    ForEach(payload.apps) { app in
                        Button {
                            if app.status == "ready" { open = app } else { build.notify(app.status == "building" ? "Still building…" : (app.lastError ?? "That build didn't finish.")) }
                        } label: {
                            VStack(alignment: .leading, spacing: 6) {
                                HStack {
                                    Text(app.icon ?? "✨").font(.system(size: 22))
                                    Spacer()
                                    if app.status != "ready" {
                                        Text(app.status == "building" ? "Building…" : "Failed")
                                            .font(.system(size: 11)).foregroundStyle(app.status == "failed" ? ChalkTheme.coral : ChalkTheme.faint)
                                    }
                                }
                                Text(app.name).font(.system(size: 16, weight: .semibold)).foregroundStyle(ChalkTheme.ink)
                                Text(app.description ?? "").font(.system(size: 12.5)).foregroundStyle(ChalkTheme.muted).lineLimit(3)
                            }
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .modifier(BuildSurface(accent: .buildAccent(app.accent)))
                        }
                        .buttonStyle(.plain)
                    }
                }
            }
        } else if build.loading {
            ProgressView().tint(ChalkTheme.mint).frame(maxWidth: .infinity).padding(.top, 40)
        } else if let e = build.error {
            Text(e).font(.system(size: 13)).foregroundStyle(ChalkTheme.coral)
        }
    }
}

/// Usage meters for Settings, the same numbers on every client.
struct UsageSection: View {
    @EnvironmentObject private var build: BuildStore

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            if let usage = build.usage {
                if usage.unlimited {
                    Text("This account has no usage limits.").font(.system(size: 13)).foregroundStyle(ChalkTheme.muted)
                }
                ForEach(usage.meters.filter { $0.used > 0 || $0.limit != nil }) { m in
                    VStack(alignment: .leading, spacing: 4) {
                        HStack {
                            Text(m.label).font(.system(size: 13)).foregroundStyle(ChalkTheme.ink)
                            Spacer()
                            Text(m.limit.map { "\(short(m.used)) of \(short($0))" } ?? short(m.used))
                                .font(.system(size: 12.5)).monospacedDigit().foregroundStyle(ChalkTheme.muted)
                        }
                        GeometryReader { geo in
                            let pct = m.limit.map { min(1, Double(m.used) / Double(max($0, 1))) } ?? 0
                            ZStack(alignment: .leading) {
                                Capsule().fill(ChalkTheme.panel3)
                                Capsule().fill(pct >= 0.9 ? ChalkTheme.coral : ChalkTheme.mint).frame(width: geo.size.width * pct)
                            }
                        }
                        .frame(height: 6)
                    }
                }
                Text("AI usage is estimated from text length. These limits are generous and exist to prevent runaway use, not to ration it.")
                    .font(.system(size: 11.5)).foregroundStyle(ChalkTheme.faint)
            } else if let e = build.usageError {
                Text(e).font(.system(size: 13)).foregroundStyle(ChalkTheme.coral)
            } else {
                ProgressView().tint(ChalkTheme.mint)
            }
        }
        .task { await build.loadUsage() }
    }

    private func short(_ n: Int) -> String {
        if n >= 1_000_000 { return String(format: n >= 10_000_000 ? "%.0fM" : "%.1fM", Double(n) / 1_000_000) }
        if n >= 1_000 { return String(format: n >= 10_000 ? "%.0fk" : "%.1fk", Double(n) / 1_000) }
        return String(n)
    }
}
