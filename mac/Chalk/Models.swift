import Foundation

// MARK: - Account

struct ChalkUser: Codable, Equatable {
    var username: String
    var displayName: String?

    enum CodingKeys: String, CodingKey {
        case username
        case displayName = "display_name"
    }
}

struct ChalkProfile: Codable, Equatable {
    var preferredName: String?

    enum CodingKeys: String, CodingKey {
        case preferredName
    }
}

struct ChalkMemory: Codable, Equatable {
    var chars: Int?
    var facts: Int?
    var preview: String?
}

struct ChalkModelInfo: Codable, Equatable {
    var provider: String?
    var providerId: String?
    var model: String?
    var defaultModel: String?
    var endpoint: String?
    var thinking: String?
    var vision: Bool?

    enum CodingKeys: String, CodingKey {
        case provider
        case providerId
        case model
        case defaultModel = "default"
        case endpoint
        case thinking
        case vision
    }
}

struct ChalkSettings: Codable, Equatable {
    var aiCalendarWrite: Bool = true
    var tutorStyle: String = "concise"
    var proactiveEnabled: Bool = true
    var quietStart: String = "22:00"
    var quietEnd: String = "07:00"
    var interests: [String] = []
    var todayEnabled: Bool = true
    var feedEnabled: Bool = true
    var adaptiveUi: Bool = true
    var todayNotify: Bool = true
    var model: String = ""

    init() {}

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        aiCalendarWrite = (try? c.decodeIfPresent(Bool.self, forKey: .aiCalendarWrite)) ?? true
        tutorStyle = (try? c.decodeIfPresent(String.self, forKey: .tutorStyle)) ?? "concise"
        proactiveEnabled = (try? c.decodeIfPresent(Bool.self, forKey: .proactiveEnabled)) ?? true
        quietStart = (try? c.decodeIfPresent(String.self, forKey: .quietStart)) ?? "22:00"
        quietEnd = (try? c.decodeIfPresent(String.self, forKey: .quietEnd)) ?? "07:00"
        interests = (try? c.decodeIfPresent([String].self, forKey: .interests)) ?? []
        todayEnabled = (try? c.decodeIfPresent(Bool.self, forKey: .todayEnabled)) ?? true
        feedEnabled = (try? c.decodeIfPresent(Bool.self, forKey: .feedEnabled)) ?? true
        adaptiveUi = (try? c.decodeIfPresent(Bool.self, forKey: .adaptiveUi)) ?? true
        todayNotify = (try? c.decodeIfPresent(Bool.self, forKey: .todayNotify)) ?? true
        model = (try? c.decodeIfPresent(String.self, forKey: .model)) ?? ""
    }
}

struct ChalkLife: Codable, Equatable {
    var enabled: Bool?
    var minutes: Int?
    var quietNow: Bool?
    var quietStart: String?
    var quietEnd: String?
    var calendarFeed: String?
    var calendarFeedLastSync: Int?
    var calendarFeedStatus: String?
    var proactiveEnabled: Bool?
    var calendarWrite: Bool?
}

struct Bootstrap: Codable {
    var user: ChalkUser?
    var profile: ChalkProfile?
    var settings: ChalkSettings?
    var life: ChalkLife?
    var model: ChalkModelInfo?
    var memory: ChalkMemory?
    var today: TodayData?
    var feed: FeedData?
    var chatThreads: [ThreadMeta]?
}

struct ClaimResult: Codable {
    var ok: Bool?
    var session: String
    var username: String?
    var displayName: String?
    var expiresAt: Int?
}

// MARK: - Shared card rows

struct CardRow: Codable, Equatable {
    var kind: String?
    var text: String?
    var value: String?
    var detail: String?
    var url: String?
    var done: Bool?
    var progress: Double?
    var action: String?
    var id: String?
    var ref: String?
    var learned: String?

    var resolvedKind: String { kind ?? "bullet" }
}

struct ChalkPanel: Codable, Equatable {
    var type: String?
    var title: String?
    var subtitle: String?
    var accent: String?
    var kind: String?
    var rows: [CardRow]?

    var resolvedAccent: ChalkAccent { ChalkAccent.named(accent) }
}

struct SourceItem: Codable, Equatable {
    var title: String?
    var url: String?
}

struct ChatAction: Codable, Equatable {
    var type: String?
    var id: String?
    var name: String?
    var label: String?
    var state: String?
    var detail: String?
    var kind: String?
    var title: String?
    var subtitle: String?
    var date: String?
    var question: String?
    var options: [String]?
    var items: [SourceItem]?
    var proposal: BuildProposal?
}

struct ChatSegment: Codable, Equatable {
    var type: String?
    var text: String?
    var panel: ChalkPanel?
    /// A `today` segment: the card that opens the day's custom view.
    var title: String?
    var date: String?
    var cards: Int?
}

