import SwiftUI

// Chalk Build Pro for the native clients: models, store and the live task session.
//
// This file is identical in the iPhone and Mac targets. Build Pro is a coding agent that works
// on the person's own computer; Chalk Cloud decides what to do and keeps the history. This file
// only reads what the server reports (`/api/buildpro/*`) and sends what the person decided. It
// never decides entitlement and never executes anything.
//
// Decoding is deliberately forgiving: every model is built from a `JSONValue`, so unknown fields,
// missing fields, wrong types and states a newer server invents can never crash the app. They
// fall back to a plain default and are shown as "unknown" rather than guessed at.

// MARK: - Errors

/// A failed Build Pro request. `status` is 0 when the request never got an answer.
struct BuildProError: LocalizedError, Equatable {
    var status: Int
    var code: String?
    var message: String
    var resetsAt: Int?
    var holderTaskId: String?
    var cancelled = false

    var errorDescription: String? { message }

    init(status: Int, code: String? = nil, message: String, resetsAt: Int? = nil, holderTaskId: String? = nil, cancelled: Bool = false) {
        self.status = status
        self.code = code
        self.message = message
        self.resetsAt = resetsAt
        self.holderTaskId = holderTaskId
        self.cancelled = cancelled
    }

    /// From an HTTP error response. Only the server's own `error` sentence is ever shown; a body
    /// that is not Chalk's JSON (a proxy page, say) is replaced by a plain sentence.
    init(status: Int, body: Data) {
        let json = (try? JSONDecoder().decode(JSONValue.self, from: body)) ?? .null
        let text = (json["error"].string ?? json["message"].string ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
        self.status = status
        self.code = json["code"].nonEmpty
        self.message = text.isEmpty ? Self.fallback(status) : text
        self.resetsAt = json["resetsAt"].asSeconds
        self.holderTaskId = json["holderTaskId"].nonEmpty
    }

    static func connection(_ error: URLError) -> BuildProError {
        switch error.code {
        case .cancelled:
            return BuildProError(status: 0, code: "cancelled", message: "That request was interrupted.", cancelled: true)
        case .timedOut:
            return BuildProError(status: 0, message: "Chalk is taking longer than usual. Try again in a moment.")
        default:
            return BuildProError(status: 0, message: "Can't reach Chalk right now. Check your connection and try again.")
        }
    }

    static func fallback(_ status: Int) -> String {
        switch status {
        case 403: return "Build Pro isn't available on your account."
        case 404: return "That isn't available any more."
        case 429: return "That's a lot of requests. Try again in a moment."
        case 500...: return "Chalk ran into a problem. Try again in a moment."
        default: return "Chalk couldn't do that (HTTP \(status))."
        }
    }

    enum Kind { case pro, limit, offline, busy, unavailable, missing, other }

    var kind: Kind {
        if status == 403, code == "pro_required" || code == "pro_suspended" { return .pro }
        if code == "usage_limit" { return .limit }
        if status == 409, code == "agent_offline" { return .offline }
        if status == 409, code == "project_busy" { return .busy }
        if status == 409, code == "project_unavailable" { return .unavailable }
        if status == 404 { return .missing }
        return .other
    }
}

// MARK: - Transport

/// How the store reaches the server. The app's own session supplies it, so Build Pro shares the
/// bearer session and server of every other screen.
struct BuildProTransport {
    /// Sends one request and returns the body of a 2xx answer; any other answer throws `BuildProError`.
    var send: (_ path: String, _ method: String, _ body: Any?) async throws -> Data
    /// Streams the lines of an NDJSON response. Throws `BuildProError` for a non-2xx answer.
    var lines: (_ path: String) -> AsyncThrowingStream<String, Error>
}

// MARK: - JSON helpers

extension JSONValue {
    var asInt: Int? {
        if case .number(let n) = self, n.isFinite, abs(n) < 9.0e15 { return Int(n) }
        return nil
    }

    /// Unix seconds; tolerates a value sent in milliseconds.
    var asSeconds: Int? {
        guard let n = asInt, n > 0 else { return nil }
        return n > 1_000_000_000_000 ? n / 1000 : n
    }

    var asStrings: [String] { items.compactMap { $0.string } }

    /// A string with surrounding whitespace removed; nil when absent or blank.
    var nonEmpty: String? {
        guard let s = string?.trimmingCharacters(in: .whitespacesAndNewlines), !s.isEmpty else { return nil }
        return s
    }
}

// MARK: - Meaning tables (plain words)

enum BPTone { case mint, sun, coral, lilac, muted }

struct BPStateInfo {
    let label: String
    let tone: BPTone
    let live: Bool
    let final: Bool
}

enum BPState {
    static let table: [String: BPStateInfo] = [
        "queued": BPStateInfo(label: "Waiting to start", tone: .muted, live: false, final: false),
        "preflight": BPStateInfo(label: "Checking your project", tone: .mint, live: true, final: false),
        "running": BPStateInfo(label: "Working…", tone: .mint, live: true, final: false),
        "waiting_approval": BPStateInfo(label: "Waiting for your OK", tone: .sun, live: false, final: false),
        "paused": BPStateInfo(label: "Paused", tone: .sun, live: false, final: false),
        "cancelling": BPStateInfo(label: "Stopping…", tone: .muted, live: false, final: false),
        "succeeded": BPStateInfo(label: "Done — verified", tone: .mint, live: false, final: true),
        "completed_unverified": BPStateInfo(label: "Done — not verified", tone: .sun, live: false, final: true),
        "failed": BPStateInfo(label: "Failed", tone: .coral, live: false, final: true),
        "cancelled": BPStateInfo(label: "Cancelled", tone: .muted, live: false, final: true),
        "interrupted": BPStateInfo(label: "Interrupted", tone: .coral, live: false, final: true),
        "rejected": BPStateInfo(label: "Rejected", tone: .coral, live: false, final: true),
    ]

