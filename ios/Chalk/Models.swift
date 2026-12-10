import Foundation
import UIKit

// MARK: - Identity

struct ChalkUser: Codable, Equatable {
    let username: String
    let displayName: String?

    enum CodingKeys: String, CodingKey {
        case username
        case displayName = "display_name"
    }

    var name: String {
        let display = (displayName ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
        if !display.isEmpty { return display }
        return username
    }

    var firstName: String {
        name.split(separator: " ").first.map(String.init) ?? name
    }
}

struct ChalkProfile: Codable {
    let preferredName: String?
    let gradeLevel: String?
}

struct ChalkModel: Codable {
    let provider: String?
    let providerId: String?
    let model: String?
    let thinking: String?
    let vision: Bool?
}

struct Bootstrap: Decodable {
    let user: ChalkUser?
    let profile: ChalkProfile?
    let settings: ChalkSettings?
    let model: ChalkModel?
    let life: LifeStatus?
    let publicUrl: String?
}

struct LifeStatus: Decodable {
    let enabled: Bool?
    let minutes: Int?
    let quietNow: Bool?
    let calendarFeed: String?
    let calendarFeedLastSync: Int?
    let calendarFeedStatus: String?
    let proactiveEnabled: Bool?
}

// MARK: - Settings

struct ChalkSettings: Decodable {
    let tutorStyle: String
    let adaptiveUi: Bool
    let todayEnabled: Bool
    let todayNotify: Bool
    let feedEnabled: Bool
    let proactiveEnabled: Bool
    let quietStart: String
    let quietEnd: String
    let aiCalendarWrite: Bool
    let interests: [String]
    let heartbeatEnabled: Bool
    let heartbeatMinutes: Int

    enum CodingKeys: String, CodingKey {
        case tutorStyle, adaptiveUi, todayEnabled, todayNotify, feedEnabled
        case proactiveEnabled, quietStart, quietEnd, aiCalendarWrite, interests
        case heartbeatEnabled, heartbeatMinutes
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        tutorStyle = (try? c.decodeIfPresent(String.self, forKey: .tutorStyle)) ?? "concise"
        adaptiveUi = (try? c.decodeIfPresent(Bool.self, forKey: .adaptiveUi)) ?? true
        todayEnabled = (try? c.decodeIfPresent(Bool.self, forKey: .todayEnabled)) ?? true
        todayNotify = (try? c.decodeIfPresent(Bool.self, forKey: .todayNotify)) ?? true
        feedEnabled = (try? c.decodeIfPresent(Bool.self, forKey: .feedEnabled)) ?? true
        proactiveEnabled = (try? c.decodeIfPresent(Bool.self, forKey: .proactiveEnabled)) ?? true
        quietStart = (try? c.decodeIfPresent(String.self, forKey: .quietStart)) ?? "22:00"
        quietEnd = (try? c.decodeIfPresent(String.self, forKey: .quietEnd)) ?? "07:00"
        aiCalendarWrite = (try? c.decodeIfPresent(Bool.self, forKey: .aiCalendarWrite)) ?? true
        interests = (try? c.decodeIfPresent([String].self, forKey: .interests)) ?? []
        heartbeatEnabled = (try? c.decodeIfPresent(Bool.self, forKey: .heartbeatEnabled)) ?? true
        heartbeatMinutes = (try? c.decodeIfPresent(Int.self, forKey: .heartbeatMinutes)) ?? 15
    }
}

struct SettingsResponse: Decodable {
    let settings: ChalkSettings
}

// MARK: - Threads

struct ChalkThread: Codable, Identifiable, Hashable {
    let id: String
    let title: String
    let purpose: String?
    let emoji: String?
    let color: String?
    let main: Bool?
    let archived: Bool?
    let createdAt: Int?
    let updatedAt: Int?
    let messageCount: Int?
    let preview: String?
    /// "build" for the Build thread (Chalk Pro); empty for ordinary threads.
    var kind: String? = nil
    /// The project picked in the Build thread.
    var project: String? = nil

