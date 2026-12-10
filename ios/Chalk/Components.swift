import SwiftUI
import UIKit

// MARK: - Markdown

struct MarkdownText: View {
    let raw: String
    var size: CGFloat = 15
    var color: Color = ChalkTheme.ink

    var body: some View {
        let blocks = MarkdownBlock.parse(raw)
        VStack(alignment: .leading, spacing: 8) {
            ForEach(Array(blocks.enumerated()), id: \.offset) { pair in
                blockView(pair.element)
            }
        }
    }

    @ViewBuilder
    private func blockView(_ block: MarkdownBlock) -> some View {
        switch block {
        case .paragraph(let text):
            InlineMarkdown(text: text, size: size, color: color)

        case .bullets(let items):
            VStack(alignment: .leading, spacing: 5) {
                ForEach(Array(items.enumerated()), id: \.offset) { pair in
                    HStack(alignment: .top, spacing: 8) {
                        Circle()
                            .fill(ChalkTheme.mint.opacity(0.65))
                            .frame(width: 3.5, height: 3.5)
                            .padding(.top, size * 0.55)
                        InlineMarkdown(text: pair.element, size: size, color: color)
                    }
                }
            }

        case .checks(let items):
            VStack(alignment: .leading, spacing: 6) {
                ForEach(Array(items.enumerated()), id: \.offset) { pair in
                    HStack(alignment: .top, spacing: 8) {
                        ZStack {
                            RoundedRectangle(cornerRadius: 4, style: .continuous)
                                .fill(pair.element.1 ? ChalkTheme.mint : .clear)
                            RoundedRectangle(cornerRadius: 4, style: .continuous)
                                .stroke(pair.element.1 ? ChalkTheme.mint : ChalkTheme.lineBright, lineWidth: 1)
                            if pair.element.1 {
                                Image(systemName: "checkmark")
                                    .font(.system(size: 7.5, weight: .black))
                                    .foregroundStyle(ChalkTheme.bg)
                            }
                        }
                        .frame(width: 14, height: 14)
                        .padding(.top, 2)
                        InlineMarkdown(text: pair.element.0, size: size, color: pair.element.1 ? ChalkTheme.muted : color)
                    }
                }
            }

        case .numbered(let items):
            VStack(alignment: .leading, spacing: 5) {
                ForEach(Array(items.enumerated()), id: \.offset) { pair in
                    HStack(alignment: .top, spacing: 8) {
                        Text("\(pair.offset + 1).")
                            .font(.chalkMono(size - 2.5, weight: .medium))
                            .foregroundStyle(ChalkTheme.muted)
                            .frame(minWidth: 17, alignment: .trailing)
                            .padding(.top, 1)
                        InlineMarkdown(text: pair.element, size: size, color: color)
                    }
                }
            }

        case .heading(let text, let level):
            InlineMarkdown(text: text, size: size + (level == 1 ? 6 : 3), color: color, weight: .semibold)
                .padding(.top, 3)

        case .quote(let text):
            HStack(alignment: .top, spacing: 9) {
                RoundedRectangle(cornerRadius: 1.5)
                    .fill(ChalkTheme.mint.opacity(0.6))
                    .frame(width: 2.5)
                InlineMarkdown(text: text, size: size - 0.5, color: ChalkTheme.inkSoft)
                    .italic()
            }
            .padding(.vertical, 2)

        case .code(let text):
            ScrollView(.horizontal, showsIndicators: false) {
                Text(text)
                    .font(.chalkMono(size - 2.5))
                    .foregroundStyle(ChalkTheme.inkSoft)
                    .padding(10)
            }
            .background(ChalkTheme.bg.opacity(0.6), in: RoundedRectangle(cornerRadius: 9, style: .continuous))
            .overlay(
                RoundedRectangle(cornerRadius: 9, style: .continuous)
                    .stroke(ChalkTheme.line, lineWidth: 1)
            )

        case .rule:
            Rectangle()
                .fill(ChalkTheme.line)
                .frame(height: 1)
                .padding(.vertical, 3)
        }
    }
}

