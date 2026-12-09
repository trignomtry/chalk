import AppKit
import SwiftUI

/// The feed: stories Chalk found for what the person follows, in a quiet list like a news app,
/// with a reader inside Chalk instead of a trip to the browser. Thumbs teach it what to bring next.
struct FeedView: View {
    @EnvironmentObject private var store: AppStore
    @State private var topic = "all"
    @State private var lastOpened: String?

    var body: some View {
        ZStack {
            FeedBackground()
            if let id = store.readerItemID, let item = item(id) {
                StoryReaderView(item: item)
                    .transition(.opacity)
            } else {
                list
                    .transition(.opacity)
            }
        }
        .animation(.easeOut(duration: 0.2), value: store.readerItemID)
        .task {
            if store.feedData == nil {
                await store.loadFeed()
            }
        }
    }

    // MARK: - Data helpers

    private var feed: FeedState? { store.feedData?.feed }

    private var items: [FeedItem] { feed?.items ?? [] }

    private func item(_ id: String) -> FeedItem? {
        items.first(where: { $0.id == id })
    }

    private var topics: [String] {
        var seen: [String] = []
        let candidates = (feed?.topics ?? []) + (store.feedData?.interests ?? []) + (store.feedData?.learnedTopics ?? [])
        for candidate in candidates {
            let clean = candidate.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !clean.isEmpty else { continue }
            if !seen.contains(where: { $0.caseInsensitiveCompare(clean) == .orderedSame }) {
                seen.append(clean)
            }
        }
        return seen
    }

    private var activeTopic: String {
        guard topic != "all" else { return "all" }
        return topics.first(where: { $0.caseInsensitiveCompare(topic) == .orderedSame }) ?? "all"
    }

    private var filtered: [FeedItem] {
        guard activeTopic != "all" else { return items }
        return items.filter { ($0.topic ?? "").caseInsensitiveCompare(activeTopic) == .orderedSame }
    }

    private var refreshing: Bool {
        store.refreshingFeed || feed?.status == "refreshing"
    }

    private var failed: Bool {
        (feed?.status == "failed" && items.isEmpty) || store.feedError != nil
    }

    // MARK: - List

    private var list: some View {
        ScrollViewReader { proxy in
            ScrollView {
                VStack(alignment: .leading, spacing: 0) {
                    if let data = store.feedData {
                        header(data)
                        if data.enabled != false {
                            topicChips
                            if let note = feed?.note?.nilIfEmpty {
                                noteBanner(note)
                            }
                        }
                        content(data)
                            .padding(.top, 22)
                    } else if let error = store.feedError {
                        errorState(error)
                    } else {
                        loadingState
                    }
                }
                .frame(maxWidth: 800, alignment: .leading)
                .padding(.horizontal, 44)
                .padding(.top, 40)
                .padding(.bottom, 84)
                .frame(maxWidth: .infinity)
            }
            .onAppear {
                if let id = lastOpened {
                    proxy.scrollTo(id, anchor: .center)
                }
            }
        }
    }