    static func info(_ state: String) -> BPStateInfo? { table[state] }
    static func isFinal(_ state: String) -> Bool { table[state]?.final ?? false }
}

enum BPFreshness {
    /// Label, tone and a sentence on what it means. Unknown values are shown as they are.
    static func describe(_ raw: String) -> (label: String, tone: BPTone, note: String) {
        switch raw {
        case "current": return ("Current", .mint, "Checked recently, and nothing has changed since.")
        case "changes_detected": return ("Changes detected", .sun, "Something in the project changed since Chalk last looked. Refresh so its notes catch up.")
        case "refreshing": return ("Refreshing", .lilac, "Chalk is re-reading the project right now.")
        case "stale": return ("Stale", .sun, "It has been a while since Chalk checked, or the branch changed. Refresh before relying on its notes.")
        case "unavailable": return ("Unavailable", .coral, "The folder is missing or is a different project now. Find it again to reconnect it.")
        case "needs_attention": return ("Needs attention", .coral, "Something needs a person: a conflict, a repository Chalk cannot read, or a failed refresh.")
        default: return (raw.isEmpty ? "Unknown" : raw.replacingOccurrences(of: "_", with: " ").capitalized, .muted, "Chalk is not sure how up to date its notes are.")
        }
    }
}

enum BPApprovalKind {
    static func describe(_ raw: String) -> (label: String, tone: BPTone, symbol: String, warning: String?) {
        switch raw {
        case "destructive": return ("Destructive", .coral, "exclamationmark.triangle", "This can delete or overwrite work and may not be reversible.")
        case "push": return ("Sends code out", .coral, "exclamationmark.triangle", "This sends your commits to another place, such as GitHub.")
        case "deploy": return ("Publishes", .coral, "exclamationmark.triangle", "This publishes something outside your computer.")
        case "network": return ("Uses the internet", .sun, "info.circle", nil)
        case "install": return ("Installs packages", .sun, "info.circle", nil)
        case "sensitive_file": return ("Sensitive file", .sun, "lock.shield", "It wants to read or change a file that may hold passwords or keys.")
        case "external_change": return ("Changed underneath", .lilac, "pause.circle", nil)
        default: return ("Needs your OK", .sun, "info.circle", nil)
        }
    }

    /// Kinds that can never be pre-approved, whatever else the server says.
    static let neverAlways: Set<String> = ["destructive", "push", "deploy", "external_change", "sensitive_file"]
}

// MARK: - Models

struct BPPlan: Equatable {
    var label: String
    var tier: String
    var message: String

    init(json: JSONValue) {
        label = json["label"].nonEmpty ?? "Chalk"
        tier = json["tier"].string ?? ""
        message = json["message"].nonEmpty ?? ""
    }
}

struct BPAgent: Equatable {
    enum State { case none, offline, online, unknown }
    var raw: String
    var deviceId: String?
    var deviceName: String?
    var lastSeenAt: Int?
    var explanation: String

    var state: State {
        switch raw {
        case "none": return .none
        case "offline": return .offline
        case "online": return .online
        default: return .unknown
        }
    }

    init(json: JSONValue) {
        raw = json["state"].string ?? "none"
        deviceId = json["deviceId"].nonEmpty
        deviceName = json["deviceName"].nonEmpty
        lastSeenAt = json["lastSeenAt"].asSeconds
        explanation = json["explanation"].nonEmpty ?? ""
    }
}

struct BPEngine: Equatable, Identifiable {
    var id: String
    var name: String
    var version: String?
    var available: Bool
    var note: String?

    init(json: JSONValue) {
        id = json["id"].string ?? UUID().uuidString
        name = json["name"].nonEmpty ?? json["id"].nonEmpty ?? "Engine"
        version = json["version"].nonEmpty
        available = json["available"].bool ?? false
        note = json["note"].nonEmpty
    }
}

struct BPDevice: Equatable, Identifiable {
    var id: String
    var name: String
    var platform: String
    var agentVersion: String
    var online: Bool
    var lastSeenAt: Int?
    var createdAt: Int?
    var engines: [BPEngine]
    var authorizedRoots: [String]
    var revokedAt: Int?

    init(json: JSONValue) {
        id = json["id"].string ?? ""
        name = json["name"].nonEmpty ?? "Computer"
        platform = json["platform"].nonEmpty ?? ""
        agentVersion = json["agentVersion"].nonEmpty ?? ""
        online = json["online"].bool ?? false
        lastSeenAt = json["lastSeenAt"].asSeconds
        createdAt = json["createdAt"].asSeconds
        engines = json["engines"].items.map(BPEngine.init(json:))
        authorizedRoots = json["authorizedRoots"].asStrings
        revokedAt = json["revokedAt"].asSeconds
    }
}

struct BPGit: Equatable {
    var branch: String?
    var head: String?
    var detached: Bool
    var dirty: Bool
    var changedFiles: Int

    init(json: JSONValue) {
        branch = json["branch"].nonEmpty
        head = json["head"].nonEmpty
        detached = json["detached"].bool ?? false
        dirty = json["dirty"].bool ?? false
        changedFiles = json["changedFiles"].asInt ?? 0
    }
}

struct BPCommand: Equatable, Identifiable {
    var label: String
    var command: String
    var verifiedAt: Int?
    var lastOk: Bool?
    var id: String { label + "|" + command }

    init(json: JSONValue) {
        label = json["label"].nonEmpty ?? "Command"
        command = json["command"].string ?? ""
        verifiedAt = json["verifiedAt"].asSeconds
        lastOk = json["lastOk"].bool
    }
}

struct BPProject: Equatable, Identifiable {
    var id: String
    var name: String
    var displayPath: String
    var description: String
    var language: String?
    var framework: String?
    var git: BPGit?
    var freshness: String
    var freshnessNote: String?
    var entryPoints: [String]
    var buildCommands: [BPCommand]
    var testCommands: [BPCommand]
    var summary: String?
    var lastActivityAt: Int?
    var updatedAt: Int?
    var deviceId: String
    var deviceName: String
    var online: Bool?
    var activeTaskId: String?

    var isUnavailable: Bool { freshness == "unavailable" }
    var isRefreshing: Bool { freshness == "refreshing" }
    var stack: String { [language, framework].compactMap { $0 }.joined(separator: " · ") }

    init(json: JSONValue) {
        id = json["id"].string ?? ""
        name = json["name"].nonEmpty ?? "Project"
        displayPath = json["displayPath"].string ?? ""
        description = json["description"].string ?? ""
        language = json["language"].nonEmpty
        framework = json["framework"].nonEmpty
        git = json["git"].isNull ? nil : BPGit(json: json["git"])
        freshness = json["freshness"].string ?? ""
        freshnessNote = json["freshnessNote"].nonEmpty
        entryPoints = json["entryPoints"].asStrings
        buildCommands = json["buildCommands"].items.map(BPCommand.init(json:))
        testCommands = json["testCommands"].items.map(BPCommand.init(json:))
        summary = json["summary"].nonEmpty
        lastActivityAt = json["lastActivityAt"].asSeconds
        updatedAt = json["updatedAt"].asSeconds
        deviceId = json["deviceId"].string ?? ""
        deviceName = json["deviceName"].nonEmpty ?? "Computer"
        online = json["online"].bool
        activeTaskId = json["activeTaskId"].nonEmpty
    }
}

struct BPCandidate: Equatable, Identifiable {
    var id: String
    var name: String
    var displayPath: String
    var remote: String?
    var language: String?
    var matchesProject: String?