private struct InlineMarkdown: View {
    let text: String
    let size: CGFloat
    let color: Color
    var weight: Font.Weight = .regular

    var body: some View {
        let rendered = (try? AttributedString(
            markdown: text,
            options: .init(interpretedSyntax: .inlineOnlyPreservingWhitespace)
        )) ?? AttributedString(text)
        Text(rendered)
            .font(.system(size: size, weight: weight))
            .foregroundStyle(color)
            .lineSpacing(3.4)
            .tint(ChalkTheme.mint)
            .textSelection(.enabled)
            .fixedSize(horizontal: false, vertical: true)
    }
}

private enum MarkdownBlock {
    case paragraph(String)
    case bullets([String])
    case checks([(String, Bool)])
    case numbered([String])
    case heading(String, Int)
    case quote(String)
    case code(String)
    case rule

    static func parse(_ raw: String) -> [MarkdownBlock] {
        let cleaned = raw.replacingOccurrences(
            of: #"</?ui[^>]*>"#,
            with: "",
            options: .regularExpression
        )
        let lines = cleaned.components(separatedBy: "\n")
        var blocks: [MarkdownBlock] = []
        var paragraph: [String] = []
        var bullets: [String] = []
        var checks: [(String, Bool)] = []
        var numbered: [String] = []
        var index = 0

        func flushParagraph() {
            if !paragraph.isEmpty {
                blocks.append(.paragraph(paragraph.joined(separator: " ")))
                paragraph = []
            }
        }
        func flushLists() {
            if !bullets.isEmpty {
                blocks.append(.bullets(bullets))
                bullets = []
            }
            if !checks.isEmpty {
                blocks.append(.checks(checks))
                checks = []
            }
            if !numbered.isEmpty {
                blocks.append(.numbered(numbered))
                numbered = []
            }
        }
        func flushAll() {
            flushParagraph()
            flushLists()
        }

        while index < lines.count {
            let original = lines[index]
            let line = original.trimmingCharacters(in: .whitespaces)
            index += 1

            if line.isEmpty {
                flushAll()
                continue
            }

            if line.hasPrefix("```") {
                flushAll()
                var code: [String] = []
                while index < lines.count {
                    let next = lines[index]
                    index += 1
                    if next.trimmingCharacters(in: .whitespaces).hasPrefix("```") { break }
                    code.append(next)
                }
                blocks.append(.code(code.joined(separator: "\n")))
                continue
            }

            if line == "---" || line == "***" {
                flushAll()
                blocks.append(.rule)
                continue
            }

            if line.hasPrefix("#") {
                flushAll()
                let level = line.prefix(while: { $0 == "#" }).count
                let text = line.drop(while: { $0 == "#" }).trimmingCharacters(in: .whitespaces)
                if !text.isEmpty {
                    blocks.append(.heading(text, min(level, 3)))
                }
                continue
            }

            if line.hasPrefix("> ") {
                flushAll()
                blocks.append(.quote(String(line.dropFirst(2))))
                continue
            }

            let lower = line.lowercased()
            if lower.hasPrefix("- [ ] ") || lower.hasPrefix("* [ ] ") {
                flushParagraph()
                flushListsExceptChecks(&blocks, &bullets, &numbered)
                checks.append((String(line.dropFirst(6)), false))
                continue
            }
            if lower.hasPrefix("- [x] ") || lower.hasPrefix("* [x] ") {
                flushParagraph()
                flushListsExceptChecks(&blocks, &bullets, &numbered)
                checks.append((String(line.dropFirst(6)), true))
                continue
            }

            if line.hasPrefix("- ") || line.hasPrefix("* ") || line.hasPrefix("• ") {
                flushParagraph()
                if !checks.isEmpty { blocks.append(.checks(checks)); checks = [] }
                if !numbered.isEmpty { blocks.append(.numbered(numbered)); numbered = [] }
                bullets.append(String(line.dropFirst(2)))
                continue
            }

            if let numberedItem = numberedItem(line) {
                flushParagraph()
                if !checks.isEmpty { blocks.append(.checks(checks)); checks = [] }
                if !bullets.isEmpty { blocks.append(.bullets(bullets)); bullets = [] }
                numbered.append(numberedItem)
                continue
            }

            // A normal line of prose. Consecutive lines make one paragraph, like Markdown.
            flushLists()
            paragraph.append(line)
        }
        flushAll()
        if blocks.isEmpty, !cleaned.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            blocks.append(.paragraph(cleaned.trimmingCharacters(in: .whitespacesAndNewlines)))
        }
        return blocks
    }

    private static func flushListsExceptChecks(
        _ blocks: inout [MarkdownBlock],
        _ bullets: inout [String],
        _ numbered: inout [String]
    ) {
        if !bullets.isEmpty {
            blocks.append(.bullets(bullets))
            bullets = []
        }
        if !numbered.isEmpty {
            blocks.append(.numbered(numbered))
            numbered = []
        }
    }

    private static func numberedItem(_ line: String) -> String? {
        guard let dot = line.firstIndex(of: ".") else { return nil }
        guard Int(line[line.startIndex..<dot]) != nil else { return nil }
        let after = line.index(after: dot)
        guard after < line.endIndex, line[after] == " " else { return nil }
        return String(line[line.index(after: after)...])
    }
}

