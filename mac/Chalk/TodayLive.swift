import AppKit
import SwiftUI

// Today, made actionable: live card bodies (agenda + next up, the one thing + focus timer,
// tasks, memory in context) and the sheets behind them. The server derives all of it from real
// data on each /api/today, so these views draw it and send changes back through AppStore.

/// What replaces the generic rows inside a Today card when its data is live.
struct LiveCardBody: View {
    let widget: TodayWidget
    let hero: Bool
    let onAction: (String) -> Void
    @EnvironmentObject private var store: AppStore

    static func handles(_ kind: String?) -> Bool {
        ["agenda", "tasks", "memory", "focus"].contains(kind ?? "")
    }

    var body: some View {
        switch widget.kind ?? "" {
        case "agenda": LiveAgenda(widget: widget, hero: hero, onAction: onAction)
        case "tasks": LiveTasks(widget: widget)
        case "memory": LiveMemory(widget: widget)
        default: LiveFocusCard(widget: widget)
        }
    }
}

private struct SoftButton: View {
    let title: String
    var symbol: String?
    var accent: ChalkAccent = .mint
    let action: () -> Void
    var body: some View {
        Button(action: action) {
            HStack(spacing: 6) {
                if let symbol { Image(systemName: symbol).font(.system(size: 10.5, weight: .semibold)) }
                Text(title)
            }
        }
        .buttonStyle(ChalkButtonStyle(.accent(accent), compact: true))
    }
}

private struct CheckBox: View {
    let done: Bool
    var accent: Color = ChalkTheme.sun
    var body: some View {
        ZStack {
            RoundedRectangle(cornerRadius: 5, style: .continuous).fill(done ? accent : .clear)
            RoundedRectangle(cornerRadius: 5, style: .continuous)
                .strokeBorder(done ? accent : ChalkTheme.lineStrong, lineWidth: 1.4)
            if done {
                Image(systemName: "checkmark").font(.system(size: 9, weight: .bold)).foregroundStyle(ChalkTheme.bg)
            }
        }
        .frame(width: 17, height: 17)
    }
}

// MARK: - Agenda + next up

private struct LiveAgenda: View {
    let widget: TodayWidget
    let hero: Bool
    let onAction: (String) -> Void
    @EnvironmentObject private var store: AppStore
    @State private var prepOpen = false

    var body: some View {
        let live = store.today?.live
        VStack(alignment: .leading, spacing: 0) {
            if let next = live?.next { nextUp(next) }
            if let s = live?.suggestion { suggestion(s) }
            let rows = (widget.rows ?? []).filter { $0.resolvedKind == "agenda" }
            let rest = (widget.rows ?? []).filter { $0.resolvedKind != "agenda" }
            VStack(spacing: 0) {
                ForEach(Array(rows.enumerated()), id: \.offset) { _, row in
                    agendaRow(row, isNext: row.id != nil && row.id == live?.next?.id)
                }
            }
            if !rest.isEmpty {
                CardRowsView(rows: rest, accent: .mint, emphasized: hero, onAction: onAction)
                    .padding(.top, 8)
            }
        }
    }

