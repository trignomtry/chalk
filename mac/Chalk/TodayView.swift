import AppKit
import SwiftUI

struct TodayView: View {
    @EnvironmentObject private var store: AppStore

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 0) {
                if let data = store.today {
                    header(data)
                    content(data)
                        .padding(.top, 34)
                } else if let error = store.todayError {
                    errorState(error)
                } else {
                    loadingState
                }
            }
            .frame(maxWidth: 1160, alignment: .leading)
            .padding(.horizontal, 46)
            .padding(.top, 40)
            .padding(.bottom, 84)
            .frame(maxWidth: .infinity)
        }
        .background(TodayBackground())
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

    private func header(_ data: TodayData) -> some View {
        let status = statusLine(data)
        let events = (data.agenda ?? []).filter { !($0.startTime == nil && ["task", "reminder", "deadline", "assignment"].contains($0.kind ?? "")) }.count
        let facts = data.memoryFacts ?? 0
        let dateLabel = data.dateLabel?.nilIfEmpty
            ?? ChalkFormat.longDate(data.date).nilIfEmpty
            ?? Date().formatted(.dateTime.weekday(.wide).month(.wide).day())

        return HStack(alignment: .top, spacing: 28) {
            VStack(alignment: .leading, spacing: 0) {
                EyebrowText(text: dateLabel)
                    .padding(.bottom, 13)

                Text(ChalkFormat.greeting(data.greeting, name: data.name))
                    .font(.chalkSerif(54, weight: .medium))
                    .tracking(-1.9)
                    .lineSpacing(-2)
                    .foregroundStyle(ChalkTheme.ink)
                    .fixedSize(horizontal: false, vertical: true)
                    .padding(.bottom, 15)

                if let summary = data.view?.summary?.nilIfEmpty {
                    Text(summary)
                        .font(.chalkSans(15))
                        .lineSpacing(4)
                        .foregroundStyle(ChalkTheme.inkSoft)
                        .frame(maxWidth: 640, alignment: .leading)
                        .fixedSize(horizontal: false, vertical: true)
                }

                HStack(spacing: 10) {
                    HStack(spacing: 7) {
                        if status.busy {
                            PulseDot(color: status.color)
                        } else {
                            StatusDot(color: status.color, size: 6, glowing: status.ready)
                        }
                        Text(status.text)
                            .font(.chalkSans(11.5, weight: .semibold))
                            .foregroundStyle(status.busy ? ChalkTheme.inkSoft : ChalkTheme.muted)
                    }
                    if events > 0 {
                        MetaDot()
                        Text("\(events) \(events == 1 ? "event" : "events")")
                            .font(.chalkSans(11.5))
                            .foregroundStyle(ChalkTheme.muted)
                    }
                    if facts > 0 {
                        MetaDot()
                        Button {
                            store.todaySheet = .memory(nil)
                        } label: {
                            Text("\(facts) \(facts == 1 ? "thing" : "things") remembered")
                                .font(.chalkSans(11.5))
                                .foregroundStyle(ChalkTheme.lilac)
                                .underline(true, color: ChalkTheme.lineStrong)
                        }
                        .buttonStyle(.plain)
                        .help("What Chalk remembers")
                    }
                    if let m = data.live?.focus?.todayMinutes, m > 0 {
                        MetaDot()
                        Text("\(m) min focused").font(.chalkSans(11.5)).foregroundStyle(ChalkTheme.muted)
                    }
                }
                .padding(.top, 19)
            }

            Spacer(minLength: 16)

            Button {
                Task { await store.refreshToday() }
            } label: {
                HStack(spacing: 7) {
                    if isGenerating(data) {
                        ChalkSpinner(size: 12)
                    } else {
                        Image(systemName: "arrow.clockwise")
                            .font(.system(size: 11.5, weight: .semibold))
                    }
                    Text(isGenerating(data) ? "Preparing…" : "Refresh")
                }
            }
            .buttonStyle(ChalkButtonStyle(.secondary, compact: true))
            .disabled(isGenerating(data))
            .padding(.top, 2)
        }
    }

    // MARK: - Content

    @ViewBuilder
    private func content(_ data: TodayData) -> some View {
        let widgets = data.view?.widgets ?? []
        let ready = data.ready == true && !widgets.isEmpty
        if ready {
            TodayWidgetGrid(widgets: widgets) { prompt in
                store.askInChat(prompt)
            }
        } else {
            let failed = data.view?.status == "failed"
            let agenda = data.agenda ?? []
            WeightedColumns(weights: [1.38, 1.0], spacing: 18) {
                AgendaFallbackCard(
                    dateLabel: ChalkFormat.longDate(data.date).nilIfEmpty ?? data.dateLabel ?? "Today",
                    agenda: agenda,
                    onAction: { prompt in store.askInChat(prompt) }
                )
                PreparingCard(failed: failed) {
                    Task { await store.refreshToday() }
                }
            }
        }
    }

    // MARK: - States

    private var loadingState: some View {
        VStack(alignment: .leading, spacing: 26) {
            VStack(alignment: .leading, spacing: 13) {
                RoundedRectangle(cornerRadius: 4).fill(ChalkTheme.panel3.opacity(0.65)).frame(width: 170, height: 9)
                RoundedRectangle(cornerRadius: 8).fill(ChalkTheme.panel2).frame(width: 520, height: 48)
                RoundedRectangle(cornerRadius: 6).fill(ChalkTheme.panel2).frame(width: 430, height: 14)
            }
            .redacted(reason: .placeholder)
            HStack(spacing: 18) {
                RoundedRectangle(cornerRadius: 22).fill(ChalkTheme.panel).frame(height: 360)
                RoundedRectangle(cornerRadius: 22).fill(ChalkTheme.panel).frame(height: 360)
            }
        }
        .padding(.top, 44)
        .opacity(0.7)
    }

    private func errorState(_ message: String) -> some View {
        VStack(alignment: .leading, spacing: 14) {
            Text("Couldn’t load Today")
                .font(.chalkSerif(44, weight: .semibold))
                .tracking(-1.5)
                .foregroundStyle(ChalkTheme.ink)
            Text(message)
                .font(.chalkSans(13))
                .foregroundStyle(ChalkTheme.muted)
                .frame(maxWidth: 500, alignment: .leading)
            Button("Try again") {
                Task { await store.loadToday(force: true) }
            }
            .buttonStyle(ChalkButtonStyle(.secondary))
        }
        .padding(.top, 80)
    }

    // MARK: - Status

    private struct StatusLine {
        let text: String
        let color: Color
        let busy: Bool
        let ready: Bool
    }

    private func isGenerating(_ data: TodayData) -> Bool {
        store.refreshingToday || data.view?.status == "generating"
    }

    private func statusLine(_ data: TodayData) -> StatusLine {
        let status = data.view?.status ?? ""
        if store.refreshingToday || status == "generating" {
            return StatusLine(text: "Preparing your briefing", color: ChalkTheme.sun, busy: true, ready: false)
        }
        if status == "preparing" {
            return StatusLine(text: "Chalk is shaping the rest of your day", color: ChalkTheme.sun, busy: true, ready: false)
        }
        if status == "failed" {
            return StatusLine(text: "Preparing a simpler view", color: ChalkTheme.coral, busy: false, ready: false)
        }
        if data.ready == true, let live = data.live {
            if live.suggestion?.kind == "changed", let b = live.briefingAt, b > 0 {
                return StatusLine(text: "Calendar changed since \(LiveFormat.time(b))", color: ChalkTheme.sun, busy: false, ready: false)
            }
            if let at = live.refreshedAt, at > 0 {
                let age = store.serverSeconds() - at
                return StatusLine(text: "Refreshed \(LiveFormat.ago(age))", color: age > 6 * 3600 ? ChalkTheme.sun : ChalkTheme.mint, busy: false, ready: age <= 6 * 3600)
            }
        }
        if data.ready == true, let readyAt = data.view?.readyAt, readyAt > 0 {
            return StatusLine(text: "Ready at \(ChalkFormat.shortTime(epoch: readyAt))", color: ChalkTheme.mint, busy: false, ready: true)
        }
        if data.ready == true {
            return StatusLine(text: "Your briefing is ready", color: ChalkTheme.mint, busy: false, ready: true)
        }
        return StatusLine(text: "Chalk is preparing your day", color: ChalkTheme.sun, busy: true, ready: false)
    }
}