    var isMain: Bool { main == true }
    var isBuild: Bool { kind == "build" }
    var displayTitle: String {
        let clean = title.trimmingCharacters(in: .whitespacesAndNewlines)
        if !clean.isEmpty { return clean }
        return isMain ? "Chalk" : "Untitled thread"
    }
    var accentName: String {
        guard let color, ["mint", "coral", "lilac", "sun"].contains(color) else { return "mint" }
        return color
    }
}

struct ThreadsResponse: Decodable {
    let threads: [ChalkThread]
}

struct ThreadSaveResponse: Decodable {
    let thread: ChalkThread
}

struct StoredImage: Codable, Identifiable {
    let mime: String
    let data: String
    let name: String?

    var id: String { "\(name ?? "image")-\(data.count)-\(data.prefix(24))" }

    var uiImage: UIImage? {
        guard let bytes = Data(base64Encoded: data) else { return nil }
        return UIImage(data: bytes)
    }
}

struct ChatMessage: Decodable, Identifiable {
    let id: String
    let role: String
    let content: String
    let at: Int?
    let images: [StoredImage]?
    let proactive: Bool?
    let stopped: Bool?
    let segments: [ChatSegment]?
    let thinking: String?
    let actions: [ChatAction]?

    var isDivider: Bool { role == "divider" }
    var isUser: Bool { role == "user" }
}

/// A saved tool result attached to a reply. Only app suggestions are shown by this client.
struct ChatAction: Decodable {
    let type: String?
    let kind: String?
    let id: String?
    let title: String?
    let subtitle: String?
    let proposal: BuildProposal?
}

struct ChatSegment: Decodable {
    let type: String
    let text: String?
    let panel: ChatPanel?
    /// A `today` segment: the card that opens the day's custom view.
    let title: String?
    let date: String?
    let cards: Int?
}

struct ChatPanel: Decodable {
    let type: String?
    let title: String?
    let subtitle: String?
    let accent: String?
    let kind: String?
    let rows: [PanelRow]

    enum CodingKeys: String, CodingKey {
        case type, title, subtitle, accent, kind, rows
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        type = try? c.decodeIfPresent(String.self, forKey: .type)
        title = try? c.decodeIfPresent(String.self, forKey: .title)
        subtitle = try? c.decodeIfPresent(String.self, forKey: .subtitle)
        accent = try? c.decodeIfPresent(String.self, forKey: .accent)
        kind = try? c.decodeIfPresent(String.self, forKey: .kind)
        rows = (try? c.decodeIfPresent([PanelRow].self, forKey: .rows)) ?? []
    }
}

struct PanelRow: Decodable, Hashable {
    let kind: String
    let text: String
    let value: String
    let detail: String
    let url: String
    let done: Bool
    let progress: Double
    let action: String
    let id: String
    let ref: String
    let learned: String

    enum CodingKeys: String, CodingKey {
        case kind, text, value, detail, url, done, progress, action, id, ref, learned
    }

