import AppKit
import SwiftUI

// MARK: - Declarative card rows

struct CardRowsView: View {
    let rows: [CardRow]
    var accent: ChalkAccent = .mint
    var emphasized = false
    var onAction: (String) -> Void = { _ in }

    var body: some View {
        VStack(alignment: .leading, spacing: emphasized ? 1 : 0) {
            ForEach(Array(rows.enumerated()), id: \.offset) { index, row in
                rowView(row, index: index)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    @ViewBuilder
    private func rowView(_ row: CardRow, index: Int) -> some View {
        let text = row.text ?? ""
        let kind = row.resolvedKind
        switch kind {
        case "check":
            HStack(alignment: .top, spacing: 9) {
                ZStack {
                    RoundedRectangle(cornerRadius: 5, style: .continuous)
                        .fill(row.done == true ? ChalkTheme.mint : Color.clear)
                    RoundedRectangle(cornerRadius: 5, style: .continuous)
                        .strokeBorder(row.done == true ? ChalkTheme.mint : ChalkTheme.lineStrong, lineWidth: 1.4)
                    if row.done == true {
                        Image(systemName: "checkmark")
                            .font(.system(size: emphasized ? 10 : 9, weight: .bold))
                            .foregroundStyle(ChalkTheme.bg)
                    }
                }
                .frame(width: 16, height: 16)
                .padding(.top, 1)

                Text(text)
                    .font(.chalkSans(emphasized ? 13.5 : 12.8))
                    .foregroundStyle(row.done == true ? ChalkTheme.muted : ChalkTheme.inkSoft)
                    .strikethrough(row.done == true, color: ChalkTheme.muted)
                    .fixedSize(horizontal: false, vertical: true)
                Spacer(minLength: 0)
            }
            .padding(.vertical, emphasized ? 7 : 5)

        case "bullet":
            HStack(alignment: .top, spacing: 9) {
                Circle()
                    .fill(accent.color.opacity(0.85))
                    .frame(width: 4, height: 4)
                    .padding(.top, emphasized ? 9 : 8)
                Text(text)
                    .font(.chalkSans(emphasized ? 14 : 12.8))
                    .foregroundStyle(ChalkTheme.inkSoft)
                    .lineSpacing(2.5)
                    .fixedSize(horizontal: false, vertical: true)
                Spacer(minLength: 0)
            }
            .padding(.vertical, emphasized ? 7 : 5)

        case "agenda":
            HStack(alignment: .top, spacing: 12) {
                Text(ChalkFormat.clock(row.value))
                    .font(.chalkSans(emphasized ? 11.5 : 10.5, weight: .medium))
                    .monospacedDigit()
                    .foregroundStyle(ChalkTheme.muted)
                    .frame(width: emphasized ? 82 : 62, alignment: .leading)
                    .padding(.top, 2)
                VStack(alignment: .leading, spacing: 1) {
                    Text(text)
                        .font(.chalkSans(emphasized ? 16.5 : 13, weight: .semibold))
                        .foregroundStyle(ChalkTheme.ink)
                        .fixedSize(horizontal: false, vertical: true)
                    if let detail = row.detail, !detail.isEmpty {
                        Text(detail)
                            .font(.chalkSans(emphasized ? 11.5 : 10.5))
                            .foregroundStyle(ChalkTheme.muted)
                            .lineSpacing(2)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                }
                Spacer(minLength: 0)
            }
            .padding(.vertical, emphasized ? 10 : 7)

        case "stat":
            HStack(alignment: .firstTextBaseline, spacing: 12) {
                Text(text)
                    .font(.chalkSans(emphasized ? 13.5 : 12.8))
                    .foregroundStyle(ChalkTheme.inkSoft)
                Spacer(minLength: 0)
                Text(row.value ?? "")
                    .font(.chalkSerif(emphasized ? 22 : 20, weight: .medium))
                    .monospacedDigit()
                    .foregroundStyle(ChalkTheme.ink)
            }
            .padding(.vertical, 7)
            .overlay(alignment: .bottom) {
                if index < rows.count - 1 {
                    Rectangle().fill(ChalkTheme.line).frame(height: 1)
                }
            }

        case "progress":
            VStack(alignment: .leading, spacing: 7) {
                HStack(alignment: .firstTextBaseline) {
                    Text(text)
                        .font(.chalkSans(emphasized ? 13.5 : 12.8))
                        .foregroundStyle(ChalkTheme.inkSoft)
                    Spacer()
                    Text("\(Int(((row.progress ?? 0) * 100).rounded()))%")
                        .font(.chalkSans(11, weight: .medium))
                        .monospacedDigit()
                        .foregroundStyle(ChalkTheme.muted)
                }
                GeometryReader { geometry in
                    ZStack(alignment: .leading) {
                        Capsule().fill(ChalkTheme.panel3)
                        Capsule()
                            .fill(accent.color)
                            .frame(width: max(2, geometry.size.width * min(1, max(0, row.progress ?? 0))))
                    }
                }
                .frame(height: 5)
            }
            .padding(.vertical, 8)

        case "link":
            Button {
                if let url = ChalkFormat.safeURL(row.url) {
                    NSWorkspace.shared.open(url)
                }
            } label: {
                HStack(spacing: 10) {
                    VStack(alignment: .leading, spacing: 1) {
                        Text(text.isEmpty ? (row.url ?? "Open link") : text)
                            .font(.chalkSans(emphasized ? 13.5 : 12.8))
                            .foregroundStyle(ChalkTheme.inkSoft)
                            .multilineTextAlignment(.leading)
                        if let host = ChalkFormat.host(row.url).nilIfEmpty {
                            Text(host)
                                .font(.chalkSans(10.5))
                                .foregroundStyle(ChalkTheme.muted)
                        }
                    }
                    Spacer(minLength: 0)
                    Image(systemName: "arrow.up.right")
                        .font(.system(size: 10.5, weight: .semibold))
                        .foregroundStyle(ChalkTheme.muted)
                }
                .padding(.vertical, 8)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .overlay(alignment: .bottom) {
                if index < rows.count - 1 {
                    Rectangle().fill(ChalkTheme.line).frame(height: 1)
                }
            }

        case "note":
            Text(text)
                .font(.chalkSans(emphasized ? 13.5 : 12.5))
                .lineSpacing(3)
                .foregroundStyle(ChalkTheme.inkSoft)
                .padding(.leading, 12)
                .padding(.vertical, 5)
                .overlay(alignment: .leading) {
                    Rectangle()
                        .fill(accent.color)
                        .frame(width: 2)
                }
                .padding(.vertical, 6)

        case "heading":
            Text(text.uppercased())
                .font(.chalkSans(9.5, weight: .bold))
                .tracking(1.1)
                .foregroundStyle(ChalkTheme.muted)
                .padding(.top, 10)
                .padding(.bottom, 3)

        case "action":
            Button {
                onAction(row.action ?? text)
            } label: {
                HStack(spacing: 10) {
                    Text(text.isEmpty ? (row.action ?? "Ask Chalk") : text)
                        .font(.chalkSans(emphasized ? 12.5 : 12, weight: .semibold))
                        .multilineTextAlignment(.leading)
                    Spacer(minLength: 0)
                    Image(systemName: "arrow.right")
                        .font(.system(size: 11, weight: .semibold))
                }
                .foregroundStyle(accent.color)
                .padding(.horizontal, 11)
                .padding(.vertical, 9)
                .background(accent.soft)
                .clipShape(RoundedRectangle(cornerRadius: 11, style: .continuous))
                .overlay(
                    RoundedRectangle(cornerRadius: 11, style: .continuous)
                        .strokeBorder(accent.color.opacity(0.16), lineWidth: 1)
                )
            }
            .buttonStyle(.plain)
            .padding(.top, 8)

        case "divider":
            Rectangle()
                .fill(ChalkTheme.line)
                .frame(height: 1)
                .padding(.vertical, 8)

        default:
            HStack(alignment: .top, spacing: 9) {
                Circle()
                    .fill(accent.color.opacity(0.8))
                    .frame(width: 4, height: 4)
                    .padding(.top, 8)
                Text(text)
                    .font(.chalkSans(emphasized ? 14 : 12.8))
                    .foregroundStyle(ChalkTheme.inkSoft)
                    .fixedSize(horizontal: false, vertical: true)
                Spacer(minLength: 0)
            }
            .padding(.vertical, 5)
        }
    }
}

struct PanelCardView: View {
    let panel: ChalkPanel
    var onAction: (String) -> Void = { _ in }

    private var accent: ChalkAccent { panel.resolvedAccent }

    var body: some View {
        VStack(alignment: .leading, spacing: 7) {
            HStack(alignment: .top, spacing: 9) {
                Circle()
                    .fill(accent.color)
                    .frame(width: 7, height: 7)
                    .shadow(color: accent.color.opacity(0.4), radius: 4)
                    .padding(.top, 6)
                VStack(alignment: .leading, spacing: 2) {
                    Text(panel.title?.nilIfEmpty ?? ChalkFormat.titleCase(panel.kind).nilIfEmpty ?? "A note")
                        .font(.chalkSans(13, weight: .bold))
                        .foregroundStyle(ChalkTheme.ink)
                    if let subtitle = panel.subtitle?.nilIfEmpty {
                        Text(subtitle)
                            .font(.chalkSans(10.5))
                            .foregroundStyle(ChalkTheme.muted)
                    }
                }
            }
            .padding(.bottom, 2)

            CardRowsView(rows: panel.rows ?? [], accent: accent, onAction: onAction)
        }
        .padding(.horizontal, 17)
        .padding(.top, 15)
        .padding(.bottom, 13)
        .frame(maxWidth: 560, alignment: .leading)
        .background(ChalkCardSurface(accent: accent, cornerRadius: 18))
    }
}

// MARK: - Markdown

struct MarkdownView: View {
    let raw: String
    var size: CGFloat = 15
    var color: Color = ChalkTheme.ink

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            ForEach(Array(MarkdownBlock.parse(raw).enumerated()), id: \.offset) { _, block in
                blockView(block)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    @ViewBuilder
    private func blockView(_ block: MarkdownBlock) -> some View {
        switch block {
        case .paragraph(let text):
            Text(inline(text))
                .font(.chalkSans(size))
                .lineSpacing(4)
                .foregroundStyle(color)
                .tint(ChalkTheme.mint)
                .textSelection(.enabled)
                .fixedSize(horizontal: false, vertical: true)
        case .heading(let text, let level):
            Text(inline(text))
                .font(.chalkSerif(level <= 2 ? size + 7 : size + 3, weight: .semibold))
                .tracking(-0.3)
                .foregroundStyle(ChalkTheme.ink)
                .textSelection(.enabled)
                .padding(.top, 3)
        case .bullet(let text):
            HStack(alignment: .top, spacing: 9) {
                Circle()
                    .fill(ChalkTheme.mint.opacity(0.8))
                    .frame(width: 4, height: 4)
                    .padding(.top, 9)
                Text(inline(text))
                    .font(.chalkSans(size))
                    .lineSpacing(3.5)
                    .foregroundStyle(color)
                    .tint(ChalkTheme.mint)
                    .textSelection(.enabled)
                    .fixedSize(horizontal: false, vertical: true)
            }
        case .numbered(let number, let text):
            HStack(alignment: .top, spacing: 8) {
                Text("\(number).")
                    .font(.chalkSans(size, weight: .medium))
                    .monospacedDigit()
                    .foregroundStyle(ChalkTheme.muted)
                    .frame(minWidth: 16, alignment: .trailing)
                Text(inline(text))
                    .font(.chalkSans(size))
                    .lineSpacing(3.5)
                    .foregroundStyle(color)
                    .tint(ChalkTheme.mint)
                    .textSelection(.enabled)
                    .fixedSize(horizontal: false, vertical: true)
            }
        case .code(let text):
            Text(text)
                .font(.chalkMono(11.5))
                .foregroundStyle(ChalkTheme.inkSoft)
                .padding(11)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(ChalkTheme.panel3)
                .clipShape(RoundedRectangle(cornerRadius: 9, style: .continuous))
                .textSelection(.enabled)
        }
    }

    private func inline(_ text: String) -> AttributedString {
        (try? AttributedString(
            markdown: text,
            options: AttributedString.MarkdownParsingOptions(interpretedSyntax: .inlineOnlyPreservingWhitespace)
        )) ?? AttributedString(text)
    }
}

private enum MarkdownBlock {
    case paragraph(String)
    case heading(String, Int)
    case bullet(String)
    case numbered(Int, String)
    case code(String)

    static func parse(_ raw: String) -> [MarkdownBlock] {
        let normalized = raw.replacingOccurrences(of: "\r\n", with: "\n").replacingOccurrences(of: "\r", with: "\n")
        let lines = normalized.components(separatedBy: "\n")
        var blocks: [MarkdownBlock] = []
        var paragraph: [String] = []
        var codeLines: [String] = []
        var inCode = false

        func flushParagraph() {
            if !paragraph.isEmpty {
                blocks.append(.paragraph(paragraph.joined(separator: "\n")))
                paragraph.removeAll()
            }
        }

        for line in lines {
            let trimmed = line.trimmingCharacters(in: .whitespaces)
            if trimmed.hasPrefix("```") {
                if inCode {
                    blocks.append(.code(codeLines.joined(separator: "\n")))
                    codeLines.removeAll()
                    inCode = false
                } else {
                    flushParagraph()
                    inCode = true
                }
                continue
            }
            if inCode {
                codeLines.append(line)
                continue
            }
            if trimmed.isEmpty {
                flushParagraph()
                continue
            }
            if let heading = headingParts(trimmed) {
                flushParagraph()
                blocks.append(.heading(heading.0, heading.1))
                continue
            }
            if trimmed.hasPrefix("- ") || trimmed.hasPrefix("• ") || trimmed.hasPrefix("* ") {
                flushParagraph()
                blocks.append(.bullet(String(trimmed.dropFirst(2))))
                continue
            }
            if let numbered = numberedParts(trimmed) {
                flushParagraph()
                blocks.append(.numbered(numbered.0, numbered.1))
                continue
            }
            paragraph.append(line)
        }
        if inCode, !codeLines.isEmpty {
            blocks.append(.code(codeLines.joined(separator: "\n")))
        }
        flushParagraph()
        return blocks.isEmpty ? [.paragraph(raw)] : blocks
    }

    private static func headingParts(_ line: String) -> (String, Int)? {
        guard line.hasPrefix("#") else { return nil }
        let hashes = line.prefix(while: { $0 == "#" })
        guard hashes.count <= 6 else { return nil }
        let rest = line.dropFirst(hashes.count).trimmingCharacters(in: .whitespaces)
        guard !rest.isEmpty else { return nil }
        return (rest, hashes.count)
    }

    private static func numberedParts(_ line: String) -> (Int, String)? {
        let digits = line.prefix(while: { $0.isNumber })
        guard !digits.isEmpty, let number = Int(digits) else { return nil }
        let rest = line.dropFirst(digits.count)
        guard rest.hasPrefix(".") || rest.hasPrefix(")") else { return nil }
        let text = rest.dropFirst().trimmingCharacters(in: .whitespaces)
        guard !text.isEmpty else { return nil }
        return (number, text)
    }
}

// MARK: - Images

struct StoredImageView: View {
    let stored: StoredImage
    var height: CGFloat = 160
    @State private var image: NSImage?

    var body: some View {
        Group {
            if let image {
                Image(nsImage: image)
                    .resizable()
                    .aspectRatio(contentMode: .fill)
            } else {
                ChalkTheme.panel2
                    .overlay(
                        Image(systemName: "photo")
                            .font(.system(size: 18))
                            .foregroundStyle(ChalkTheme.muted)
                    )
            }
        }
        .frame(maxWidth: .infinity)
        .frame(height: height)
        .clipped()
        .clipShape(RoundedRectangle(cornerRadius: 12, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: 12, style: .continuous)
                .strokeBorder(Color.white.opacity(0.08), lineWidth: 1)
        )
        .task(id: String(stored.data.prefix(60))) {
            guard image == nil, let data = Data(base64Encoded: stored.data) else { return }
            image = NSImage(data: data)
        }
    }
}

struct MessageImageStrip: View {
    let images: [StoredImage]

    var body: some View {
        if images.count == 1 {
            StoredImageView(stored: images[0], height: 250)
                .frame(maxWidth: 420)
        } else if !images.isEmpty {
            LazyVGrid(columns: [GridItem(.adaptive(minimum: 104), spacing: 6)], spacing: 6) {
                ForEach(Array(images.enumerated()), id: \.offset) { _, image in
                    StoredImageView(stored: image, height: 126)
                }
            }
        }
    }
}

// MARK: - Ask and sources

struct MessageActionsView: View {
    let actions: [ChatAction]
    var canAnswer: Bool
    var onAnswer: (String) -> Void

    var body: some View {
        let asks = actions.filter { $0.type == "ask" && ($0.question?.isEmpty == false) }
        let sources = actions.compactMap { $0.type == "sources" ? $0.items : nil }.flatMap { $0 }
        let tasks = actions.filter { $0.type == "artifact" && $0.kind == "buildpro_task" && ($0.id?.isEmpty == false) }

        VStack(alignment: .leading, spacing: 12) {
            ForEach(Array(tasks.enumerated()), id: \.offset) { _, task in
                BuildTaskCard(action: task)
            }
            if !sources.isEmpty {
                FlowLayout(spacing: 6, lineSpacing: 6) {
                    ForEach(Array(sources.enumerated()), id: \.offset) { _, item in
                        if let url = ChalkFormat.safeURL(item.url) {
                            Button {
                                NSWorkspace.shared.open(url)
                            } label: {
                                HStack(spacing: 6) {
                                    Text(String(ChalkFormat.host(item.url).prefix(1)).uppercased())
                                        .font(.chalkSans(8, weight: .bold))
                                        .foregroundStyle(ChalkTheme.mint)
                                        .frame(width: 14, height: 14)
                                        .background(ChalkTheme.mintSoft)
                                        .clipShape(Circle())
                                    Text(item.title?.nilIfEmpty ?? ChalkFormat.host(item.url))
                                        .font(.chalkSans(10.5, weight: .medium))
                                        .foregroundStyle(ChalkTheme.inkSoft)
                                        .lineLimit(1)
                                }
                                .padding(.horizontal, 9)
                                .padding(.vertical, 5)
                                .background(ChalkTheme.panel)
                                .clipShape(Capsule())
                                .overlay(Capsule().strokeBorder(ChalkTheme.line, lineWidth: 1))
                            }
                            .buttonStyle(.plain)
                        }
                    }
                }
            }

            ForEach(Array(asks.enumerated()), id: \.offset) { _, ask in
                VStack(alignment: .leading, spacing: 9) {
                    Rectangle().fill(ChalkTheme.line).frame(height: 1)
                    Text(ask.question ?? "")
                        .font(.chalkSans(13, weight: .semibold))
                        .foregroundStyle(ChalkTheme.ink)
                    if let options = ask.options, !options.isEmpty {
                        FlowLayout(spacing: 6, lineSpacing: 6) {
                            ForEach(Array(options.enumerated()), id: \.offset) { _, option in
                                Button {
                                    onAnswer(option)
                                } label: {
                                    Text(option)
                                        .font(.chalkSans(11.5, weight: .semibold))
                                        .foregroundStyle(ChalkTheme.mintDeep)
                                        .padding(.horizontal, 11)
                                        .padding(.vertical, 6)
                                        .background(ChalkTheme.panel)
                                        .clipShape(Capsule())
                                        .overlay(Capsule().strokeBorder(ChalkTheme.mint.opacity(0.28), lineWidth: 1))
                                }
                                .buttonStyle(.plain)
                                .disabled(!canAnswer)
                                .opacity(canAnswer ? 1 : 0.55)
                            }
                        }
                    }
                }
            }
        }
    }
}

/// A Build task mentioned in the Build thread. Tap to open it.
struct BuildTaskCard: View {
    @EnvironmentObject private var store: AppStore
    let action: ChatAction

    var body: some View {
        Button {
            store.openBuildTask(action.id ?? "")
        } label: {
            HStack(spacing: 10) {
                Image(systemName: "hammer")
                    .font(.system(size: 12, weight: .semibold))
                    .foregroundStyle(ChalkTheme.mint)
                VStack(alignment: .leading, spacing: 1) {
                    Text(action.title?.nilIfEmpty ?? "Task")
                        .font(.chalkSans(13, weight: .semibold))
                        .foregroundStyle(ChalkTheme.ink)
                        .lineLimit(1)
                    if let sub = action.subtitle?.nilIfEmpty {
                        Text(sub)
                            .font(.chalkSans(11.5))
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
            .background(ChalkTheme.panel)
            .clipShape(RoundedRectangle(cornerRadius: 12, style: .continuous))
            .overlay(RoundedRectangle(cornerRadius: 12, style: .continuous).strokeBorder(ChalkTheme.line, lineWidth: 1))
        }
        .buttonStyle(.plain)
    }
}

extension String {
    var nilIfEmpty: String? {
        let trimmed = trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.isEmpty ? nil : trimmed
    }
}