private struct MetaDot: View {
    var body: some View {
        Circle()
            .fill(ChalkTheme.faint)
            .frame(width: 2, height: 2)
    }
}

// MARK: - Widget grid

private struct TodayWidgetGrid: View {
    let widgets: [TodayWidget]
    let onAction: (String) -> Void

    var body: some View {
        if widgets.count == 1 {
            TodayWidgetCard(widget: widgets[0], hero: true, onAction: onAction)
        } else {
            VStack(spacing: 18) {
                WeightedColumns(weights: [1.42, 1.0], spacing: 18) {
                    TodayWidgetCard(widget: widgets[0], hero: true, onAction: onAction)
                    VStack(spacing: 18) {
                        TodayWidgetCard(widget: widgets[1], hero: false, onAction: onAction)
                        if widgets.count > 2 {
                            TodayWidgetCard(widget: widgets[2], hero: false, onAction: onAction)
                        }
                    }
                }

                let rest = Array(widgets.dropFirst(3))
                if !rest.isEmpty {
                    let rowCount = (rest.count + 1) / 2
                    ForEach(0..<rowCount, id: \.self) { row in
                        let first = rest[row * 2]
                        if row * 2 + 1 < rest.count {
                            let second = rest[row * 2 + 1]
                            WeightedColumns(weights: [1, 1], spacing: 18) {
                                TodayWidgetCard(widget: first, hero: false, onAction: onAction)
                                TodayWidgetCard(widget: second, hero: false, onAction: onAction)
                            }
                        } else {
                            TodayWidgetCard(widget: first, hero: false, onAction: onAction)
                        }
                    }
                }
            }
        }
    }
}