    init(
        kind: String,
        text: String = "",
        value: String = "",
        detail: String = "",
        url: String = "",
        done: Bool = false,
        progress: Double = 0,
        action: String = "",
        id: String = "",
        ref: String = "",
        learned: String = ""
    ) {
        self.kind = kind
        self.text = text
        self.value = value
        self.detail = detail
        self.url = url
        self.done = done
        self.progress = progress
        self.action = action
        self.id = id
        self.ref = ref
        self.learned = learned
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = (try? c.decodeIfPresent(String.self, forKey: .id)) ?? ""
        ref = (try? c.decodeIfPresent(String.self, forKey: .ref)) ?? ""
        learned = (try? c.decodeIfPresent(String.self, forKey: .learned)) ?? ""
        kind = (try? c.decodeIfPresent(String.self, forKey: .kind)) ?? "bullet"
        text = (try? c.decodeIfPresent(String.self, forKey: .text)) ?? ""
        value = (try? c.decodeIfPresent(String.self, forKey: .value)) ?? ""
        detail = (try? c.decodeIfPresent(String.self, forKey: .detail)) ?? ""
        url = (try? c.decodeIfPresent(String.self, forKey: .url)) ?? ""
        done = (try? c.decodeIfPresent(Bool.self, forKey: .done)) ?? false
        progress = (try? c.decodeIfPresent(Double.self, forKey: .progress)) ?? 0
        action = (try? c.decodeIfPresent(String.self, forKey: .action)) ?? ""
    }
}

struct ActivityStatus: Codable {
    let label: String?
    let phase: String?
}

struct ActiveTurn: Codable {
    let id: String
    let startedAt: Int?
    let status: ActivityStatus?
}

struct ThreadMemoryInfo: Decodable {
    let chars: Int?
    let scope: String?
}

struct ThreadResponse: Decodable {
    let thread: ChalkThread?
    let messages: [ChatMessage]
    let activeTurn: ActiveTurn?
    let total: Int?
    let start: Int?
    let hasMore: Bool?
    let memory: ThreadMemoryInfo?
}

struct ActivityResponse: Decodable {
    let activeTurn: ActiveTurn?
}

struct ChatStart: Codable {
    let turnId: String
    let startedAt: Int?
}

struct AuthClaim: Decodable {
    let ok: Bool?
    let session: String
    let username: String
    let displayName: String?
    let expiresAt: Int?
}

// MARK: - Live reply

struct LiveReply {
    var segments: [LiveSegment] = []
    var error: String?
    var stopped = false
    var finished = false
    var modelNote: String?
    var hasContent: Bool {
        segments.contains {
            if case .panel = $0 { return true }
            if case .text(_, let text) = $0 { return !text.isEmpty }
            return false
        }
    }
}

enum LiveSegment {
    case text(id: UUID, text: String)
    case panel(id: UUID, panel: ChatPanel)
}

struct StreamEvent: Decodable {
    let type: String
    let text: String?
    let panel: ChatPanel?
    let label: String?
    let state: String?
    let error: String?
    let note: String?
    let title: String?
}

// MARK: - Today

struct TodayPayload: Decodable {
    let greeting: String?
    let name: String?
    let dateLabel: String?
    let date: String?
    let ready: Bool?
    let view: TodayViewData?
    let agenda: [TodayAgendaItem]
    let pendingProposals: Int?
    let memoryFacts: Int?
    let feedEnabled: Bool?
    let serverNow: Int?
    let live: TodayLive?

    enum CodingKeys: String, CodingKey {
        case greeting, name, dateLabel, date, ready, view, agenda
        case pendingProposals, memoryFacts, feedEnabled, serverNow, live
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        greeting = try? c.decodeIfPresent(String.self, forKey: .greeting)
        name = try? c.decodeIfPresent(String.self, forKey: .name)
        dateLabel = try? c.decodeIfPresent(String.self, forKey: .dateLabel)
        date = try? c.decodeIfPresent(String.self, forKey: .date)
        ready = try? c.decodeIfPresent(Bool.self, forKey: .ready)
        view = try? c.decodeIfPresent(TodayViewData.self, forKey: .view)
        agenda = (try? c.decodeIfPresent([TodayAgendaItem].self, forKey: .agenda)) ?? []
        pendingProposals = try? c.decodeIfPresent(Int.self, forKey: .pendingProposals)
        memoryFacts = try? c.decodeIfPresent(Int.self, forKey: .memoryFacts)
        feedEnabled = try? c.decodeIfPresent(Bool.self, forKey: .feedEnabled)
        serverNow = try? c.decodeIfPresent(Int.self, forKey: .serverNow)
        live = try? c.decodeIfPresent(TodayLive.self, forKey: .live)
    }
}

struct TodayViewData: Decodable {
    let date: String?
    let generatedAt: Int?
    let readyAt: Int?
    let notifiedAt: Int?
    let status: String?
    let summary: String?
    let widgets: [TodayWidget]