// MARK: - Decoded image

struct DecodedImage: View {
    let image: StoredImage
    let contentMode: ContentMode
    @State private var decoded: UIImage?

    var body: some View {
        Group {
            if let decoded {
                Image(uiImage: decoded)
                    .resizable()
                    .aspectRatio(contentMode: contentMode)
            } else {
                ChalkTheme.panel2
                    .overlay(
                        Image(systemName: "photo")
                            .font(.system(size: 17))
                            .foregroundStyle(ChalkTheme.muted)
                    )
            }
        }
        .task(id: image.id) {
            decoded = image.uiImage
        }
    }
}

// MARK: - Shared panel card + row DSL

struct PanelCardView: View {
    let panel: ChatPanel
    var compact = true
    var onAction: (String) -> Void

    private var accent: AccentName { AccentName.clean(panel.accent) }

    var body: some View {
        VStack(alignment: .leading, spacing: compact ? 7 : 9) {
            HStack(alignment: .top, spacing: 9) {
                Circle()
                    .fill(ChalkTheme.accent(accent))
                    .frame(width: 6.5, height: 6.5)
                    .padding(.top, 5)
                    .background(
                        Circle()
                            .fill(ChalkTheme.accent(accent).opacity(0.16))
                            .frame(width: 13, height: 13)
                    )
                VStack(alignment: .leading, spacing: 1) {
                    Text(panelTitle)
                        .font(.system(size: compact ? 13 : 15.5, weight: .bold))
                        .foregroundStyle(ChalkTheme.ink)
                        .fixedSize(horizontal: false, vertical: true)
                    if let subtitle = panel.subtitle, !subtitle.isEmpty {
                        Text(subtitle)
                            .font(.system(size: compact ? 10.5 : 11.5))
                            .foregroundStyle(ChalkTheme.muted)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                }
                Spacer(minLength: 4)
            }

            if panel.rows.isEmpty {
                Text("Nothing here yet.")
                    .font(.system(size: 12))
                    .foregroundStyle(ChalkTheme.muted)
                    .padding(.top, 2)
            } else {
                PanelRowsView(rows: panel.rows, accent: accent, compact: compact, onAction: onAction)
            }
        }
        .padding(compact ? 14 : 18)
        .background(
            ZStack {
                RoundedRectangle(cornerRadius: compact ? 18 : 22, style: .continuous)
                    .fill(
                        LinearGradient(
                            colors: [ChalkTheme.panel, ChalkTheme.bg2],
                            startPoint: .topLeading,
                            endPoint: .bottomTrailing
                        )
                    )
                RoundedRectangle(cornerRadius: compact ? 18 : 22, style: .continuous)
                    .fill(
                        RadialGradient(
                            colors: [ChalkTheme.accent(accent).opacity(0.12), .clear],
                            center: .topTrailing,
                            startRadius: 0,
                            endRadius: 240
                        )
                    )
            }
        )
        .overlay(
            RoundedRectangle(cornerRadius: compact ? 18 : 22, style: .continuous)
                .stroke(ChalkTheme.accent(accent).opacity(0.14), lineWidth: 1)
        )
    }

    private var panelTitle: String {
        let title = (panel.title ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
        if !title.isEmpty { return title }
        let kind = (panel.kind ?? "note").replacingOccurrences(of: "_", with: " ")
        return kind.prefix(1).uppercased() + kind.dropFirst()
    }
}

struct PanelRowsView: View {
    let rows: [PanelRow]
    let accent: AccentName
    var compact = true
    var onAction: (String) -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            ForEach(Array(rows.enumerated()), id: \.offset) { _, row in
                PanelRowView(row: row, accent: accent, compact: compact, onAction: onAction)
            }
        }
    }
}

