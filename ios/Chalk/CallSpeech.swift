import Foundation

// Pure helpers for a Chalk call. No audio here: this is the part that decides what the phone's
// voice should say and whether what the microphone heard was really the person. The iOS and
// Mac apps carry identical copies of this file.

/// Cuts a reply that is still streaming into sentences, so the first one can be spoken while
/// the rest is still being written.
struct SpeechChunker {
    private var buffer = ""

    /// Add streamed text; get back every sentence that is now complete.
    mutating func push(_ text: String) -> [String] {
        buffer += text
        var out: [String] = []
        while let cut = nextCut() {
            let head = String(buffer[buffer.startIndex..<cut])
            buffer = String(buffer[cut...])
            let clean = spokenText(head)
            if !clean.isEmpty { out.append(clean) }
        }
        return out
    }

    /// Whatever is left once the reply has finished.
    mutating func flush() -> String? {
        let clean = spokenText(buffer)
        buffer = ""
        return clean.isEmpty ? nil : clean
    }

    mutating func reset() { buffer = "" }

    private func nextCut() -> String.Index? {
        var count = 0
        var lastSoft: String.Index?
        var i = buffer.startIndex
        while i < buffer.endIndex {
            let ch = buffer[i]
            let next = buffer.index(after: i)
            count += 1
            if ch == "\n", count > 1 { return next }
            if ".!?…".contains(ch), count >= 14, next < buffer.endIndex,
               buffer[next].isWhitespace || buffer[next] == "\"" || buffer[next] == "”" {
                return next
            }
            if ",;:".contains(ch), count >= 90, next < buffer.endIndex { lastSoft = next }
            i = next
        }
        if count > 230, let soft = lastSoft { return soft }
        return nil
    }
}

/// What a reply sounds like once everything that only makes sense on a screen is gone.
func spokenText(_ raw: String) -> String {
    var s = raw
    s = s.replacingOccurrences(of: "<ui[\\s\\S]*?(</ui>|$)", with: " ", options: .regularExpression)
    s = s.replacingOccurrences(of: "\\[([^\\]]+)\\]\\([^)]*\\)", with: "$1", options: .regularExpression)
    s = s.replacingOccurrences(of: "https?://\\S+", with: " ", options: .regularExpression)
    s = s.replacingOccurrences(of: "(?m)^\\s{0,3}(#{1,6}|>|[-*•])\\s+", with: "", options: .regularExpression)
    s = s.replacingOccurrences(of: "[*_`#~|]", with: "", options: .regularExpression)
    s = String(s.unicodeScalars.filter { !($0.properties.isEmojiPresentation) })
    s = s.replacingOccurrences(of: "\\s+", with: " ", options: .regularExpression)
    return s.trimmingCharacters(in: .whitespacesAndNewlines)
}

/// The microphone can hear the phone's own voice. True when what it heard is just Chalk's
/// recent words coming back, so it is not mistaken for the person interrupting.
func looksLikeEcho(heard: String, spoken: String) -> Bool {
    let words = { (text: String) -> [String] in
        text.lowercased()
            .components(separatedBy: CharacterSet.alphanumerics.inverted)
            .filter { !$0.isEmpty }
    }
    let h = words(heard)
    if h.isEmpty { return true }
    let known = Set(words(spoken))
    let hits = h.filter { known.contains($0) }.count
    return Double(hits) / Double(h.count) >= 0.8
}

func callClock(_ seconds: Int) -> String {
    String(format: "%d:%02d", seconds / 60, seconds % 60)
}