    enum CodingKeys: String, CodingKey {
        case date, generatedAt, readyAt, notifiedAt, status, summary, widgets
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        date = try? c.decodeIfPresent(String.self, forKey: .date)
        generatedAt = try? c.decodeIfPresent(Int.self, forKey: .generatedAt)
        readyAt = try? c.decodeIfPresent(Int.self, forKey: .readyAt)
        notifiedAt = try? c.decodeIfPresent(Int.self, forKey: .notifiedAt)
        status = try? c.decodeIfPresent(String.self, forKey: .status)
        summary = try? c.decodeIfPresent(String.self, forKey: .summary)
        widgets = (try? c.decodeIfPresent([TodayWidget].self, forKey: .widgets)) ?? []
    }
}

struct TodayWidget: Decodable, Hashable {
    let id: String
    let kind: String
    let title: String
    let subtitle: String
    let accent: String
    let size: String
    let rows: [PanelRow]

    enum CodingKeys: String, CodingKey {
        case id, kind, title, subtitle, accent, size, rows
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = (try? c.decodeIfPresent(String.self, forKey: .id)) ?? ""
        kind = (try? c.decodeIfPresent(String.self, forKey: .kind)) ?? "note"
        title = (try? c.decodeIfPresent(String.self, forKey: .title)) ?? ""
        subtitle = (try? c.decodeIfPresent(String.self, forKey: .subtitle)) ?? ""
        accent = (try? c.decodeIfPresent(String.self, forKey: .accent)) ?? "mint"
        size = (try? c.decodeIfPresent(String.self, forKey: .size)) ?? ""
        rows = (try? c.decodeIfPresent([PanelRow].self, forKey: .rows)) ?? []
    }
}

struct TodayAgendaItem: Decodable, Identifiable {
    let id: String
    let title: String
    let date: String?
    let startTime: String?
    let endTime: String?
    let kind: String?
    let location: String?
    let completed: Bool?
    let recurrence: String?
    let notes: String?
    let reminderMinutes: Int?
    let subtasks: [AgendaSubtask]

    enum CodingKeys: String, CodingKey {
        case id, title, date, startTime, endTime, kind, location, completed, recurrence, notes, reminderMinutes, subtasks
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = (try? c.decodeIfPresent(String.self, forKey: .id)) ?? UUID().uuidString
        title = (try? c.decodeIfPresent(String.self, forKey: .title)) ?? "Untitled"
        date = try? c.decodeIfPresent(String.self, forKey: .date)
        startTime = try? c.decodeIfPresent(String.self, forKey: .startTime)
        endTime = try? c.decodeIfPresent(String.self, forKey: .endTime)
        kind = try? c.decodeIfPresent(String.self, forKey: .kind)
        location = try? c.decodeIfPresent(String.self, forKey: .location)
        completed = try? c.decodeIfPresent(Bool.self, forKey: .completed)
        recurrence = try? c.decodeIfPresent(String.self, forKey: .recurrence)
        notes = try? c.decodeIfPresent(String.self, forKey: .notes)
        reminderMinutes = try? c.decodeIfPresent(Int.self, forKey: .reminderMinutes)
        subtasks = (try? c.decodeIfPresent([AgendaSubtask].self, forKey: .subtasks)) ?? []
    }
}

// MARK: - Feed

struct FeedPayload: Decodable {
    var feed: FeedState
    let enabled: Bool
    let interests: [String]
    let learnedTopics: [String]
    let serverNow: Int?

