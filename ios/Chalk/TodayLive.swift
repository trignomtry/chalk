import SwiftUI

// Today, made actionable on iPhone: live card bodies (agenda + next up, the one thing + focus
// timer, tasks, memory in context) and the sheets behind them. The server derives all of it
// from real data on every /api/today; these views draw it and send changes back via AppStore.

struct LiveCardBody: View {
    let kind: String
    let rows: [PanelRow]
    let accent: AccentName
    let hero: Bool
    let onAction: (String) -> Void

    static func handles(_ kind: String) -> Bool {
        ["agenda", "tasks", "memory", "focus"].contains(kind)
    }

    var body: some View {
        switch kind {
        case "agenda": LiveAgenda(rows: rows, hero: hero, onAction: onAction)
        case "tasks": LiveTasks(rows: rows)
        case "memory": LiveMemory(rows: rows)
        default: LiveFocusCard(rows: rows, accent: accent, hero: hero, onAction: onAction)
        }
    }
}

private struct Pill: View {
    let title: String
    var symbol: String?
    var color: Color = ChalkTheme.mint
    var filled = false
    let action: () -> Void
    var body: some View {
        Button(action: action) {
            HStack(spacing: 5) {
                if let symbol { Image(systemName: symbol).font(.system(size: 10.5, weight: .semibold)) }
                Text(title).font(.system(size: 12, weight: .semibold))
            }
            .foregroundStyle(filled ? ChalkTheme.bg : color)
            .padding(.horizontal, 12).padding(.vertical, 7)
            .background(Capsule().fill(filled ? color : color.opacity(0.12)))
        }
        .buttonStyle(ChalkPlainButtonStyle())
    }
}

private struct CheckMark: View {
    let done: Bool
    var color: Color = ChalkTheme.sun
    var body: some View {
        ZStack {
            RoundedRectangle(cornerRadius: 6, style: .continuous).fill(done ? color : .clear)
            RoundedRectangle(cornerRadius: 6, style: .continuous).strokeBorder(done ? color : ChalkTheme.lineStrong, lineWidth: 1.5)
            if done { Image(systemName: "checkmark").font(.system(size: 10, weight: .bold)).foregroundStyle(ChalkTheme.bg) }
        }
        .frame(width: 22, height: 22)
    }
}

struct LiveBar: View {
    let value: Double
    var color: Color = ChalkTheme.coral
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

// MARK: - Agenda + next up

private struct LiveAgenda: View {
    let rows: [PanelRow]
    let hero: Bool
    let onAction: (String) -> Void
    @EnvironmentObject private var store: AppStore
    @State private var prepOpen = false

    var body: some View {
        let live = store.today?.live
        VStack(alignment: .leading, spacing: 0) {
            if let next = live?.next { nextUp(next) }
            if let s = live?.suggestion { suggestion(s) }
            let items = rows.filter { $0.kind == "agenda" }
            let rest = rows.filter { $0.kind != "agenda" }
            ForEach(Array(items.enumerated()), id: \.offset) { _, row in
                agendaRow(row, isNext: !row.id.isEmpty && row.id == live?.next?.id)
            }
            if !rest.isEmpty {
                PanelRowsView(rows: rest, accent: .mint, compact: !hero, onAction: onAction).padding(.top, 8)
            }
        }
    }

    private func agendaRow(_ row: PanelRow, isNext: Bool) -> some View {
        Button {
            guard !row.id.isEmpty else { return }
            Haptics.tap()
            store.todaySheet = .event(row.id)
        } label: {
            HStack(alignment: .firstTextBaseline, spacing: 12) {
                Text(row.value.isEmpty ? "All day" : LiveFormat.clock(row.value))
                    .font(.system(size: 11.5, weight: .medium))
                    .foregroundStyle(ChalkTheme.mint)
                    .frame(width: 66, alignment: .leading)
                VStack(alignment: .leading, spacing: 2) {
                    Text(row.text)
                        .font(.system(size: hero ? 15.5 : 14, weight: isNext ? .semibold : .regular))
                        .foregroundStyle(row.done ? ChalkTheme.muted : ChalkTheme.ink)
                        .strikethrough(row.done)
                        .multilineTextAlignment(.leading)
                    if !row.detail.isEmpty {
                        Text(row.detail).font(.system(size: 12)).foregroundStyle(ChalkTheme.muted)
                    }
                }
                Spacer(minLength: 0)
                Image(systemName: "chevron.right").font(.system(size: 10, weight: .semibold)).foregroundStyle(ChalkTheme.faint)
            }
            .padding(.vertical, 10)
            .contentShape(Rectangle())
        }
        .buttonStyle(ChalkPlainButtonStyle())
        .accessibilityHint("Opens details to edit")
    }

