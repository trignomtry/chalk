import SwiftUI

/// The feed: stories Chalk found for what the person follows, in a quiet list like a news app,
/// with a reader inside Chalk instead of a trip to the browser. Thumbs teach it what to bring next.
struct FeedView: View {
    @EnvironmentObject private var store: AppStore
    @State private var selectedTopic = "all"
    @State private var path: [String] = []

    var body: some View {
        NavigationStack(path: $path) {
            ScrollView {
                VStack(alignment: .leading, spacing: 0) {
                    header
                        .padding(.top, 8)

                    if store.feed == nil && store.feedLoading {
                        skeleton
                            .padding(.top, 26)
                    } else if let payload = store.feed {
                        feedContent(payload)
                    } else {
                        StateCard(
                            icon: "wifi.exclamationmark",
                            eyebrow: "Feed",
                            title: "Gathering a few good things.",
                            message: store.feedError ?? "Your stories are on their way.",
                            actionTitle: "Try again"
                        ) {
                            Task { await store.loadFeed() }
                        }
                        .padding(.top, 26)
                    }
                }
                .frame(maxWidth: 720, alignment: .leading)
                .padding(.horizontal, 20)
                .padding(.bottom, 30)
                .frame(maxWidth: .infinity)
            }
            .refreshable {
                guard store.feed?.enabled != false else { return }
                await store.refreshFeed()
            }
            .background(ChalkTheme.bg.ignoresSafeArea())
            .toolbar(.hidden, for: .navigationBar)
            .navigationDestination(for: String.self) { id in
                StoryReaderView(itemID: id)
            }
        }
        .task {
            if store.feed == nil {
                await store.loadFeed()
            }
        }
    }

    private var header: some View {
        ChalkBrandBar(subtitle: statusText) {
            refreshButton
        }
    }

    private var refreshButton: some View {
        let busy = store.feedRefreshing || store.feed?.feed.status == "refreshing"
        return Button {
            Task { await store.refreshFeed() }
        } label: {
            HStack(spacing: 6) {
                if busy {
                    ProgressView()
                        .controlSize(.mini)
                        .tint(ChalkTheme.muted)
                } else {
                    Image(systemName: "arrow.clockwise")
                        .font(.system(size: 11, weight: .semibold))
                }
                Text(busy ? "Refreshing" : "Refresh")
                    .font(.system(size: 11.5, weight: .semibold))
            }
            .foregroundStyle(busy ? ChalkTheme.muted : ChalkTheme.inkSoft)
            .padding(.horizontal, 12)
            .padding(.vertical, 8)
            .background(ChalkTheme.panel2.opacity(0.72), in: Capsule())
            .overlay(Capsule().stroke(ChalkTheme.line, lineWidth: 1))
        }
        .buttonStyle(ChalkPlainButtonStyle())
        .disabled(busy || store.feed?.enabled == false)
        .accessibilityLabel(busy ? "Refreshing feed" : "Refresh feed")
    }

    @ViewBuilder
    private func feedContent(_ payload: FeedPayload) -> some View {
        heading
            .padding(.top, 24)

        if payload.enabled == false {
            StateCard(
                icon: "tray",
                eyebrow: "Quiet by choice",
                title: "Your feed is off.",
                message: "You can turn it back on, and choose the topics you care about, in Settings.",
                actionTitle: "Open Today & Feed settings"
            ) {
                store.openSettings(section: "today")
            }
            .padding(.top, 6)
        } else {
            topicChips(payload)
                .padding(.top, 19)
                .padding(.bottom, 8)

            if !payload.feed.note.isEmpty {
                noteBanner(payload.feed.note)
                    .padding(.bottom, 8)
            }

            let items = filteredItems(payload)
            if store.feedRefreshing && items.isEmpty {
                skeletonRows
            } else if items.isEmpty {
                emptyState(payload)
                    .padding(.top, 10)
            } else {
                LazyVStack(alignment: .leading, spacing: 0) {
                    ForEach(Array(items.enumerated()), id: \.element.id) { pair in
                        StoryRow(item: pair.element, hero: pair.offset == 0, first: pair.offset == 0) {
                            Haptics.tap()
                            path.append(pair.element.id)
                        }
                    }
                }
                .padding(.top, 6)
            }
        }
    }