    private func header(_ data: FeedData) -> some View {
        let enabled = data.enabled != false
        let statusText: String = {
            if !enabled { return "Feed is off" }
            if refreshing { return "Finding stories" }
            if failed { return "The last refresh didn’t finish" }
            if let generated = feed?.generatedAt { return "Updated \(ChalkFormat.relative(epoch: generated))" }
            return "Made for you"
        }()

        return HStack(alignment: .top, spacing: 24) {
            VStack(alignment: .leading, spacing: 0) {
                EyebrowText(text: "Current events")
                    .padding(.bottom, 12)
                Text("For you.")
                    .font(.chalkSerif(50, weight: .medium))
                    .tracking(-1.8)
                    .foregroundStyle(ChalkTheme.ink)
                    .padding(.bottom, 11)
                Text("The stories behind what you follow, written up by Chalk. Give one a thumbs up or down and your feed learns.")
                    .font(.chalkSans(14))
                    .lineSpacing(3.5)
                    .foregroundStyle(ChalkTheme.muted)
                    .frame(maxWidth: 520, alignment: .leading)
            }

            Spacer(minLength: 16)

            VStack(alignment: .trailing, spacing: 10) {
                HStack(spacing: 7) {
                    if refreshing {
                        PulseDot(color: ChalkTheme.sun)
                    } else {
                        StatusDot(color: enabled ? (failed ? ChalkTheme.coral : ChalkTheme.mint) : ChalkTheme.muted, size: 6)
                    }
                    Text(statusText)
                        .font(.chalkSans(11.5, weight: .medium))
                        .foregroundStyle(ChalkTheme.muted)
                }

                Button {
                    Task { await store.refreshFeed() }
                } label: {
                    HStack(spacing: 7) {
                        if refreshing {
                            ChalkSpinner(size: 12)
                        } else {
                            Image(systemName: "arrow.clockwise")
                                .font(.system(size: 11.5, weight: .semibold))
                        }
                        Text(refreshing ? "Refreshing…" : "Refresh")
                    }
                }
                .buttonStyle(ChalkButtonStyle(.secondary, compact: true))
                .disabled(refreshing || !enabled)
                .keyboardShortcut("r", modifiers: [.command])
            }
            .padding(.top, 2)
        }
    }

    private var topicChips: some View {
        FlowLayout(spacing: 7, lineSpacing: 7) {
            ChipButton(text: "All", active: activeTopic == "all") {
                topic = "all"
            }
            ForEach(topics, id: \.self) { value in
                ChipButton(text: value, active: activeTopic.caseInsensitiveCompare(value) == .orderedSame) {
                    topic = value
                }
            }
            Button {
                store.openSettings(section: "today")
            } label: {
                HStack(spacing: 5) {
                    Image(systemName: "plus").font(.system(size: 9, weight: .bold))
                    Text("Topics").font(.chalkSans(11.5, weight: .semibold))
                }
                .foregroundStyle(ChalkTheme.muted)
                .padding(.horizontal, 11)
                .padding(.vertical, 6)
                .overlay(
                    Capsule().strokeBorder(ChalkTheme.line, style: StrokeStyle(lineWidth: 1, dash: [3, 3]))
                )
            }
            .buttonStyle(.plain)
            .help("Choose what you follow")
        }
        .padding(.top, 26)
    }

    private func noteBanner(_ note: String) -> some View {
        HStack(spacing: 12) {
            Text(note)
                .font(.chalkSans(12.5))
                .foregroundStyle(ChalkTheme.inkSoft)
                .fixedSize(horizontal: false, vertical: true)
            Spacer(minLength: 8)
            Button("Choose topics") { store.openSettings(section: "today") }
                .buttonStyle(.plain)
                .font(.chalkSans(12, weight: .semibold))
                .foregroundStyle(ChalkTheme.mint)
        }
        .padding(.horizontal, 15)
        .padding(.vertical, 11)
        .background(ChalkTheme.panel)
        .clipShape(RoundedRectangle(cornerRadius: 14, style: .continuous))
        .overlay(RoundedRectangle(cornerRadius: 14, style: .continuous).strokeBorder(ChalkTheme.line, lineWidth: 1))
        .padding(.top, 20)
    }

    // MARK: - Content