    private func nextUp(_ n: LiveNext) -> some View {
        VStack(alignment: .leading, spacing: 0) {
            Button {
                withAnimation(.easeOut(duration: 0.2)) { prepOpen.toggle() }
            } label: {
                HStack(alignment: .firstTextBaseline, spacing: 8) {
                    Text(n.inProgress == true ? "NOW" : "NEXT")
                        .font(.system(size: 10, weight: .bold)).tracking(1.1).foregroundStyle(ChalkTheme.mint)
                    Text(n.title ?? "").font(.chalkSerif(16, weight: .semibold)).foregroundStyle(ChalkTheme.ink)
                        .multilineTextAlignment(.leading)
                    Spacer(minLength: 6)
                    TimelineView(.periodic(from: .now, by: 1)) { ctx in
                        Text(whenText(n, at: ctx.date)).font(.system(size: 11.5)).foregroundStyle(ChalkTheme.muted)
                    }
                    Image(systemName: "chevron.down").font(.system(size: 10, weight: .semibold))
                        .foregroundStyle(ChalkTheme.muted).rotationEffect(.degrees(prepOpen ? 180 : 0))
                }
                .padding(.horizontal, 13).padding(.vertical, 11)
                .contentShape(Rectangle())
            }
            .buttonStyle(ChalkPlainButtonStyle())

            if prepOpen {
                VStack(alignment: .leading, spacing: 9) {
                    if (n.prep ?? []).isEmpty {
                        Text("Nothing to prepare. You are set.").font(.system(size: 12.5)).foregroundStyle(ChalkTheme.muted)
                    }
                    ForEach(n.prep ?? [], id: \.key) { p in prepRow(p, eventId: n.id ?? "") }
                    Pill(title: "Open details", symbol: "pencil") {
                        if let id = n.id { store.todaySheet = .event(id) }
                    }
                }
                .padding(.horizontal, 13).padding(.bottom, 12)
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
                } label: { CheckMark(done: p.done == true, color: ChalkTheme.mint) }
                    .buttonStyle(ChalkPlainButtonStyle())
            } else {
                Text(tag(p.kind))
                    .font(.system(size: 9.5, weight: .bold)).tracking(0.7)
                    .foregroundStyle(p.kind == "memory" ? ChalkTheme.lilac : ChalkTheme.muted)
                    .padding(.horizontal, 6).padding(.vertical, 2)
                    .background(RoundedRectangle(cornerRadius: 6).fill(p.kind == "memory" ? ChalkTheme.lilacSoft : ChalkTheme.panel3))
            }
            Text(p.text ?? "").font(.system(size: 13)).foregroundStyle(ChalkTheme.inkSoft)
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
        VStack(alignment: .leading, spacing: 8) {
            Text(s.text ?? "").font(.system(size: 13)).foregroundStyle(ChalkTheme.inkSoft)
            Pill(title: s.actionLabel ?? "Adjust") { run(s) }
        }
        .padding(13)
        .frame(maxWidth: .infinity, alignment: .leading)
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
    let rows: [PanelRow]
    @EnvironmentObject private var store: AppStore

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            ForEach(Array(rows.enumerated()), id: \.offset) { _, row in
                HStack(spacing: 11) {
                    Button {
                        guard !row.id.isEmpty else { return }
                        Task { await store.toggleTask(row.id, done: !row.done) }
                    } label: { CheckMark(done: row.done) }
                        .buttonStyle(ChalkPlainButtonStyle())
                        .accessibilityLabel(row.done ? "Mark not done" : "Mark done")
                    Button {
                        if !row.id.isEmpty { store.todaySheet = .event(row.id) }
                    } label: {
                        VStack(alignment: .leading, spacing: 1) {
                            Text(row.text).font(.system(size: 14))
                                .foregroundStyle(row.done ? ChalkTheme.muted : ChalkTheme.inkSoft)
                                .strikethrough(row.done)
                                .multilineTextAlignment(.leading)
                            if !row.detail.isEmpty {
                                Text(row.detail).font(.system(size: 11.5)).foregroundStyle(ChalkTheme.coral)
                            }
                        }
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .contentShape(Rectangle())
                    }
                    .buttonStyle(ChalkPlainButtonStyle())
                }
                .padding(.vertical, 7)
            }
        }
    }
}