    enum CodingKeys: String, CodingKey {
        case feed, enabled, interests, learnedTopics, serverNow
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        feed = (try? c.decodeIfPresent(FeedState.self, forKey: .feed)) ?? FeedState()
        enabled = (try? c.decodeIfPresent(Bool.self, forKey: .enabled)) ?? true
        interests = (try? c.decodeIfPresent([String].self, forKey: .interests)) ?? []
        learnedTopics = (try? c.decodeIfPresent([String].self, forKey: .learnedTopics)) ?? []
        serverNow = try? c.decodeIfPresent(Int.self, forKey: .serverNow)
    }
}

struct FeedState: Decodable {
    let date: String?
    let generatedAt: Int?
    let status: String?
    let topics: [String]
    var items: [FeedItem]
    let note: String

    enum CodingKeys: String, CodingKey {
        case date, generatedAt, status, topics, items, note
    }

    init() {
        date = nil
        generatedAt = nil
        status = nil
        topics = []
        items = []
        note = ""
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        date = try? c.decodeIfPresent(String.self, forKey: .date)
        generatedAt = try? c.decodeIfPresent(Int.self, forKey: .generatedAt)
        status = try? c.decodeIfPresent(String.self, forKey: .status)
        topics = (try? c.decodeIfPresent([String].self, forKey: .topics)) ?? []
        items = (try? c.decodeIfPresent([FeedItem].self, forKey: .items)) ?? []
        note = (try? c.decodeIfPresent(String.self, forKey: .note)) ?? ""
    }
}

struct FeedItem: Decodable, Identifiable, Hashable {
    let id: String
    let title: String
    let summary: String
    let url: String
    let source: String
    let topic: String
    let kind: String
    let accent: String
    let why: String
    let action: String
    let createdAt: Int?
    /// When the publisher put the story out (unix seconds), if known.
    let publishedAt: Int?
    /// A small thumbnail for the story, if there is one.
    let image: String
    /// The person's thumb on this story: "up", "down" or empty.
    var vote: String

    enum CodingKeys: String, CodingKey {
        case id, title, summary, url, source, topic, kind, accent, why, action, createdAt, publishedAt, image, vote
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = (try? c.decodeIfPresent(String.self, forKey: .id)) ?? UUID().uuidString
        title = (try? c.decodeIfPresent(String.self, forKey: .title)) ?? "Untitled"
        summary = (try? c.decodeIfPresent(String.self, forKey: .summary)) ?? ""
        url = (try? c.decodeIfPresent(String.self, forKey: .url)) ?? ""
        source = (try? c.decodeIfPresent(String.self, forKey: .source)) ?? ""
        topic = (try? c.decodeIfPresent(String.self, forKey: .topic)) ?? ""
        kind = (try? c.decodeIfPresent(String.self, forKey: .kind)) ?? "article"
        accent = (try? c.decodeIfPresent(String.self, forKey: .accent)) ?? "mint"
        why = (try? c.decodeIfPresent(String.self, forKey: .why)) ?? ""
        action = (try? c.decodeIfPresent(String.self, forKey: .action)) ?? ""
        createdAt = try? c.decodeIfPresent(Int.self, forKey: .createdAt)
        let published = (try? c.decodeIfPresent(Int.self, forKey: .publishedAt)) ?? 0
        publishedAt = published > 0 ? published : nil
        image = (try? c.decodeIfPresent(String.self, forKey: .image)) ?? ""
        vote = (try? c.decodeIfPresent(String.self, forKey: .vote)) ?? ""
    }
}

/// A rundown Chalk wrote for one story, shown in the in-app reader.
struct StorySection: Decodable, Identifiable, Hashable {
    let title: String
    let paragraphs: [String]
    let bullets: [String]

    var id: String { title }

    enum CodingKeys: String, CodingKey { case title, paragraphs, bullets }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        title = (try? c.decodeIfPresent(String.self, forKey: .title)) ?? ""
        paragraphs = (try? c.decodeIfPresent([String].self, forKey: .paragraphs)) ?? []
        bullets = (try? c.decodeIfPresent([String].self, forKey: .bullets)) ?? []
    }
}