    init(json: JSONValue) {
        id = json["candidateId"].string ?? ""
        name = json["name"].nonEmpty ?? "Project"
        displayPath = json["displayPath"].string ?? ""
        remote = json["remote"].nonEmpty
        language = json["language"].nonEmpty
        matchesProject = json["matchesProject"].nonEmpty
    }
}

struct BPCapability: Equatable, Identifiable {
    var id: String
    var label: String
    var description: String

    init(json: JSONValue) {
        id = json["id"].string ?? ""
        label = json["label"].nonEmpty ?? json["id"].string ?? ""
        description = json["description"].string ?? ""
    }
}

struct BPMeter: Equatable, Identifiable {
    var id: String
    var label: String
    var used: Int
    var limit: Int?
    var resetsAt: Int?

    init(json: JSONValue) {
        id = json["id"].string ?? UUID().uuidString
        label = json["label"].nonEmpty ?? "Usage"
        used = json["used"].asInt ?? 0
        limit = json["limit"].asInt
        resetsAt = json["resetsAt"].asSeconds
    }
}

struct BPFileChange: Equatable, Identifiable {
    var path: String
    var kind: String
    var additions: Int
    var deletions: Int
    var redacted: Bool
    var hadPriorChanges: Bool
    var id: String { path }

    init(json: JSONValue) {
        path = json["path"].string ?? ""
        kind = json["kind"].string ?? "modified"
        additions = json["additions"].asInt ?? 0
        deletions = json["deletions"].asInt ?? 0
        redacted = json["redacted"].bool ?? false
        hadPriorChanges = json["hadPriorChanges"].bool ?? false
    }

    /// One letter, a word and a tone for the kind of change.
    var badge: (letter: String, word: String, tone: BPTone) {
        switch kind {
        case "added": return ("A", "Added", .mint)
        case "deleted": return ("D", "Deleted", .coral)
        case "renamed": return ("R", "Renamed", .lilac)
        case "modified": return ("M", "Changed", .sun)
        default: return ("?", "Changed", .muted)
        }
    }
}

struct BPApproval: Equatable, Identifiable {
    var id: String
    var kind: String
    var capability: String?
    var title: String
    var detail: String
    var command: String?
    var paths: [String]
    /// Computed by the server. Missing means no: "always allow" is only offered when it says yes.
    var canAlwaysAllow: Bool

    init(json: JSONValue) {
        id = json["id"].string ?? ""
        kind = json["kind"].string ?? "other"
        capability = json["capability"].nonEmpty
        title = json["title"].nonEmpty ?? "Chalk needs your OK"
        detail = json["detail"].string ?? ""
        command = json["command"].string.flatMap { $0.isEmpty ? nil : $0 }
        paths = json["paths"].asStrings
        canAlwaysAllow = (json["canAlwaysAllow"].bool ?? false) && !BPApprovalKind.neverAlways.contains(json["kind"].string ?? "other")
    }

    var isExternalChange: Bool { kind == "external_change" }
}

struct BPCheck: Equatable {
    var command: String?
    var status: String
    var outputTail: String?

    init(json: JSONValue) {
        command = json["command"].nonEmpty
        status = json["status"].string ?? ""
        outputTail = json["outputTail"].nonEmpty
    }
}

struct BPVerification: Equatable {
    var engineExitOk: Bool?
    var repoChanged: Bool?
    var build: BPCheck?
    var tests: BPCheck?
    var undeclaredChanges: [String]
    var externalChanges: [String]
    var notes: [String]

    init(json: JSONValue) {
        engineExitOk = json["engineExitOk"].bool
        repoChanged = json["repoChanged"].bool
        build = json["build"].isNull ? nil : BPCheck(json: json["build"])
        tests = json["tests"].isNull ? nil : BPCheck(json: json["tests"])
        undeclaredChanges = json["undeclaredChanges"].asStrings
        externalChanges = json["externalChanges"].asStrings
        notes = json["notes"].asStrings
    }
}

struct BPDiff: Equatable {
    var patch: String
    var truncated: Bool
    var omittedPaths: [String]

    init(json: JSONValue) {
        patch = json["patch"].string ?? ""
        truncated = json["truncated"].bool ?? false
        omittedPaths = json["omittedPaths"].asStrings
    }
}

struct BPOutcome: Equatable {
    var state: String
    var summary: String
    var error: String?
    var verification: BPVerification?
    var changedFiles: [BPFileChange]
    var diff: BPDiff?
    var commandsRun: Int?
    var durationSecs: Int?
    var branch: String?
    var headBefore: String?
    var headAfter: String?

    init(json: JSONValue) {
        state = json["state"].string ?? ""
        summary = json["summary"].string ?? ""
        error = json["error"].nonEmpty
        verification = json["verification"].isNull ? nil : BPVerification(json: json["verification"])
        changedFiles = json["changedFiles"].items.map(BPFileChange.init(json:))
        diff = json["diff"].isNull ? nil : BPDiff(json: json["diff"])
        commandsRun = json["commandsRun"].asInt
        durationSecs = json["durationSecs"].asInt
        branch = json["branch"].nonEmpty
        headBefore = json["headBefore"].nonEmpty
        headAfter = json["headAfter"].nonEmpty
    }
}

struct BPActivity: Equatable {
    var label: String
    var tool: String?

    init(json: JSONValue) {
        label = json["label"].nonEmpty ?? ""
        tool = json["tool"].nonEmpty
    }
}

struct BPTaskSummary: Equatable, Identifiable {
    var id: String
    var projectId: String
    var projectName: String
    var deviceId: String
    var deviceName: String
    var kind: String
    var instruction: String
    var state: String
    var stateLabel: String?
    var needsAttention: Bool
    var createdAt: Int
    var updatedAt: Int
    var finishedAt: Int?
    var changedFileCount: Int
    var summary: String?

    var isInspect: Bool { kind == "inspect" }
    var isFinal: Bool { BPState.isFinal(state) || (BPState.info(state) == nil && finishedAt != nil) }
    var label: String { stateLabel ?? BPState.info(state)?.label ?? "Working…" }
    var tone: BPTone { BPState.info(state)?.tone ?? .muted }