private struct PanelRowView: View {
    let row: PanelRow
    let accent: AccentName
    let compact: Bool
    let onAction: (String) -> Void
    @Environment(\.openURL) private var openURL

    var body: some View {
        switch row.kind {
        case "check":
            HStack(alignment: .top, spacing: 9) {
                ZStack {
                    RoundedRectangle(cornerRadius: 4.5, style: .continuous)
                        .fill(row.done ? ChalkTheme.accent(accent) : .clear)
                    RoundedRectangle(cornerRadius: 4.5, style: .continuous)
                        .stroke(row.done ? ChalkTheme.accent(accent) : ChalkTheme.lineBright, lineWidth: 1)
                    if row.done {
                        Image(systemName: "checkmark")
                            .font(.system(size: 8, weight: .black))
                            .foregroundStyle(ChalkTheme.bg)
                    }
                }
                .frame(width: 15, height: 15)
                .padding(.top, 1.5)
                Text(row.text)
                    .font(.system(size: compact ? 12.5 : 14))
                    .foregroundStyle(row.done ? ChalkTheme.muted : ChalkTheme.inkSoft)
                    .strikethrough(row.done, color: ChalkTheme.muted)
                    .fixedSize(horizontal: false, vertical: true)
                Spacer(minLength: 0)
            }
            .padding(.vertical, 5.5)

        case "bullet":
            HStack(alignment: .top, spacing: 9) {
                Circle()
                    .fill(ChalkTheme.accent(accent).opacity(0.75))
                    .frame(width: 4, height: 4)
                    .padding(.top, 6.5)
                Text(row.text)
                    .font(.system(size: compact ? 12.5 : 14))
                    .foregroundStyle(ChalkTheme.inkSoft)
                    .fixedSize(horizontal: false, vertical: true)
                Spacer(minLength: 0)
            }
            .padding(.vertical, 5.5)

        case "agenda":
            HStack(alignment: .top, spacing: 11) {
                Text(chalkTimeLabel(row.value.isEmpty ? nil : row.value))
                    .font(.chalkMono(compact ? 10.5 : 11.5, weight: .medium))
                    .foregroundStyle(row.value.isEmpty ? ChalkTheme.muted : ChalkTheme.mintDeep)
                    .frame(width: compact ? 53 : 64, alignment: .leading)
                    .padding(.top, 1.5)
                VStack(alignment: .leading, spacing: 1) {
                    Text(row.text)
                        .font(.system(size: compact ? 13 : 15.5, weight: .semibold))
                        .foregroundStyle(ChalkTheme.ink)
                        .fixedSize(horizontal: false, vertical: true)
                    if !row.detail.isEmpty {
                        Text(row.detail)
                            .font(.system(size: compact ? 10.5 : 11.5))
                            .foregroundStyle(ChalkTheme.muted)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                }
                Spacer(minLength: 0)
            }
            .padding(.vertical, compact ? 7 : 9)

        case "stat":
            HStack(alignment: .firstTextBaseline, spacing: 12) {
                Text(row.text)
                    .font(.system(size: compact ? 12.5 : 13.5))
                    .foregroundStyle(ChalkTheme.inkSoft)
                    .fixedSize(horizontal: false, vertical: true)
                Spacer(minLength: 4)
                Text(row.value)
                    .font(.chalkSerif(compact ? 19 : 21, weight: .medium))
                    .foregroundStyle(ChalkTheme.ink)
                    .lineLimit(1)
                    .minimumScaleFactor(0.7)
            }
            .padding(.vertical, 6.5)

        case "progress":
            VStack(alignment: .leading, spacing: 5) {
                HStack(alignment: .firstTextBaseline) {
                    Text(row.text)
                        .font(.system(size: compact ? 12 : 13))
                        .foregroundStyle(ChalkTheme.inkSoft)
                        .fixedSize(horizontal: false, vertical: true)
                    Spacer(minLength: 8)
                    Text("\(Int((min(max(row.progress, 0), 1) * 100).rounded()))%")
                        .font(.chalkMono(10.5, weight: .medium))
                        .foregroundStyle(ChalkTheme.muted)
                }
                GeometryReader { geo in
                    ZStack(alignment: .leading) {
                        Capsule().fill(Color.white.opacity(0.07))
                        Capsule()
                            .fill(ChalkTheme.accent(accent))
                            .frame(width: geo.size.width * min(max(row.progress, 0), 1))
                    }
                }
                .frame(height: 3)
            }
            .padding(.vertical, 8)

        case "link":
            Button {
                if let url = safeWebURL(row.url) {
                    openURL(url)
                    Haptics.tap()
                }
            } label: {
                HStack(alignment: .center, spacing: 9) {
                    VStack(alignment: .leading, spacing: 1) {
                        Text(row.text)
                            .font(.system(size: compact ? 12.5 : 13.5, weight: .medium))
                            .foregroundStyle(ChalkTheme.inkSoft)
                            .multilineTextAlignment(.leading)
                        if let host = safeWebURL(row.url)?.host, !host.isEmpty {
                            Text(host)
                                .font(.system(size: 10))
                                .foregroundStyle(ChalkTheme.muted)
                        }
                    }
                    Spacer(minLength: 4)
                    Image(systemName: "arrow.up.right")
                        .font(.system(size: 10.5, weight: .semibold))
                        .foregroundStyle(ChalkTheme.muted)
                }
                .padding(.vertical, 7)
                .contentShape(Rectangle())
            }
            .buttonStyle(ChalkPlainButtonStyle())
            .accessibilityLabel("Open \(row.text)")

        case "note":
            HStack(alignment: .top, spacing: 10) {
                RoundedRectangle(cornerRadius: 1.5)
                    .fill(ChalkTheme.accent(accent).opacity(0.8))
                    .frame(width: 2.5)
                Text(row.text)
                    .font(.system(size: compact ? 12.5 : 13.5))
                    .italic()
                    .foregroundStyle(ChalkTheme.inkSoft)
                    .lineSpacing(2.4)
                    .fixedSize(horizontal: false, vertical: true)
            }
            .padding(.vertical, 7)

        case "heading":
            Text(row.text)
                .font(.system(size: 10.5, weight: .bold))
                .textCase(.uppercase)
                .tracking(0.9)
                .foregroundStyle(ChalkTheme.muted)
                .padding(.top, 8)
                .padding(.bottom, 2)

        case "action":
            Button {
                Haptics.tap()
                onAction(row.action.isEmpty ? row.text : row.action)
            } label: {
                HStack(spacing: 8) {
                    Text(row.text.isEmpty ? "Ask Chalk" : row.text)
                        .font(.system(size: compact ? 12 : 13, weight: .semibold))
                        .foregroundStyle(ChalkTheme.ink)
                        .multilineTextAlignment(.leading)
                    Spacer(minLength: 6)
                    Image(systemName: "arrow.right")
                        .font(.system(size: 10.5, weight: .bold))
                        .foregroundStyle(ChalkTheme.accent(accent))
                }
                .padding(.horizontal, 11)
                .padding(.vertical, 9)
                .background(ChalkTheme.panel2.opacity(0.8), in: RoundedRectangle(cornerRadius: 11, style: .continuous))
                .overlay(
                    RoundedRectangle(cornerRadius: 11, style: .continuous)
                        .stroke(ChalkTheme.accent(accent).opacity(0.22), lineWidth: 1)
                )
                .contentShape(Rectangle())
            }
            .buttonStyle(ChalkPlainButtonStyle())
            .padding(.top, 7)
            .accessibilityLabel(row.text)

        case "divider":
            Rectangle()
                .fill(ChalkTheme.line)
                .frame(height: 1)
                .padding(.vertical, 7)

        default:
            HStack(alignment: .top, spacing: 9) {
                Circle()
                    .fill(ChalkTheme.accent(accent).opacity(0.75))
                    .frame(width: 4, height: 4)
                    .padding(.top, 6.5)
                Text(row.text)
                    .font(.system(size: 12.5))
                    .foregroundStyle(ChalkTheme.inkSoft)
                    .fixedSize(horizontal: false, vertical: true)
                Spacer(minLength: 0)
            }
            .padding(.vertical, 5.5)
        }
    }
}

func safeWebURL(_ raw: String) -> URL? {
    let clean = raw.trimmingCharacters(in: .whitespacesAndNewlines)
    guard let url = URL(string: clean),
          let scheme = url.scheme?.lowercased(),
          ["http", "https"].contains(scheme),
          url.host?.isEmpty == false
    else { return nil }
    return url
}

// MARK: - Bits shared by every screen

struct TopicDivider: View {
    let title: String