struct StoryDoc: Decodable, Hashable {
    let tldr: String
    let sections: [StorySection]
    let limited: Bool
    let sources: [String]
    let readMinutes: Int

    enum CodingKeys: String, CodingKey { case tldr, sections, limited, sources, readMinutes }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        tldr = (try? c.decodeIfPresent(String.self, forKey: .tldr)) ?? ""
        sections = (try? c.decodeIfPresent([StorySection].self, forKey: .sections)) ?? []
        limited = (try? c.decodeIfPresent(Bool.self, forKey: .limited)) ?? false
        sources = (try? c.decodeIfPresent([String].self, forKey: .sources)) ?? []
        readMinutes = (try? c.decodeIfPresent(Int.self, forKey: .readMinutes)) ?? 0
    }
}

struct StoryResponse: Decodable {
    let item: FeedItem?
    let story: StoryDoc?
}

// MARK: - Memory

struct MemoryFile: Decodable {
    let content: String
    let path: String?
    let thread: String?
    let facts: Int?
    let chars: Int?

    enum CodingKeys: String, CodingKey {
        case content, path, thread, facts, chars
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        content = (try? c.decodeIfPresent(String.self, forKey: .content)) ?? ""
        path = try? c.decodeIfPresent(String.self, forKey: .path)
        thread = try? c.decodeIfPresent(String.self, forKey: .thread)
        facts = try? c.decodeIfPresent(Int.self, forKey: .facts)
        chars = try? c.decodeIfPresent(Int.self, forKey: .chars)
    }
}

// MARK: - Models

struct ModelProvider: Decodable, Identifiable, Hashable {
    let id: String
    let label: String
    let current: Bool?
    let available: Bool?
}

struct ModelEntry: Decodable, Identifiable, Hashable {
    let id: String
    let label: String
    let note: String?
    let sizeGb: Double?
    let installed: Bool?
    let recommended: Bool?
    let vision: Bool?
    let loadingStatus: String?
    let installPercent: Double?
    let installStatus: String?
    let installError: String?

    enum CodingKeys: String, CodingKey {
        case id, label, note, sizeGb, installed, recommended, vision, loading, installing, installError
    }

    private struct Loading: Decodable {
        let status: String?
    }
    private struct Installing: Decodable {
        let percent: Double?
        let status: String?
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = (try? c.decodeIfPresent(String.self, forKey: .id)) ?? UUID().uuidString
        label = (try? c.decodeIfPresent(String.self, forKey: .label)) ?? id
        note = try? c.decodeIfPresent(String.self, forKey: .note)
        sizeGb = try? c.decodeIfPresent(Double.self, forKey: .sizeGb)
        installed = try? c.decodeIfPresent(Bool.self, forKey: .installed)
        recommended = try? c.decodeIfPresent(Bool.self, forKey: .recommended)
        vision = try? c.decodeIfPresent(Bool.self, forKey: .vision)
        let loading = try? c.decodeIfPresent(Loading.self, forKey: .loading)
        loadingStatus = loading?.status
        let installing = try? c.decodeIfPresent(Installing.self, forKey: .installing)
        installPercent = installing?.percent
        installStatus = installing?.status
        installError = try? c.decodeIfPresent(String.self, forKey: .installError)
    }

    var isBusy: Bool { loadingStatus != nil || installStatus != nil }
}

struct ModelListing: Decodable {
    let active: String?
    let defaultModel: String?
    let provider: String?
    let providerLabel: String?
    let providerId: String?
    let providers: [ModelProvider]
    let reachable: Bool?
    let error: String?
    let hint: String?
    let thinking: String?
    let vision: Bool?
    let canInstall: Bool?
    let starting: Bool?
    let prefetching: Bool?
    let downloading: String?
    let downloadDone: Double?
    let downloadTotal: Double?
    let downloadError: String?
    let models: [ModelEntry]