private struct TodayWidgetCard: View {
    let widget: TodayWidget
    let hero: Bool
    let onAction: (String) -> Void

    private var accent: ChalkAccent { widget.resolvedAccent }
    private var rows: [CardRow] { widget.rows ?? [] }
    private var title: String {
        widget.title?.nilIfEmpty ?? ChalkFormat.titleCase(widget.kind).nilIfEmpty ?? "Today"
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(alignment: .top, spacing: 12) {
                IconBadge(
                    symbol: ChalkFormat.widgetSymbol(widget.kind),
                    accent: accent,
                    size: hero ? 34 : 32
                )
                VStack(alignment: .leading, spacing: 5) {
                    Text(title)
                        .font(.chalkSerif(hero ? 27 : 21, weight: .semibold))
                        .tracking(-0.7)
                        .foregroundStyle(ChalkTheme.ink)
                        .fixedSize(horizontal: false, vertical: true)
                    if let subtitle = widget.subtitle?.nilIfEmpty {
                        Text(subtitle)
                            .font(.chalkSans(11.5))
                            .lineSpacing(2)
                            .foregroundStyle(ChalkTheme.muted)
                            .lineLimit(2)
                    }
                }
            }
            .padding(.bottom, 16)

            if rows.isEmpty {
                VStack(alignment: .leading, spacing: 7) {
                    Spacer(minLength: 0)
                    Text("Nothing here yet.")
                        .font(.chalkSans(12.5))
                        .foregroundStyle(ChalkTheme.muted)
                    Spacer(minLength: 0)
                }
            } else if LiveCardBody.handles(widget.kind) {
                LiveCardBody(widget: widget, hero: hero, onAction: onAction)
            } else {
                CardRowsView(rows: rows, accent: accent, emphasized: hero, onAction: onAction)
            }
            Spacer(minLength: 0)
        }
        .padding(hero ? 28 : 22)
        .padding(.bottom, hero ? 0 : 2)
        .frame(maxWidth: .infinity, minHeight: hero ? 380 : 205, alignment: .topLeading)
        .background(ChalkCardSurface(accent: accent, cornerRadius: 22))
    }
}

// MARK: - Fallback cards

private struct AgendaFallbackCard: View {
    let dateLabel: String
    let agenda: [AgendaItem]
    let onAction: (String) -> Void

    private var rows: [CardRow] {
        agenda.map { item in
            let detailParts = [ChalkFormat.titleCase(item.kind).nilIfEmpty, item.location?.nilIfEmpty].compactMap { $0 }
            return CardRow(
                kind: "agenda",
                text: item.title ?? "Untitled",
                value: item.startTime,
                detail: detailParts.joined(separator: " · ").nilIfEmpty,
                url: nil,
                done: item.completed,
                progress: nil,
                action: nil,
                id: item.id,
                ref: "event"
            )
        }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(alignment: .top, spacing: 12) {
                IconBadge(symbol: "clock", accent: .mint, size: 34)
                VStack(alignment: .leading, spacing: 5) {
                    Text("Your day")
                        .font(.chalkSerif(27, weight: .semibold))
                        .tracking(-0.7)
                        .foregroundStyle(ChalkTheme.ink)
                    Text(dateLabel)
                        .font(.chalkSans(11.5))
                        .foregroundStyle(ChalkTheme.muted)
                }
            }
            .padding(.bottom, 16)

            if rows.isEmpty {
                VStack(alignment: .leading, spacing: 10) {
                    Spacer(minLength: 20)
                    Image(systemName: "sun.max")
                        .font(.system(size: 20, weight: .medium))
                        .foregroundStyle(ChalkTheme.sun)
                        .frame(width: 38, height: 38)
                        .background(ChalkTheme.sunSoft)
                        .clipShape(RoundedRectangle(cornerRadius: 12, style: .continuous))
                    Text("Nothing scheduled")
                        .font(.chalkSerif(22, weight: .semibold))
                        .foregroundStyle(ChalkTheme.ink)
                    Text("Ask Chalk to add something.")
                        .font(.chalkSans(12.5))
                        .lineSpacing(2)
                        .foregroundStyle(ChalkTheme.muted)
                        .frame(maxWidth: 340, alignment: .leading)
                    Spacer(minLength: 16)
                }
            } else {
                CardRowsView(rows: rows, accent: .mint, emphasized: true, onAction: onAction)
            }
            Spacer(minLength: 0)
        }
        .padding(28)
        .frame(maxWidth: .infinity, minHeight: 340, alignment: .topLeading)
        .background(ChalkCardSurface(accent: .mint, cornerRadius: 22))
    }
}