    private func agendaRow(_ row: CardRow, isNext: Bool) -> some View {
        Button {
            if let id = row.id { store.todaySheet = .event(id) }
        } label: {
            HStack(alignment: .firstTextBaseline, spacing: 14) {
                Text(row.value?.nilIfEmpty.map { LiveFormat.clock($0) } ?? "All day")
                    .font(.chalkSans(11.5, weight: .medium))
                    .foregroundStyle(ChalkTheme.mint)
                    .frame(width: 74, alignment: .leading)
                VStack(alignment: .leading, spacing: 2) {
                    Text(row.text ?? "")
                        .font(.chalkSans(hero ? 15.5 : 13.5, weight: isNext ? .semibold : .regular))
                        .foregroundStyle(row.done == true ? ChalkTheme.muted : ChalkTheme.ink)
                        .strikethrough(row.done == true)
                    if let d = row.detail?.nilIfEmpty {
                        Text(d).font(.chalkSans(12)).foregroundStyle(ChalkTheme.muted)
                    }
                }
                Spacer(minLength: 0)
                Image(systemName: "pencil").font(.system(size: 11)).foregroundStyle(ChalkTheme.faint)
            }
            .padding(.vertical, 9)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityHint("Opens details to edit")
    }

    private func nextUp(_ n: LiveNext) -> some View {
        VStack(alignment: .leading, spacing: 0) {
            Button {
                withAnimation(.easeOut(duration: 0.18)) { prepOpen.toggle() }
            } label: {
                HStack(alignment: .firstTextBaseline, spacing: 10) {
                    Text(n.inProgress == true ? "NOW" : "NEXT")
                        .font(.chalkSans(10, weight: .bold)).tracking(1.2)
                        .foregroundStyle(ChalkTheme.mint)
                    Text(n.title ?? "").font(.chalkSerif(17, weight: .semibold)).foregroundStyle(ChalkTheme.ink)
                    Spacer(minLength: 8)
                    TimelineView(.periodic(from: .now, by: 1)) { ctx in
                        Text(whenText(n, at: ctx.date)).font(.chalkSans(12)).foregroundStyle(ChalkTheme.muted)
                    }
                    Image(systemName: "chevron.down").font(.system(size: 10, weight: .semibold))
                        .foregroundStyle(ChalkTheme.muted).rotationEffect(.degrees(prepOpen ? 180 : 0))
                }
                .padding(.horizontal, 14).padding(.vertical, 12)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)

            if prepOpen {
                VStack(alignment: .leading, spacing: 8) {
                    if (n.prep ?? []).isEmpty {
                        Text("Nothing to prepare. You are set.").font(.chalkSans(12.5)).foregroundStyle(ChalkTheme.muted)
                    }
                    ForEach(n.prep ?? [], id: \.key) { p in prepRow(p, eventId: n.id ?? "") }
                    SoftButton(title: "Open details", symbol: "pencil") {
                        if let id = n.id { store.todaySheet = .event(id) }
                    }
                }
                .padding(.horizontal, 14).padding(.bottom, 12)
            }
        }
        .background(RoundedRectangle(cornerRadius: 14, style: .continuous).fill(ChalkTheme.mintSoft))
        .overlay(RoundedRectangle(cornerRadius: 14, style: .continuous).strokeBorder(ChalkTheme.line))
        .padding(.bottom, 12)
    }

    private func whenText(_ n: LiveNext, at date: Date) -> String {
        if n.inProgress == true {
            return n.endTime.map { "until \(LiveFormat.clock($0))" } ?? "in progress"
        }
        let left = (n.startsAt ?? 0) - store.serverSeconds(at: date)
        return left > 30 ? "in \(LiveFormat.duration(left))" : "starting now"
    }

    @ViewBuilder
    private func prepRow(_ p: LivePrep, eventId: String) -> some View {
        HStack(spacing: 9) {
            if p.kind == "subtask" {
                Button {
                    if let sid = p.id { Task { await store.toggleSubtask(event: eventId, subtask: sid) } }
                } label: { CheckBox(done: p.done == true, accent: ChalkTheme.mint) }
                    .buttonStyle(.plain)
            } else {
                Text(tag(p.kind))
                    .font(.chalkSans(9.5, weight: .bold)).tracking(0.8)
                    .foregroundStyle(p.kind == "memory" ? ChalkTheme.lilac : ChalkTheme.muted)
                    .padding(.horizontal, 6).padding(.vertical, 2)
                    .background(RoundedRectangle(cornerRadius: 6).fill(p.kind == "memory" ? ChalkTheme.lilacSoft : ChalkTheme.panel3))
            }
            Text(p.text ?? "").font(.chalkSans(13)).foregroundStyle(ChalkTheme.inkSoft)
        }
    }

    private func tag(_ kind: String?) -> String {
        switch kind {
        case "reminder": return "REMINDER"
        case "location": return "WHERE"
        case "note": return "NOTE"
        case "memory": return "REMEMBER"
        default: return ""
        }
    }

    private func suggestion(_ s: LiveSuggestion) -> some View {
        HStack(spacing: 10) {
            Text(s.text ?? "").font(.chalkSans(13)).foregroundStyle(ChalkTheme.inkSoft)
            Spacer(minLength: 8)
            SoftButton(title: s.actionLabel ?? "Adjust", accent: .mint) { run(s) }
        }
        .padding(.horizontal, 14).padding(.vertical, 10)
        .overlay(RoundedRectangle(cornerRadius: 12, style: .continuous)
            .strokeBorder(ChalkTheme.lineStrong, style: StrokeStyle(lineWidth: 1, dash: [4, 3])))
        .padding(.bottom, 12)
    }

    private func run(_ s: LiveSuggestion) {
        guard let a = s.action else { return }
        switch a.type {
        case "ask": if let p = a.prompt { onAction(p) }
        case "refresh": Task { await store.refreshToday() }
        case "shortenFocus":
            if let b = a.blockId, let m = a.plannedMinutes { Task { await store.focusPatch(b, body: ["plannedMinutes": m]) } }
        default: break
        }
    }
}

// MARK: - Tasks

private struct LiveTasks: View {
    let widget: TodayWidget
    @EnvironmentObject private var store: AppStore

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            ForEach(Array((widget.rows ?? []).enumerated()), id: \.offset) { _, row in
                HStack(alignment: .center, spacing: 10) {
                    Button {
                        if let id = row.id { Task { await store.toggleTask(id, done: row.done != true) } }
                    } label: { CheckBox(done: row.done == true) }
                        .buttonStyle(.plain)
                        .accessibilityLabel(row.done == true ? "Mark not done" : "Mark done")
                    Button {
                        if let id = row.id { store.todaySheet = .event(id) }
                    } label: {
                        VStack(alignment: .leading, spacing: 1) {
                            Text(row.text ?? "").font(.chalkSans(13.5))
                                .foregroundStyle(row.done == true ? ChalkTheme.muted : ChalkTheme.inkSoft)
                                .strikethrough(row.done == true)
                            if let d = row.detail?.nilIfEmpty {
                                Text(d).font(.chalkSans(11.5)).foregroundStyle(ChalkTheme.coral)
                            }
                        }
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                }
                .padding(.vertical, 6)
            }
        }
    }
}

