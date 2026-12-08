import SwiftUI

struct FeedView: View {
    @EnvironmentObject private var store: AppStore
    @Environment(\.openURL) private var openURL
    @State private var selectedTopic = "all"

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 0) {
                header
                    .padding(.top, 8)
                #if DEBUG
                Text("DEBUG feed=\(store.feed?.feed.items.count ?? -1) loading=\(store.feedLoading) err=\(store.feedError ?? "-")")
                    .font(.system(size: 20)).foregroundStyle(.yellow)
                #endif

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
                        message: store.feedError ?? "A small, considered feed is on its way.",
                        actionTitle: "Try again"
                    ) {
                        Task { await store.loadFeed() }
                    }
                    .padding(.top, 26)
                }
            }
            .frame(maxWidth: 760, alignment: .leading)
            .padding(.horizontal, 20)
            .padding(.bottom, 30)
            .frame(maxWidth: .infinity)
        }
        .refreshable {
            guard store.feed?.enabled != false else { return }
            await store.refreshFeed()
        }
        .background(ChalkTheme.bg.ignoresSafeArea())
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
                .padding(.bottom, 18)

            let items = filteredItems(payload)
            if store.feedRefreshing && items.isEmpty {
                skeletonCards
            } else if items.isEmpty {
                emptyState(payload)
                    .padding(.top, 4)
            } else {
                VStack(spacing: 14) {
                    ForEach(Array(items.enumerated()), id: \.element.id) { pair in
                        FeedCard(item: pair.element, hero: pair.offset == 0) {
                            open(pair.element)
                        }
                    }
                }
            }
        }
    }

    private var heading: some View {
        VStack(alignment: .leading, spacing: 0) {
            ChalkEyebrow(text: "A little wider than your day")
                .padding(.bottom, 9)
            Text("Worth a look.")
                .font(.chalkSerif(37, weight: .medium))
                .tracking(-1.2)
                .foregroundStyle(ChalkTheme.ink)
            Text("A small, considered feed from the things you care about. No infinite scroll.")
                .font(.system(size: 14))
                .foregroundStyle(ChalkTheme.muted)
                .lineSpacing(3.4)
                .fixedSize(horizontal: false, vertical: true)
                .padding(.top, 9)
                .frame(maxWidth: 520, alignment: .leading)
        }
    }

    private func topicChips(_ payload: FeedPayload) -> some View {
        let topics = feedTopics(payload)
        return ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 7) {
                topicChip("All", value: "all")
                ForEach(topics, id: \.self) { topic in
                    topicChip(topic, value: topic)
                }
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
        let candidates = payload.feed.topics
            + payload.feed.items.map(\.topic)
            + payload.interests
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
            icon: "sun.max",
            eyebrow: failed ? "Not this time" : "A quiet feed",
            title: selectedTopic == "all" ? "Nothing worth your attention yet." : "Nothing in “\(selectedTopic)” yet.",
            message: selectedTopic != "all"
                ? "Try another topic, or see everything Chalk found."
                : (failed
                   ? "The last refresh didn't finish. Try again when you're ready."
                   : "Chalk will gather a few things when there is something worth reading."),
            actionTitle: selectedTopic != "all" ? "Show all" : "Refresh feed"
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
            skeletonCards
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("Gathering your feed")
    }

    private var skeletonCards: some View {
        VStack(spacing: 14) {
            VStack(alignment: .leading, spacing: 13) {
                HStack {
                    SkeletonBar(width: 80, height: 8)
                    Spacer()
                    SkeletonBar(width: 110, height: 8)
                }
                SkeletonBar(width: 280, height: 22)
                SkeletonBar(width: 230, height: 22)
                SkeletonBar(width: 300, height: 10)
                SkeletonBar(width: 260, height: 10)
                SkeletonBar(width: 180, height: 10)
            }
            .padding(18)
            .frame(maxWidth: .infinity, minHeight: 210, alignment: .topLeading)
            .background(ChalkTheme.panel.opacity(0.65), in: RoundedRectangle(cornerRadius: 22, style: .continuous))
            .overlay(RoundedRectangle(cornerRadius: 22, style: .continuous).stroke(ChalkTheme.line, lineWidth: 1))

            HStack(spacing: 12) {
                smallSkeleton
                smallSkeleton
            }
        }
    }

    private var smallSkeleton: some View {
        VStack(alignment: .leading, spacing: 10) {
            SkeletonBar(width: 62, height: 7)
            SkeletonBar(width: 130, height: 14)
            SkeletonBar(width: 110, height: 14)
            SkeletonBar(width: 140, height: 8)
        }
        .padding(15)
        .frame(maxWidth: .infinity, minHeight: 130, alignment: .topLeading)
        .background(ChalkTheme.panel.opacity(0.65), in: RoundedRectangle(cornerRadius: 20, style: .continuous))
        .overlay(RoundedRectangle(cornerRadius: 20, style: .continuous).stroke(ChalkTheme.line, lineWidth: 1))
    }

    private var statusText: String {
        guard let payload = store.feed else { return "Chalk" }
        if payload.enabled == false { return "Feed is off" }
        if store.feedRefreshing || payload.feed.status == "refreshing" { return "Gathering new ideas" }
        if payload.feed.status == "failed" { return "The last refresh didn't finish" }
        if let generated = payload.feed.generatedAt, generated > 0 {
            return "Updated \(chalkAgo(generated))"
        }
        return "Made for you"
    }

    private func open(_ item: FeedItem) {
        Haptics.tap()
        if !item.action.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            store.askInChat(item.action)
            return
        }
        if let url = safeWebURL(item.url) {
            openURL(url)
        }
    }
}