// MARK: - Memory in context

private struct LiveMemory: View {
    let rows: [PanelRow]
    @EnvironmentObject private var store: AppStore
    @State private var open: Set<String> = []

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            ForEach(Array(rows.enumerated()), id: \.offset) { i, row in
                VStack(alignment: .leading, spacing: 8) {
                    Button {
                        guard !row.id.isEmpty else { return }
                        if open.contains(row.id) { open.remove(row.id) } else { open.insert(row.id) }
                    } label: {
                        VStack(alignment: .leading, spacing: 3) {
                            Text(row.text).font(.system(size: 14)).foregroundStyle(ChalkTheme.ink).multilineTextAlignment(.leading)
                            if !row.detail.isEmpty {
                                Text(row.detail).font(.system(size: 11.5)).foregroundStyle(ChalkTheme.lilac)
                            }
                        }
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .contentShape(Rectangle())
                    }
                    .buttonStyle(ChalkPlainButtonStyle())
                    if open.contains(row.id) {
                        VStack(alignment: .leading, spacing: 8) {
                            if !row.learned.isEmpty {
                                Text(row.learned).font(.system(size: 11.5)).foregroundStyle(ChalkTheme.muted)
                            }
                            HStack(spacing: 8) {
                                Pill(title: "Correct", color: ChalkTheme.lilac) { store.todaySheet = .memory(row.id) }
                                Pill(title: "Everything I remember", color: ChalkTheme.lilac) { store.todaySheet = .memory(nil) }
                            }
                        }
                    }
                }
                .padding(.vertical, 9)
                if i < rows.count - 1 { Divider().overlay(ChalkTheme.line) }
            }
        }
    }
}

// MARK: - The one thing + focus timer