// MARK: - Memory in context

private struct LiveMemory: View {
    let widget: TodayWidget
    @EnvironmentObject private var store: AppStore
    @State private var open: Set<String> = []

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            ForEach(Array((widget.rows ?? []).enumerated()), id: \.offset) { i, row in
                VStack(alignment: .leading, spacing: 7) {
                    Button {
                        guard let id = row.id else { return }
                        if open.contains(id) { open.remove(id) } else { open.insert(id) }
                    } label: {
                        VStack(alignment: .leading, spacing: 3) {
                            Text(row.text ?? "").font(.chalkSans(13.5)).foregroundStyle(ChalkTheme.ink)
                                .multilineTextAlignment(.leading)
                            if let why = row.detail?.nilIfEmpty {
                                Text(why).font(.chalkSans(11.5)).foregroundStyle(ChalkTheme.lilac)
                            }
                        }
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    if let id = row.id, open.contains(id) {
                        HStack(spacing: 8) {
                            if let l = row.learned?.nilIfEmpty {
                                Text(l).font(.chalkSans(11.5)).foregroundStyle(ChalkTheme.muted)
                            }
                            Spacer(minLength: 0)
                            SoftButton(title: "Correct", accent: .lilac) { store.todaySheet = .memory(id) }
                            SoftButton(title: "Everything I remember", accent: .lilac) { store.todaySheet = .memory(nil) }
                        }
                    }
                }
                .padding(.vertical, 8)
                if i < (widget.rows ?? []).count - 1 { Divider().overlay(ChalkTheme.line) }
            }
        }
    }
}

// MARK: - The one thing + focus timer

private struct LiveFocusCard: View {
    let widget: TodayWidget
    @EnvironmentObject private var store: AppStore
    @AppStorage("chalk.focusMinutes") private var minutes = 25
    @State private var finishing = false
    @State private var stepDraft = ""

    var body: some View {
        let live = store.today?.live
        if let block = live?.focus?.active {
            active(block)
        } else if let one = live?.one {
            idle(one)
        } else {
            CardRowsView(rows: widget.rows ?? [], accent: .coral, emphasized: false)
        }
    }