struct StoredImage: Codable, Equatable {
    var mime: String
    var data: String
    var name: String?
}

// MARK: - Chat

struct ChatMessage: Codable, Identifiable, Equatable {
    var id: String
    var role: String
    var content: String
    var at: Int?
    var images: [StoredImage]?
    var proactive: Bool?
    var stopped: Bool?
    var actions: [ChatAction]?
    var segments: [ChatSegment]?
    var thinking: String?

    enum CodingKeys: String, CodingKey {
        case id, role, content, at, images, proactive, stopped, actions, segments, thinking
    }

    init(
        id: String,
        role: String,
        content: String,
        at: Int? = nil,
        images: [StoredImage]? = nil,
        proactive: Bool? = nil,
        stopped: Bool? = nil,
        actions: [ChatAction]? = nil,
        segments: [ChatSegment]? = nil,
        thinking: String? = nil
    ) {
        self.id = id
        self.role = role
        self.content = content
        self.at = at
        self.images = images
        self.proactive = proactive
        self.stopped = stopped
        self.actions = actions
        self.segments = segments
        self.thinking = thinking
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = (try? c.decode(String.self, forKey: .id)) ?? UUID().uuidString
        role = (try? c.decode(String.self, forKey: .role)) ?? "assistant"
        content = (try? c.decode(String.self, forKey: .content)) ?? ""
        at = try? c.decodeIfPresent(Int.self, forKey: .at)
        images = try? c.decodeIfPresent([StoredImage].self, forKey: .images)
        proactive = try? c.decodeIfPresent(Bool.self, forKey: .proactive)
        stopped = try? c.decodeIfPresent(Bool.self, forKey: .stopped)
        actions = try? c.decodeIfPresent([ChatAction].self, forKey: .actions)
        segments = try? c.decodeIfPresent([ChatSegment].self, forKey: .segments)
        thinking = try? c.decodeIfPresent(String.self, forKey: .thinking)
    }
}

struct ActivityStatus: Codable, Equatable {
    var label: String?
    var phase: String?
    var updatedAt: Int?
}

struct ActiveTurn: Codable, Equatable {
    var id: String
    var startedAt: Int?
    var status: ActivityStatus?
}

struct LastMessage: Codable, Equatable {
    var id: String?
    var role: String?
    var at: Int?
    var proactive: Bool?
}

struct ThreadMeta: Codable, Identifiable, Equatable {
    var id: String
    var title: String?
    var purpose: String?
    var emoji: String?
    var color: String?
    var main: Bool?
    var archived: Bool?
    var createdAt: Int?
    var updatedAt: Int?
    var messageCount: Int?
    var preview: String?
    /// "build" for the Build thread (Chalk Pro); empty for ordinary threads.
    var kind: String?
    /// The project picked in the Build thread.
    var project: String?

    var displayTitle: String {
        title?.isEmpty == false ? title! : (main == true ? "Chalk" : "Untitled")
    }

    var accent: ChalkAccent { ChalkAccent.named(color) }
}

struct ThreadsResponse: Codable {
    var threads: [ThreadMeta]?
}

struct ThreadResponse: Codable {
    var thread: ThreadMeta?
    var messages: [ChatMessage]?
    var summary: String?
    var total: Int?
    var start: Int?
    var hasMore: Bool?
    var activeTurn: ActiveTurn?
    var memory: ChalkMemory?

    enum CodingKeys: String, CodingKey {
        case thread, messages, summary, total, start, hasMore, activeTurn, memory
    }
}

struct ActivityResponse: Codable {
    var activeTurn: ActiveTurn?
    var lastMessage: LastMessage?
    var thread: String?
    var serverNow: Int?
}

struct ChatStart: Codable {
    var turnId: String
    var startedAt: Int?
}

struct StreamEvent: Codable {
    var type: String?
    var text: String?
    var panel: ChalkPanel?
    var title: String?
    var question: String?
    var options: [String]?
    var items: [SourceItem]?
    var error: String?
    var name: String?
    var label: String?
    var state: String?
    var detail: String?
    var model: String?
    var note: String?
    var steps: Int?
    var failed: Int?
    var id: String?
}

// MARK: - Today

struct AgendaItem: Codable, Identifiable, Equatable {
    var id: String
    var title: String?
    var date: String?
    var startTime: String?
    var endTime: String?
    var kind: String?
    var location: String?
    var completed: Bool?
    var notes: String?
    var recurrence: String?
    var reminderMinutes: Int?
    var subtasks: [AgendaSubtask]?
}

