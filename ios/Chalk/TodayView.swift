import SwiftUI

struct TodayView: View {
    @EnvironmentObject private var store: AppStore

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 0) {
                header
                    .padding(.top, 8)

                if store.today == nil && store.todayLoading {
                    loadingState
                        .padding(.top, 26)
                } else if let today = store.today {
                    content(today)
                        .padding(.top, 24)
                } else {
                    StateCard(
                        icon: "wifi.exclamationmark",
                        eyebrow: "",
                        title: "Couldn't load Today",
                        message: store.todayError ?? "",
                        actionTitle: "Try again"
                    ) {
                        Task { await store.loadToday() }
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
            await store.loadToday()
        }
        .background(ChalkTheme.bg.ignoresSafeArea())
        .sheet(item: $store.todaySheet) { sheet in
            TodaySheetView(sheet: sheet).environmentObject(store)
        }
        .task {
            if store.today == nil {
                await store.loadToday()
            }
        }
    }

    // MARK: - Header

    private var header: some View {
        ChalkBrandBar(subtitle: todayBrandSubtitle) {
            refreshButton
        }
    }

    private var todayBrandSubtitle: String {
        guard let today = store.today else { return "Today" }
        if store.todayRefreshing || today.view?.status == "generating" { return "Preparing" }
        if today.ready == true { return "Ready" }
        return "Today"
    }

    private var refreshButton: some View {
        let busy = store.todayRefreshing || store.today?.view?.status == "generating"
        return Button {
            Task { await store.refreshToday() }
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
                Text(busy ? "Preparing" : "Refresh")
                    .font(.system(size: 11.5, weight: .semibold))
            }
            .foregroundStyle(busy ? ChalkTheme.muted : ChalkTheme.inkSoft)
            .padding(.horizontal, 12)
            .padding(.vertical, 8)
            .background(ChalkTheme.panel2.opacity(0.72), in: Capsule())
            .overlay(Capsule().stroke(ChalkTheme.line, lineWidth: 1))
        }
        .buttonStyle(ChalkPlainButtonStyle())
        .disabled(busy)
        .accessibilityLabel(busy ? "Preparing today" : "Refresh today")
    }

    // MARK: - Content

    private func content(_ today: TodayPayload) -> some View {
        let ready = today.ready == true
            && !(today.view?.widgets.isEmpty ?? true)
        return VStack(alignment: .leading, spacing: 0) {
            heading(today, ready: ready)

            if ready, let widgets = today.view?.widgets {
                TodayWidgetsView(widgets: widgets)
                    .padding(.top, 22)
            } else {
                fallback(today)
                    .padding(.top, 22)
            }
        }
    }

    private func heading(_ today: TodayPayload, ready: Bool) -> some View {
        let status = statusInfo(today)
        let summary = (today.view?.summary ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
        let facts = today.memoryFacts ?? 0
        let events = today.agenda.filter { !($0.startTime == nil && ["task", "reminder", "deadline", "assignment"].contains($0.kind ?? "")) }.count

        return VStack(alignment: .leading, spacing: 0) {
            ChalkEyebrow(text: today.dateLabel ?? currentDateLabel())
                .padding(.bottom, 9)

            Text(greeting(today))
                .font(.chalkSerif(37, weight: .medium))
                .tracking(-1.25)
                .lineSpacing(-1)
                .foregroundStyle(ChalkTheme.ink)
                .fixedSize(horizontal: false, vertical: true)

            if !summary.isEmpty {
                Text(summary)
                    .font(.system(size: 14.5))
                    .foregroundStyle(ChalkTheme.muted)
                    .lineSpacing(3.5)
                    .fixedSize(horizontal: false, vertical: true)
                    .padding(.top, 11)
                    .frame(maxWidth: 560, alignment: .leading)
            }

            FlowLayout(spacing: 9, lineSpacing: 6) {
                statusLabel(status)
                if events > 0 {
                    metaText("\(events) \(events == 1 ? "event" : "events")")
                }
                if facts > 0 {
                    Button {
                        Haptics.tap()
                        store.todaySheet = .memory(nil)
                    } label: {
                        HStack(spacing: 9) {
                            Text("·").font(.system(size: 11)).foregroundStyle(ChalkTheme.faint)
                            Text("\(facts) \(facts == 1 ? "thing" : "things") remembered")
                                .font(.system(size: 11))
                                .foregroundStyle(ChalkTheme.lilac)
                                .underline(true, color: ChalkTheme.lineStrong)
                        }
                    }
                    .buttonStyle(ChalkPlainButtonStyle())
                    .accessibilityHint("Shows what Chalk remembers and lets you correct it")
                }
                if let m = today.live?.focus?.todayMinutes, m > 0 {
                    metaText("\(m) min focused")
                }
            }
            .padding(.top, 13)
        }
    }

    private func statusLabel(_ status: StatusInfo) -> some View {
        HStack(spacing: 6) {
            if status.busy {
                ActivityPulse()
            } else {
                Circle()
                    .fill(status.color)
                    .frame(width: 5, height: 5)
            }
            Text(status.text)
                .font(.system(size: 11, weight: .medium))
                .foregroundStyle(status.color)
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(status.text)
    }

    private func metaText(_ text: String) -> some View {
        HStack(spacing: 9) {
            Text("·")
                .font(.system(size: 11))
                .foregroundStyle(ChalkTheme.faint)
            Text(text)
                .font(.system(size: 11))
                .foregroundStyle(ChalkTheme.muted)
        }
    }

    // MARK: - Fallback while preparing

    private func fallback(_ today: TodayPayload) -> some View {
        let failed = today.view?.status == "failed" || store.todayError != nil
        let rows = today.agenda.map { item in
            PanelRow(
                kind: "agenda",
                text: item.title,
                value: item.startTime ?? "",
                detail: [capitalized(item.kind ?? "event"), item.location]
                    .compactMap { $0 }
                    .filter { !$0.isEmpty }
                    .joined(separator: " · "),
                done: item.completed ?? false,
                id: item.id,
                ref: "event"
            )
        }

        return VStack(spacing: 14) {
            TodayWidgetCard(
                title: "Your day",
                subtitle: today.dateLabel ?? currentDateLabel(),
                kind: "agenda",
                accent: .mint,
                rows: rows,
                hero: true,
                emptyCopy: "A clear day. Nothing on the calendar yet."
            ) { prompt in
                store.askInChat(prompt)
            }

            PreparingCard(failed: failed) {
                Task { await store.refreshToday() }
            }
        }
    }

    // MARK: - Loading skeleton

    private var loadingState: some View {
        VStack(alignment: .leading, spacing: 14) {
            VStack(alignment: .leading, spacing: 12) {
                SkeletonBar(width: 132, height: 10)
                SkeletonBar(width: 280, height: 32)
                SkeletonBar(width: 190, height: 32)
                SkeletonBar(width: 310, height: 11)
                SkeletonBar(width: 240, height: 11)
                HStack(spacing: 9) {
                    SkeletonBar(width: 58, height: 10)
                    SkeletonBar(width: 72, height: 10)
                }
            }
            .padding(.top, 4)

            HStack(spacing: 12) {
                skeletonCard
                skeletonCard
            }
            .padding(.top, 10)

            skeletonCard
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("Chalk is gathering your day")
    }

    private var skeletonCard: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack(spacing: 9) {
                SkeletonBar(width: 30, height: 30)
                VStack(alignment: .leading, spacing: 6) {
                    SkeletonBar(width: 90, height: 12)
                    SkeletonBar(width: 70, height: 8)
                }
            }
            SkeletonBar(width: 210, height: 11)
            SkeletonBar(width: 170, height: 11)
            SkeletonBar(width: 120, height: 11)
        }
        .padding(16)
        .frame(maxWidth: .infinity, minHeight: 160, alignment: .topLeading)
        .background(ChalkTheme.panel.opacity(0.65), in: RoundedRectangle(cornerRadius: 20, style: .continuous))
        .overlay(RoundedRectangle(cornerRadius: 20, style: .continuous).stroke(ChalkTheme.line, lineWidth: 1))
    }

    // MARK: - Text helpers

    private func greeting(_ today: TodayPayload) -> String {
        let base = (today.greeting ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
        let greeting = base.isEmpty ? defaultGreeting() : base
        let rawName = today.name ?? ""
        let first = rawName.split(separator: " ").first.map(String.init) ?? ""
        guard !first.isEmpty, first.lowercased() != "there" else { return greeting + "." }
        return greeting + ", " + first.prefix(1).uppercased() + String(first.dropFirst()) + "."
    }

    private func defaultGreeting() -> String {
        let hour = Calendar.current.component(.hour, from: Date())
        if hour < 12 { return "Good morning" }
        if hour < 18 { return "Good afternoon" }
        return "Good evening"
    }

    private func currentDateLabel() -> String {
        Date().formatted(.dateTime.weekday(.wide).month(.wide).day())
    }

    private func capitalized(_ value: String) -> String {
        guard let first = value.first else { return value }
        return first.uppercased() + String(value.dropFirst())
    }

    struct StatusInfo {
        let text: String
        let color: Color
        let busy: Bool
    }

    private func statusInfo(_ today: TodayPayload?) -> StatusInfo {
        guard let today else {
            return StatusInfo(text: "Chalk is preparing your day", color: ChalkTheme.muted, busy: true)
        }
        let view = today.view
        if store.todayRefreshing || view?.status == "generating" {
            return StatusInfo(text: "Preparing your briefing", color: ChalkTheme.inkSoft, busy: true)
        }
        if view?.status == "preparing" {
            return StatusInfo(text: "Chalk is shaping the rest of your day", color: ChalkTheme.inkSoft, busy: true)
        }
        if view?.status == "failed" {
            return StatusInfo(text: "Preparing a simpler view", color: ChalkTheme.coral, busy: false)
        }
        if today.ready == true, let live = today.live {
            if live.suggestion?.kind == "changed", let b = live.briefingAt, b > 0 {
                return StatusInfo(text: "Calendar changed since \(LiveFormat.time(b))", color: ChalkTheme.sun, busy: false)
            }
            if let at = live.refreshedAt, at > 0 {
                let age = store.serverSeconds() - at
                return StatusInfo(text: "Refreshed \(LiveFormat.ago(age))", color: age > 6 * 3600 ? ChalkTheme.sun : ChalkTheme.mint, busy: false)
            }
        }
        if let readyAt = view?.readyAt, readyAt > 0 {
            return StatusInfo(text: "Ready at \(chalkClock(readyAt))", color: ChalkTheme.mint, busy: false)
        }
        if today.ready == true {
            return StatusInfo(text: "Your briefing is ready", color: ChalkTheme.mint, busy: false)
        }
        return StatusInfo(text: "Chalk is preparing your day", color: ChalkTheme.muted, busy: true)
    }
}

// MARK: - Widget layout

private struct TodayWidgetsView: View {
    let widgets: [TodayWidget]
    @EnvironmentObject private var store: AppStore

    var body: some View {
        VStack(spacing: 14) {
            ForEach(Array(groups.enumerated()), id: \.offset) { pair in
                let group = pair.element
                if group.count == 1, let item = group.first {
                    card(item.1, hero: item.0 == 0)
                } else {
                    HStack(alignment: .top, spacing: 12) {
                        ForEach(Array(group.enumerated()), id: \.offset) { pair in
                            card(pair.element.1, hero: false)
                                .frame(maxWidth: .infinity, alignment: .topLeading)
                        }
                    }
                }
            }
        }
    }

    private var groups: [[(Int, TodayWidget)]] {
        var result: [[(Int, TodayWidget)]] = []
        var pending: [(Int, TodayWidget)] = []
        func flush() {
            if !pending.isEmpty {
                result.append(pending)
                pending = []
            }
        }
        for (index, widget) in widgets.enumerated() {
            if index == 0 {
                flush()
                result.append([(index, widget)])
                continue
            }
            if isCompact(widget) {
                pending.append((index, widget))
                if pending.count == 2 { flush() }
            } else {
                flush()
                result.append([(index, widget)])
            }
        }
        flush()
        return result
    }

    private func isCompact(_ widget: TodayWidget) -> Bool {
        if widget.size == "small" { return true }
        if widget.size == "wide" || widget.size == "tall" { return false }
        let compactKinds = ["tasks", "stat", "note", "links", "idea", "routine"]
        return compactKinds.contains(widget.kind) && widget.rows.count <= 3
    }

    private func card(_ widget: TodayWidget, hero: Bool) -> some View {
        TodayWidgetCard(
            title: widget.title.isEmpty ? defaultTitle(widget.kind) : widget.title,
            subtitle: widget.subtitle,
            kind: widget.kind,
            accent: AccentName.clean(widget.accent),
            rows: widget.rows,
            hero: hero
        ) { prompt in
            store.askInChat(prompt)
        }
    }

    private func defaultTitle(_ kind: String) -> String {
        let clean = kind.replacingOccurrences(of: "_", with: " ")
        guard let first = clean.first else { return "Today" }
        return first.uppercased() + clean.dropFirst()
    }
}

struct TodayWidgetCard: View {
    let title: String
    let subtitle: String
    let kind: String
    let accent: AccentName
    let rows: [PanelRow]
    let hero: Bool
    var emptyCopy: String = "Nothing here yet."
    var onAction: (String) -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(alignment: .top, spacing: 11) {
                ZStack {
                    RoundedRectangle(cornerRadius: 11, style: .continuous)
                        .fill(ChalkTheme.accentSoft(accent))
                    Image(systemName: icon)
                        .font(.system(size: hero ? 15 : 13, weight: .semibold))
                        .foregroundStyle(ChalkTheme.accent(accent))
                }
                .frame(width: hero ? 38 : 32, height: hero ? 38 : 32)

                VStack(alignment: .leading, spacing: 2) {
                    Text(title)
                        .font(.chalkSerif(hero ? 25 : 19, weight: .semibold))
                        .foregroundStyle(ChalkTheme.ink)
                        .fixedSize(horizontal: false, vertical: true)
                    if !subtitle.isEmpty {
                        Text(subtitle)
                            .font(.system(size: hero ? 12 : 10.5))
                            .foregroundStyle(ChalkTheme.muted)
                            .lineSpacing(2)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                }
                Spacer(minLength: 0)
            }
            .padding(.bottom, hero ? 15 : 9)

            if rows.isEmpty {
                HStack(alignment: .top, spacing: 10) {
                    Image(systemName: kind == "agenda" ? "sun.max" : "sparkles")
                        .font(.system(size: 15))
                        .foregroundStyle(ChalkTheme.accent(accent).opacity(0.85))
                        .padding(.top, 1)
                    Text(emptyCopy)
                        .font(.system(size: 12.5))
                        .foregroundStyle(ChalkTheme.muted)
                        .lineSpacing(2)
                        .fixedSize(horizontal: false, vertical: true)
                }
                .padding(.vertical, 8)
            } else if LiveCardBody.handles(kind) {
                LiveCardBody(kind: kind, rows: rows, accent: accent, hero: hero, onAction: onAction)
            } else {
                PanelRowsView(
                    rows: rows,
                    accent: accent,
                    compact: !hero,
                    onAction: onAction
                )
            }
        }
        .padding(hero ? 19 : 15)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(
            ZStack {
                RoundedRectangle(cornerRadius: 22, style: .continuous)
                    .fill(
                        LinearGradient(
                            colors: [ChalkTheme.panel, ChalkTheme.bg2],
                            startPoint: .topLeading,
                            endPoint: .bottomTrailing
                        )
                    )
                RoundedRectangle(cornerRadius: 22, style: .continuous)
                    .fill(
                        RadialGradient(
                            colors: [ChalkTheme.accent(accent).opacity(hero ? 0.13 : 0.09), .clear],
                            center: .topTrailing,
                            startRadius: 0,
                            endRadius: hero ? 340 : 220
                        )
                    )
            }
        )
        .overlay(
            RoundedRectangle(cornerRadius: 22, style: .continuous)
                .stroke(ChalkTheme.accent(accent).opacity(0.13), lineWidth: 1)
        )
    }

    private var icon: String {
        switch kind {
        case "agenda": return "calendar"
        case "focus": return "sparkles"
        case "tasks": return "checkmark.circle"
        case "note": return "note.text"
        case "stat": return "chart.bar.xaxis"
        case "links": return "link"
        case "idea": return "lightbulb"
        case "routine": return "clock"
        default: return "square.grid.2x2"
        }
    }
}