    private func idle(_ one: LiveOne) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            if let p = one.progress {
                VStack(alignment: .leading, spacing: 6) {
                    HStack {
                        Text(one.progressLabel ?? "Progress").font(.chalkSans(12.5)).foregroundStyle(ChalkTheme.inkSoft)
                        Spacer()
                        Text("\(Int((p * 100).rounded()))%").font(.chalkSans(12.5, weight: .semibold)).foregroundStyle(ChalkTheme.coral)
                    }
                    ProgressBar(value: p, color: ChalkTheme.coral)
                }
            }
            Text(one.why ?? "").font(.chalkSans(13)).foregroundStyle(ChalkTheme.muted)
            if let m = one.focusedMinutes, m > 0 {
                Text("Focused today: \(m) min").font(.chalkSans(12)).foregroundStyle(ChalkTheme.muted)
            }
            Button {
                Task { await store.startFocus(minutes: minutes) }
            } label: {
                HStack { Text("Start a focus block"); Spacer(); Image(systemName: "arrow.right") }
            }
            .buttonStyle(ChalkButtonStyle(.accent(.coral)))
            HStack(spacing: 6) {
                Text("Minutes").font(.chalkSans(11.5)).foregroundStyle(ChalkTheme.muted)
                ForEach([15, 25, 50], id: \.self) { m in
                    Button("\(m)") { minutes = m }
                        .buttonStyle(.plain)
                        .font(.chalkSans(11.5, weight: .medium))
                        .foregroundStyle(minutes == m ? ChalkTheme.coral : ChalkTheme.inkSoft)
                        .padding(.horizontal, 10).padding(.vertical, 3)
                        .background(Capsule().fill(minutes == m ? ChalkTheme.coralSoft : .clear))
                        .overlay(Capsule().strokeBorder(minutes == m ? ChalkTheme.coral : ChalkTheme.lineStrong))
                }
                Spacer()
                Button("Change") { store.todaySheet = .chooser }
                    .buttonStyle(.plain).font(.chalkSans(11.5)).foregroundStyle(ChalkTheme.muted)
            }
        }
    }

    private func active(_ b: FocusBlock) -> some View {
        VStack(alignment: .leading, spacing: 12) {
            TimelineView(.periodic(from: .now, by: 1)) { ctx in
                let drift = b.running == true ? ctx.date.timeIntervalSince(store.todayLoadedAt) : 0
                let remaining = (b.remainingSecs ?? 0) - drift
                HStack(alignment: .firstTextBaseline, spacing: 8) {
                    Text((remaining < 0 ? "+" : "") + LiveFormat.mmss(remaining))
                        .font(.chalkSerif(52, weight: .medium)).monospacedDigit()
                        .foregroundStyle(remaining < 0 ? ChalkTheme.sun : ChalkTheme.coral)
                    Text((remaining < 0 ? "over" : "left") + (b.running == true ? "" : " · paused"))
                        .font(.chalkSans(12)).foregroundStyle(ChalkTheme.muted)
                }
            }
            let pct = b.progress ?? 0
            VStack(alignment: .leading, spacing: 6) {
                HStack {
                    Text((b.stepsTotal ?? 0) > 0 ? "\(b.stepsDone ?? 0) of \(b.stepsTotal ?? 0) steps" : "\(b.plannedMinutes ?? 0) min block")
                        .font(.chalkSans(12.5)).foregroundStyle(ChalkTheme.inkSoft)
                    Spacer()
                    Text("\(Int((pct * 100).rounded()))%").font(.chalkSans(12.5, weight: .semibold)).foregroundStyle(ChalkTheme.coral)
                }
                ProgressBar(value: pct, color: ChalkTheme.coral)
            }
            ForEach(b.steps ?? []) { step in
                Button {
                    Task { await store.focusPatch(b.id, body: ["toggleStep": step.id]) }
                } label: {
                    HStack(spacing: 9) {
                        CheckBox(done: step.done == true)
                        Text(step.text ?? "").font(.chalkSans(13.5))
                            .foregroundStyle(step.done == true ? ChalkTheme.muted : ChalkTheme.inkSoft)
                            .strikethrough(step.done == true)
                        Spacer(minLength: 0)
                    }
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
            }
            HStack(spacing: 8) {
                TextField("Add a step", text: $stepDraft)
                    .textFieldStyle(.plain).chalkField()
                    .onSubmit { addStep(b) }
                SoftButton(title: "Add", accent: .coral) { addStep(b) }
            }
            if finishing {
                HStack(spacing: 8) {
                    Text("Mark “\(b.title ?? "this")” done too?").font(.chalkSans(12.5)).foregroundStyle(ChalkTheme.inkSoft)
                    Spacer(minLength: 0)
                    Button("Yes, done") { finish(b, task: true) }.buttonStyle(ChalkButtonStyle(.primary, compact: true))
                    Button("Just end the block") { finish(b, task: false) }.buttonStyle(ChalkButtonStyle(.secondary, compact: true))
                }
            } else {
                HStack(spacing: 8) {
                    Button {
                        Task { await store.focusCommand(b.id, b.running == true ? "pause" : "resume") }
                    } label: {
                        Label(b.running == true ? "Pause" : "Resume", systemImage: b.running == true ? "pause.fill" : "play.fill")
                    }
                    .buttonStyle(ChalkButtonStyle(.secondary, compact: true))
                    Button("+5 min") { Task { await store.focusPatch(b.id, body: ["addMinutes": 5]) } }
                        .buttonStyle(ChalkButtonStyle(.ghost, compact: true))
                    Button("Finish") {
                        if ["task", "event", "goal"].contains(b.source ?? "") { finishing = true }
                        else { finish(b, task: false) }
                    }
                    .buttonStyle(ChalkButtonStyle(.primary, compact: true))
                    Spacer(minLength: 0)
                    Button {
                        Task { await store.focusCommand(b.id, "cancel") }
                    } label: { Image(systemName: "xmark") }
                        .buttonStyle(ChalkButtonStyle(.ghost, compact: true))
                        .accessibilityLabel("Cancel block")
                }
            }
        }
    }

    private func addStep(_ b: FocusBlock) {
        let t = stepDraft.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !t.isEmpty else { return }
        stepDraft = ""
        Task { await store.focusPatch(b.id, body: ["addStep": t]) }
    }

    private func finish(_ b: FocusBlock, task: Bool) {
        finishing = false
        Task { await store.focusCommand(b.id, "complete", body: ["completeTask": task]) }
    }
}