    enum CodingKeys: String, CodingKey {
        case active, provider, providerLabel, providerId, providers, reachable, error, hint
        case thinking, vision, canInstall, starting, prefetching, downloading
        case downloadDone, downloadTotal, downloadError, models
        case defaultModel = "default"
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        active = try? c.decodeIfPresent(String.self, forKey: .active)
        defaultModel = try? c.decodeIfPresent(String.self, forKey: .defaultModel)
        provider = try? c.decodeIfPresent(String.self, forKey: .provider)
        providerLabel = try? c.decodeIfPresent(String.self, forKey: .providerLabel)
        providerId = try? c.decodeIfPresent(String.self, forKey: .providerId)
        providers = (try? c.decodeIfPresent([ModelProvider].self, forKey: .providers)) ?? []
        reachable = try? c.decodeIfPresent(Bool.self, forKey: .reachable)
        error = try? c.decodeIfPresent(String.self, forKey: .error)
        hint = try? c.decodeIfPresent(String.self, forKey: .hint)
        thinking = try? c.decodeIfPresent(String.self, forKey: .thinking)
        vision = try? c.decodeIfPresent(Bool.self, forKey: .vision)
        canInstall = try? c.decodeIfPresent(Bool.self, forKey: .canInstall)
        starting = try? c.decodeIfPresent(Bool.self, forKey: .starting)
        prefetching = try? c.decodeIfPresent(Bool.self, forKey: .prefetching)
        downloading = try? c.decodeIfPresent(String.self, forKey: .downloading)
        downloadDone = try? c.decodeIfPresent(Double.self, forKey: .downloadDone)
        downloadTotal = try? c.decodeIfPresent(Double.self, forKey: .downloadTotal)
        downloadError = try? c.decodeIfPresent(String.self, forKey: .downloadError)
        models = (try? c.decodeIfPresent([ModelEntry].self, forKey: .models)) ?? []
    }
}

// MARK: - Push

struct PushStatus: Decodable {
    let configured: Bool
    let count: Int

    enum CodingKeys: String, CodingKey {
        case configured, count
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        configured = (try? c.decodeIfPresent(Bool.self, forKey: .configured)) ?? false
        count = (try? c.decodeIfPresent(Int.self, forKey: .count)) ?? 0
    }
}

// MARK: - Small helpers

enum AccentName: String, CaseIterable {
    case mint, coral, lilac, sun

    static func clean(_ raw: String?) -> AccentName {
        guard let raw, let value = AccentName(rawValue: raw) else { return .mint }
        return value
    }

    var title: String { rawValue.capitalized }
}

func chalkAgo(_ timestamp: Int?) -> String {
    guard let timestamp, timestamp > 0 else { return "" }
    let seconds = max(0, Int(Date().timeIntervalSince1970) - timestamp)
    if seconds < 45 { return "just now" }
    if seconds < 3600 { return "\(max(1, seconds / 60))m ago" }
    if seconds < 86_400 { return "\(seconds / 3600)h ago" }
    return "\(seconds / 86_400)d ago"
}

func chalkTimeLabel(_ raw: String?) -> String {
    guard let raw, !raw.isEmpty else { return "All day" }
    let parts = raw.split(separator: ":")
    guard parts.count >= 2, let hour = Int(parts[0]), let minute = Int(parts[1]) else { return raw }
    var components = DateComponents()
    components.hour = hour
    components.minute = minute
    let date = Calendar.current.date(from: components) ?? Date()
    return date.formatted(date: .omitted, time: .shortened)
}

func chalkClock(_ timestamp: Int?) -> String {
    guard let timestamp, timestamp > 0 else { return "" }
    return Date(timeIntervalSince1970: TimeInterval(timestamp))
        .formatted(date: .omitted, time: .shortened)
}