struct TodayWidget: Codable, Equatable {
    var id: String?
    var kind: String?
    var title: String?
    var subtitle: String?
    var accent: String?
    var size: String?
    var rows: [CardRow]?

    var resolvedAccent: ChalkAccent { ChalkAccent.named(accent) }
}

struct TodayBriefingView: Codable, Equatable {
    var date: String?
    var generatedAt: Int?
    var readyAt: Int?
    var notifiedAt: Int?
    var attemptedAt: Int?
    var status: String?
    var summary: String?
    var widgets: [TodayWidget]?
}

struct TodayData: Codable, Equatable {
    var greeting: String?
    var name: String?
    var dateLabel: String?
    var date: String?
    var ready: Bool?
    var view: TodayBriefingView?
    var agenda: [AgendaItem]?
    var pendingProposals: Int?
    var memoryFacts: Int?
    var feedEnabled: Bool?
    var serverNow: Int?
    var live: TodayLive?
}

// MARK: - Feed

struct FeedItem: Codable, Identifiable, Equatable {
    var id: String
    var title: String?
    var summary: String?
    var url: String?
    var source: String?
    var topic: String?
    var kind: String?
    var accent: String?
    var why: String?
    var action: String?
    var createdAt: Int?
    var publishedAt: Int?
    var image: String?
    /// The person's thumb on this story: "up", "down" or empty.
    var vote: String?

    var resolvedAccent: ChalkAccent { ChalkAccent.named(accent) }
}

/// A rundown Chalk wrote for one feed story, shown in the in-app reader.
struct StorySection: Codable, Equatable, Identifiable {
    var title: String
    var paragraphs: [String]?
    var bullets: [String]?

    var id: String { title }
}

struct StoryDoc: Codable, Equatable {
    var tldr: String?
    var sections: [StorySection]?
    var limited: Bool?
    var sources: [String]?
    var readMinutes: Int?
    var generatedAt: Int?
}

struct StoryResponse: Codable {
    var item: FeedItem?
    var story: StoryDoc?
}

struct FeedVoteResponse: Codable {
    var ok: Bool?
    var item: FeedItem?
}

struct FeedRefreshResponse: Codable {
    var ok: Bool?
    var status: String?
    var message: String?
}

struct FeedState: Codable, Equatable {
    var date: String?
    var generatedAt: Int?
    var status: String?
    var topics: [String]?
    var items: [FeedItem]?
    var note: String?
}

struct FeedData: Codable, Equatable {
    var feed: FeedState?
    var enabled: Bool?
    var interests: [String]?
    var learnedTopics: [String]?
    var serverNow: Int?
}

// MARK: - Settings payloads

struct MemoryFile: Codable {
    var content: String?
    var path: String?
    var thread: String?
    var facts: Int?
    var chars: Int?
}

struct SettingsResponse: Codable {
    var settings: ChalkSettings?
}

struct CalendarFeedResponse: Codable {
    var ok: Bool?
    var synced: Int?
    var feed: ChalkLife?
}

struct PushDevice: Codable, Identifiable, Equatable {
    var deviceName: String?
    var environment: String?
    var addedAt: Int?
    var lastOk: Int?
    var lastError: String?

    var id: String { "\(deviceName ?? "device")-\(addedAt ?? 0)-\(environment ?? "")" }
}

struct PushStatus: Codable, Equatable {
    var configured: Bool?
    var count: Int?
    var devices: [PushDevice]?
}

// MARK: - Models

struct ModelLoadingState: Codable, Equatable {
    var status: String?
    var percent: Double?
}

struct ModelRow: Codable, Identifiable, Equatable {
    var id: String
    var label: String?
    var sizeGb: Double?
    var note: String?
    var installed: Bool?
    var recommended: Bool?
    var vision: Bool?
    var active: Bool?
    var loading: ModelLoadingState?
    var installing: ModelLoadingState?
    var installError: String?
    var tags: String?

    var displayLabel: String { label?.isEmpty == false ? label! : id }
    var isInstalled: Bool { installed != false }
    var activity: ModelLoadingState? { loading ?? installing }
}

struct ModelProvider: Codable, Identifiable, Equatable {
    var id: String
    var label: String?
    var current: Bool?
    var available: Bool?
}

struct ModelListing: Codable, Equatable {
    var active: String?
    var defaultModel: String?
    var provider: String?
    var providerLabel: String?
    var providerId: String?
    var providers: [ModelProvider]?
    var reachable: Bool?
    var error: String?
    var hint: String?
    var thinking: String?
    var vision: Bool?
    var canInstall: Bool?
    var starting: Bool?
    var prefetching: Bool?
    var downloading: String?
    var downloadDone: Double?
    var downloadTotal: Double?
    var downloadError: String?
    var phase: String?
    var models: [ModelRow]?