struct ProgressBar: View {
    let value: Double
    var color: Color = ChalkTheme.mint
    var body: some View {
        GeometryReader { geo in
            ZStack(alignment: .leading) {
                Capsule().fill(ChalkTheme.panel3)
                Capsule().fill(color).frame(width: max(4, geo.size.width * min(1, max(0, value))))
            }
        }
        .frame(height: 5)
    }
}

// MARK: - Sheets

struct TodaySheetView: View {
    let sheet: TodaySheet
    @EnvironmentObject private var store: AppStore

    var body: some View {
        switch sheet {
        case .event(let id): EventEditorSheet(eventId: id)
        case .memory(let id): MemorySheet(editing: id)
        case .chooser: OneThingChooser()
        }
    }
}

private struct SheetHeader: View {
    let eyebrow: String
    let title: String
    let subtitle: String
    @EnvironmentObject private var store: AppStore
    var body: some View {
        HStack(alignment: .top) {
            VStack(alignment: .leading, spacing: 5) {
                Text(title).font(.chalkSerif(27, weight: .semibold)).foregroundStyle(ChalkTheme.ink)
            }
            Spacer()
            Button { store.todaySheet = nil } label: { Image(systemName: "xmark") }
                .buttonStyle(ChalkButtonStyle(.ghost, compact: true))
                .keyboardShortcut(.cancelAction)
                .accessibilityLabel("Close")
        }
    }
}

private struct EventEditorSheet: View {
    let eventId: String
    @EnvironmentObject private var store: AppStore
    @State private var loaded = false
    @State private var title = ""
    @State private var date = Date()
    @State private var hasStart = false
    @State private var start = Date()
    @State private var hasEnd = false
    @State private var end = Date()
    @State private var kind = "event"
    @State private var location = ""
    @State private var notes = ""
    @State private var reminder = ""
    @State private var completed = false
    @State private var error = ""
    @State private var force = false
    @State private var armedDelete = false
    @State private var original: AgendaItem?