    @ViewBuilder
    private func content(_ data: FeedData) -> some View {
        let enabled = data.enabled != false
        if !enabled {
            FeedStateCard(
                symbol: "tray",
                eyebrow: "Quiet by choice",
                title: "Your feed is off.",
                message: "You can turn it back on, and choose the topics you care about, in Settings.",
                actionLabel: "Open Today & Feed settings"
            ) {
                store.openSettings(section: "today")
            }
        } else if refreshing && items.isEmpty {
            skeletonList
        } else if items.isEmpty {
            FeedStateCard(
                symbol: "sun.max",
                eyebrow: "A quiet feed",
                title: "No stories yet.",
                message: failed
                    ? "The last refresh didn’t finish. Try again when you’re ready."
                    : "Chalk will bring in a few stories as soon as there is news about what you follow.",
                actionLabel: "Find stories"
            ) {
                Task { await store.refreshFeed() }
            }
        } else if filtered.isEmpty {
            FeedStateCard(
                symbol: "magnifyingglass",
                eyebrow: "A narrow lane",
                title: "Nothing in “\(activeTopic)” yet.",
                message: "Try another topic, or see everything Chalk found.",
                actionLabel: "Show all"
            ) {
                topic = "all"
            }
        } else {
            LazyVStack(alignment: .leading, spacing: 0) {
                ForEach(Array(filtered.enumerated()), id: \.element.id) { index, item in
                    StoryRow(item: item, hero: index == 0, first: index == 0) {
                        lastOpened = item.id
                        store.openStory(item.id)
                    }
                    .id(item.id)
                }
            }
        }
    }

    // MARK: - States

    private var skeletonList: some View {
        VStack(alignment: .leading, spacing: 26) {
            StorySkeleton(hero: true)
            StorySkeleton(hero: false)
            StorySkeleton(hero: false)
        }
    }

    private var loadingState: some View {
        VStack(alignment: .leading, spacing: 26) {
            VStack(alignment: .leading, spacing: 13) {
                RoundedRectangle(cornerRadius: 4).fill(ChalkTheme.panel3.opacity(0.65)).frame(width: 190, height: 9)
                RoundedRectangle(cornerRadius: 8).fill(ChalkTheme.panel2).frame(width: 400, height: 44)
                RoundedRectangle(cornerRadius: 6).fill(ChalkTheme.panel2).frame(width: 480, height: 14)
            }
            .redacted(reason: .placeholder)
            StorySkeleton(hero: true)
        }
        .padding(.top, 8)
        .opacity(0.7)
    }

    private func errorState(_ message: String) -> some View {
        VStack(alignment: .leading, spacing: 14) {
            EyebrowText(text: "Feed")
            Text("Gathering a few good things.")
                .font(.chalkSerif(44, weight: .semibold))
                .tracking(-1.5)
                .foregroundStyle(ChalkTheme.ink)
            Text(message)
                .font(.chalkSans(13))
                .foregroundStyle(ChalkTheme.muted)
                .frame(maxWidth: 500, alignment: .leading)
            Button("Try again") {
                Task { await store.loadFeed(force: true) }
            }
            .buttonStyle(ChalkButtonStyle(.secondary))
        }
        .padding(.top, 80)
    }
}

// MARK: - Thumbs

private struct VoteButtons: View {
    @EnvironmentObject private var store: AppStore
    let item: FeedItem

    var body: some View {
        HStack(spacing: 2) {
            VoteButton(symbol: item.vote == "up" ? "hand.thumbsup.fill" : "hand.thumbsup",
                       on: item.vote == "up", tint: ChalkTheme.mint, help: "More like this") {
                store.voteFeedItem(item.id, "up")
            }
            VoteButton(symbol: item.vote == "down" ? "hand.thumbsdown.fill" : "hand.thumbsdown",
                       on: item.vote == "down", tint: ChalkTheme.coral, help: "Less like this") {
                store.voteFeedItem(item.id, "down")
            }
        }
    }
}

private struct VoteButton: View {
    let symbol: String
    let on: Bool
    let tint: Color
    let help: String
    let action: () -> Void
    @State private var hovering = false

    var body: some View {
        Button(action: action) {
            Image(systemName: symbol)
                .font(.system(size: 13, weight: .medium))
                .foregroundStyle(on ? tint : (hovering ? ChalkTheme.ink : ChalkTheme.faint))
                .frame(width: 32, height: 32)
                .background(on ? tint.opacity(0.13) : (hovering ? ChalkTheme.panel2 : Color.clear))
                .clipShape(Circle())
                .contentShape(Circle())
        }
        .buttonStyle(.plain)
        .onHover { hovering = $0 }
        .help(help)
        .accessibilityLabel(help)
        .accessibilityAddTraits(on ? .isSelected : [])
    }
}