    init(json: JSONValue) {
        id = json["id"].string ?? ""
        projectId = json["projectId"].string ?? ""
        projectName = json["projectName"].nonEmpty ?? "Project"
        deviceId = json["deviceId"].string ?? ""
        deviceName = json["deviceName"].nonEmpty ?? ""
        kind = json["kind"].string ?? "edit"
        instruction = json["instruction"].string ?? ""
        state = json["state"].string ?? ""
        stateLabel = json["stateLabel"].nonEmpty
        needsAttention = json["needsAttention"].bool ?? false
        createdAt = json["createdAt"].asSeconds ?? 0
        updatedAt = json["updatedAt"].asSeconds ?? json["createdAt"].asSeconds ?? 0
        finishedAt = json["finishedAt"].asSeconds
        changedFileCount = json["changedFileCount"].asInt ?? 0
        summary = json["summary"].nonEmpty
    }
}

struct BPTask: Equatable, Identifiable {
    var id: String
    var projectId: String
    var projectName: String
    var deviceId: String
    var deviceName: String
    var kind: String
    var instruction: String
    var state: String
    var stateLabel: String?
    var needsAttention: Bool
    var createdAt: Int
    var updatedAt: Int
    var finishedAt: Int?
    var parentTaskId: String?
    var activity: BPActivity?
    var pendingApprovals: [BPApproval]
    var changedFiles: [BPFileChange]
    var outcome: BPOutcome?
    var branch: String?
    var headBefore: String?
    var headAfter: String?
    var commandsRun: Int
    var elapsedSecs: Double
    var offlineNote: String?

    var isInspect: Bool { kind == "inspect" }
    var isFinal: Bool { BPState.isFinal(state) || (BPState.info(state) == nil && finishedAt != nil) }
    var label: String { stateLabel ?? BPState.info(state)?.label ?? "Working…" }
    var tone: BPTone { BPState.info(state)?.tone ?? .muted }

    init(json: JSONValue) {
        id = json["id"].string ?? ""
        projectId = json["projectId"].string ?? ""
        projectName = json["projectName"].nonEmpty ?? "Project"
        deviceId = json["deviceId"].string ?? ""
        deviceName = json["deviceName"].nonEmpty ?? ""
        kind = json["kind"].string ?? "edit"
        instruction = json["instruction"].string ?? ""
        state = json["state"].string ?? ""
        stateLabel = json["stateLabel"].nonEmpty
        needsAttention = json["needsAttention"].bool ?? false
        createdAt = json["createdAt"].asSeconds ?? 0
        updatedAt = json["updatedAt"].asSeconds ?? json["createdAt"].asSeconds ?? 0
        finishedAt = json["finishedAt"].asSeconds
        parentTaskId = json["parentTaskId"].nonEmpty
        activity = json["activity"].isNull ? nil : BPActivity(json: json["activity"])
        pendingApprovals = json["pendingApprovals"].items.map(BPApproval.init(json:)).filter { !$0.id.isEmpty }
        changedFiles = json["changedFiles"].items.map(BPFileChange.init(json:))
        outcome = json["outcome"].isNull ? nil : BPOutcome(json: json["outcome"])
        branch = json["branch"].nonEmpty
        headBefore = json["headBefore"].nonEmpty
        headAfter = json["headAfter"].nonEmpty
        commandsRun = json["commandsRun"].asInt ?? 0
        elapsedSecs = json["elapsedSecs"].double ?? 0
        offlineNote = json["offlineNote"].nonEmpty
    }
}

struct BPMemoryNote: Equatable, Identifiable {
    var id: String
    var text: String

    init?(json: JSONValue) {
        let text = json.string?.trimmingCharacters(in: .whitespacesAndNewlines) ?? json["text"].nonEmpty ?? ""
        guard !text.isEmpty else { return nil }
        self.text = text
        id = json["id"].string ?? String(text.hashValue)
    }
}

struct BPProjectDetail: Equatable {
    var project: BPProject
    var tasks: [BPTaskSummary]
    var memory: [BPMemoryNote]

    init(json: JSONValue) {
        project = BPProject(json: json["project"])
        tasks = json["tasks"].items.map(BPTaskSummary.init(json:))
        memory = json["memory"].items.compactMap(BPMemoryNote.init(json:))
    }
}

struct BPPairing: Equatable {
    var code: String
    var expiresAt: Int
    var command: String

    init(json: JSONValue, now: Int) {
        code = json["code"].string ?? ""
        expiresAt = json["expiresAt"].asSeconds ?? (now + 600)
        command = json["command"].nonEmpty ?? "chalk-agent pair \(json["code"].string ?? "")"
    }
}

struct BPOverview: Equatable {
    var entitled: Bool
    var message: String
    var plan: BPPlan
    var agent: BPAgent
    var devices: [BPDevice]
    var projects: [BPProject]
    var tasks: [BPTaskSummary]
    var capabilities: [BPCapability]
    var usage: [BPMeter]
    var serverNow: Int?

    init(json: JSONValue) {
        entitled = json["entitled"].bool ?? false
        message = json["message"].nonEmpty ?? ""
        plan = BPPlan(json: json["plan"])
        agent = BPAgent(json: json["agent"])
        devices = json["devices"].items.map(BPDevice.init(json:)).filter { $0.revokedAt == nil && !$0.id.isEmpty }
        projects = json["projects"].items.map(BPProject.init(json:)).filter { !$0.id.isEmpty }
        tasks = json["tasks"].items.map(BPTaskSummary.init(json:)).filter { !$0.id.isEmpty }
        capabilities = json["capabilities"].items.map(BPCapability.init(json:))
        usage = json["usage"].items.map(BPMeter.init(json:))
        serverNow = json["serverNow"].asSeconds
    }
}

// MARK: - Navigation

enum BPTab: String, CaseIterable, Identifiable {
    case projects, tasks, computers, usage
    var id: String { rawValue }
    var title: String {
        switch self {
        case .projects: return "Projects"
        case .tasks: return "Tasks"
        case .computers: return "Computers"
        case .usage: return "Usage"
        }
    }
}

enum BPRoute: Hashable {
    case project(String)
    case task(String)

    var key: String {
        switch self {
        case .project(let id): return "project:" + id
        case .task(let id): return "task:" + id
        }
    }
}

enum BPSheet: Identifiable, Equatable {
    case pairing
    case discover(deviceId: String?, relocateProjectId: String?)
    case composer(projectId: String?, parentTaskId: String?, prefillKind: String)

    var id: String {
        switch self {
        case .pairing: return "pairing"
        case .discover(let d, let r): return "discover:\(d ?? "-"):\(r ?? "-")"
        case .composer(let p, let t, let k): return "composer:\(p ?? "-"):\(t ?? "-"):\(k)"
        }
    }
}

// MARK: - Formatting

enum BPFormat {
    static func ago(_ ts: Int?, now: TimeInterval) -> String {
        guard let ts, ts > 0 else { return "never" }
        let s = max(0, Int(now) - ts)
        if s < 45 { return "just now" }
        if s < 3600 { return "\(s / 60)m ago" }
        if s < 86400 { return "\(s / 3600)h ago" }
        return "\(s / 86400)d ago"
    }

