import AppKit
import SwiftUI

struct FeedView: View {
    @EnvironmentObject private var store: AppStore
    @State private var topic = "all"

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 0) {
                if let data = store.feedData {
                    header(data)
                    if data.enabled != false {
                        topicChips(data)
                    }
                    content(data)
                        .padding(.top, 24)
                } else if let error = store.feedError {
                    errorState(error)
                } else {
                    loadingState
                }
            }
            .frame(maxWidth: 1120, alignment: .leading)
            .padding(.horizontal, 46)
            .padding(.top, 40)
            .padding(.bottom, 84)
            .frame(maxWidth: .infinity)
        }
        .background(FeedBackground())
        .task {
            if store.feedData == nil {
                await store.loadFeed()
            }
        }
    }

    // MARK: - Data helpers

    private var feed: FeedState? { store.feedData?.feed }

    private var items: [FeedItem] { feed?.items ?? [] }

    private var topics: [String] {
        var seen: [String] = []
        let candidates = (feed?.topics ?? []) + items.compactMap(\.topic) + (store.feedData?.interests ?? [])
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
        feed?.status == "failed" || store.feedError != nil
    }

    // MARK: - Header

    private func header(_ data: FeedData) -> some View {
        let enabled = data.enabled != false
        let statusText: String = {
            if !enabled { return "Feed is off" }
            if refreshing { return "Gathering new ideas" }
            if failed { return "The last refresh didn’t finish" }
            if let generated = feed?.generatedAt { return "Updated \(ChalkFormat.relative(epoch: generated))" }
            return "Made for you"
        }()

        return HStack(alignment: .top, spacing: 24) {
            VStack(alignment: .leading, spacing: 0) {
                EyebrowText(text: "A little wider than your day")
                    .padding(.bottom, 12)
                Text("Worth a look.")
                    .font(.chalkSerif(50, weight: .medium))
                    .tracking(-1.8)
                    .foregroundStyle(ChalkTheme.ink)
                    .padding(.bottom, 11)
                Text("A small, considered feed from the things you care about. No infinite scroll.")
                    .font(.chalkSans(14))
                    .lineSpacing(3.5)
                    .foregroundStyle(ChalkTheme.muted)
                    .frame(maxWidth: 540, alignment: .leading)
            }

            Spacer(minLength: 16)

            HStack(spacing: 14) {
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
            }
            .padding(.top, 2)
        }
    }

    private func topicChips(_ data: FeedData) -> some View {
        FlowLayout(spacing: 7, lineSpacing: 7) {
            ChipButton(text: "All", active: activeTopic == "all") {
                topic = "all"
            }
            ForEach(topics, id: \.self) { value in
                ChipButton(text: value, active: activeTopic.caseInsensitiveCompare(value) == .orderedSame) {
                    topic = value
                }
            }
        }
        .padding(.top, 28)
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
            skeletonGrid
        } else if items.isEmpty {
            FeedStateCard(
                symbol: "sun.max",
                eyebrow: "A quiet feed",
                title: "Nothing worth your attention yet.",
                message: failed
                    ? "The last refresh didn’t finish. Try again when you’re ready."
                    : "Chalk will gather a few things when there is something worth reading.",
                actionLabel: "Refresh feed"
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
            let hero = filtered[0]
            let rest = Array(filtered.dropFirst())
            VStack(spacing: 18) {
                FeedCardView(item: hero, hero: true) {
                    handle(hero)
                }
                if !rest.isEmpty {
                    LazyVGrid(columns: [GridItem(.flexible(), spacing: 18), GridItem(.flexible(), spacing: 18)], spacing: 18) {
                        ForEach(rest) { item in
                            FeedCardView(item: item, hero: false) {
                                handle(item)
                            }
                        }
                    }
                }
            }
        }
    }

    private func handle(_ item: FeedItem) {
        if let action = item.action?.nilIfEmpty {
            store.askInChat(action)
            return
        }
        if let url = ChalkFormat.safeURL(item.url) {
            NSWorkspace.shared.open(url)
        }
    }

    // MARK: - States

    private var skeletonGrid: some View {
        VStack(spacing: 18) {
            FeedSkeleton(hero: true)
            HStack(spacing: 18) {
                FeedSkeleton(hero: false)
                FeedSkeleton(hero: false)
            }
        }
        .padding(.top, 4)
    }

    private var loadingState: some View {
        VStack(alignment: .leading, spacing: 26) {
            VStack(alignment: .leading, spacing: 13) {
                RoundedRectangle(cornerRadius: 4).fill(ChalkTheme.panel3.opacity(0.65)).frame(width: 190, height: 9)
                RoundedRectangle(cornerRadius: 8).fill(ChalkTheme.panel2).frame(width: 400, height: 44)
                RoundedRectangle(cornerRadius: 6).fill(ChalkTheme.panel2).frame(width: 480, height: 14)
            }
            .redacted(reason: .placeholder)
            FeedSkeleton(hero: true)
        }
        .padding(.top, 40)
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

// MARK: - Card

private struct FeedCardView: View {
    let item: FeedItem
    let hero: Bool
    let action: () -> Void
    @State private var hovering = false

    private var accent: ChalkAccent { item.resolvedAccent }
    private var local: Bool { item.action?.nilIfEmpty != nil }
    private var link: URL? { ChalkFormat.safeURL(item.url) }
    private var canOpen: Bool { local || link != nil }
    private var meta: [String] {
        [item.source?.nilIfEmpty, item.topic?.nilIfEmpty].compactMap { $0 }
    }
    private var footLabel: String {
        local ? "Ask Chalk" : link != nil ? "Open in browser" : "Read"
    }
    private var kicker: String {
        if hero { return "Today’s pick" }
        return ChalkFormat.titleCase(item.kind).nilIfEmpty ?? "For you"
    }

    var body: some View {
        Button(action: action) {
            VStack(alignment: .leading, spacing: 0) {
                HStack(alignment: .firstTextBaseline, spacing: 10) {
                    Text(kicker.uppercased())
                        .font(.chalkSans(9.5, weight: .bold))
                        .tracking(1.2)
                        .foregroundStyle(accent.color)
                    Spacer(minLength: 8)
                    if !meta.isEmpty {
                        Text(meta.joined(separator: " · "))
                            .font(.chalkSans(10))
                            .foregroundStyle(ChalkTheme.muted)
                            .lineLimit(1)
                    }
                }
                .padding(.bottom, 16)

                Text(item.title?.nilIfEmpty ?? "Untitled")
                    .font(.chalkSerif(hero ? 36 : 23, weight: .semibold))
                    .tracking(hero ? -1.15 : -0.55)
                    .lineSpacing(-1)
                    .foregroundStyle(ChalkTheme.ink)
                    .multilineTextAlignment(.leading)
                    .fixedSize(horizontal: false, vertical: true)
                    .padding(.bottom, 10)

                if let summary = item.summary?.nilIfEmpty {
                    Text(summary)
                        .font(.chalkSans(hero ? 14.5 : 13.5))
                        .lineSpacing(4)
                        .foregroundStyle(ChalkTheme.inkSoft)
                        .multilineTextAlignment(.leading)
                        .lineLimit(hero ? 5 : 4)
                        .fixedSize(horizontal: false, vertical: true)
                }

                if let why = item.why?.nilIfEmpty {
                    VStack(alignment: .leading, spacing: 3) {
                        Text("Why this")
                            .font(.chalkSans(8.5, weight: .bold))
                            .tracking(1.1)
                            .foregroundStyle(accent.color)
                        Text(why)
                            .font(.chalkSans(11.5))
                            .lineSpacing(2.5)
                            .foregroundStyle(ChalkTheme.muted)
                            .multilineTextAlignment(.leading)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.horizontal, 12)
                    .padding(.vertical, 10)
                    .background(Color.white.opacity(0.024))
                    .clipShape(RoundedRectangle(cornerRadius: 12, style: .continuous))
                    .overlay(
                        RoundedRectangle(cornerRadius: 12, style: .continuous)
                            .strokeBorder(ChalkTheme.line, lineWidth: 1)
                    )
                    .padding(.top, 16)
                }

                HStack {
                    Text(footLabel)
                        .font(.chalkSans(11, weight: .semibold))
                        .foregroundStyle(ChalkTheme.inkSoft)
                    Spacer()
                    Image(systemName: local ? "arrow.right" : "arrow.up.right")
                        .font(.system(size: 11, weight: .semibold))
                        .foregroundStyle(accent.color)
                        .frame(width: 30, height: 30)
                        .background(hovering ? accent.soft : Color.clear)
                        .clipShape(Circle())
                        .overlay(
                            Circle()
                                .strokeBorder(hovering ? accent.color.opacity(0.7) : ChalkTheme.lineStrong, lineWidth: 1)
                        )
                }
                .padding(.top, 18)
            }
            .padding(hero ? 34 : 24)
            .frame(maxWidth: .infinity, minHeight: hero ? 300 : 230, alignment: .topLeading)
            .background(
                ZStack {
                    ChalkCardSurface(accent: accent, cornerRadius: 22)
                    RadialGradient(
                        colors: [accent.color.opacity(hero ? 0.09 : 0.07), .clear],
                        center: .topTrailing,
                        startRadius: 6,
                        endRadius: hero ? 620 : 420
                    )
                }
            )
            .offset(y: hovering && canOpen ? -2 : 0)
            .contentShape(RoundedRectangle(cornerRadius: 22, style: .continuous))
        }
        .buttonStyle(.plain)
        .onHover { hovering = $0 }
        .disabled(!canOpen)
        .animation(.easeOut(duration: 0.18), value: hovering)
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

private struct FeedSkeleton: View {
    let hero: Bool
    @State private var pulse = false

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            Capsule().fill(ChalkTheme.panel3).frame(width: 90, height: 8)
            Capsule().fill(ChalkTheme.panel3).frame(width: hero ? 420 : 260, height: hero ? 30 : 22)
            Capsule().fill(ChalkTheme.panel3).frame(width: hero ? 300 : 190, height: 12)
            Capsule().fill(ChalkTheme.panel3).frame(width: hero ? 520 : 230, height: 10)
        }
        .padding(hero ? 34 : 24)
        .frame(maxWidth: .infinity, minHeight: hero ? 300 : 240, alignment: .topLeading)
        .background(ChalkCardSurface(accent: .mint, cornerRadius: 22))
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