private struct LiveFocusCard: View {
    let rows: [PanelRow]
    let accent: AccentName
    let hero: Bool
    let onAction: (String) -> Void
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
            PanelRowsView(rows: rows, accent: .coral, compact: !hero, onAction: onAction)
        }
    }

    private func idle(_ one: LiveOne) -> some View {
        VStack(alignment: .leading, spacing: 11) {
            if let p = one.progress {
                VStack(alignment: .leading, spacing: 6) {
                    HStack {
                        Text(one.progressLabel ?? "Progress").font(.system(size: 12.5)).foregroundStyle(ChalkTheme.inkSoft)
                        Spacer()
                        Text("\(Int((p * 100).rounded()))%").font(.system(size: 12.5, weight: .semibold)).foregroundStyle(ChalkTheme.coral)
                    }
                    LiveBar(value: p)
                }
            }
            Text(one.why ?? "").font(.system(size: 13)).foregroundStyle(ChalkTheme.muted)
            if let m = one.focusedMinutes, m > 0 {
                Text("Focused today: \(m) min").font(.system(size: 12)).foregroundStyle(ChalkTheme.muted)
            }
            Button {
                Task { await store.startFocus(minutes: minutes) }
            } label: {
                HStack { Text("Start a focus block").font(.system(size: 14, weight: .semibold)); Spacer(); Image(systemName: "arrow.right") }
                    .foregroundStyle(ChalkTheme.coral)
                    .padding(.horizontal, 14).padding(.vertical, 12)
                    .background(RoundedRectangle(cornerRadius: 12, style: .continuous).fill(ChalkTheme.coralSoft))
            }
            .buttonStyle(ChalkPlainButtonStyle())
            HStack(spacing: 7) {
                Text("Minutes").font(.system(size: 11.5)).foregroundStyle(ChalkTheme.muted)
                ForEach([15, 25, 50], id: \.self) { m in
                    Button { minutes = m; Haptics.tap() } label: {
                        Text("\(m)").font(.system(size: 12, weight: .medium))
                            .foregroundStyle(minutes == m ? ChalkTheme.coral : ChalkTheme.inkSoft)
                            .padding(.horizontal, 11).padding(.vertical, 5)
                            .background(Capsule().fill(minutes == m ? ChalkTheme.coralSoft : .clear))
                            .overlay(Capsule().strokeBorder(minutes == m ? ChalkTheme.coral : ChalkTheme.lineStrong))
                    }
                    .buttonStyle(ChalkPlainButtonStyle())
                }
                Spacer()
                Button("Change") { store.todaySheet = .chooser }
                    .font(.system(size: 12)).foregroundStyle(ChalkTheme.muted)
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
                        .font(.chalkSerif(48, weight: .medium)).monospacedDigit()
                        .foregroundStyle(remaining < 0 ? ChalkTheme.sun : ChalkTheme.coral)
                    Text((remaining < 0 ? "over" : "left") + (b.running == true ? "" : " · paused"))
                        .font(.system(size: 12)).foregroundStyle(ChalkTheme.muted)
                }
            }
            let pct = b.progress ?? 0
            VStack(alignment: .leading, spacing: 6) {
                HStack {
                    Text((b.stepsTotal ?? 0) > 0 ? "\(b.stepsDone ?? 0) of \(b.stepsTotal ?? 0) steps" : "\(b.plannedMinutes ?? 0) min block")
                        .font(.system(size: 12.5)).foregroundStyle(ChalkTheme.inkSoft)
                    Spacer()
                    Text("\(Int((pct * 100).rounded()))%").font(.system(size: 12.5, weight: .semibold)).foregroundStyle(ChalkTheme.coral)
                }
                LiveBar(value: pct)
            }
            ForEach(b.steps ?? []) { step in
                Button {
                    Task { await store.focusPatch(b.id, body: ["toggleStep": step.id]) }
                } label: {
                    HStack(spacing: 10) {
                        CheckMark(done: step.done == true)
                        Text(step.text ?? "").font(.system(size: 14))
                            .foregroundStyle(step.done == true ? ChalkTheme.muted : ChalkTheme.inkSoft)
                            .strikethrough(step.done == true)
                            .multilineTextAlignment(.leading)
                        Spacer(minLength: 0)
                    }
                    .contentShape(Rectangle())
                }
                .buttonStyle(ChalkPlainButtonStyle())
            }
            HStack(spacing: 8) {
                TextField("Add a step", text: $stepDraft)
                    .font(.system(size: 14)).foregroundStyle(ChalkTheme.ink)
                    .padding(.horizontal, 12).padding(.vertical, 9)
                    .background(RoundedRectangle(cornerRadius: 10).fill(ChalkTheme.panel2))
                    .overlay(RoundedRectangle(cornerRadius: 10).strokeBorder(ChalkTheme.lineStrong))
                    .submitLabel(.done)
                    .onSubmit { addStep(b) }
                Pill(title: "Add", color: ChalkTheme.coral) { addStep(b) }
            }
            if finishing {
                VStack(alignment: .leading, spacing: 8) {
                    Text("Mark “\(b.title ?? "this")” done too?").font(.system(size: 13)).foregroundStyle(ChalkTheme.inkSoft)
                    HStack(spacing: 8) {
                        Pill(title: "Yes, done", color: ChalkTheme.coral, filled: true) { finish(b, task: true) }
                        Pill(title: "Just end the block", color: ChalkTheme.inkSoft) { finish(b, task: false) }
                    }
                }
            } else {
                FlowLayout(spacing: 8, lineSpacing: 8) {
                    Pill(title: b.running == true ? "Pause" : "Resume", symbol: b.running == true ? "pause.fill" : "play.fill", color: ChalkTheme.inkSoft) {
                        Task { await store.focusCommand(b.id, b.running == true ? "pause" : "resume") }
                    }
                    Pill(title: "+5 min", color: ChalkTheme.inkSoft) { Task { await store.focusPatch(b.id, body: ["addMinutes": 5]) } }
                    Pill(title: "Finish", color: ChalkTheme.coral, filled: true) {
                        if ["task", "event", "goal"].contains(b.source ?? "") { finishing = true }
                        else { finish(b, task: false) }
                    }
                    Pill(title: "Cancel", symbol: "xmark", color: ChalkTheme.muted) {
                        Task { await store.focusCommand(b.id, "cancel") }
                    }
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
        Haptics.success()
    }
}

// MARK: - Sheets

struct TodaySheetView: View {
    let sheet: TodaySheet
    var body: some View {
        switch sheet {
        case .event(let id): EventEditorSheet(eventId: id)
        case .memory(let id): MemorySheet(editing: id)
        case .chooser: OneThingChooser()
        }
    }
}

private struct SheetFrame<Content: View>: View {
    let eyebrow: String
    let title: String
    let subtitle: String
    @ViewBuilder var content: Content
    @EnvironmentObject private var store: AppStore

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 16) {
                HStack(alignment: .top) {
                    VStack(alignment: .leading, spacing: 5) {
                        Text(title).font(.chalkSerif(28, weight: .semibold)).foregroundStyle(ChalkTheme.ink)
                    }
                    Spacer()
                    Button { store.todaySheet = nil } label: {
                        Image(systemName: "xmark").font(.system(size: 12, weight: .semibold))
                            .foregroundStyle(ChalkTheme.muted).padding(10)
                            .background(Circle().fill(ChalkTheme.panel2))
                    }
                    .buttonStyle(ChalkPlainButtonStyle())
                    .accessibilityLabel("Close")
                }
                content
            }
            .padding(20)
        }
        .scrollDismissesKeyboard(.interactively)
        .background(ChalkTheme.bg.ignoresSafeArea())
        .presentationDetents([.large])
        .presentationDragIndicator(.visible)
    }
}