// MARK: - Image

private struct StoryImage: View {
    let urlString: String?
    var cornerRadius: CGFloat = 14

    var body: some View {
        if let url = ChalkFormat.safeURL(urlString) {
            AsyncImage(url: url, transaction: Transaction(animation: .easeOut(duration: 0.25))) { phase in
                switch phase {
                case .success(let image):
                    image.resizable().scaledToFill()
                case .failure:
                    Color.clear
                default:
                    ChalkTheme.panel2
                }
            }
            .clipShape(RoundedRectangle(cornerRadius: cornerRadius, style: .continuous))
            .overlay(
                RoundedRectangle(cornerRadius: cornerRadius, style: .continuous)
                    .strokeBorder(ChalkTheme.line, lineWidth: 1)
            )
        }
    }
}

// MARK: - Row

private struct StoryRow: View {
    @EnvironmentObject private var store: AppStore
    let item: FeedItem
    let hero: Bool
    let first: Bool
    let open: () -> Void
    @State private var hovering = false

    private var accent: ChalkAccent { item.resolvedAccent }
    private var hasImage: Bool { ChalkFormat.safeURL(item.image) != nil }

    private var meta: String {
        var parts: [String] = []
        if let source = item.source?.nilIfEmpty { parts.append(source) }
        if let published = item.publishedAt, published > 0 { parts.append(ChalkFormat.relative(epoch: published)) }
        return parts.joined(separator: "  ·  ")
    }

    var body: some View {
        if item.vote == "down" {
            hidden
        } else {
            VStack(alignment: .leading, spacing: 0) {
                if !first { Divider().overlay(ChalkTheme.line).padding(.bottom, 0) }
                Group {
                    if hero { heroBody } else { rowBody }
                }
                .contentShape(Rectangle())
                .onTapGesture(perform: open)
                .onHover { hovering = $0 }
                .accessibilityElement(children: .contain)
                .accessibilityLabel(item.title ?? "Story")
                .accessibilityAddTraits(.isButton)
                .accessibilityAction(named: "Read", open)
            }
        }
    }

    private var hidden: some View {
        VStack(alignment: .leading, spacing: 0) {
            if !first { Divider().overlay(ChalkTheme.line) }
            HStack(spacing: 12) {
                Text("Fewer stories like this.")
                    .font(.chalkSans(12.5))
                    .foregroundStyle(ChalkTheme.muted)
                Button("Undo") { store.voteFeedItem(item.id, "down") }
                    .buttonStyle(.plain)
                    .font(.chalkSans(12, weight: .semibold))
                    .foregroundStyle(ChalkTheme.mint)
            }
            .padding(.vertical, 18)
        }
    }

    private var metaLine: some View {
        Text(meta.isEmpty ? "News" : meta)
            .font(.chalkSans(11.5, weight: .medium))
            .foregroundStyle(ChalkTheme.muted)
            .lineLimit(1)
    }

    private var topicPill: some View {
        Group {
            if let topic = item.topic?.nilIfEmpty {
                Text(topic)
                    .font(.chalkSans(10.5, weight: .bold))
                    .foregroundStyle(accent.color)
                    .padding(.horizontal, 9)
                    .padding(.vertical, 3)
                    .background(accent.soft)
                    .clipShape(Capsule())
            }
        }
    }