    static func duration(_ total: Double) -> String {
        let t = max(0, Int(total.isFinite ? total.rounded() : 0))
        if t < 60 { return "\(t)s" }
        let m = t / 60
        let s = t % 60
        if m < 60 { return s > 0 ? "\(m)m \(s)s" : "\(m)m" }
        return "\(m / 60)h \(m % 60)m"
    }

    static func day(_ ts: Int) -> String {
        Date(timeIntervalSince1970: TimeInterval(ts)).formatted(.dateTime.month(.abbreviated).day())
    }

    static func when(_ ts: Int) -> String {
        Date(timeIntervalSince1970: TimeInterval(ts)).formatted(.dateTime.month(.abbreviated).day().hour().minute())
    }

    static func clock(_ ts: Int) -> String {
        Date(timeIntervalSince1970: TimeInterval(ts)).formatted(.dateTime.hour().minute().second())
    }

    static func short(_ s: String?) -> String { String((s ?? "").prefix(7)) }

    static func plural(_ n: Int, _ one: String, _ many: String) -> String { "\(n) \(n == 1 ? one : many)" }

    static func count(_ n: Int) -> String {
        if n >= 1_000_000 { return String(format: n >= 10_000_000 ? "%.0fM" : "%.1fM", Double(n) / 1_000_000) }
        if n >= 1_000 { return String(format: n >= 10_000 ? "%.0fk" : "%.1fk", Double(n) / 1_000) }
        return String(n)
    }

    static func oneLine(_ s: String) -> String {
        s.split(whereSeparator: { $0.isWhitespace }).joined(separator: " ")
    }

    static func clip(_ s: String, _ n: Int) -> String {
        s.count > n ? String(s.prefix(n - 1)) + "…" : s
    }
}

// MARK: - Store

/// Everything the Build screens show, read from `GET /api/buildpro` and refreshed while a Build
/// screen is on show. Nothing here runs in the background.
@MainActor
final class BuildProStore: ObservableObject {
    @Published private(set) var overview: BPOverview?
    @Published private(set) var loading = false
    @Published private(set) var loadError: BuildProError?
    /// The last refresh failed, so what is shown is what Chalk last reported.
    @Published private(set) var stale = false
    @Published var tab: BPTab = .projects
    @Published var path: [BPRoute] = []
    @Published var sheet: BPSheet?
    @Published var historyFilter = "" {
        didSet { if historyFilter != oldValue { olderExhausted = false } }
    }
    @Published private(set) var olderTasks: [BPTaskSummary] = []
    @Published private(set) var loadingOlder = false
    @Published private(set) var olderExhausted = false

    var notify: (String) -> Void = { _ in }
    /// Sends a prompt to Chalk in the chat (set by the app).
    var askInChat: (String) -> Void = { _ in }
    /// Told whenever "a task needs your attention" changes, so the app can show a dot.
    var onAttentionChange: (Bool) -> Void = { _ in }
    /// The Chalk server this app is signed in to (Chalk for Mac hands it to the helper it installs).
    var serverURLProvider: () -> String = { "" }
    private var lastAttention = false
    let transport: BuildProTransport
    /// Server time minus this device's clock, so "5m ago" is right even when the clocks differ.
    private(set) var skew: TimeInterval = 0
    private var overviewInFlight = false

    init(transport: BuildProTransport) {
        self.transport = transport
    }

    var now: TimeInterval { Date().timeIntervalSince1970 + skew }
    var route: BPRoute? { path.last }
    var entitled: Bool { overview?.entitled ?? false }
    var needsAttention: Bool { overview?.entitled == true && (overview?.tasks.contains { $0.needsAttention } ?? false) }
    var projects: [BPProject] { overview?.projects ?? [] }
    var onlineDevices: [BPDevice] { (overview?.devices ?? []).filter { $0.online } }

    func project(_ id: String) -> BPProject? { projects.first { $0.id == id } }

    private func publishAttention() {
        let now = needsAttention
        if now != lastAttention {
            lastAttention = now
            onAttentionChange(now)
        }
    }

    func reset() {
        overview = nil
        loadError = nil
        stale = false
        path = []
        sheet = nil
        tab = .projects
        historyFilter = ""
        olderTasks = []
        olderExhausted = false
        skew = 0
        publishAttention()
    }

    // MARK: Navigation

    func open(project id: String) { path.append(.project(id)) }
    func open(task id: String) {
        guard !id.isEmpty else { return }
        path.append(.task(id))
    }
    func back() { if !path.isEmpty { path.removeLast() } }
    func goHome(tab: BPTab? = nil) {
        path = []
        if let tab { self.tab = tab }
    }

    // MARK: Requests

    /// One request, decoded without ever throwing on shape. A "Pro required" answer also refreshes
    /// the overview so the screen explains the real situation.
    func call(_ path: String, _ method: String = "GET", _ body: Any? = nil) async throws -> JSONValue {
        do {
            let data = try await transport.send(path, method, body)
            if data.isEmpty { return .null }
            do {
                return try JSONDecoder().decode(JSONValue.self, from: data)
            } catch {
                throw BuildProError(status: 0, message: "Chalk sent something this version of the app can't read. Try again, or update the app.")
            }
        } catch let error as BuildProError {
            if error.kind == .pro { Task { await loadOverview(quiet: true) } }
            throw error
        }
    }

    static func enc(_ s: String) -> String {
        s.addingPercentEncoding(withAllowedCharacters: CharacterSet.alphanumerics.union(CharacterSet(charactersIn: "-._~"))) ?? s
    }

    static func taskPath(_ id: String) -> String { "/api/buildpro/tasks/\(enc(id))" }

    // MARK: Overview

    func loadOverview(quiet: Bool = false) async {
        if overviewInFlight { return }
        overviewInFlight = true
        defer { overviewInFlight = false }
        if !quiet && overview == nil { loading = true }
        let started = Date().timeIntervalSince1970
        do {
            let json = try await call("/api/buildpro")
            let next = BPOverview(json: json)
            if let serverNow = next.serverNow { skew = TimeInterval(serverNow) - started }
            if next != overview { overview = next }
            loadError = nil
            stale = false
            if !next.entitled { path = [] }
            publishAttention()
        } catch let error as BuildProError {
            if !error.cancelled {
                if overview != nil { stale = true } else { loadError = error }
            }
        } catch {
            if overview != nil { stale = true } else { loadError = BuildProError(status: 0, message: error.localizedDescription) }
        }
        loading = false
    }