    private var heading: some View {
        VStack(alignment: .leading, spacing: 0) {
            ChalkEyebrow(text: "Current events")
                .padding(.bottom, 9)
            Text("For you.")
                .font(.chalkSerif(37, weight: .medium))
                .tracking(-1.2)
                .foregroundStyle(ChalkTheme.ink)
            Text("The stories behind what you follow, written up by Chalk. Give one a thumbs up or down and your feed learns.")
                .font(.system(size: 14))
                .foregroundStyle(ChalkTheme.muted)
                .lineSpacing(3.4)
                .fixedSize(horizontal: false, vertical: true)
                .padding(.top, 9)
                .frame(maxWidth: 520, alignment: .leading)
        }
    }

    private func noteBanner(_ note: String) -> some View {
        HStack(spacing: 10) {
            Text(note)
                .font(.system(size: 12.5))
                .foregroundStyle(ChalkTheme.inkSoft)
                .fixedSize(horizontal: false, vertical: true)
            Spacer(minLength: 4)
            Button("Choose topics") {
                store.openSettings(section: "today")
            }
            .font(.system(size: 12, weight: .semibold))
            .foregroundStyle(ChalkTheme.mint)
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 11)
        .background(ChalkTheme.panel, in: RoundedRectangle(cornerRadius: 14, style: .continuous))
        .overlay(RoundedRectangle(cornerRadius: 14, style: .continuous).stroke(ChalkTheme.line, lineWidth: 1))
    }

    private func topicChips(_ payload: FeedPayload) -> some View {
        let topics = feedTopics(payload)
        return ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 7) {
                topicChip("All", value: "all")
                ForEach(topics, id: \.self) { topic in
                    topicChip(topic, value: topic)
                }
                Button {
                    Haptics.tap()
                    store.openSettings(section: "today")
                } label: {
                    HStack(spacing: 5) {
                        Image(systemName: "plus").font(.system(size: 9, weight: .bold))
                        Text("Topics").font(.system(size: 11.5, weight: .semibold))
                    }
                    .foregroundStyle(ChalkTheme.muted)
                    .padding(.horizontal, 11)
                    .padding(.vertical, 7)
                    .overlay(Capsule().stroke(ChalkTheme.line, style: StrokeStyle(lineWidth: 1, dash: [3, 3])))
                }
                .buttonStyle(ChalkPlainButtonStyle())
                .accessibilityLabel("Choose what you follow")
            }
            .padding(.vertical, 1)
        }
        .accessibilityLabel("Feed topics")
    }

    private func topicChip(_ title: String, value: String) -> some View {
        let active = selectedTopic.lowercased() == value.lowercased()
        return Button {
            Haptics.tap()
            selectedTopic = value
        } label: {
            Text(title)
                .font(.system(size: 11.5, weight: .semibold))
                .foregroundStyle(active ? ChalkTheme.bg : ChalkTheme.muted)
                .padding(.horizontal, 12)
                .padding(.vertical, 7)
                .background(active ? ChalkTheme.ink : ChalkTheme.panel.opacity(0.7), in: Capsule())
                .overlay(Capsule().stroke(active ? Color.clear : ChalkTheme.line, lineWidth: 1))
        }
        .buttonStyle(ChalkPlainButtonStyle())
        .accessibilityAddTraits(active ? .isSelected : [])
    }

    private func filteredItems(_ payload: FeedPayload) -> [FeedItem] {
        guard selectedTopic != "all" else { return payload.feed.items }
        return payload.feed.items.filter {
            $0.topic.caseInsensitiveCompare(selectedTopic) == .orderedSame
        }
    }

    private func feedTopics(_ payload: FeedPayload) -> [String] {
        var result: [String] = []
        let candidates = payload.feed.topics + payload.interests + payload.learnedTopics
        for raw in candidates {
            let clean = raw.trimmingCharacters(in: .whitespacesAndNewlines)
            guard !clean.isEmpty,
                  !result.contains(where: { $0.caseInsensitiveCompare(clean) == .orderedSame })
            else { continue }
            result.append(clean)
        }
        return result
    }

    private func emptyState(_ payload: FeedPayload) -> some View {
        let failed = payload.feed.status == "failed" || store.feedError != nil
        return StateCard(
            icon: selectedTopic == "all" ? "sun.max" : "magnifyingglass",
            eyebrow: failed ? "Not this time" : "A quiet feed",
            title: selectedTopic == "all" ? "No stories yet." : "Nothing in “\(selectedTopic)” yet.",
            message: selectedTopic != "all"
                ? "Try another topic, or see everything Chalk found."
                : (failed
                   ? "The last refresh didn't finish. Try again when you're ready."
                   : "Chalk will bring in a few stories as soon as there is news about what you follow."),
            actionTitle: selectedTopic != "all" ? "Show all" : "Find stories"
        ) {
            if selectedTopic != "all" {
                selectedTopic = "all"
            } else {
                Task { await store.refreshFeed() }
            }
        }
    }

    private var skeleton: some View {
        VStack(alignment: .leading, spacing: 14) {
            VStack(alignment: .leading, spacing: 10) {
                SkeletonBar(width: 150, height: 9)
                SkeletonBar(width: 250, height: 30)
                SkeletonBar(width: 300, height: 10)
                SkeletonBar(width: 220, height: 10)
            }
            .padding(.top, 4)
            skeletonRows
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("Gathering your feed")
    }

    private var skeletonRows: some View {
        VStack(alignment: .leading, spacing: 22) {
            ForEach(0..<3, id: \.self) { _ in
                HStack(alignment: .top, spacing: 16) {
                    VStack(alignment: .leading, spacing: 10) {
                        SkeletonBar(width: 90, height: 8)
                        SkeletonBar(width: 200, height: 18)
                        SkeletonBar(width: 160, height: 18)
                        SkeletonBar(width: 190, height: 9)
                    }
                    Spacer(minLength: 0)
                    SkeletonBar(width: 92, height: 92)
                }
            }
        }
        .padding(.top, 16)
    }

    private var statusText: String {
        guard let payload = store.feed else { return "Chalk" }
        if payload.enabled == false { return "Feed is off" }
        if store.feedRefreshing || payload.feed.status == "refreshing" { return "Finding stories" }
        if payload.feed.status == "failed" && payload.feed.items.isEmpty { return "The last refresh didn't finish" }
        if let generated = payload.feed.generatedAt, generated > 0 {
            return "Updated \(chalkAgo(generated))"
        }
        return "Made for you"
    }
}