private extension View {
    func sheetField() -> some View {
        self.font(.system(size: 15)).foregroundStyle(ChalkTheme.ink)
            .padding(.horizontal, 12).padding(.vertical, 11)
            .background(RoundedRectangle(cornerRadius: 11, style: .continuous).fill(ChalkTheme.panel2))
            .overlay(RoundedRectangle(cornerRadius: 11, style: .continuous).strokeBorder(ChalkTheme.lineStrong))
    }
}

private struct EventEditorSheet: View {
    let eventId: String
    @EnvironmentObject private var store: AppStore
    @State private var loaded = false
    @State private var original: TodayAgendaItem?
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

    private let kinds = ["event", "appointment", "task", "reminder", "deadline", "personal", "travel", "other"]
    private static let day: DateFormatter = {
        let f = DateFormatter(); f.dateFormat = "yyyy-MM-dd"; f.locale = Locale(identifier: "en_US_POSIX"); return f
    }()
    private static let hm: DateFormatter = {
        let f = DateFormatter(); f.dateFormat = "HH:mm"; f.locale = Locale(identifier: "en_US_POSIX"); return f
    }()

    private var isTask: Bool { ["task", "reminder", "deadline", "assignment"].contains(original?.kind ?? "") }
    private var isOne: Bool { store.today?.live?.one?.id == eventId && store.today?.live?.one?.pinned == true }