    private var rowBody: some View {
        HStack(alignment: .top, spacing: 22) {
            VStack(alignment: .leading, spacing: 0) {
                metaLine.padding(.bottom, 7)
                Text(item.title?.nilIfEmpty ?? "Untitled")
                    .font(.chalkSerif(20, weight: .semibold))
                    .tracking(-0.45)
                    .foregroundStyle(hovering ? ChalkTheme.ink : ChalkTheme.ink.opacity(0.96))
                    .multilineTextAlignment(.leading)
                    .fixedSize(horizontal: false, vertical: true)
                    .padding(.bottom, 8)
                if let blurb = item.summary?.nilIfEmpty {
                    Text(blurb)
                        .font(.chalkSans(13.5))
                        .lineSpacing(3.5)
                        .foregroundStyle(ChalkTheme.muted)
                        .lineLimit(3)
                        .multilineTextAlignment(.leading)
                        .fixedSize(horizontal: false, vertical: true)
                }
                HStack {
                    topicPill
                    Spacer(minLength: 8)
                    VoteButtons(item: item)
                }
                .padding(.top, 10)
            }
            .frame(maxWidth: .infinity, alignment: .leading)

            if hasImage {
                StoryImage(urlString: item.image, cornerRadius: 14)
                    .frame(width: 148, height: 104)
                    .scaleEffect(hovering ? 1.015 : 1)
                    .animation(.easeOut(duration: 0.25), value: hovering)
            }
        }
        .padding(.vertical, 20)
        .padding(.horizontal, 4)
        .background(hovering ? Color.white.opacity(0.018) : Color.clear)
        .clipShape(RoundedRectangle(cornerRadius: 6, style: .continuous))
    }

    private var heroBody: some View {
        VStack(alignment: .leading, spacing: 0) {
            if hasImage {
                StoryImage(urlString: item.image, cornerRadius: 22)
                    .frame(maxWidth: .infinity)
                    .aspectRatio(16 / 8.2, contentMode: .fit)
                    .padding(.bottom, 18)
            }
            metaLine.padding(.bottom, 9)
            Text(item.title?.nilIfEmpty ?? "Untitled")
                .font(.chalkSerif(36, weight: .semibold))
                .tracking(-1.1)
                .lineSpacing(-1)
                .foregroundStyle(ChalkTheme.ink)
                .multilineTextAlignment(.leading)
                .fixedSize(horizontal: false, vertical: true)
                .padding(.bottom, 11)
            if let blurb = item.summary?.nilIfEmpty {
                Text(blurb)
                    .font(.chalkSans(15))
                    .lineSpacing(4.5)
                    .foregroundStyle(ChalkTheme.inkSoft)
                    .lineLimit(4)
                    .multilineTextAlignment(.leading)
                    .fixedSize(horizontal: false, vertical: true)
            }
            HStack {
                topicPill
                Spacer(minLength: 8)
                VoteButtons(item: item)
            }
            .padding(.top, 12)
        }
        .padding(hasImage ? EdgeInsets(top: 0, leading: 0, bottom: 24, trailing: 0) : EdgeInsets(top: 28, leading: 30, bottom: 22, trailing: 30))
        .background(
            Group {
                if !hasImage {
                    ZStack {
                        ChalkCardSurface(accent: accent, cornerRadius: 24)
                        RadialGradient(
                            colors: [accent.color.opacity(0.09), .clear],
                            center: .topTrailing,
                            startRadius: 6,
                            endRadius: 520
                        )
                    }
                }
            }
        )
        .padding(.bottom, hasImage ? 0 : 8)
    }
}

// MARK: - Reader

private struct StoryReaderView: View {
    @EnvironmentObject private var store: AppStore
    let item: FeedItem

    private var accent: ChalkAccent { item.resolvedAccent }
    private var story: StoryDoc? { store.storyDocs[item.id] }
    private var loading: Bool { story == nil && store.storyErrors[item.id] == nil }
    private var original: URL? { ChalkFormat.safeURL(item.url) }

