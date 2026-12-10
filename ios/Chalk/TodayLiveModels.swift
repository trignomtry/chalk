import Foundation

// Models for the live layer of Today (`live` in GET /api/today, and /api/focus).
// Every field is optional so an older or newer server never breaks decoding.
// This file is identical on Mac and iOS.

struct LivePrep: Codable, Equatable, Identifiable {
    var kind: String?
    var text: String?
    var id: String?
    var done: Bool?
    var key: String { (id?.isEmpty == false ? id : nil) ?? "\(kind ?? "")-\(text ?? "")" }
}

struct LiveNext: Codable, Equatable {
    var id: String?
    var title: String?
    var kind: String?
    var startsAt: Double?
    var endsAt: Double?
    var startTime: String?
    var endTime: String?
    var location: String?
    var inProgress: Bool?
    var prep: [LivePrep]?
}

struct LiveSuggestionAction: Codable, Equatable {
    var type: String?
    var prompt: String?
    var blockId: String?
    var plannedMinutes: Int?
}

struct LiveSuggestion: Codable, Equatable {
    var id: String?
    var kind: String?
    var text: String?
    var actionLabel: String?
    var action: LiveSuggestionAction?
}

struct LiveOne: Codable, Equatable {
    var source: String?
    var id: String?
    var title: String?
    var why: String?
    var pinned: Bool?
    var progress: Double?
    var progressLabel: String?
    var focusedMinutes: Int?
}

struct LiveTask: Codable, Equatable, Identifiable {
    var id: String
    var title: String?
    var date: String?
    var startTime: String?
    var done: Bool?
    var overdue: Bool?
    var kind: String?
}

struct LiveCue: Codable, Equatable, Identifiable {
    var memoryId: String
    var text: String?
    var why: String?
    var learned: String?
    var category: String?
    var key: String?
    var id: String { memoryId }
}

struct FocusStep: Codable, Equatable, Identifiable {
    var id: String
    var text: String?
    var done: Bool?
    var subtaskId: String?
}

struct FocusBlock: Codable, Equatable, Identifiable {
    var id: String
    var title: String?
    var source: String?
    var sourceId: String?
    var plannedMinutes: Int?
    var status: String?
    var steps: [FocusStep]?
    var running: Bool?
    var elapsedSecs: Double?
    var remainingSecs: Double?
    var progress: Double?
    var stepsDone: Int?
    var stepsTotal: Int?
}

struct LiveFocus: Codable, Equatable {
    var active: FocusBlock?
    var todayMinutes: Int?
    var blocksToday: Int?
}

struct TodayLive: Codable, Equatable {
    var serverNow: Double?
    var next: LiveNext?
    var suggestion: LiveSuggestion?
    var one: LiveOne?
    var tasks: [LiveTask]?
    var cues: [LiveCue]?
    var briefingAt: Double?
    var calendarSyncedAt: Double?
    var refreshedAt: Double?
    var focus: LiveFocus?
}

struct AgendaSubtask: Codable, Equatable, Identifiable {
    var id: String
    var text: String?
    var done: Bool?
}

/// One entry from /api/memory/entries.
struct MemoryEntry: Codable, Equatable, Identifiable {
    var id: String
    var text: String?
    var category: String?
    var subcategory: String?
    var keywords: [String]?
}

struct MemoryEntriesResponse: Codable {
    var entries: [MemoryEntry]?
}

enum LiveFormat {
    static func clock(_ hhmm: String?) -> String {
        guard let hhmm, !hhmm.isEmpty else { return "All day" }
        let parts = hhmm.split(separator: ":").compactMap { Int($0) }
        guard parts.count >= 2 else { return hhmm }
        let h = parts[0], m = parts[1]
        return String(format: "%d:%02d %@", h % 12 == 0 ? 12 : h % 12, m, h < 12 ? "AM" : "PM")
    }

    static func duration(_ seconds: Double) -> String {
        let s = max(0, Int(seconds.rounded()))
        if s < 60 { return "under a minute" }
        let m = Int((Double(s) / 60).rounded())
        if m < 60 { return "\(m) min" }
        let h = m / 60, r = m % 60
        return r == 0 ? "\(h)h" : "\(h)h \(r)m"
    }

    static func mmss(_ seconds: Double) -> String {
        let s = Int(abs(seconds).rounded())
        return String(format: "%d:%02d", s / 60, s % 60)
    }

    static func ago(_ seconds: Double) -> String {
        if seconds < 60 { return "just now" }
        if seconds < 3600 { return "\(Int(seconds / 60)) min ago" }
        if seconds < 86400 { return "\(Int(seconds / 3600)) hr ago" }
        return "\(Int(seconds / 86400)) d ago"
    }

    static func time(_ epoch: Double) -> String {
        Date(timeIntervalSince1970: epoch).formatted(date: .omitted, time: .shortened)
    }
}