private struct PreparingCard: View {
    let failed: Bool
    let refresh: () -> Void
    @State private var pulse = false

    private var accent: ChalkAccent { failed ? .coral : .mint }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            Spacer(minLength: 0)

            ZStack {
                Circle()
                    .strokeBorder(accent.color.opacity(0.28), lineWidth: 1)
                Circle()
                    .strokeBorder(accent.color.opacity(0.13), lineWidth: 1)
                    .padding(8)
                Circle()
                    .fill(accent.color)
                    .frame(width: 7, height: 7)
                    .shadow(color: accent.color.opacity(0.6), radius: 12)
                    .scaleEffect(pulse ? 1.1 : 0.88)
                    .opacity(pulse ? 1 : 0.6)
                    .animation(.easeInOut(duration: 2.1).repeatForever(autoreverses: true), value: pulse)
            }
            .frame(width: 52, height: 52)
            .padding(.bottom, 22)
            .onAppear { pulse = true }

            Text(failed ? "Couldn’t prepare your briefing" : "Preparing your day")
                .font(.chalkSerif(27, weight: .semibold))
                .tracking(-0.7)
                .foregroundStyle(ChalkTheme.ink)
                .fixedSize(horizontal: false, vertical: true)
                .padding(.bottom, 10)

            Text(failed ? "Your calendar is still here." : "Your calendar is ready.")
                .font(.chalkSans(13))
                .lineSpacing(4)
                .foregroundStyle(ChalkTheme.inkSoft)
                .fixedSize(horizontal: false, vertical: true)
                .frame(maxWidth: 360, alignment: .leading)

            VStack(alignment: .leading, spacing: 7) {
                ForEach(0..<3, id: \.self) { index in
                    Capsule()
                        .fill(ChalkTheme.panel3)
                        .frame(width: index == 0 ? 260 : index == 1 ? 210 : 150, height: 7)
                        .opacity(pulse ? 0.82 : 0.42)
                        .animation(
                            .easeInOut(duration: 1.9)
                                .repeatForever(autoreverses: true)
                                .delay(Double(index) * 0.12),
                            value: pulse
                        )
                }
            }
            .padding(.vertical, 22)

            Button {
                refresh()
            } label: {
                Label(failed ? "Try again" : "Refresh", systemImage: "arrow.clockwise")
            }
            .buttonStyle(ChalkButtonStyle(.secondary, compact: true))

            Spacer(minLength: 0)
        }
        .padding(30)
        .frame(maxWidth: .infinity, minHeight: 340, alignment: .topLeading)
        .background(
            ZStack {
                ChalkCardSurface(accent: accent, cornerRadius: 22)
                RadialGradient(
                    colors: [accent.color.opacity(0.07), .clear],
                    center: .topTrailing,
                    startRadius: 10,
                    endRadius: 360
                )
            }
        )
    }
}

// MARK: - Background

private struct TodayBackground: View {
    var body: some View {
        ZStack {
            ChalkTheme.bg
            RadialGradient(
                colors: [ChalkTheme.mint.opacity(0.045), .clear],
                center: UnitPoint(x: 0.74, y: -0.12),
                startRadius: 10,
                endRadius: 720
            )
            RadialGradient(
                colors: [ChalkTheme.lilac.opacity(0.022), .clear],
                center: UnitPoint(x: 0.08, y: 1.08),
                startRadius: 10,
                endRadius: 620
            )
        }
        .ignoresSafeArea()
    }
}