    private let kinds = ["event", "appointment", "task", "reminder", "deadline", "personal", "travel", "other"]
    private static let day: DateFormatter = {
        let f = DateFormatter(); f.dateFormat = "yyyy-MM-dd"; f.locale = Locale(identifier: "en_US_POSIX"); return f
    }()
    private static let hm: DateFormatter = {
        let f = DateFormatter(); f.dateFormat = "HH:mm"; f.locale = Locale(identifier: "en_US_POSIX"); return f
    }()

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            SheetHeader(eyebrow: "", title: "Edit", subtitle: "")
            ScrollView {
                VStack(alignment: .leading, spacing: 12) {
                    TextField("Title", text: $title).textFieldStyle(.plain).chalkField()
                    HStack {
                        DatePicker("Date", selection: $date, displayedComponents: .date).labelsHidden()
                        Toggle("Starts", isOn: $hasStart).toggleStyle(.checkbox)
                        if hasStart { DatePicker("", selection: $start, displayedComponents: .hourAndMinute).labelsHidden() }
                        Toggle("Ends", isOn: $hasEnd).toggleStyle(.checkbox)
                        if hasEnd { DatePicker("", selection: $end, displayedComponents: .hourAndMinute).labelsHidden() }
                    }
                    HStack {
                        Picker("Kind", selection: $kind) { ForEach(kinds, id: \.self) { Text($0.capitalized).tag($0) } }
                            .frame(maxWidth: 200)
                        TextField("Reminder, minutes before", text: $reminder).textFieldStyle(.plain).chalkField()
                    }
                    TextField("Where", text: $location).textFieldStyle(.plain).chalkField()
                    TextField("Notes", text: $notes, axis: .vertical).lineLimit(3...6).textFieldStyle(.plain).chalkField()
                    if let subs = original?.subtasks, !subs.isEmpty {
                        VStack(alignment: .leading, spacing: 7) {
                            Text("Steps").font(.chalkSans(11.5)).foregroundStyle(ChalkTheme.muted)
                            ForEach(subs) { s in
                                Button { Task { await store.toggleSubtask(event: eventId, subtask: s.id); reloadOriginal() } } label: {
                                    HStack(spacing: 9) {
                                        CheckBox(done: s.done == true)
                                        Text(s.text ?? "").font(.chalkSans(13.5)).foregroundStyle(ChalkTheme.inkSoft)
                                            .strikethrough(s.done == true)
                                    }
                                }.buttonStyle(.plain)
                            }
                        }
                    }
                    Toggle("Done", isOn: $completed).toggleStyle(.checkbox)
                    if !error.isEmpty { Text(error).font(.chalkSans(12)).foregroundStyle(ChalkTheme.coral) }
                }
            }
            HStack(spacing: 8) {
                Button(armedDelete ? "Delete for good?" : "Delete") {
                    if armedDelete { Task { await store.deleteEvent(eventId); store.todaySheet = nil } }
                    else {
                        armedDelete = true
                        DispatchQueue.main.asyncAfter(deadline: .now() + 3.5) { armedDelete = false }
                    }
                }.buttonStyle(ChalkButtonStyle(.danger, compact: true))
                Spacer()
                Button(isOne ? "Not the one thing" : "Make this the one thing") {
                    Task {
                        if isOne { await store.unpinOne() }
                        else { await store.pinOne(kind: isTask ? "task" : "event", id: eventId) }
                        store.todaySheet = nil
                    }
                }.buttonStyle(ChalkButtonStyle(.ghost, compact: true))
                Button("Ask Chalk") {
                    store.todaySheet = nil
                    store.askInChat("Tell me about “\(original?.title ?? title)” on \(original?.date ?? "") and what I should do to prepare.")
                }.buttonStyle(ChalkButtonStyle(.ghost, compact: true))
                Button(force ? "Save anyway" : "Save") { Task { await save() } }
                    .buttonStyle(ChalkButtonStyle(.primary, compact: true))
                    .keyboardShortcut(.defaultAction)
            }
        }
        .padding(26)
        .frame(width: 560, height: 560)
        .background(ChalkTheme.bg)
        .onAppear(perform: load)
    }

    private var isTask: Bool { ["task", "reminder", "deadline", "assignment"].contains(original?.kind ?? "") }
    private var isOne: Bool { store.today?.live?.one?.id == eventId && store.today?.live?.one?.pinned == true }

    private func reloadOriginal() {
        original = store.today?.agenda?.first { $0.id == eventId }
    }

    private func load() {
        guard !loaded else { return }
        guard let e = store.today?.agenda?.first(where: { $0.id == eventId }) else {
            store.todaySheet = nil
            store.showToast("That event is not on today anymore.", tone: .info)
            return
        }
        loaded = true
        original = e
        title = e.title ?? ""
        date = Self.day.date(from: e.date ?? "") ?? Date()
        if let s = e.startTime, let d = Self.hm.date(from: s) { hasStart = true; start = d }
        if let s = e.endTime, let d = Self.hm.date(from: s) { hasEnd = true; end = d }
        kind = e.kind ?? "event"
        location = e.location ?? ""
        notes = e.notes ?? ""
        reminder = e.reminderMinutes.map(String.init) ?? ""
        completed = e.completed == true
    }

    private func save() async {
        error = ""
        var body: [String: Any] = [
            "title": title.trimmingCharacters(in: .whitespacesAndNewlines),
            "date": Self.day.string(from: date),
            "startTime": hasStart ? Self.hm.string(from: start) : "",
            "endTime": hasEnd ? Self.hm.string(from: end) : "",
            "kind": kind,
            "location": location,
            "notes": notes,
            "completed": completed,
        ]
        let r = reminder.trimmingCharacters(in: .whitespaces)
        body["reminderMinutes"] = r.isEmpty ? NSNull() : (Int(r) ?? NSNull())
        if force { body["force"] = true }
        if let message = await store.saveEvent(eventId, fields: body) {
            error = message
            if message.lowercased().contains("overlap") || message.lowercased().contains("conflict") { force = true }
        } else {
            store.todaySheet = nil
            store.showToast("Saved", tone: .success)
        }
    }
}