// MARK: - Card

private struct FeedCard: View {
    let item: FeedItem
    let hero: Bool
    let action: () -> Void

    private var accent: AccentName { AccentName.clean(item.accent) }
    private var isLocal: Bool { !item.action.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }

    var body: some View {
        Button(action: action) {
            VStack(alignment: .leading, spacing: 0) {
                HStack(alignment: .firstTextBaseline, spacing: 8) {
                    Text(kicker)
                        .font(.system(size: 9.5, weight: .bold))
                        .textCase(.uppercase)
                        .tracking(1.15)
                        .foregroundStyle(hero ? ChalkTheme.accent(accent) : ChalkTheme.muted)
                    Spacer(minLength: 8)
                    HStack(spacing: 5) {
                        if !item.source.isEmpty {
                            Text(item.source)
                        }
                        if !item.source.isEmpty && !item.topic.isEmpty {
                            Text("·")
                        }
                        if !item.topic.isEmpty {
                            Text(item.topic)
                        }
                    }
                    .font(.system(size: 10))
                    .foregroundStyle(ChalkTheme.muted)
                    .lineLimit(1)
                }
                .padding(.bottom, hero ? 15 : 11)

                Text(item.title)
                    .font(.chalkSerif(hero ? 30 : 21, weight: .medium))
                    .tracking(hero ? -0.8 : -0.35)
                    .foregroundStyle(ChalkTheme.ink)
                    .multilineTextAlignment(.leading)
                    .lineSpacing(hero ? -1 : 0)
                    .fixedSize(horizontal: false, vertical: true)
                    .padding(.bottom, hero ? 11 : 8)

                if !item.summary.isEmpty {
                    Text(item.summary)
                        .font(.system(size: hero ? 14 : 12.5))
                        .foregroundStyle(ChalkTheme.muted)
                        .lineSpacing(3.2)
                        .multilineTextAlignment(.leading)
                        .lineLimit(hero ? 5 : 3)
                        .fixedSize(horizontal: false, vertical: true)
                }

                if !item.why.isEmpty {
                    HStack(alignment: .top, spacing: 8) {
                        Text("Why this")
                            .font(.system(size: 9, weight: .bold))
                            .textCase(.uppercase)
                            .tracking(0.9)
                            .foregroundStyle(ChalkTheme.accent(accent))
                            .padding(.top, 2)
                        Text(item.why)
                            .font(.system(size: 11.5))
                            .foregroundStyle(ChalkTheme.muted)
                            .lineSpacing(2.3)
                            .multilineTextAlignment(.leading)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                    .padding(.top, hero ? 15 : 11)
                }

                HStack(spacing: 8) {
                    Text(isLocal ? "Ask Chalk" : "Open in browser")
                        .font(.system(size: 11, weight: .semibold))
                        .foregroundStyle(ChalkTheme.inkSoft)
                    Spacer(minLength: 0)
                    Image(systemName: isLocal ? "arrow.right" : "arrow.up.right")
                        .font(.system(size: 10.5, weight: .bold))
                        .foregroundStyle(ChalkTheme.accent(accent))
                        .frame(width: 25, height: 25)
                        .background(ChalkTheme.accentSoft(accent), in: Circle())
                        .overlay(Circle().stroke(ChalkTheme.accent(accent).opacity(0.2), lineWidth: 1))
                }
                .padding(.top, hero ? 18 : 13)
                .overlay(alignment: .top) {
                    Rectangle()
                        .fill(ChalkTheme.line)
                        .frame(height: 1)
                        .padding(.top, 0)
                        .opacity(hero ? 1 : 0)
                }
            }
            .padding(hero ? 20 : 16)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(
                ZStack {
                    RoundedRectangle(cornerRadius: hero ? 24 : 20, style: .continuous)
                        .fill(
                            LinearGradient(
                                colors: [ChalkTheme.panel, ChalkTheme.bg2],
                                startPoint: .topLeading,
                                endPoint: .bottomTrailing
                            )
                        )
                    RoundedRectangle(cornerRadius: hero ? 24 : 20, style: .continuous)
                        .fill(
                            RadialGradient(
                                colors: [ChalkTheme.accent(accent).opacity(hero ? 0.14 : 0.08), .clear],
                                center: .topTrailing,
                                startRadius: 0,
                                endRadius: hero ? 420 : 260
                            )
                        )
                }
            )
            .overlay(
                RoundedRectangle(cornerRadius: hero ? 24 : 20, style: .continuous)
                    .stroke(ChalkTheme.accent(accent).opacity(0.13), lineWidth: 1)
            )
            .contentShape(Rectangle())
        }
        .buttonStyle(ChalkPlainButtonStyle())
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("\(item.title). \(item.summary). \(isLocal ? "Ask Chalk" : "Open in browser")")
        .accessibilityAddTraits(.isButton)
    }

    private var kicker: String {
        if hero { return "Today's pick" }
        let kind = item.kind.trimmingCharacters(in: .whitespacesAndNewlines)
        return kind.isEmpty ? "For you" : kind.replacingOccurrences(of: "_", with: " ").capitalized
    }
}