    /// Refreshes while the Build screen is showing. Cancelled with the screen.
    func pollOverview() async {
        await loadOverview(quiet: overview != nil)
        while !Task.isCancelled {
            try? await Task.sleep(nanoseconds: 12_000_000_000)
            if Task.isCancelled { break }
            if case .task = route { continue } // an open task polls for itself
            await loadOverview(quiet: true)
        }
    }

    /// Reads again a moment later, because an agent answers a command through the next report.
    func reloadSoon() {
        Task {
            try? await Task.sleep(nanoseconds: 1_500_000_000)
            await loadOverview(quiet: true)
            try? await Task.sleep(nanoseconds: 3_500_000_000)
            await loadOverview(quiet: true)
        }
    }

    // MARK: Task history

    /// Tasks to list: the latest 25 from the overview, extended by "Show older" and by the filter.
    var visibleTasks: [BPTaskSummary] {
        let latest = overview?.tasks ?? []
        var seen = Set<String>()
        let all = (latest + olderTasks).filter { seen.insert($0.id).inserted }
        return historyFilter.isEmpty ? all : all.filter { $0.projectId == historyFilter }
    }

    var canShowOlder: Bool {
        !olderExhausted && ((overview?.tasks.count ?? 0) >= 25 || !olderTasks.isEmpty)
    }

    func loadOlderTasks() async {
        if loadingOlder { return }
        loadingOlder = true
        defer { loadingOlder = false }
        let basis = visibleTasks
        guard let last = basis.last else { return }
        var query = "limit=25&before=\(last.createdAt)"
        if !historyFilter.isEmpty { query += "&projectId=\(Self.enc(historyFilter))" }
        do {
            let json = try await call("/api/buildpro/tasks?\(query)")
            let got = json["tasks"].items.map(BPTaskSummary.init(json:)).filter { !$0.id.isEmpty }
            let known = Set(olderTasks.map(\.id))
            olderTasks += got.filter { !known.contains($0.id) }
            if got.count < 25 { olderExhausted = true }
        } catch let error as BuildProError {
            if !error.cancelled { notify(error.message) }
        } catch {
            notify(error.localizedDescription)
        }
    }

    // MARK: Devices and pairing

    func createPairingCode() async throws -> BPPairing {
        let json = try await call("/api/buildpro/devices/pair", "POST", [String: Any]())
        let pairing = BPPairing(json: json, now: Int(now))
        guard !pairing.code.isEmpty else {
            throw BuildProError(status: 0, message: "Chalk didn't return a code. Try again.")
        }
        return pairing
    }

    func devices() async throws -> [BPDevice] {
        let json = try await call("/api/buildpro/devices")
        return json["devices"].items.map(BPDevice.init(json:)).filter { $0.revokedAt == nil && !$0.id.isEmpty }
    }

    func revoke(device: BPDevice) async -> Bool {
        do {
            _ = try await call("/api/buildpro/devices/\(Self.enc(device.id))", "DELETE")
            notify("\(device.name) was revoked.")
            await loadOverview(quiet: true)
            return true
        } catch let error as BuildProError {
            if !error.cancelled { notify(error.message) }
            return false
        } catch {
            notify(error.localizedDescription)
            return false
        }
    }

    // MARK: Discovery

    func startDiscovery(deviceId: String) async throws {
        _ = try await call("/api/buildpro/devices/\(Self.enc(deviceId))/discover", "POST", [String: Any]())
    }

    func candidates(deviceId: String) async throws -> (candidates: [BPCandidate], at: Int?) {
        let json = try await call("/api/buildpro/devices/\(Self.enc(deviceId))/candidates")
        return (json["candidates"].items.map(BPCandidate.init(json:)).filter { !$0.id.isEmpty }, json["at"].asSeconds)
    }

    func connect(deviceId: String, candidateId: String) async throws {
        _ = try await call("/api/buildpro/devices/\(Self.enc(deviceId))/connect", "POST", ["candidateId": candidateId])
    }

    func relocate(projectId: String, candidateId: String) async throws {
        _ = try await call("/api/buildpro/projects/\(Self.enc(projectId))/relocate", "POST", ["candidateId": candidateId])
        reloadSoon()
    }

    func fetchProjects() async throws -> [BPProject] {
        let json = try await call("/api/buildpro/projects")
        return json["projects"].items.map(BPProject.init(json:)).filter { !$0.id.isEmpty }
    }

    // MARK: Projects

    func loadProject(_ id: String) async throws -> BPProjectDetail {
        BPProjectDetail(json: try await call("/api/buildpro/projects/\(Self.enc(id))"))
    }

    func refresh(project: BPProject) async {
        do {
            _ = try await call("/api/buildpro/projects/\(Self.enc(project.id))/refresh", "POST", [String: Any]())
            notify("Refreshing \(project.name). This takes a moment.")
            reloadSoon()
        } catch let error as BuildProError {
            if !error.cancelled { notify(error.message) }
        } catch {
            notify(error.localizedDescription)
        }
    }

    func disconnect(project: BPProject) async -> Bool {
        do {
            _ = try await call("/api/buildpro/projects/\(Self.enc(project.id))/disconnect", "POST", [String: Any]())
            notify("Disconnecting \(project.name)…")
            reloadSoon()
            return true
        } catch let error as BuildProError {
            if !error.cancelled { notify(error.message) }
            return false
        } catch {
            notify(error.localizedDescription)
            return false
        }
    }

    // MARK: Tasks

    func startTask(projectId: String, instruction: String, kind: String, parentTaskId: String?, queueIfOffline: Bool) async throws -> BPTask {
        var body: [String: Any] = ["projectId": projectId, "instruction": instruction, "kind": kind]
        if let parentTaskId { body["parentTaskId"] = parentTaskId }
        if queueIfOffline { body["queueIfOffline"] = true }
        let json = try await call("/api/buildpro/tasks", "POST", body)
        let task = BPTask(json: json["task"].isNull ? json : json["task"])
        guard !task.id.isEmpty else {
            throw BuildProError(status: 0, message: "Chalk accepted the task but didn't say which one it was. Look for it under Tasks.")
        }
        await loadOverview(quiet: true)
        return task
    }
}

// MARK: - Live task session

/// One open task: the server's view of it, plus the live event stream. Mirrors the web client:
/// `GET /api/buildpro/tasks/{id}` is the truth, the NDJSON stream feeds the activity log and makes
/// the screen feel live, and a slow poll keeps everything honest if the stream drops.
@MainActor
final class BuildProTaskSession: ObservableObject {
    enum Connection { case connecting, replaying, live, reconnecting, paused, failed, done }