private struct MemorySheet: View {
    let editing: String?
    @EnvironmentObject private var store: AppStore
    @State private var entries: [MemoryEntry] = []
    @State private var loading = true
    @State private var query = ""
    @State private var editId: String?
    @State private var draft = ""
    @State private var armed: String?

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            SheetHeader(eyebrow: "", title: "Memory", subtitle: "")
            TextField("Search memory", text: $query).textFieldStyle(.plain).chalkField()
            ScrollView {
                VStack(alignment: .leading, spacing: 8) {
                    let cues = store.today?.live?.cues ?? []
                    let cueIds = Set(cues.map(\.memoryId))
                    let shown = entries.filter(matches)
                    let relevant = shown.filter { cueIds.contains($0.id) }
                    if !relevant.isEmpty {
                        group("Relevant today", relevant, accent: ChalkTheme.lilac) { e in
                            cues.first { $0.memoryId == e.id }.map { "\($0.why ?? "") · \($0.learned ?? "")" }
                        }
                    }
                    let others = shown.filter { !cueIds.contains($0.id) }
                    ForEach(categories(others), id: \.0) { name, list in
                        group(name, list, accent: ChalkTheme.muted) { _ in nil }
                    }
                    if loading { ChalkSpinner(size: 14) }
                    else if shown.isEmpty { Text("Nothing yet.").font(.chalkSans(13)).foregroundStyle(ChalkTheme.muted) }
                }
            }
        }
        .padding(26)
        .frame(width: 620, height: 600)
        .background(ChalkTheme.bg)
        .task {
            entries = await store.loadMemoryEntries()
            loading = false
            if let id = editing, let e = entries.first(where: { $0.id == id }) { editId = id; draft = e.text ?? "" }
        }
    }

    private func matches(_ e: MemoryEntry) -> Bool {
        let q = query.lowercased().trimmingCharacters(in: .whitespaces)
        if q.isEmpty { return true }
        return "\(e.text ?? "") \((e.keywords ?? []).joined(separator: " "))".lowercased().contains(q)
    }

    private func categories(_ list: [MemoryEntry]) -> [(String, [MemoryEntry])] {
        let names = ["core": "About you", "subject": "Subjects", "episodic": "Things that happened", "working": "In progress", "project": "Projects"]
        var out: [(String, [MemoryEntry])] = []
        for (key, label) in names.sorted(by: { $0.value < $1.value }) {
            let l = list.filter { $0.category == key }
            if !l.isEmpty { out.append((label, l)) }
        }
        let rest = list.filter { !names.keys.contains($0.category ?? "") }
        if !rest.isEmpty { out.append(("Other", rest)) }
        return out
    }

    private func group(_ name: String, _ list: [MemoryEntry], accent: Color, why: @escaping (MemoryEntry) -> String?) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            Text(name.uppercased()).font(.chalkSans(10, weight: .bold)).tracking(1.1).foregroundStyle(accent).padding(.top, 8)
            ForEach(list) { e in row(e, why: why(e)) }
        }
    }

    private func row(_ e: MemoryEntry, why: String?) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            if editId == e.id {
                TextField("Memory", text: $draft, axis: .vertical).lineLimit(2...6).textFieldStyle(.plain).chalkField()
                HStack {
                    Button("Save") {
                        let t = draft.trimmingCharacters(in: .whitespacesAndNewlines)
                        guard !t.isEmpty else { store.showToast("A memory needs some text. Use Forget to remove it.", tone: .info); return }
                        Task {
                            if await store.correctMemory(e.id, text: t) {
                                if let i = entries.firstIndex(where: { $0.id == e.id }) { entries[i].text = t }
                                editId = nil
                            }
                        }
                    }.buttonStyle(ChalkButtonStyle(.primary, compact: true))
                    Button("Cancel") { editId = nil }.buttonStyle(ChalkButtonStyle(.ghost, compact: true))
                }
            } else {
                Text(e.text ?? "").font(.chalkSans(13.5)).foregroundStyle(ChalkTheme.ink)
                if let why, !why.isEmpty { Text(why).font(.chalkSans(11.5)).foregroundStyle(ChalkTheme.lilac) }
                HStack {
                    Button("Correct") { editId = e.id; draft = e.text ?? "" }.buttonStyle(ChalkButtonStyle(.ghost, compact: true))
                    Button(armed == e.id ? "Forget for good?" : "Forget") {
                        if armed == e.id {
                            Task { if await store.forgetMemory(e.id) { entries.removeAll { $0.id == e.id } } }
                        } else {
                            armed = e.id
                            DispatchQueue.main.asyncAfter(deadline: .now() + 3.5) { if armed == e.id { armed = nil } }
                        }
                    }.buttonStyle(ChalkButtonStyle(.danger, compact: true))
                }
            }
        }
        .padding(12)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(RoundedRectangle(cornerRadius: 12, style: .continuous).fill(ChalkTheme.panel))
        .overlay(RoundedRectangle(cornerRadius: 12, style: .continuous).strokeBorder(ChalkTheme.line))
    }
}