// MARK: - Thumbs

private struct VoteButtons: View {
    @EnvironmentObject private var store: AppStore
    let item: FeedItem

    var body: some View {
        HStack(spacing: 0) {
            button(symbol: item.vote == "up" ? "hand.thumbsup.fill" : "hand.thumbsup",
                   on: item.vote == "up", tint: ChalkTheme.mint, label: "More like this", vote: "up")
            button(symbol: item.vote == "down" ? "hand.thumbsdown.fill" : "hand.thumbsdown",
                   on: item.vote == "down", tint: ChalkTheme.coral, label: "Less like this", vote: "down")
        }
    }

    private func button(symbol: String, on: Bool, tint: Color, label: String, vote: String) -> some View {
        Button {
            store.voteFeedItem(item.id, vote)
        } label: {
            Image(systemName: symbol)
                .font(.system(size: 14, weight: .medium))
                .foregroundStyle(on ? tint : ChalkTheme.faint)
                .frame(width: 40, height: 40)
                .background(on ? tint.opacity(0.13) : Color.clear, in: Circle())
                .contentShape(Circle())
        }
        .buttonStyle(ChalkPlainButtonStyle())
        .accessibilityLabel(label)
        .accessibilityAddTraits(on ? .isSelected : [])
    }
}

// MARK: - Image

private struct StoryImage: View {
    let urlString: String
    var cornerRadius: CGFloat = 14