    struct Item: Identifiable, Equatable {
        enum Kind { case accepted, state, activity, file, approval, finished, notice, say, output }
        let id: Int
        var kind: Kind
        var at: Int
        var title: String
        var detail: String = ""
        var body: String = ""
        var tool: String?
        var stream: String = ""
        var lines: Int = 0
        var tone: BPTone = .muted
        var approvalId: String?
    }

    struct Elapsed: Equatable {
        var secs: Double
        var at: Date
    }

    let taskId: String
    private let store: BuildProStore

    @Published private(set) var task: BPTask?
    @Published private(set) var loadError: BuildProError?
    @Published private(set) var items: [Item] = []
    @Published private(set) var trimmed = false
    @Published private(set) var connection: Connection = .connecting
    @Published private(set) var pending: [BPApproval] = []
    @Published private(set) var files: [BPFileChange] = []
    @Published private(set) var activity: BPActivity?
    @Published private(set) var outcome: BPOutcome?
    @Published private(set) var elapsed: Elapsed?
    @Published private(set) var answering: Set<String> = []
    @Published private(set) var cancelRequested = false

    private var count = 0
    private var lastSeq = 0
    private var version = 0
    private var nextItemID = 0
    private var replayed = false
    private var fetching = false
    private var refetchAgain = false
    private var streamTask: Task<Void, Never>?
    private var pollTask: Task<Void, Never>?
    private var refetchTask: Task<Void, Never>?
    private let maxItems = 1600

    init(store: BuildProStore, taskId: String) {
        self.store = store
        self.taskId = taskId
    }

    var isFinal: Bool { task?.isFinal ?? false }
    /// How long the task has been going: what the server last said, plus the time since, while it is live.
    func elapsedSeconds(at date: Date) -> Double {
        guard let e = elapsed else { return 0 }
        return e.secs + (isFinal ? 0 : max(0, date.timeIntervalSince(e.at)))
    }

    // MARK: Lifecycle

    func start() {
        guard streamTask == nil else { return }
        pollTask?.cancel()
        pollTask = Task { [weak self] in
            var round = 0
            while !Task.isCancelled {
                guard let self else { return }
                await self.refresh()
                if self.isFinal { return }
                try? await Task.sleep(nanoseconds: 5_000_000_000)
                round += 1
                if round % 3 == 0 { await self.store.loadOverview(quiet: true) } // keeps "computer offline" honest
            }
        }
        streamTask = Task { [weak self] in await self?.runStream() }
    }

    func stop() {
        streamTask?.cancel()
        streamTask = nil
        pollTask?.cancel()
        pollTask = nil
        refetchTask?.cancel()
        refetchTask = nil
        if !isFinal { connection = .paused }
    }

    // MARK: Fetching

    func refresh() async {
        if fetching {
            refetchAgain = true
            return
        }
        fetching = true
        let seen = version
        do {
            let json = try await store.call(BuildProStore.taskPath(taskId))
            let fresh = BPTask(json: json["task"].isNull ? json : json["task"])
            let justFinished = fresh.isFinal && task != nil && !(task?.isFinal ?? true)
            task = fresh
            loadError = nil
            elapsed = Elapsed(secs: fresh.elapsedSecs, at: Date())
            if let o = fresh.outcome { outcome = o }
            if version == seen { pending = fresh.pendingApprovals } else { refetchAgain = true }
            mergeFiles(fresh)
            if fresh.isFinal, streamTask == nil { connection = .done }
            if justFinished { Task { await store.loadOverview(quiet: true) } }
        } catch let error as BuildProError {
            if !error.cancelled {
                if task == nil || error.status == 403 { loadError = error }
            }
        } catch {
            if task == nil { loadError = BuildProError(status: 0, message: error.localizedDescription) }
        }
        fetching = false
        if refetchAgain {
            refetchAgain = false
            scheduleRefetch(after: 0.4)
        }
    }

    private func scheduleRefetch(after seconds: Double = 0.35) {
        refetchTask?.cancel()
        refetchTask = Task { [weak self] in
            try? await Task.sleep(nanoseconds: UInt64(seconds * 1_000_000_000))
            if Task.isCancelled { return }
            await self?.refresh()
        }
    }

    private func mergeFiles(_ fresh: BPTask) {
        let list = fresh.outcome?.changedFiles.isEmpty == false ? fresh.outcome!.changedFiles : fresh.changedFiles
        if fresh.isFinal {
            files = list
        } else {
            var known = Set(files.map(\.path))
            for f in list where !f.path.isEmpty && known.insert(f.path).inserted { files.append(f) }
        }
    }

    // MARK: Streaming

    private func runStream() async {
        var backoff: UInt64 = 1_000_000_000
        while !Task.isCancelled {
            connection = count > 0 ? .reconnecting : .connecting
            var connected = false
            do {
                let path = BuildProStore.taskPath(taskId) + "/events?offset=\(count)"
                for try await line in store.transport.lines(path) {
                    if Task.isCancelled { return }
                    if !connected {
                        connected = true
                        backoff = 1_000_000_000
                        connection = replayed ? .live : .replaying
                    }
                    handle(line: line)
                }
            } catch let error as BuildProError {
                if error.cancelled || Task.isCancelled { return }
                if [401, 403, 404].contains(error.status) {
                    connection = .failed
                    await refresh()
                    streamTask = nil
                    return
                }
            } catch {
                if Task.isCancelled { return }
            }
            if Task.isCancelled { return }
            await refresh()
            if isFinal {
                connection = .done
                streamTask = nil
                return
            }
            connection = .reconnecting
            try? await Task.sleep(nanoseconds: connected ? 800_000_000 : backoff)
            backoff = min(8_000_000_000, backoff * 2)
        }
    }

    private func handle(line: String) {
        let text = line.trimmingCharacters(in: .whitespacesAndNewlines)
        if text.isEmpty { return }
        guard let data = text.data(using: .utf8), let obj = try? JSONDecoder().decode(JSONValue.self, from: data) else {
            count += 1 // the server counted it as an event
            return
        }
        if obj["type"].string == "resume" || obj["event"]["type"].string == "resume" {
            replayed = true
            if !isFinal { connection = .live }
            return
        }
        count += 1
        apply(obj)
    }

    // MARK: Events

    private func add(_ kind: Item.Kind, at: Int, title: String, configure: (inout Item) -> Void = { _ in }) {
        var item = Item(id: nextItemID, kind: kind, at: at, title: title)
        nextItemID += 1
        configure(&item)
        items.append(item)
        if items.count > maxItems {
            items.removeFirst(400)
            trimmed = true
        }
    }

    private func setState(_ state: String) {
        task?.state = state
        task?.stateLabel = nil
    }