private struct OneThingChooser: View {
    @EnvironmentObject private var store: AppStore
    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            SheetHeader(eyebrow: "", title: "Top priority", subtitle: "")
            let open = (store.today?.live?.tasks ?? []).filter { $0.done != true }
            if open.isEmpty {
                Text("No open tasks. Ask Chalk to add one.").font(.chalkSans(13)).foregroundStyle(ChalkTheme.muted)
            }
            ScrollView {
                VStack(spacing: 8) {
                    ForEach(open) { t in
                        Button {
                            Task { await store.pinOne(kind: "task", id: t.id); store.todaySheet = nil }
                        } label: {
                            HStack {
                                Text(t.title ?? "").font(.chalkSans(13.5)).foregroundStyle(ChalkTheme.ink)
                                Spacer()
                                Text(t.overdue == true ? "Overdue" : (t.date ?? "")).font(.chalkSans(12)).foregroundStyle(ChalkTheme.muted)
                            }
                            .padding(12).contentShape(Rectangle())
                            .overlay(RoundedRectangle(cornerRadius: 12).strokeBorder(ChalkTheme.lineStrong))
                        }.buttonStyle(.plain)
                    }
                }
            }
            if store.today?.live?.one?.pinned == true {
                Button("Let Chalk choose") { Task { await store.unpinOne(); store.todaySheet = nil } }
                    .buttonStyle(ChalkButtonStyle(.ghost, compact: true))
            }
        }
        .padding(26)
        .frame(width: 480, height: 440)
        .background(ChalkTheme.bg)
    }
}