    var body: some View {
        if let url = safeWebURL(urlString) {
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
                    .stroke(ChalkTheme.line, lineWidth: 1)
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

    private var accent: AccentName { AccentName.clean(item.accent) }
    private var hasImage: Bool { safeWebURL(item.image) != nil }

    private var meta: String {
        var parts: [String] = []
        if !item.source.isEmpty { parts.append(item.source) }
        if let published = item.publishedAt { parts.append(chalkAgo(published)) }
        return parts.joined(separator: "  ·  ")
    }

    var body: some View {
        if item.vote == "down" {
            HStack(spacing: 12) {
                Text("Fewer stories like this.")
                    .font(.system(size: 12.5))
                    .foregroundStyle(ChalkTheme.muted)
                Button("Undo") { store.voteFeedItem(item.id, "down") }
                    .font(.system(size: 12, weight: .semibold))
                    .foregroundStyle(ChalkTheme.mint)
            }
            .padding(.vertical, 18)
            .frame(maxWidth: .infinity, alignment: .leading)
            .overlay(alignment: .top) { divider }
        } else {
            VStack(alignment: .leading, spacing: 0) {
                if hero { heroBody } else { rowBody }
            }
            .overlay(alignment: .top) { divider }
            .contentShape(Rectangle())
            .onTapGesture(perform: open)
            .accessibilityElement(children: .contain)
            .accessibilityLabel("\(item.title). \(meta)")
            .accessibilityAddTraits(.isButton)
            .accessibilityAction(named: "Read", open)
        }
    }

    @ViewBuilder
    private var divider: some View {
        if !first { Rectangle().fill(ChalkTheme.line).frame(height: 1) }
    }

    private var topicPill: some View {
        Group {
            if !item.topic.isEmpty {
                Text(item.topic)
                    .font(.system(size: 10.5, weight: .bold))
                    .foregroundStyle(ChalkTheme.accent(accent))
                    .padding(.horizontal, 9)
                    .padding(.vertical, 3)
                    .background(ChalkTheme.accentSoft(accent), in: Capsule())
            }
        }
    }

    private var rowBody: some View {
        HStack(alignment: .top, spacing: 16) {
            VStack(alignment: .leading, spacing: 0) {
                Text(meta.isEmpty ? "News" : meta)
                    .font(.system(size: 11.5, weight: .medium))
                    .foregroundStyle(ChalkTheme.muted)
                    .lineLimit(1)
                    .padding(.bottom, 6)
                Text(item.title)
                    .font(.chalkSerif(18, weight: .semibold))
                    .tracking(-0.3)
                    .foregroundStyle(ChalkTheme.ink)
                    .multilineTextAlignment(.leading)
                    .fixedSize(horizontal: false, vertical: true)
                    .padding(.bottom, item.summary.isEmpty || hasImage ? 6 : 7)
                if !item.summary.isEmpty && !hasImage {
                    Text(item.summary)
                        .font(.system(size: 13))
                        .foregroundStyle(ChalkTheme.muted)
                        .lineSpacing(3)
                        .lineLimit(3)
                        .multilineTextAlignment(.leading)
                        .fixedSize(horizontal: false, vertical: true)
                }
                HStack(spacing: 0) {
                    topicPill
                    Spacer(minLength: 4)
                    VoteButtons(item: item)
                        .padding(.trailing, hasImage ? -6 : -10)
                }
                .padding(.top, 4)
            }
            .frame(maxWidth: .infinity, alignment: .leading)

            if hasImage {
                StoryImage(urlString: item.image, cornerRadius: 13)
                    .frame(width: 96, height: 96)
            }
        }
        .padding(.vertical, 16)
    }

    private var heroBody: some View {
        VStack(alignment: .leading, spacing: 0) {
            if hasImage {
                StoryImage(urlString: item.image, cornerRadius: 20)
                    .frame(maxWidth: .infinity)
                    .aspectRatio(16 / 9, contentMode: .fit)
                    .padding(.bottom, 14)
            }
            Text(meta.isEmpty ? "News" : meta)
                .font(.system(size: 11.5, weight: .medium))
                .foregroundStyle(ChalkTheme.muted)
                .lineLimit(1)
                .padding(.bottom, 8)
            Text(item.title)
                .font(.chalkSerif(28, weight: .semibold))
                .tracking(-0.8)
                .lineSpacing(-1)
                .foregroundStyle(ChalkTheme.ink)
                .multilineTextAlignment(.leading)
                .fixedSize(horizontal: false, vertical: true)
                .padding(.bottom, 10)
            if !item.summary.isEmpty {
                Text(item.summary)
                    .font(.system(size: 14.5))
                    .foregroundStyle(ChalkTheme.inkSoft)
                    .lineSpacing(3.6)
                    .lineLimit(4)
                    .multilineTextAlignment(.leading)
                    .fixedSize(horizontal: false, vertical: true)
            }
            HStack(spacing: 0) {
                topicPill
                Spacer(minLength: 4)
                VoteButtons(item: item)
                    .padding(.trailing, -10)
            }
            .padding(.top, 8)
        }
        .padding(.top, 8)
        .padding(.bottom, 12)
    }
}

// MARK: - Reader

struct StoryReaderView: View {
    @EnvironmentObject private var store: AppStore
    let itemID: String

    private var item: FeedItem? { store.feed?.feed.items.first(where: { $0.id == itemID }) }
    private var story: StoryDoc? { store.storyDocs[itemID] }
    private var error: String? { store.storyErrors[itemID] }

    var body: some View {
        ZStack {
            ChalkTheme.bg.ignoresSafeArea()
            if let item {
                content(item)
            } else {
                Text("This story is no longer in your feed.")
                    .font(.system(size: 14))
                    .foregroundStyle(ChalkTheme.muted)
            }
        }
        .navigationTitle("")
        .navigationBarTitleDisplayMode(.inline)
        .toolbarBackground(ChalkTheme.bg, for: .navigationBar)
        .toolbarColorScheme(.dark, for: .navigationBar)
        .toolbar {
            ToolbarItemGroup(placement: .topBarTrailing) {
                if let item {
                    if let url = safeWebURL(item.url) {
                        ShareLink(item: url) {
                            Image(systemName: "square.and.arrow.up")
                        }
                        .tint(ChalkTheme.inkSoft)
                    }
                    VoteButtons(item: item)
                }
            }
        }
        .task { await store.loadStory(itemID) }
    }

    private func content(_ item: FeedItem) -> some View {
        let accent = AccentName.clean(item.accent)
        return ScrollView {
            VStack(alignment: .leading, spacing: 0) {
                Text(metaLine(item).uppercased())
                    .font(.system(size: 10.5, weight: .bold))
                    .tracking(1)
                    .foregroundStyle(ChalkTheme.muted)
                    .padding(.bottom, 12)
                Text(item.title)
                    .font(.chalkSerif(30, weight: .semibold))
                    .tracking(-0.9)
                    .lineSpacing(-1)
                    .foregroundStyle(ChalkTheme.ink)
                    .fixedSize(horizontal: false, vertical: true)
                    .padding(.bottom, 20)
                if safeWebURL(item.image) != nil {
                    StoryImage(urlString: item.image, cornerRadius: 18)
                        .frame(maxWidth: .infinity)
                        .aspectRatio(16 / 9, contentMode: .fit)
                        .padding(.bottom, 22)
                }
                body(item, accent: accent)
            }
            .frame(maxWidth: 680, alignment: .leading)
            .padding(.horizontal, 20)
            .padding(.top, 6)
            .padding(.bottom, 44)
            .frame(maxWidth: .infinity)
        }
    }

    private func metaLine(_ item: FeedItem) -> String {
        var parts: [String] = []
        if !item.topic.isEmpty { parts.append(item.topic) }
        if !item.source.isEmpty { parts.append(item.source) }
        if let published = item.publishedAt { parts.append(chalkAgo(published)) }
        if let minutes = story?.readMinutes, minutes > 0 { parts.append("\(minutes) min read") }
        return parts.joined(separator: "  ·  ")
    }

    @ViewBuilder
    private func body(_ item: FeedItem, accent: AccentName) -> some View {
        if let story {
            storyBody(story, item: item, accent: accent)
        } else if let error {
            VStack(alignment: .leading, spacing: 14) {
                Text(error)
                    .font(.system(size: 14))
                    .lineSpacing(3.5)
                    .foregroundStyle(ChalkTheme.inkSoft)
                HStack(spacing: 10) {
                    Button("Try again") {
                        Task { await store.loadStory(itemID, force: true) }
                    }
                    .buttonStyle(ChalkPrimaryButtonStyle())
                    if let url = safeWebURL(item.url) {
                        Link("Open the original", destination: url)
                            .font(.system(size: 13, weight: .semibold))
                            .foregroundStyle(ChalkTheme.inkSoft)
                    }
                }
            }
            .padding(18)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(ChalkTheme.panel, in: RoundedRectangle(cornerRadius: 18, style: .continuous))
            .overlay(RoundedRectangle(cornerRadius: 18, style: .continuous).stroke(ChalkTheme.line, lineWidth: 1))
        } else {
            VStack(alignment: .leading, spacing: 14) {
                HStack(spacing: 10) {
                    ProgressView().controlSize(.small).tint(ChalkTheme.mint)
                    Text("Chalk is reading this one…")
                        .font(.system(size: 13))
                        .foregroundStyle(ChalkTheme.inkSoft)
                }
                .padding(.bottom, 4)
                SkeletonBar(width: 320, height: 11)
                SkeletonBar(width: 300, height: 11)
                SkeletonBar(width: 220, height: 11)
                SkeletonBar(width: 310, height: 11)
                SkeletonBar(width: 140, height: 11)
            }
            .accessibilityElement(children: .ignore)
            .accessibilityLabel("Chalk is reading this story")
        }
    }

    private func storyBody(_ story: StoryDoc, item: FeedItem, accent: AccentName) -> some View {
        VStack(alignment: .leading, spacing: 0) {
            if !story.tldr.isEmpty {
                VStack(alignment: .leading, spacing: 8) {
                    Text("THE RUNDOWN")
                        .font(.system(size: 9.5, weight: .bold))
                        .tracking(1.3)
                        .foregroundStyle(ChalkTheme.accent(accent))
                    Text(story.tldr)
                        .font(.chalkSerif(18, weight: .regular))
                        .lineSpacing(5)
                        .foregroundStyle(ChalkTheme.ink)
                        .fixedSize(horizontal: false, vertical: true)
                }
                .padding(18)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(
                    ZStack {
                        ChalkTheme.panel
                        RadialGradient(colors: [ChalkTheme.accent(accent).opacity(0.12), .clear], center: .topTrailing, startRadius: 0, endRadius: 300)
                    }
                    .clipShape(RoundedRectangle(cornerRadius: 20, style: .continuous))
                )
                .overlay(RoundedRectangle(cornerRadius: 20, style: .continuous).stroke(ChalkTheme.accent(accent).opacity(0.22), lineWidth: 1))
                .padding(.bottom, 26)
            }

            ForEach(story.sections) { section in
                sectionView(section, accent: accent)
                    .padding(.bottom, 24)
            }

            if story.limited {
                Text("Chalk could only see part of this story, so this rundown is short on detail.")
                    .font(.system(size: 12.5))
                    .italic()
                    .foregroundStyle(ChalkTheme.muted)
                    .padding(.bottom, 20)
            }

            footer(story, item: item)
        }
    }

    private func sectionView(_ section: StorySection, accent: AccentName) -> some View {
        let callout = section.title.lowercased().contains("why it matters")
        return VStack(alignment: .leading, spacing: 10) {
            Text(section.title.uppercased())
                .font(.system(size: 10.5, weight: .bold))
                .tracking(1.1)
                .foregroundStyle(callout ? ChalkTheme.accent(accent) : ChalkTheme.muted)
            ForEach(Array(section.paragraphs.enumerated()), id: \.offset) { _, paragraph in
                Text(paragraph)
                    .font(.system(size: 16))
                    .lineSpacing(6)
                    .foregroundStyle(ChalkTheme.inkSoft)
                    .fixedSize(horizontal: false, vertical: true)
            }
            ForEach(Array(section.bullets.enumerated()), id: \.offset) { _, bullet in
                HStack(alignment: .top, spacing: 12) {
                    Circle().fill(ChalkTheme.accent(accent).opacity(0.8)).frame(width: 6, height: 6).padding(.top, 8)
                    Text(bullet)
                        .font(.system(size: 15.5))
                        .lineSpacing(5)
                        .foregroundStyle(ChalkTheme.inkSoft)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
        }
        .padding(callout ? 18 : 0)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(callout ? ChalkTheme.panel : Color.clear, in: RoundedRectangle(cornerRadius: 18, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: 18, style: .continuous)
                .stroke(callout ? ChalkTheme.line : Color.clear, lineWidth: 1)
        )
    }

    private func footer(_ story: StoryDoc, item: FeedItem) -> some View {
        let sources = story.sources.filter { !$0.isEmpty }
        let sourceLine: String = {
            switch sources.count {
            case 0: return "Rundown written by Chalk."
            case 1: return "Rundown written by Chalk from reporting by \(sources[0])."
            default:
                let head = sources.dropLast().joined(separator: ", ")
                return "Rundown written by Chalk from reporting by \(head) and \(sources[sources.count - 1])."
            }
        }()
        return VStack(alignment: .leading, spacing: 14) {
            Rectangle().fill(ChalkTheme.line).frame(height: 1)
            Text(sourceLine)
                .font(.system(size: 12))
                .lineSpacing(3)
                .foregroundStyle(ChalkTheme.muted)
            HStack(spacing: 2) {
                Text("Was this useful?")
                    .font(.system(size: 12))
                    .foregroundStyle(ChalkTheme.muted)
                    .padding(.trailing, 4)
                VoteButtons(item: item)
            }
            if let url = safeWebURL(item.url) {
                Link(destination: url) {
                    HStack(spacing: 5) {
                        Text("Read the original at \(item.source.isEmpty ? (url.host ?? "the source") : item.source)")
                        Image(systemName: "arrow.up.right").font(.system(size: 10, weight: .semibold))
                    }
                    .font(.system(size: 12.5, weight: .medium))
                    .foregroundStyle(ChalkTheme.muted)
                }
            }
        }
        .padding(.top, 6)
    }
}