    private func apply(_ env: JSONValue) {
        let ev = env["event"]
        guard let type = ev["type"].string else { return }
        let seq = env["seq"].asInt ?? 0
        if seq > 0 {
            if seq <= lastSeq { return }
            lastSeq = seq
        }
        if let eventTask = ev["taskId"].string, eventTask != taskId { return }
        let at = env["at"].asSeconds ?? Int(store.now)
        version += 1

        switch type {
        case "task_accepted":
            let branch = ev["branch"].nonEmpty.map { "branch \($0)" } ?? "no branch"
            let head = ev["head"].nonEmpty.map { " at \(BPFormat.short($0))" } ?? ""
            let dirty = BPFormat.plural(ev["dirtyFiles"].asInt ?? 0, "uncommitted file", "uncommitted files")
            add(.accepted, at: at, title: "Checked your repository first") {
                $0.detail = "On \(branch)\(head) with \(dirty). Nothing is reset, stashed or cleaned."
            }

        case "task_state":
            guard let state = ev["state"].string else { return }
            setState(state)
            let info = BPState.info(state)
            add(.state, at: at, title: info?.label ?? state.replacingOccurrences(of: "_", with: " ").capitalized) {
                $0.detail = ev["message"].nonEmpty ?? ""
                $0.tone = ["failed", "interrupted", "rejected"].contains(state) ? .coral : .muted
            }
            scheduleRefetch()

        case "activity":
            let label = ev["label"].nonEmpty ?? "Working"
            let tool = ev["tool"].nonEmpty
            activity = BPActivity(json: ev)
            if let last = items.last, last.kind == .activity, last.title == label, last.tool == tool { break }
            add(.activity, at: at, title: label) {
                $0.tool = tool
                $0.detail = BPFormat.clip(ev["detail"].string ?? "", 300)
            }

        case "log":
            let text = ev["text"].string ?? ""
            if text.isEmpty { break }
            let stream = ev["stream"].string ?? "stdout"
            if stream == "engine" || stream == "system" {
                add(.say, at: at, title: "") { $0.body = text }
            } else if let last = items.indices.last, items[last].kind == .output, items[last].stream == stream {
                items[last].body = String((items[last].body + "\n" + text).suffix(12_000))
                items[last].lines += text.split(separator: "\n", omittingEmptySubsequences: false).count
            } else {
                add(.output, at: at, title: stream == "stderr" ? "Warnings and errors" : "Command output") {
                    $0.stream = stream
                    $0.body = String(text.suffix(12_000))
                    $0.lines = text.split(separator: "\n", omittingEmptySubsequences: false).count
                    $0.tone = stream == "stderr" ? .coral : .muted
                }
            }

        case "file_changed":
            let change = BPFileChange(json: ev["change"])
            guard !change.path.isEmpty else { break }
            if let i = files.firstIndex(where: { $0.path == change.path }) { files[i] = change } else { files.append(change) }
            add(.file, at: at, title: change.badge.word) {
                $0.detail = change.path + (change.redacted ? " (content hidden)" : "")
            }
            scheduleRefetch(after: 0.8)

        case "approval_requested":
            let approval = BPApproval(json: ev["approval"])
            guard !approval.id.isEmpty else { break }
            if !pending.contains(where: { $0.id == approval.id }) { pending.append(approval) }
            add(.approval, at: at, title: "Asked for your OK") {
                $0.detail = approval.title
                $0.approvalId = approval.id
                $0.tone = .sun
            }
            if task?.state != "paused" { setState("waiting_approval") }
            scheduleRefetch()

        case "approval_resolved":
            let approvalId = ev["approvalId"].string ?? ""
            pending.removeAll { $0.id == approvalId }
            let word: String
            switch ev["decision"].string {
            case "approve": word = "You approved"
            case "approve_always": word = "You approved, and chose always allow for"
            case "deny": word = "You denied"
            default: word = "Answered"
            }
            if let i = items.firstIndex(where: { $0.kind == .approval && $0.approvalId == approvalId }) {
                items[i].title = word
            } else {
                add(.approval, at: at, title: word) { $0.approvalId = approvalId }
            }
            if pending.isEmpty, task?.state == "waiting_approval" || task?.state == "paused" { setState("running") }
            scheduleRefetch()

        case "progress":
            elapsed = Elapsed(secs: ev["elapsedSecs"].double ?? 0, at: Date())
            if let n = ev["commandsRun"].asInt { task?.commandsRun = n }

        case "finished":
            if !ev["outcome"].isNull {
                var next = BPOutcome(json: ev["outcome"])
                // The stream's copy of the diff is empty; the full text comes with the task.
                if let keep = outcome?.diff, !keep.patch.isEmpty, (next.diff?.patch ?? "").isEmpty { next.diff = keep }
                outcome = next
                if !next.state.isEmpty { setState(next.state) }
                task?.outcome = next
            }
            let info = BPState.info(outcome?.state ?? "")
            add(.finished, at: at, title: info?.label ?? "Finished")
            scheduleRefetch(after: 0.15)

        case "notice":
            if let text = ev["text"].nonEmpty { add(.notice, at: at, title: text) }

        default:
            break // an event this version doesn't know: ignored, never fatal
        }
    }

    // MARK: Actions

    func decide(_ approval: BPApproval, decision: String) async {
        guard !answering.contains(approval.id) else { return }
        answering.insert(approval.id)
        defer { answering.remove(approval.id) }
        do {
            let json = try await store.call(BuildProStore.taskPath(taskId) + "/approvals/" + BuildProStore.enc(approval.id), "POST", ["decision": decision])
            version += 1
            if !json["task"].isNull {
                let fresh = BPTask(json: json["task"])
                task = fresh
                pending = fresh.pendingApprovals
            } else {
                pending.removeAll { $0.id == approval.id }
            }
            switch decision {
            case "deny": store.notify("Denied.")
            case "approve_always": store.notify("Approved. Chalk won't ask again for this in the project.")
            default: store.notify("Approved.")
            }
        } catch let error as BuildProError {
            if !error.cancelled { store.notify(error.message) }
        } catch {
            store.notify(error.localizedDescription)
        }
        scheduleRefetch(after: 0.3)
    }

    func cancel() async {
        guard !cancelRequested else { return }
        cancelRequested = true
        defer { cancelRequested = false }
        do {
            let json = try await store.call(BuildProStore.taskPath(taskId) + "/cancel", "POST", [String: Any]())
            if !json["task"].isNull {
                version += 1
                task = BPTask(json: json["task"])
            }
        } catch let error as BuildProError {
            if !error.cancelled { store.notify(error.message) }
        } catch {
            store.notify(error.localizedDescription)
        }
        scheduleRefetch(after: 0.4)
    }
}