    var body: some View {
        SheetFrame(eyebrow: "", title: "Edit",
                   subtitle: "") {
            VStack(alignment: .leading, spacing: 12) {
                TextField("Title", text: $title).sheetField()
                DatePicker("Date", selection: $date, displayedComponents: .date).tint(ChalkTheme.mint)
                Toggle("Starts", isOn: $hasStart).tint(ChalkTheme.mint)
                if hasStart { DatePicker("Start", selection: $start, displayedComponents: .hourAndMinute).labelsHidden() }
                Toggle("Ends", isOn: $hasEnd).tint(ChalkTheme.mint)
                if hasEnd { DatePicker("End", selection: $end, displayedComponents: .hourAndMinute).labelsHidden() }
                Picker("Kind", selection: $kind) { ForEach(kinds, id: \.self) { Text($0.capitalized).tag($0) } }
                    .pickerStyle(.menu).tint(ChalkTheme.mint)
                TextField("Reminder, minutes before", text: $reminder).keyboardType(.numberPad).sheetField()
                TextField("Where", text: $location).sheetField()
                TextField("Notes", text: $notes, axis: .vertical).lineLimit(3...6).sheetField()
                if let subs = original?.subtasks, !subs.isEmpty {
                    VStack(alignment: .leading, spacing: 9) {
                        Text("Steps").font(.system(size: 12)).foregroundStyle(ChalkTheme.muted)
                        ForEach(subs) { s in
                            Button {
                                Task { await store.toggleSubtask(event: eventId, subtask: s.id); refresh() }
                            } label: {
                                HStack(spacing: 10) {
                                    CheckMark(done: s.done == true)
                                    Text(s.text ?? "").font(.system(size: 14)).foregroundStyle(ChalkTheme.inkSoft)
                                        .strikethrough(s.done == true)
                                }
                            }.buttonStyle(ChalkPlainButtonStyle())
                        }
                    }
                }
                Toggle("Done", isOn: $completed).tint(ChalkTheme.mint)
                if !error.isEmpty { Text(error).font(.system(size: 12.5)).foregroundStyle(ChalkTheme.coral) }

                Pill(title: force ? "Save anyway" : "Save", color: ChalkTheme.mint, filled: true) { Task { await save() } }
                FlowLayout(spacing: 8, lineSpacing: 8) {
                    Pill(title: isOne ? "Not the one thing" : "Make this the one thing", symbol: "pin", color: ChalkTheme.coral) {
                        Task {
                            if isOne { await store.unpinOne() } else { await store.pinOne(kind: isTask ? "task" : "event", id: eventId) }
                            store.todaySheet = nil
                        }
                    }
                    Pill(title: "Ask Chalk", color: ChalkTheme.inkSoft) {
                        store.todaySheet = nil
                        store.askInChat("Tell me about “\(original?.title ?? title)” on \(original?.date ?? "") and what I should do to prepare.")
                    }
                    Pill(title: armedDelete ? "Delete for good?" : "Delete", color: ChalkTheme.coral) {
                        if armedDelete { Task { await store.deleteEvent(eventId); store.todaySheet = nil } }
                        else {
                            armedDelete = true
                            DispatchQueue.main.asyncAfter(deadline: .now() + 3.5) { armedDelete = false }
                        }
                    }
                }
            }
        }
        .onAppear(perform: load)
    }

    private func refresh() { original = store.today?.agenda.first { $0.id == eventId } }

    private func load() {
        guard !loaded else { return }
        guard let e = store.today?.agenda.first(where: { $0.id == eventId }) else {
            store.todaySheet = nil
            store.showToast("That event is not on today anymore.")
            return
        }
        loaded = true
        original = e
        title = e.title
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
            Haptics.warning()
            let m = message.lowercased()
            if m.contains("overlap") || m.contains("conflict") { force = true }
        } else {
            Haptics.success()
            store.todaySheet = nil
            store.showToast("Saved")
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
        SheetFrame(eyebrow: "", title: "Memory",
                   subtitle: "") {
            VStack(alignment: .leading, spacing: 10) {
                TextField("Search memory", text: $query).sheetField()
                let cues = store.today?.live?.cues ?? []
                let cueIds = Set(cues.map(\.memoryId))
                let shown = entries.filter(matches)
                let relevant = shown.filter { cueIds.contains($0.id) }
                if !relevant.isEmpty {
                    header("Relevant today", ChalkTheme.lilac)
                    ForEach(relevant) { e in
                        row(e, why: cues.first { $0.memoryId == e.id }.map { "\($0.why ?? "") · \($0.learned ?? "")" })
                    }
                }
                ForEach(categories(shown.filter { !cueIds.contains($0.id) }), id: \.0) { name, list in
                    header(name, ChalkTheme.muted)
                    ForEach(list) { e in row(e, why: nil) }
                }
                if loading { ProgressView().tint(ChalkTheme.muted) }
                else if shown.isEmpty {
                    Text("Nothing here yet. Tell Chalk what matters and it will remember.")
                        .font(.system(size: 13)).foregroundStyle(ChalkTheme.muted)
                }
            }
        }
        .task {
            entries = await store.loadMemoryEntries()
            loading = false
            if let id = editing, let e = entries.first(where: { $0.id == id }) { editId = id; draft = e.text ?? "" }
        }
    }