    var body: some View {
        HStack(spacing: 12) {
            Rectangle()
                .fill(ChalkTheme.line)
                .frame(height: 1)
            Text(title.isEmpty ? "New topic" : title)
                .font(.system(size: 9.5, weight: .bold))
                .textCase(.uppercase)
                .tracking(1.25)
                .foregroundStyle(ChalkTheme.muted)
                .lineLimit(1)
            Rectangle()
                .fill(ChalkTheme.line)
                .frame(height: 1)
        }
        .padding(.vertical, 10)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("Topic divider: \(title)")
    }
}

struct StateCard: View {
    let icon: String
    let eyebrow: String
    let title: String
    let message: String
    var actionTitle: String? = nil
    var action: (() -> Void)? = nil

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            ZStack {
                RoundedRectangle(cornerRadius: 14, style: .continuous)
                    .fill(ChalkTheme.mintSoft)
                Image(systemName: icon)
                    .font(.system(size: 20, weight: .medium))
                    .foregroundStyle(ChalkTheme.mint)
            }
            .frame(width: 46, height: 46)
            .padding(.bottom, 15)

            Text(title)
                .font(.chalkSerif(28, weight: .medium))
                .foregroundStyle(ChalkTheme.ink)
                .fixedSize(horizontal: false, vertical: true)
                .padding(.bottom, message.isEmpty ? 0 : 7)
            if !message.isEmpty {
                Text(message)
                    .font(.system(size: 13.5))
                    .foregroundStyle(ChalkTheme.muted)
                    .lineSpacing(3)
                    .fixedSize(horizontal: false, vertical: true)
            }