    private var meta: [String] {
        var parts: [String] = []
        if let topic = item.topic?.nilIfEmpty { parts.append(topic) }
        if let source = item.source?.nilIfEmpty { parts.append(source) }
        if let published = item.publishedAt, published > 0 { parts.append(ChalkFormat.relative(epoch: published)) }
        if let minutes = story?.readMinutes, minutes > 0 { parts.append("\(minutes) min read") }
        return parts
    }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 0) {
                bar
                VStack(alignment: .leading, spacing: 0) {
                    Text(meta.map { $0.uppercased() }.joined(separator: "  ·  "))
                        .font(.chalkSans(11, weight: .bold))
                        .tracking(1.1)
                        .foregroundStyle(ChalkTheme.muted)
                        .padding(.bottom, 14)
                    Text(item.title?.nilIfEmpty ?? "Untitled")
                        .font(.chalkSerif(40, weight: .semibold))
                        .tracking(-1.3)
                        .lineSpacing(-1)
                        .foregroundStyle(ChalkTheme.ink)
                        .fixedSize(horizontal: false, vertical: true)
                        .padding(.bottom, 24)
                    if ChalkFormat.safeURL(item.image) != nil {
                        StoryImage(urlString: item.image, cornerRadius: 20)
                            .frame(maxWidth: .infinity)
                            .aspectRatio(16 / 8.6, contentMode: .fit)
                            .padding(.bottom, 26)
                    }
                    bodyContent
                }
            }
            .frame(maxWidth: 700, alignment: .leading)
            .padding(.horizontal, 44)
            .padding(.bottom, 84)
            .frame(maxWidth: .infinity)
        }
    }

    private var bar: some View {
        HStack {
            Button {
                store.closeStory()
            } label: {
                HStack(spacing: 5) {
                    Image(systemName: "chevron.left").font(.system(size: 11, weight: .bold))
                    Text("For you").font(.chalkSans(12, weight: .semibold))
                }
                .foregroundStyle(ChalkTheme.inkSoft)
                .padding(.leading, 10)
                .padding(.trailing, 14)
                .padding(.vertical, 7)
                .background(ChalkTheme.panel)
                .clipShape(Capsule())
                .overlay(Capsule().strokeBorder(ChalkTheme.line, lineWidth: 1))
            }
            .buttonStyle(.plain)
            .keyboardShortcut(.cancelAction)
            .help("Back to your feed (Esc)")
            Spacer()
            VoteButtons(item: item)
        }
        .padding(.top, 34)
        .padding(.bottom, 26)
    }

    @ViewBuilder
    private var bodyContent: some View {
        if loading {
            VStack(alignment: .leading, spacing: 14) {
                HStack(spacing: 10) {
                    ChalkSpinner(size: 12)
                    Text("Chalk is reading this one…")
                        .font(.chalkSans(13))
                        .foregroundStyle(ChalkTheme.inkSoft)
                }
                .padding(.bottom, 6)
                ForEach([1.0, 1.0, 0.7, 1.0, 0.45], id: \.self) { width in
                    GeometryReader { proxy in
                        Capsule().fill(ChalkTheme.panel3.opacity(0.7)).frame(width: proxy.size.width * width, height: 11)
                    }
                    .frame(height: 11)
                }
            }
        } else if let message = store.storyErrors[item.id] {
            VStack(alignment: .leading, spacing: 14) {
                Text(message)
                    .font(.chalkSans(14))
                    .lineSpacing(4)
                    .foregroundStyle(ChalkTheme.inkSoft)
                HStack(spacing: 8) {
                    Button("Try again") {
                        Task { await store.loadStory(item.id, force: true) }
                    }
                    .buttonStyle(ChalkButtonStyle(.secondary, compact: true))
                    if let original {
                        Button {
                            NSWorkspace.shared.open(original)
                        } label: {
                            HStack(spacing: 5) {
                                Text("Open the original")
                                Image(systemName: "arrow.up.right").font(.system(size: 10, weight: .semibold))
                            }
                        }
                        .buttonStyle(ChalkButtonStyle(.ghost, compact: true))
                    }
                }
            }
            .padding(22)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(ChalkTheme.panel)
            .clipShape(RoundedRectangle(cornerRadius: 18, style: .continuous))
            .overlay(RoundedRectangle(cornerRadius: 18, style: .continuous).strokeBorder(ChalkTheme.line, lineWidth: 1))
        } else if let story {
            storyBody(story)
        }
    }

    private func storyBody(_ story: StoryDoc) -> some View {
        VStack(alignment: .leading, spacing: 0) {
            if let tldr = story.tldr?.nilIfEmpty {
                VStack(alignment: .leading, spacing: 8) {
                    Text("THE RUNDOWN")
                        .font(.chalkSans(9.5, weight: .bold))
                        .tracking(1.3)
                        .foregroundStyle(accent.color)
                    Text(tldr)
                        .font(.chalkSerif(19, weight: .regular))
                        .lineSpacing(5)
                        .foregroundStyle(ChalkTheme.ink)
                        .fixedSize(horizontal: false, vertical: true)
                }
                .padding(.horizontal, 22)
                .padding(.vertical, 20)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(
                    ZStack {
                        ChalkTheme.panel
                        RadialGradient(colors: [accent.color.opacity(0.10), .clear], center: .topTrailing, startRadius: 4, endRadius: 360)
                    }
                )
                .clipShape(RoundedRectangle(cornerRadius: 20, style: .continuous))
                .overlay(RoundedRectangle(cornerRadius: 20, style: .continuous).strokeBorder(accent.color.opacity(0.22), lineWidth: 1))
                .padding(.bottom, 30)
            }

            ForEach(story.sections ?? []) { section in
                sectionView(section)
                    .padding(.bottom, 28)
            }

            if story.limited == true {
                Text("Chalk could only see part of this story, so this rundown is short on detail.")
                    .font(.chalkSans(12.5))
                    .italic()
                    .foregroundStyle(ChalkTheme.muted)
                    .padding(.bottom, 24)
            }

            footer(story)
        }
    }

    private func sectionView(_ section: StorySection) -> some View {
        let callout = section.title.lowercased().contains("why it matters")
        return VStack(alignment: .leading, spacing: 10) {
            Text(section.title.uppercased())
                .font(.chalkSans(11, weight: .bold))
                .tracking(1.2)
                .foregroundStyle(callout ? accent.color : ChalkTheme.muted)
            ForEach(Array((section.paragraphs ?? []).enumerated()), id: \.offset) { _, paragraph in
                Text(paragraph)
                    .font(.chalkSans(16))
                    .lineSpacing(7)
                    .foregroundStyle(ChalkTheme.inkSoft)
                    .fixedSize(horizontal: false, vertical: true)
            }
            ForEach(Array((section.bullets ?? []).enumerated()), id: \.offset) { _, bullet in
                HStack(alignment: .top, spacing: 12) {
                    Circle().fill(accent.color.opacity(0.8)).frame(width: 6, height: 6).padding(.top, 8)
                    Text(bullet)
                        .font(.chalkSans(15.5))
                        .lineSpacing(5.5)
                        .foregroundStyle(ChalkTheme.inkSoft)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
        }
        .padding(callout ? 20 : 0)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(callout ? ChalkTheme.panel : Color.clear)
        .clipShape(RoundedRectangle(cornerRadius: 18, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: 18, style: .continuous)
                .strokeBorder(callout ? ChalkTheme.line : Color.clear, lineWidth: 1)
        )
    }

    private func footer(_ story: StoryDoc) -> some View {
        let sources = (story.sources ?? []).filter { !$0.isEmpty }
        let sourceLine: String = {
            switch sources.count {
            case 0: return "Rundown written by Chalk."
            case 1: return "Rundown written by Chalk from reporting by \(sources[0])."
            default:
                let head = sources.dropLast().joined(separator: ", ")
                return "Rundown written by Chalk from reporting by \(head) and \(sources[sources.count - 1])."
            }
        }()
        return VStack(alignment: .leading, spacing: 16) {
            Divider().overlay(ChalkTheme.line)
            Text(sourceLine)
                .font(.chalkSans(12))
                .lineSpacing(3)
                .foregroundStyle(ChalkTheme.muted)
            HStack {
                HStack(spacing: 6) {
                    Text("Was this useful?")
                        .font(.chalkSans(12))
                        .foregroundStyle(ChalkTheme.muted)
                    VoteButtons(item: item)
                }
                Spacer()
                if let original {
                    Button {
                        NSWorkspace.shared.open(original)
                    } label: {
                        HStack(spacing: 5) {
                            Text("Read the original at \(item.source?.nilIfEmpty ?? ChalkFormat.host(item.url).nilIfEmpty ?? "the source")")
                            Image(systemName: "arrow.up.right").font(.system(size: 10, weight: .semibold))
                        }
                        .font(.chalkSans(12, weight: .medium))
                        .foregroundStyle(ChalkTheme.muted)
                    }
                    .buttonStyle(.plain)
                }
            }
        }
        .padding(.top, 8)
    }
}

// MARK: - State card

private struct FeedStateCard: View {
    let symbol: String
    let eyebrow: String
    let title: String
    let message: String
    let actionLabel: String
    let action: () -> Void

    var body: some View {
        VStack(spacing: 4) {
            Image(systemName: symbol)
                .font(.system(size: 21, weight: .medium))
                .foregroundStyle(ChalkTheme.mint)
                .frame(width: 46, height: 46)
                .background(ChalkTheme.mintSoft)
                .clipShape(RoundedRectangle(cornerRadius: 14, style: .continuous))
                .padding(.bottom, 14)
            EyebrowText(text: eyebrow, color: ChalkTheme.mint)
                .padding(.bottom, 2)
            Text(title)
                .font(.chalkSerif(30, weight: .semibold))
                .tracking(-0.9)
                .foregroundStyle(ChalkTheme.ink)
                .multilineTextAlignment(.center)
            Text(message)
                .font(.chalkSans(13))
                .lineSpacing(4)
                .foregroundStyle(ChalkTheme.muted)
                .multilineTextAlignment(.center)
                .frame(maxWidth: 500)
                .padding(.top, 5)
            Button(actionLabel, action: action)
                .buttonStyle(ChalkButtonStyle(.primary, compact: true))
                .padding(.top, 16)
        }
        .frame(maxWidth: .infinity, minHeight: 330)
        .padding(40)
        .background(
            ZStack {
                ChalkCardSurface(accent: .mint, cornerRadius: 22)
                RadialGradient(
                    colors: [ChalkTheme.mint.opacity(0.065), .clear],
                    center: .topTrailing,
                    startRadius: 10,
                    endRadius: 620
                )
            }
        )
    }
}

// MARK: - Skeleton

private struct StorySkeleton: View {
    let hero: Bool
    @State private var pulse = false

    var body: some View {
        HStack(alignment: .top, spacing: 22) {
            VStack(alignment: .leading, spacing: 14) {
                Capsule().fill(ChalkTheme.panel3).frame(width: 110, height: 8)
                Capsule().fill(ChalkTheme.panel3).frame(width: hero ? 420 : 340, height: hero ? 28 : 20)
                Capsule().fill(ChalkTheme.panel3).frame(width: hero ? 360 : 260, height: 12)
                Capsule().fill(ChalkTheme.panel3).frame(width: hero ? 460 : 300, height: 10)
            }
            Spacer(minLength: 0)
            if !hero {
                RoundedRectangle(cornerRadius: 14, style: .continuous)
                    .fill(ChalkTheme.panel3)
                    .frame(width: 148, height: 104)
            }
        }
        .padding(.vertical, hero ? 10 : 6)
        .frame(maxWidth: .infinity, alignment: .leading)
        .opacity(pulse ? 0.85 : 0.38)
        .animation(.easeInOut(duration: 1.7).repeatForever(autoreverses: true), value: pulse)
        .onAppear { pulse = true }
    }
}

// MARK: - Background

private struct FeedBackground: View {
    var body: some View {
        ZStack {
            ChalkTheme.bg
            RadialGradient(
                colors: [ChalkTheme.lilac.opacity(0.035), .clear],
                center: UnitPoint(x: 0.72, y: -0.12),
                startRadius: 10,
                endRadius: 700
            )
            RadialGradient(
                colors: [ChalkTheme.mint.opacity(0.020), .clear],
                center: UnitPoint(x: 0.04, y: 1.04),
                startRadius: 10,
                endRadius: 620
            )
        }
        .ignoresSafeArea()
    }
}