    private func header(_ text: String, _ color: Color) -> some View {
        Text(text.uppercased()).font(.system(size: 10, weight: .bold)).tracking(1.1).foregroundStyle(color).padding(.top, 8)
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

    private func row(_ e: MemoryEntry, why: String?) -> some View {
        VStack(alignment: .leading, spacing: 9) {
            if editId == e.id {
                TextField("Memory", text: $draft, axis: .vertical).lineLimit(2...6).sheetField()
                HStack(spacing: 8) {
                    Pill(title: "Save", color: ChalkTheme.lilac, filled: true) {
                        let t = draft.trimmingCharacters(in: .whitespacesAndNewlines)
                        guard !t.isEmpty else { store.showToast("A memory needs some text. Use Forget to remove it."); return }
                        Task {
                            if await store.correctMemory(e.id, text: t) {
                                if let i = entries.firstIndex(where: { $0.id == e.id }) { entries[i].text = t }
                                editId = nil
                            }
                        }
                    }
                    Pill(title: "Cancel", color: ChalkTheme.muted) { editId = nil }
                }
            } else {
                Text(e.text ?? "").font(.system(size: 14)).foregroundStyle(ChalkTheme.ink)
                if let why, !why.isEmpty { Text(why).font(.system(size: 11.5)).foregroundStyle(ChalkTheme.lilac) }
                HStack(spacing: 8) {
                    Pill(title: "Correct", color: ChalkTheme.inkSoft) { editId = e.id; draft = e.text ?? "" }
                    Pill(title: armed == e.id ? "Forget for good?" : "Forget", color: ChalkTheme.coral) {
                        if armed == e.id {
                            Task { if await store.forgetMemory(e.id) { entries.removeAll { $0.id == e.id } } }
                        } else {
                            armed = e.id
                            DispatchQueue.main.asyncAfter(deadline: .now() + 3.5) { if armed == e.id { armed = nil } }
                        }
                    }
                }
            }
        }
        .padding(13)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(RoundedRectangle(cornerRadius: 14, style: .continuous).fill(ChalkTheme.panel))
        .overlay(RoundedRectangle(cornerRadius: 14, style: .continuous).strokeBorder(ChalkTheme.line))
    }
}

private struct OneThingChooser: View {
    @EnvironmentObject private var store: AppStore
    var body: some View {
        SheetFrame(eyebrow: "", title: "Top priority",
                   subtitle: "") {
            VStack(spacing: 8) {
                let open = (store.today?.live?.tasks ?? []).filter { $0.done != true }
                if open.isEmpty {
                    Text("No open tasks. Ask Chalk to add one.").font(.system(size: 13)).foregroundStyle(ChalkTheme.muted)
                }
                ForEach(open) { t in
                    Button {
                        Task { await store.pinOne(kind: "task", id: t.id); store.todaySheet = nil }
                    } label: {
                        HStack {
                            Text(t.title ?? "").font(.system(size: 14.5)).foregroundStyle(ChalkTheme.ink).multilineTextAlignment(.leading)
                            Spacer()
                            Text(t.overdue == true ? "Overdue" : (t.date ?? "")).font(.system(size: 12)).foregroundStyle(ChalkTheme.muted)
                        }
                        .padding(13).contentShape(Rectangle())
                        .overlay(RoundedRectangle(cornerRadius: 12).strokeBorder(ChalkTheme.lineStrong))
                    }
                    .buttonStyle(ChalkPlainButtonStyle())
                }
                if store.today?.live?.one?.pinned == true {
                    Pill(title: "Let Chalk choose", color: ChalkTheme.inkSoft) { Task { await store.unpinOne(); store.todaySheet = nil } }
                }
            }
        }
    }
}