            if let actionTitle, let action {
                Button(actionTitle) {
                    Haptics.tap()
                    action()
                }
                .buttonStyle(ChalkPrimaryButtonStyle())
                .padding(.top, 18)
            }
        }
        .padding(20)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(
            RoundedRectangle(cornerRadius: 22, style: .continuous)
                .fill(
                    LinearGradient(
                        colors: [ChalkTheme.panel, ChalkTheme.bg2],
                        startPoint: .topLeading,
                        endPoint: .bottomTrailing
                    )
                )
        )
        .overlay(
            RoundedRectangle(cornerRadius: 22, style: .continuous)
                .stroke(ChalkTheme.line, lineWidth: 1)
        )
    }
}

struct ChalkToastView: View {
    let text: String

    var body: some View {
        Text(text)
            .font(.system(size: 12.5, weight: .medium))
            .foregroundStyle(ChalkTheme.ink)
            .multilineTextAlignment(.center)
            .padding(.horizontal, 14)
            .padding(.vertical, 10)
            .chalkGlass(in: Capsule(), tint: ChalkTheme.mint.opacity(0.06))
            .shadow(color: .black.opacity(0.35), radius: 16, y: 6)
            .padding(.horizontal, 24)
            .accessibilityAddTraits(.isStaticText)
    }
}