// MARK: - Preparing card

private struct PreparingCard: View {
    let failed: Bool
    let retry: () -> Void

    var body: some View {
        ChalkCard(padding: 18, cornerRadius: 22, accent: failed ? .coral : .mint) {
            VStack(alignment: .leading, spacing: 0) {
                HStack(spacing: 9) {
                    PreparingOrbit(failed: failed)
                }
                .padding(.bottom, 13)

                Text(failed ? "Couldn't prepare your briefing" : "Preparing your day")
                    .font(.chalkSerif(23, weight: .medium))
                    .foregroundStyle(ChalkTheme.ink)
                    .fixedSize(horizontal: false, vertical: true)
                    .padding(.bottom, 7)

                Text(failed ? "Your calendar is still here." : "Your calendar is ready.")
                    .font(.system(size: 12.5))
                    .foregroundStyle(ChalkTheme.muted)
                    .lineSpacing(2.8)
                    .fixedSize(horizontal: false, vertical: true)

                if !failed {
                    VStack(alignment: .leading, spacing: 7) {
                        SkeletonBar(width: 240, height: 8)
                        SkeletonBar(width: 200, height: 8)
                        SkeletonBar(width: 150, height: 8)
                    }
                    .padding(.vertical, 17)
                }

                Button(action: retry) {
                    HStack(spacing: 6) {
                        Image(systemName: "arrow.clockwise")
                            .font(.system(size: 10.5, weight: .semibold))
                        Text(failed ? "Try again" : "Refresh")
                            .font(.system(size: 12, weight: .semibold))
                    }
                    .foregroundStyle(ChalkTheme.inkSoft)
                    .padding(.horizontal, 12)
                    .padding(.vertical, 8)
                    .background(ChalkTheme.panel2, in: Capsule())
                    .overlay(Capsule().stroke(ChalkTheme.line, lineWidth: 1))
                }
                .buttonStyle(ChalkPlainButtonStyle())
                .padding(.top, failed ? 16 : 2)
                .accessibilityLabel(failed ? "Try preparing today again" : "Refresh today")
            }
        }
    }
}

private struct PreparingOrbit: View {
    let failed: Bool
    @State private var spin = false

    var body: some View {
        ZStack {
            Circle()
                .stroke(failed ? ChalkTheme.coral.opacity(0.25) : ChalkTheme.mint.opacity(0.22), lineWidth: 1)
                .frame(width: 18, height: 18)
            ZStack {
                Circle()
                    .fill(failed ? ChalkTheme.coral : ChalkTheme.mint)
                    .frame(width: 4, height: 4)
                    .offset(y: -9)
            }
            .rotationEffect(.degrees(spin ? 360 : 0))
            .animation(
                .linear(duration: failed ? 5 : 2.4).repeatForever(autoreverses: false),
                value: spin
            )
        }
        .frame(width: 18, height: 18)
        .onAppear { spin = true }
        .accessibilityHidden(true)
    }
}