    enum CodingKeys: String, CodingKey {
        case active
        case defaultModel = "default"
        case provider, providerLabel, providerId, providers, reachable, error, hint, thinking, vision
        case canInstall, starting, prefetching, downloading, downloadDone, downloadTotal, downloadError, phase, models
    }
}

// MARK: - Formatting

enum ChalkFormat {
    static func firstName(_ name: String?) -> String {
        guard let name, !name.isEmpty else { return "" }
        return String(name.split(separator: " ").first ?? Substring(name))
    }

    static func greeting(_ raw: String?, name: String?) -> String {
        var text = raw?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        if text.isEmpty {
            let hour = Calendar.current.component(.hour, from: Date())
            text = hour < 12 ? "Good morning" : hour < 18 ? "Good afternoon" : "Good evening"
        }
        if text.hasSuffix(".") { text.removeLast() }
        let first = firstName(name)
        if !first.isEmpty && first.lowercased() != "there" {
            return "\(text), \(first)."
        }
        return "\(text)."
    }

    static func clock(_ raw: String?) -> String {
        guard let raw, !raw.isEmpty else { return "All day" }
        let parts = raw.split(separator: ":")
        guard parts.count >= 2, let hour = Int(parts[0]), let minute = Int(parts[1]) else { return raw }
        var components = DateComponents()
        components.hour = hour
        components.minute = minute
        guard let date = Calendar.current.date(from: components) else { return raw }
        return date.formatted(date: .omitted, time: .shortened)
    }

    static func shortTime(epoch: Int?) -> String {
        guard let epoch, epoch > 0 else { return "" }
        let date = Date(timeIntervalSince1970: TimeInterval(epoch))
        return date.formatted(date: .omitted, time: .shortened)
    }

    static func messageTime(epoch: Int?) -> String {
        guard let epoch, epoch > 0 else { return "" }
        let date = Date(timeIntervalSince1970: TimeInterval(epoch))
        if Calendar.current.isDateInToday(date) {
            return date.formatted(date: .omitted, time: .shortened)
        }
        return date.formatted(.dateTime.month(.abbreviated).day())
    }

    static func relative(epoch: Int?) -> String {
        guard let epoch, epoch > 0 else { return "never" }
        let seconds = max(0, Int(Date().timeIntervalSince1970) - epoch)
        if seconds < 45 { return "just now" }
        if seconds < 3600 { return "\(seconds / 60)m ago" }
        if seconds < 86_400 { return "\(seconds / 3600)h ago" }
        return "\(seconds / 86_400)d ago"
    }

    static func longDate(_ raw: String?) -> String {
        guard let raw, !raw.isEmpty else { return "" }
        let parser = DateFormatter()
        parser.dateFormat = "yyyy-MM-dd"
        parser.locale = Locale(identifier: "en_US_POSIX")
        guard let date = parser.date(from: String(raw.prefix(10))) else { return raw }
        return date.formatted(.dateTime.weekday(.wide).month(.wide).day())
    }

    static func safeURL(_ raw: String?) -> URL? {
        guard let raw, let url = URL(string: raw.trimmingCharacters(in: .whitespacesAndNewlines)),
              let scheme = url.scheme?.lowercased(),
              scheme == "http" || scheme == "https",
              url.host != nil else { return nil }
        return url
    }

    static func host(_ raw: String?) -> String {
        guard let url = safeURL(raw), let host = url.host else { return "" }
        return host.replacingOccurrences(of: "www.", with: "")
    }

    static func titleCase(_ raw: String?) -> String {
        guard let raw, !raw.isEmpty else { return "" }
        return raw
            .replacingOccurrences(of: "-", with: " ")
            .replacingOccurrences(of: "_", with: " ")
            .split(separator: " ")
            .map { $0.prefix(1).uppercased() + $0.dropFirst() }
            .joined(separator: " ")
    }

    static func widgetSymbol(_ kind: String?) -> String {
        switch kind {
        case "agenda": return "clock"
        case "focus": return "scope"
        case "tasks": return "checklist"
        case "note", "memory": return "note.text"
        case "stat": return "chart.bar"
        case "links": return "link"
        case "idea": return "lightbulb"
        case "routine": return "arrow.triangle.2.circlepath"
        default: return "sparkles"
        }
    }

    static func feedSymbol(_ kind: String?) -> String {
        switch kind {
        case "article": return "doc.text"
        case "read": return "book"
        case "idea": return "lightbulb"
        case "memory": return "bookmark"
        case "calendar": return "calendar"
        default: return "sparkles"
        }
    }

    static func initials(_ name: String?) -> String {
        let clean = name?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        guard let first = clean.first else { return "C" }
        return String(first).uppercased()
    }
}