// MARK: - Flow layout for chips

struct FlowLayout: Layout {
    var spacing: CGFloat = 6
    var lineSpacing: CGFloat = 6

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        let width = max(0, proposal.width ?? 320)
        var x: CGFloat = 0
        var y: CGFloat = 0
        var lineHeight: CGFloat = 0
        for subview in subviews {
            let size = subview.sizeThatFits(.unspecified)
            if x > 0, x + size.width > width {
                x = 0
                y += lineHeight + lineSpacing
                lineHeight = 0
            }
            x += size.width + spacing
            lineHeight = max(lineHeight, size.height)
        }
        return CGSize(width: width, height: y + lineHeight)
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        var x = bounds.minX
        var y = bounds.minY
        var lineHeight: CGFloat = 0
        for subview in subviews {
            let size = subview.sizeThatFits(.unspecified)
            if x > bounds.minX, x + size.width > bounds.maxX {
                x = bounds.minX
                y += lineHeight + lineSpacing
                lineHeight = 0
            }
            subview.place(at: CGPoint(x: x, y: y), proposal: ProposedViewSize(size))
            x += size.width + spacing
            lineHeight = max(lineHeight, size.height)
        }
    }
}

struct SuggestionChip: View {
    let title: String
    let action: () -> Void

    var body: some View {
        Button {
            Haptics.tap()
            action()
        } label: {
            Text(title)
                .font(.system(size: 11.5, weight: .medium))
                .foregroundStyle(ChalkTheme.muted)
                .padding(.horizontal, 11)
                .padding(.vertical, 7)
                .background(ChalkTheme.panel.opacity(0.7), in: Capsule())
                .overlay(Capsule().stroke(ChalkTheme.line, lineWidth: 1))
        }
        .buttonStyle(ChalkPlainButtonStyle())
    }
}

/// A Build task mentioned in the Build thread. Tap to open it.
struct BuildTaskCard: View {
    @EnvironmentObject private var store: AppStore
    let action: ChatAction

    var body: some View {
        Button {
            Haptics.tap()
            store.openBuildTask(action.id ?? "")
        } label: {
            HStack(spacing: 10) {
                Image(systemName: "hammer")
                    .font(.system(size: 12, weight: .semibold))
                    .foregroundStyle(ChalkTheme.mint)
                VStack(alignment: .leading, spacing: 1) {
                    Text(action.title ?? "Task")
                        .font(.system(size: 13, weight: .semibold))
                        .foregroundStyle(ChalkTheme.ink)
                        .lineLimit(1)
                    if let sub = action.subtitle, !sub.isEmpty {
                        Text(sub)
                            .font(.system(size: 11.5))
                            .foregroundStyle(ChalkTheme.muted)
                            .lineLimit(1)
                    }
                }
                Spacer(minLength: 8)
                Image(systemName: "chevron.right")
                    .font(.system(size: 10, weight: .semibold))
                    .foregroundStyle(ChalkTheme.faint)
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 9)
            .frame(maxWidth: 420, alignment: .leading)
            .background(ChalkTheme.panel, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
            .overlay(RoundedRectangle(cornerRadius: 12, style: .continuous).stroke(ChalkTheme.line, lineWidth: 1))
        }
        .buttonStyle(ChalkPlainButtonStyle())
    }
}
