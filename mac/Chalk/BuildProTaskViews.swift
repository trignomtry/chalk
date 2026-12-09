import SwiftUI

// The Chalk Build Pro task screen: live progress and activity log, approvals, what changed, what
// was checked, and the outcome in plain words. Identical in the iPhone and Mac targets.
//
// The screen only says what the agent verified. "Done — verified" appears only when a check ran
// and passed; a task that finished without one is "Done — not verified", and a task that was
// interrupted, cancelled or rejected says so instead of pretending.

// MARK: - Task page

struct BuildProTaskPage: View {
    @EnvironmentObject private var store: BuildProStore
    @StateObject private var session: BuildProTaskSession
    let taskId: String
    @State private var reviewing: BPApproval?
    @State private var presented: Set<String> = []
    @State private var confirmStop = false
    @State private var fullInstruction = false
    @State private var showAllSteps = false

    init(store: BuildProStore, taskId: String) {
        self.taskId = taskId
        _session = StateObject(wrappedValue: BuildProTaskSession(store: store, taskId: taskId))
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            BPBackButton()
            if let task = session.task {
                content(task)
            } else if let error = session.loadError {
                errorCard(error)
            } else {
                VStack(alignment: .leading, spacing: 10) {
                    ProgressView().tint(ChalkTheme.mint)
                    Text("Loading the task…").font(.system(size: 13)).foregroundStyle(ChalkTheme.muted)
                }
                .bpSurface()
            }
        }
        .onAppear { session.start() }
        .onDisappear { session.stop() }
        .onReceive(session.$pending) { list in
            // Ask right away the first time an approval shows up; the card stays for later.
            guard reviewing == nil, let next = list.first(where: { !presented.contains($0.id) }) else { return }
            presented.insert(next.id)
            reviewing = next
        }
        .sheet(item: $reviewing) { approval in
            BPApprovalSheet(session: session, approval: approval).environmentObject(store)
        }
        .confirmationDialog(
            "Stop this task? Chalk stops as soon as it safely can. Changes made so far stay on your computer — nothing is reset, deleted or undone.",
            isPresented: $confirmStop,
            titleVisibility: .visible
        ) {
            Button("Stop task", role: .destructive) { Task { await session.cancel() } }
            Button("Keep going", role: .cancel) {}
        }
    }

    // MARK: Content

    @ViewBuilder
    private func content(_ task: BPTask) -> some View {
        header(task)
        nowBanner(task)
        notes(task)
        if !task.isFinal { approvals }
        if task.isFinal { outcomeCard(task) }
        filesSection(task)
        if let diff = session.outcome?.diff ?? task.outcome?.diff, !diff.patch.isEmpty || !diff.omittedPaths.isEmpty {
            BPDiffSection(diff: diff)
        }
        activity(task)
        if task.isFinal { keepGoing(task) }
    }

    private func errorCard(_ error: BuildProError) -> some View {
        let pro = error.status == 403
        return VStack(alignment: .leading, spacing: 10) {
            Text(pro ? "Build Pro isn't available on your account" : (error.status == 404 ? "That task isn't available" : "Couldn't load this task"))
                .font(.system(size: 16, weight: .semibold)).foregroundStyle(ChalkTheme.ink)
            Text(error.status == 404 ? "It may belong to a different account, or it may have been removed." : error.message)
                .font(.system(size: 13)).foregroundStyle(ChalkTheme.inkSoft).fixedSize(horizontal: false, vertical: true)
            HStack(spacing: 8) {
                Button("Back to Build") { store.goHome() }.buttonStyle(BPButtonStyle())
                if !pro { Button("Try again") { Task { await session.refresh() } }.buttonStyle(BPButtonStyle()) }
            }
        }
        .bpSurface(ChalkTheme.coral)
    }

    // MARK: Header

    private func header(_ task: BPTask) -> some View {
        let live = !task.isFinal
        let offline = live && store.project(task.projectId)?.online == false
        let long = task.instruction.count > 280 || task.instruction.split(separator: "\n").count > 6
        return VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 8) {
                BPChip(text: task.label, tone: task.tone, live: BPState.info(task.state)?.live ?? false)
                if offline { BPChip(text: "Computer offline", tone: .sun) }
                Spacer(minLength: 0)
            }
            Text(task.instruction)
                .font(.system(size: 15)).foregroundStyle(ChalkTheme.ink)
                .lineLimit(long && !fullInstruction ? 6 : nil)
                .fixedSize(horizontal: false, vertical: true)
                .textSelection(.enabled)
            if long {
                Button(fullInstruction ? "Show less" : "Show the full request") { fullInstruction.toggle() }
                    .buttonStyle(.plain).font(.system(size: 12.5)).foregroundStyle(ChalkTheme.mint)
            }
            VStack(alignment: .leading, spacing: 4) {
                metaRow("laptopcomputer", task.deviceName.isEmpty ? "Computer" : task.deviceName)
                HStack(spacing: 6) {
                    Image(systemName: "folder").font(.system(size: 11)).foregroundStyle(ChalkTheme.faint).frame(width: 14)
                    if !task.projectId.isEmpty {
                        Button(task.projectName) { store.open(project: task.projectId) }
                            .buttonStyle(.plain).font(.system(size: 12.5, weight: .medium)).foregroundStyle(ChalkTheme.inkSoft)
                    } else {
                        Text(task.projectName).font(.system(size: 12.5)).foregroundStyle(ChalkTheme.muted)
                    }
                }
                if let line = branchLine(task) { metaRow("arrow.triangle.branch", line) }
                metaRow("hand.raised", task.isInspect ? "Inspect only" : "Can change files")
                HStack(spacing: 6) {
                    Image(systemName: "clock").font(.system(size: 11)).foregroundStyle(ChalkTheme.faint).frame(width: 14)
                    elapsedText
                    if task.commandsRun > 0 {
                        Text("· \(BPFormat.plural(task.commandsRun, "command", "commands"))").font(.system(size: 12.5)).foregroundStyle(ChalkTheme.muted)
                    }
                }
                if let parent = task.parentTaskId {
                    Button("Follow-up to an earlier task") { store.open(task: parent) }
                        .buttonStyle(.plain).font(.system(size: 12.5, weight: .medium)).foregroundStyle(ChalkTheme.mint)
                }
            }
            HStack(spacing: 8) {
                if live {
                    Button { confirmStop = true } label: { Label(task.state == "cancelling" ? "Stopping…" : "Stop task", systemImage: "stop.fill") }
                        .buttonStyle(BPButtonStyle(kind: .danger, compact: true))
                        .disabled(task.state == "cancelling" || session.cancelRequested)
                }
                Button { talk(task) } label: { Label("Talk about this in chat", systemImage: "bubble.left") }
                    .buttonStyle(BPButtonStyle(compact: true))
            }
        }
        .bpSurface(live ? task.tone.color : nil)
    }

    private func branchLine(_ task: BPTask) -> String? {
        guard let branch = task.branch ?? session.outcome?.branch else { return nil }
        var line = branch
        if let before = task.headBefore {
            line += " · \(BPFormat.short(before))"
            if let after = task.headAfter, after != before { line += " → \(BPFormat.short(after))" }
        }
        return line
    }

    private func metaRow(_ symbol: String, _ text: String) -> some View {
        HStack(spacing: 6) {
            Image(systemName: symbol).font(.system(size: 11)).foregroundStyle(ChalkTheme.faint).frame(width: 14)
            Text(text).font(.system(size: 12.5)).foregroundStyle(ChalkTheme.muted)
        }
    }

    @ViewBuilder private var elapsedText: some View {
        if session.isFinal {
            Text(BPFormat.duration(session.elapsedSeconds(at: Date()))).font(.system(size: 12.5)).foregroundStyle(ChalkTheme.muted)
        } else {
            TimelineView(.periodic(from: .now, by: 1)) { context in
                Text(BPFormat.duration(session.elapsedSeconds(at: context.date))).font(.system(size: 12.5)).monospacedDigit().foregroundStyle(ChalkTheme.muted)
            }
        }
    }

    private func talk(_ task: BPTask) {
        let what = BPFormat.clip(BPFormat.oneLine(task.instruction), 140)
        store.askInChat("Tell me about my Build Pro task \"\(what)\" on \(task.projectName) (task id \(task.id)). It is currently: \(task.label). Check its status, explain in plain words what happened, and tell me what to do next.")
    }

    // MARK: Right now

    private func nowBanner(_ task: BPTask) -> some View {
        let act = session.activity?.label ?? task.activity?.label
        let tool = session.activity?.tool ?? task.activity?.tool
        var text: String?
        var tone = BPTone.mint
        switch task.state {
        case "queued":
            text = task.offlineNote ?? "Waiting for your computer to pick this up. It starts by itself when the agent is ready."
            tone = .sun
        case "preflight": text = "Checking the repository before touching anything…"
        case "running": text = act.map { $0 + (tool.map { " · \($0)" } ?? "") } ?? "Working…"
        case "waiting_approval":
            text = "Waiting for your OK. Nothing else happens until you answer."
            tone = .sun
        case "paused":
            text = "Paused. The repository changed underneath the task, so Chalk stopped to let you decide."
            tone = .sun
        case "cancelling": text = "Stopping…"; tone = .muted
        default: text = nil
        }
        return Group {
            if let text {
                HStack(alignment: .top, spacing: 10) {
                    BPPulse(tone: tone).padding(.top, 5)
                    (Text("Right now: ").fontWeight(.semibold) + Text(text))
                        .font(.system(size: 13.5)).foregroundStyle(ChalkTheme.ink).fixedSize(horizontal: false, vertical: true)
                    Spacer(minLength: 0)
                }
                .padding(12)
                .background(RoundedRectangle(cornerRadius: 12, style: .continuous).fill(tone.soft))
                .overlay(RoundedRectangle(cornerRadius: 12, style: .continuous).strokeBorder(tone.color.opacity(0.3), lineWidth: 1))
                .accessibilityElement(children: .combine)
            }
        }
    }

    @ViewBuilder
    private func notes(_ task: BPTask) -> some View {
        if let note = task.offlineNote, task.state != "queued" {
            BPNote(tone: .sun, text: note)
        }
        if task.state == "paused", session.pending.isEmpty {
            BPNote(tone: .sun, title: "The repository changed underneath this task.", text: "Chalk stopped and has not overwritten anything. It will wait here for you.")
        }
    }

    // MARK: Approvals

    @ViewBuilder private var approvals: some View {
        ForEach(session.pending) { approval in
            let meta = BPApprovalKind.describe(approval.kind)
            VStack(alignment: .leading, spacing: 8) {
                HStack(spacing: 8) {
                    BPChip(text: meta.label, tone: meta.tone, symbol: meta.symbol)
                    Spacer(minLength: 0)
                }
                Text(approval.isExternalChange ? "The repository changed underneath this task" : approval.title)
                    .font(.system(size: 16, weight: .semibold)).foregroundStyle(ChalkTheme.ink).fixedSize(horizontal: false, vertical: true)
                if let command = approval.command {
                    Text(command).font(.chalkMono(12)).foregroundStyle(ChalkTheme.inkSoft).lineLimit(3).fixedSize(horizontal: false, vertical: true)
                } else if !approval.detail.isEmpty {
                    Text(approval.detail).font(.system(size: 13)).foregroundStyle(ChalkTheme.muted).lineLimit(3)
                }
                Button(approval.isExternalChange ? "Decide how to continue" : "Review and answer") { reviewing = approval }
                    .buttonStyle(BPButtonStyle(kind: .primary, compact: true))
            }
            .bpSurface(meta.tone.color)
            .accessibilityLabel("Approval needed: \(approval.title)")
        }
    }

    // MARK: Outcome

    private struct Frame {
        let symbol: String
        let title: String
        let blurb: String
        let tone: BPTone
    }

    private func frame(for state: String, task: BPTask, verification: BPVerification?) -> Frame {
        let ranAndPassed = [verification?.build, verification?.tests].contains { $0?.status == "passed" }
        switch state {
        case "succeeded":
            if task.isInspect {
                return Frame(symbol: "checkmark.circle", title: "Inspection finished", blurb: "Chalk read the project and wrote nothing. There was nothing to build or test.", tone: .mint)
            }
            if verification != nil && !ranAndPassed {
                // Never say "checks passed" unless one did.
                return Frame(symbol: "exclamationmark.triangle", title: "Succeeded — verified", blurb: "Chalk reports it finished, but no build or test result is attached to confirm it. Review the changes yourself before you rely on them.", tone: .sun)
            }
            return Frame(symbol: "checkmark.circle", title: "Succeeded — verified", blurb: "Chalk finished, and the checks that could be run on your computer passed.", tone: .mint)
        case "completed_unverified":
            return Frame(symbol: "exclamationmark.triangle", title: "Completed — not verified", blurb: "Chalk finished, but nothing could confirm the result: there was no build or test to run, or none could be run. Please review the changes yourself before you rely on them.", tone: .sun)
        case "failed":
            return Frame(symbol: "xmark.octagon", title: "Failed", blurb: "Something went wrong. The details are below.", tone: .coral)
        case "interrupted":
            return Frame(symbol: "pause.circle", title: "Interrupted", blurb: "Your computer or the connection went away before this finished. Everything done so far is preserved on your computer, and nothing was reset or undone.", tone: .coral)
        case "cancelled":
            return Frame(symbol: "stop.circle", title: "Cancelled", blurb: "You stopped this task. Changes made before you stopped were kept. Nothing was reset or undone.", tone: .muted)
        case "rejected":
            return Frame(symbol: "lock.shield", title: "Rejected", blurb: "Chalk refused to start this task, so nothing was changed.", tone: .coral)
        default:
            return Frame(symbol: "info.circle", title: task.label, blurb: "", tone: .muted)
        }
    }

    private func outcomeCard(_ task: BPTask) -> some View {
        let outcome = session.outcome ?? task.outcome
        let state = (outcome?.state.isEmpty == false ? outcome?.state : nil) ?? task.state
        let v = outcome?.verification
        let f = frame(for: state, task: task, verification: v)
        let showChecks = ["succeeded", "completed_unverified", "failed"].contains(state) && !task.isInspect
        return VStack(alignment: .leading, spacing: 12) {
            HStack(alignment: .top, spacing: 10) {
                Image(systemName: f.symbol).font(.system(size: 20, weight: .semibold)).foregroundStyle(f.tone.color)
                VStack(alignment: .leading, spacing: 3) {
                    Text(f.title).font(.chalkSerif(20, weight: .medium)).foregroundStyle(ChalkTheme.ink)
                    if !f.blurb.isEmpty {
                        Text(f.blurb).font(.system(size: 13)).foregroundStyle(ChalkTheme.inkSoft).fixedSize(horizontal: false, vertical: true)
                    }
                }
            }
            if showChecks, let v {
                glance(v)
            }
            if let summary = outcome?.summary, !summary.isEmpty {
                VStack(alignment: .leading, spacing: 4) {
                    Text("What Chalk says it did").font(.system(size: 12)).foregroundStyle(ChalkTheme.faint)
                    Text(summary).font(.system(size: 13.5)).foregroundStyle(ChalkTheme.inkSoft).fixedSize(horizontal: false, vertical: true).textSelection(.enabled)
                }
            }
            if let error = outcome?.error {
                BPNote(tone: .coral, title: state == "rejected" ? "Why" : "Error", text: error)
            }
            if let v {
                if showChecks {
                    VStack(alignment: .leading, spacing: 8) {
                        Text("What Chalk checked on your computer").font(.system(size: 12)).foregroundStyle(ChalkTheme.faint)
                        checkRow("Build", v.build)
                        checkRow("Tests", v.tests)
                    }
                }
                if task.isInspect, v.repoChanged == false {
                    Label("Nothing in the repository was changed.", systemImage: "checkmark").font(.system(size: 12.5)).foregroundStyle(ChalkTheme.mint)
                }
                if v.engineExitOk == false, state != "succeeded" {
                    Text("The coding engine ended with an error.").font(.system(size: 12.5)).foregroundStyle(ChalkTheme.muted)
                }
                ForEach(v.notes, id: \.self) { note in
                    HStack(alignment: .top, spacing: 6) {
                        Text("•").foregroundStyle(ChalkTheme.faint)
                        Text(note).font(.system(size: 12.5)).foregroundStyle(ChalkTheme.muted).fixedSize(horizontal: false, vertical: true)
                    }
                }
                if !v.externalChanges.isEmpty {
                    BPNote(tone: .sun, title: "Something changed outside this task", text: v.externalChanges.joined(separator: ", ") + ". These changed while the task ran but not because of it, so review them before committing.")
                }
                if !v.undeclaredChanges.isEmpty {
                    BPNote(tone: .sun, title: "Also changed beyond the files you listed", text: v.undeclaredChanges.joined(separator: ", "))
                }
            }
            stats(task, outcome)
        }
        .bpSurface(f.tone.color)
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Outcome: \(f.title)")
    }

    /// One line a non-technical person can read: what changed and what was checked.
    private func glance(_ v: BPVerification) -> some View {
        let files = session.files.count
        return HStack(spacing: 8) {
            BPChip(text: files == 0 ? "No files changed" : BPFormat.plural(files, "file changed", "files changed"), tone: files == 0 ? .muted : .lilac)
            BPChip(text: "Build: \(checkWord(v.build))", tone: checkTone(v.build))
            BPChip(text: "Tests: \(checkWord(v.tests))", tone: checkTone(v.tests))
            Spacer(minLength: 0)
        }
    }

    private func checkWord(_ c: BPCheck?) -> String {
        switch c?.status {
        case "passed": return "passed"
        case "failed": return "failed"
        case "not_available": return "nothing to run"
        case "not_run": return "not run"
        default: return "unknown"
        }
    }

    private func checkTone(_ c: BPCheck?) -> BPTone {
        switch c?.status {
        case "passed": return .mint
        case "failed": return .coral
        default: return .muted
        }
    }

    @ViewBuilder
    private func checkRow(_ label: String, _ check: BPCheck?) -> some View {
        if let check {
            VStack(alignment: .leading, spacing: 4) {
                HStack(spacing: 8) {
                    Image(systemName: check.status == "passed" ? "checkmark.circle" : (check.status == "failed" ? "xmark.circle" : "minus.circle"))
                        .foregroundStyle(checkTone(check).color)
                    Text(label).font(.system(size: 13, weight: .semibold)).foregroundStyle(ChalkTheme.ink)
                    Spacer(minLength: 0)
                    BPChip(text: checkWord(check).capitalizedFirst, tone: checkTone(check))
                }
                if let command = check.command {
                    Text(command).font(.chalkMono(11.5)).foregroundStyle(ChalkTheme.muted).textSelection(.enabled)
                }
                if check.status == "not_available" {
                    Text("Chalk couldn't find a \(label.lowercased()) command for this project.").font(.system(size: 12)).foregroundStyle(ChalkTheme.faint)
                } else if check.status == "not_run" {
                    Text("Chalk didn't run the \(label.lowercased()).").font(.system(size: 12)).foregroundStyle(ChalkTheme.faint)
                }
                if let tail = check.outputTail {
                    BPDisclosure(title: "Last lines of output", initiallyOpen: check.status == "failed") {
                        Text(tail).font(.chalkMono(11)).foregroundStyle(ChalkTheme.inkSoft).textSelection(.enabled)
                            .frame(maxWidth: .infinity, alignment: .leading)
                    }
                }
            }
        }
    }

    private func stats(_ task: BPTask, _ outcome: BPOutcome?) -> some View {
        var items: [(String, String)] = []
        if let d = outcome?.durationSecs { items.append(("Took", BPFormat.duration(Double(d)))) }
        if let c = outcome?.commandsRun ?? (task.commandsRun > 0 ? task.commandsRun : nil) { items.append(("Commands run", String(c))) }
        if let b = outcome?.branch ?? task.branch { items.append(("Branch", b)) }
        if let before = outcome?.headBefore ?? task.headBefore {
            let after = outcome?.headAfter ?? task.headAfter
            items.append(("Commit", after != nil && after != before ? "\(BPFormat.short(before)) → \(BPFormat.short(after))" : "\(BPFormat.short(before)) (unchanged)"))
        }
        return VStack(alignment: .leading, spacing: 2) {
            ForEach(items, id: \.0) { item in
                HStack(spacing: 4) {
                    Text("\(item.0):").foregroundStyle(ChalkTheme.faint)
                    Text(item.1).fontWeight(.semibold).foregroundStyle(ChalkTheme.muted)
                }
                .font(.system(size: 12))
            }
        }
    }

    // MARK: Files

    @ViewBuilder
    private func filesSection(_ task: BPTask) -> some View {
        let files = session.files
        if files.isEmpty {
            if task.isFinal, !task.isInspect, task.state != "rejected" {
                VStack(alignment: .leading, spacing: 6) {
                    Text("Changed files").font(.system(size: 15, weight: .semibold)).foregroundStyle(ChalkTheme.ink)
                    Text("No files were changed.").font(.system(size: 12.5)).foregroundStyle(ChalkTheme.muted)
                }
            }
        } else {
            let adds = files.reduce(0) { $0 + $1.additions }
            let dels = files.reduce(0) { $0 + $1.deletions }
            VStack(alignment: .leading, spacing: 8) {
                HStack {
                    Text("Changed files · \(files.count)").font(.system(size: 15, weight: .semibold)).foregroundStyle(ChalkTheme.ink)
                    Spacer()
                    Text("+\(adds)").foregroundStyle(ChalkTheme.mint)
                    Text("−\(dels)").foregroundStyle(ChalkTheme.coral)
                }
                .font(.system(size: 12.5, weight: .semibold)).monospacedDigit()
                ForEach(files) { file in
                    let badge = file.badge
                    VStack(alignment: .leading, spacing: 4) {
                        HStack(alignment: .top, spacing: 8) {
                            Text(badge.letter)
                                .font(.system(size: 11, weight: .bold)).foregroundStyle(badge.tone.color)
                                .frame(width: 20, height: 20).background(RoundedRectangle(cornerRadius: 6, style: .continuous).fill(badge.tone.soft))
                                .accessibilityLabel(badge.word)
                            Text(file.path).font(.chalkMono(12)).foregroundStyle(ChalkTheme.ink).fixedSize(horizontal: false, vertical: true).textSelection(.enabled)
                            Spacer(minLength: 4)
                            if file.redacted {
                                BPChip(text: "content hidden", tone: .muted, symbol: "lock.shield")
                            } else {
                                BPPlusMinus(adds: file.additions, dels: file.deletions)
                            }
                        }
                        if file.redacted {
                            Text("This looks like a file that may hold secrets, such as .env. Its contents stay on your computer and are never shown here.")
                                .font(.system(size: 11.5)).foregroundStyle(ChalkTheme.faint).fixedSize(horizontal: false, vertical: true)
                        }
                        if file.hadPriorChanges {
                            BPChip(text: "already had your uncommitted changes", tone: .lilac)
                        }
                    }
                    .padding(.vertical, 3)
                }
            }
            .bpSurface()
        }
    }

    // MARK: Activity

    private var connectionLabel: (String, BPTone, Bool) {
        if session.isFinal { return ("Finished", .mint, false) }
        switch session.connection {
        case .live: return ("Live", .mint, true)
        case .replaying: return ("Loading history…", .muted, true)
        case .connecting: return ("Connecting…", .muted, true)
        case .reconnecting: return ("Reconnecting…", .sun, true)
        case .paused: return ("Paused", .muted, false)
        case .failed: return ("Can't follow live updates", .coral, false)
        case .done: return ("Finished", .mint, false)
        }
    }

    private func activity(_ task: BPTask) -> some View {
        let items = session.items
        let visible = showAllSteps ? items : Array(items.suffix(80))
        let label = connectionLabel
        return VStack(alignment: .leading, spacing: 10) {
            HStack {
                Text("What happened").font(.system(size: 15, weight: .semibold)).foregroundStyle(ChalkTheme.ink)
                Spacer()
                HStack(spacing: 6) {
                    if label.2 { BPPulse(tone: label.1) }
                    Text(label.0).font(.system(size: 12)).foregroundStyle(label.1.color)
                }
                .accessibilityElement(children: .combine)
            }
            if items.isEmpty {
                Text(session.isFinal || session.connection == .live ? "No steps were recorded for this task." : "Waiting for the first update from your computer…")
                    .font(.system(size: 12.5)).foregroundStyle(ChalkTheme.muted)
            } else {
                if items.count > visible.count || session.trimmed {
                    Button(showAllSteps ? "Show only the latest steps" : "Show earlier steps (\(items.count - visible.count))") { showAllSteps.toggle() }
                        .buttonStyle(BPButtonStyle(compact: true))
                    if session.trimmed {
                        Text("Older steps are hidden to keep this screen fast.").font(.system(size: 11.5)).foregroundStyle(ChalkTheme.faint)
                    }
                }
                VStack(alignment: .leading, spacing: 0) {
                    ForEach(visible) { item in BPTimelineRow(item: item) }
                }
            }
        }
        .bpSurface()
    }

    // MARK: Continue

    @ViewBuilder
    private func keepGoing(_ task: BPTask) -> some View {
        if let project = store.project(task.projectId) {
            VStack(alignment: .leading, spacing: 8) {
                Text("Keep going").font(.system(size: 15, weight: .semibold)).foregroundStyle(ChalkTheme.ink)
                Text("Start a follow-up task in the same project. It remembers this one.").font(.system(size: 12.5)).foregroundStyle(ChalkTheme.muted)
                Button { store.sheet = .composer(projectId: project.id, parentTaskId: task.id, prefillKind: "edit") } label: { Label("Follow up", systemImage: "arrow.turn.down.right") }
                    .buttonStyle(BPButtonStyle(kind: .primary, compact: true))
                    .disabled(project.isUnavailable)
            }
            .bpSurface()
        } else {
            Text("This project isn't connected any more, so you can't continue from here.").font(.system(size: 12.5)).foregroundStyle(ChalkTheme.muted)
        }
    }
}

private extension String {
    var capitalizedFirst: String { prefix(1).uppercased() + dropFirst() }
}

/// "+12 −3", in the add and delete colours.
struct BPPlusMinus: View {
    let adds: Int
    let dels: Int

    var body: some View {
        HStack(spacing: 5) {
            Text("+\(adds)").foregroundStyle(ChalkTheme.mint)
            Text("−\(dels)").foregroundStyle(ChalkTheme.coral)
        }
        .font(.system(size: 12, weight: .semibold))
        .monospacedDigit()
        .accessibilityLabel("\(adds) lines added, \(dels) removed")
    }
}

/// A plain disclosure that looks the same on both platforms.
struct BPDisclosure<Content: View>: View {
    let title: String
    @State private var open: Bool
    @ViewBuilder var content: () -> Content

    init(title: String, initiallyOpen: Bool = false, @ViewBuilder content: @escaping () -> Content) {
        self.title = title
        _open = State(initialValue: initiallyOpen)
        self.content = content
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            Button { open.toggle() } label: {
                HStack(spacing: 5) {
                    Image(systemName: open ? "chevron.down" : "chevron.right").font(.system(size: 9, weight: .bold))
                    Text(title).font(.system(size: 12))
                }
                .foregroundStyle(ChalkTheme.muted)
            }
            .buttonStyle(.plain)
            if open {
                content()
                    .padding(10)
                    .background(RoundedRectangle(cornerRadius: 10, style: .continuous).fill(ChalkTheme.bg2))
            }
        }
    }
}

// MARK: - Activity row

struct BPTimelineRow: View {
    let item: BuildProTaskSession.Item
    @State private var open = false

    var body: some View {
        HStack(alignment: .top, spacing: 10) {
            Circle().fill(dot).frame(width: 7, height: 7).padding(.top, 6)
            VStack(alignment: .leading, spacing: 3) { main }
                .frame(maxWidth: .infinity, alignment: .leading)
            Text(BPFormat.clock(item.at)).font(.system(size: 10.5)).monospacedDigit().foregroundStyle(ChalkTheme.faint)
        }
        .padding(.vertical, 5)
        .accessibilityElement(children: .combine)
    }

    private var dot: Color {
        switch item.kind {
        case .finished: return ChalkTheme.mint
        case .approval: return ChalkTheme.sun
        case .state: return item.tone == .coral ? ChalkTheme.coral : ChalkTheme.faint
        case .file: return ChalkTheme.lilac
        default: return ChalkTheme.faint
        }
    }

    @ViewBuilder private var main: some View {
        switch item.kind {
        case .say:
            Text(item.body).font(.system(size: 12.5)).foregroundStyle(ChalkTheme.muted).lineLimit(open ? nil : 3)
                .fixedSize(horizontal: false, vertical: true)
                .onTapGesture { open.toggle() }
        case .output:
            Button { open.toggle() } label: {
                HStack(spacing: 5) {
                    Image(systemName: open ? "chevron.down" : "chevron.right").font(.system(size: 9, weight: .bold))
                    Text("\(item.title) · \(BPFormat.plural(item.lines, "line", "lines"))").font(.system(size: 12.5))
                }
                .foregroundStyle(item.tone == .coral ? ChalkTheme.coral : ChalkTheme.muted)
            }
            .buttonStyle(.plain)
            if open {
                Text(tail(item.body)).font(.chalkMono(11)).foregroundStyle(item.tone == .coral ? ChalkTheme.coral : ChalkTheme.inkSoft)
                    .textSelection(.enabled).fixedSize(horizontal: false, vertical: true)
                    .padding(8).frame(maxWidth: .infinity, alignment: .leading)
                    .background(RoundedRectangle(cornerRadius: 8, style: .continuous).fill(ChalkTheme.bg2))
            }
        case .activity:
            HStack(spacing: 6) {
                Text(item.title).font(.system(size: 13)).foregroundStyle(ChalkTheme.ink)
                if let tool = item.tool { BPChip(text: tool, tone: .muted) }
            }
            if !item.detail.isEmpty { Text(item.detail).font(.system(size: 11.5)).foregroundStyle(ChalkTheme.faint).lineLimit(3) }
        case .file:
            VStack(alignment: .leading, spacing: 1) {
                Text(item.title).font(.system(size: 12.5)).foregroundStyle(ChalkTheme.muted)
                Text(item.detail).font(.chalkMono(11.5)).foregroundStyle(ChalkTheme.ink).fixedSize(horizontal: false, vertical: true)
            }
        case .approval:
            (Text(item.title + " ").fontWeight(.semibold) + Text(item.detail)).font(.system(size: 12.5)).foregroundStyle(ChalkTheme.ink)
                .fixedSize(horizontal: false, vertical: true)
        case .state, .accepted, .finished, .notice:
            Text(item.title).font(.system(size: 13, weight: item.kind == .notice ? .regular : .semibold)).foregroundStyle(item.tone == .coral ? ChalkTheme.coral : ChalkTheme.ink)
                .fixedSize(horizontal: false, vertical: true)
            if !item.detail.isEmpty { Text(item.detail).font(.system(size: 12)).foregroundStyle(ChalkTheme.muted).fixedSize(horizontal: false, vertical: true) }
        }
    }

    private func tail(_ text: String) -> String {
        let lines = text.split(separator: "\n", omittingEmptySubsequences: false)
        return lines.count > 80 ? "…\n" + lines.suffix(80).joined(separator: "\n") : text
    }
}

// MARK: - Approval sheet

struct BPApprovalSheet: View {
    @EnvironmentObject private var store: BuildProStore
    @ObservedObject var session: BuildProTaskSession
    let approval: BPApproval
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        let meta = BPApprovalKind.describe(approval.kind)
        let busy = session.answering.contains(approval.id)
        ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                HStack(spacing: 8) {
                    BPChip(text: meta.label, tone: meta.tone, symbol: meta.symbol)
                    if let cap = approval.capability, let label = store.overview?.capabilities.first(where: { $0.id == cap })?.label {
                        Text(label).font(.system(size: 12)).foregroundStyle(ChalkTheme.faint)
                    }
                }
                Text(approval.isExternalChange ? "The repository changed underneath this task" : approval.title)
                    .font(.chalkSerif(24, weight: .medium)).foregroundStyle(ChalkTheme.ink).fixedSize(horizontal: false, vertical: true)
                if !approval.detail.isEmpty {
                    Text(approval.detail).font(.system(size: 13.5)).foregroundStyle(ChalkTheme.inkSoft).fixedSize(horizontal: false, vertical: true)
                }
                if let warning = meta.warning {
                    BPNote(tone: .coral, text: warning)
                }
                if approval.isExternalChange {
                    BPNote(tone: .lilac, title: "Nothing was overwritten.", text: "Something in the repository changed while this task was running, such as a branch switch or edits to files it was using. Approve to continue from the repository as it is now. Deny to stop the task.")
                }
                if let command = approval.command {
                    VStack(alignment: .leading, spacing: 5) {
                        Text("The exact command").font(.system(size: 12)).foregroundStyle(ChalkTheme.faint)
                        Text(command).font(.chalkMono(12.5)).foregroundStyle(ChalkTheme.ink).textSelection(.enabled)
                            .fixedSize(horizontal: false, vertical: true)
                            .padding(12).frame(maxWidth: .infinity, alignment: .leading)
                            .background(RoundedRectangle(cornerRadius: 12, style: .continuous).fill(ChalkTheme.bg2))
                            .overlay(RoundedRectangle(cornerRadius: 12, style: .continuous).strokeBorder(ChalkTheme.line, lineWidth: 1))
                            .accessibilityLabel("Exact command: \(command)")
                    }
                }
                if !approval.paths.isEmpty {
                    VStack(alignment: .leading, spacing: 4) {
                        Text("Files involved").font(.system(size: 12)).foregroundStyle(ChalkTheme.faint)
                        ForEach(approval.paths, id: \.self) { Text($0).font(.chalkMono(12)).foregroundStyle(ChalkTheme.inkSoft).textSelection(.enabled) }
                    }
                }
                if !approval.canAlwaysAllow, BPApprovalKind.neverAlways.contains(approval.kind), !approval.isExternalChange {
                    Text("Chalk always asks about this kind of action. It can't be allowed in advance.")
                        .font(.system(size: 12)).foregroundStyle(ChalkTheme.faint).fixedSize(horizontal: false, vertical: true)
                }
                VStack(alignment: .leading, spacing: 8) {
                    Button(approval.isExternalChange ? "Approve and continue" : "Approve") { answer("approve") }
                        .buttonStyle(BPButtonStyle(kind: .primary))
                    // Only when the server says it is allowed. Never for destructive, push or deploy.
                    if approval.canAlwaysAllow {
                        Button("Always allow this in the project") { answer("approve_always") }
                            .buttonStyle(BPButtonStyle())
                    }
                    Button(approval.isExternalChange ? "Deny and stop the task" : "Deny") { answer("deny") }
                        .buttonStyle(BPButtonStyle(kind: .danger))
                    Button("Decide later") { dismiss() }
                        .buttonStyle(BPButtonStyle(kind: .ghost))
                }
                .disabled(busy)
                .padding(.top, 4)
                if busy {
                    HStack(spacing: 8) { ProgressView().controlSize(.small).tint(ChalkTheme.mint); Text("Sending your answer…").font(.system(size: 12)).foregroundStyle(ChalkTheme.muted) }
                }
            }
            .padding(22)
        }
        .background(ChalkTheme.bg)
        .modifier(BPSheetFrame())
        .onReceive(session.$pending) { list in
            // Answered somewhere else, or the task ended: nothing left to decide here.
            if !list.contains(where: { $0.id == approval.id }), !list.isEmpty || session.task != nil { dismiss() }
        }
    }

    private func answer(_ decision: String) {
        Task {
            await session.decide(approval, decision: decision)
            if !session.pending.contains(where: { $0.id == approval.id }) { dismiss() }
        }
    }
}

// MARK: - Diff

struct BPDiffRow: Identifiable, Equatable {
    enum Kind { case add, del, context, hunk, note }
    let id: Int
    let kind: Kind
    let number: Int?
    let text: String
}

struct BPDiffFile: Identifiable, Equatable {
    let id: Int
    var path: String
    var status = "modified"
    var rows: [BPDiffRow] = []
    var adds = 0
    var dels = 0
    var binary = false
}

/// A small unified-diff reader. It never fails: anything it can't make sense of is skipped.
enum BPDiffParser {
    static func parse(_ patch: String) -> [BPDiffFile] {
        var files: [BPDiffFile] = []
        var inHunk = false
        var oldNo = 0
        var newNo = 0
        var rowID = 0
        let lines = patch.components(separatedBy: "\n")

        func addRow(_ kind: BPDiffRow.Kind, _ number: Int?, _ text: String) {
            guard !files.isEmpty else { return }
            files[files.count - 1].rows.append(BPDiffRow(id: rowID, kind: kind, number: number, text: text))
            rowID += 1
        }

        for (index, line) in lines.enumerated() {
            if line.hasPrefix("diff --git ") {
                let rest = String(line.dropFirst(11))
                let path = rest.range(of: " b/", options: .backwards).map { String(rest[$0.upperBound...]) } ?? strip(rest)
                files.append(BPDiffFile(id: files.count, path: path))
                inHunk = false
                continue
            }
            if files.isEmpty {
                if line.hasPrefix("--- ") || line.hasPrefix("+++ ") {
                    files.append(BPDiffFile(id: 0, path: strip(String(line.dropFirst(4)))))
                    inHunk = false
                } else {
                    continue
                }
            }
            let last = files.count - 1
            if line.hasPrefix("@@") {
                for part in line.split(separator: " ").prefix(4) {
                    if part.hasPrefix("-"), let v = Int(part.dropFirst().split(separator: ",").first ?? "") { oldNo = v }
                    if part.hasPrefix("+"), let v = Int(part.dropFirst().split(separator: ",").first ?? "") { newNo = v }
                }
                addRow(.hunk, nil, line)
                inHunk = true
                continue
            }
            if !inHunk {
                if line.hasPrefix("new file mode") { files[last].status = "added" }
                else if line.hasPrefix("deleted file mode") { files[last].status = "deleted" }
                else if line.hasPrefix("rename from ") { files[last].status = "renamed" }
                else if line.hasPrefix("rename to ") { files[last].path = String(line.dropFirst(10)) }
                else if line.hasPrefix("Binary files") || line.hasPrefix("GIT binary patch") { files[last].binary = true }
                else if line.hasPrefix("+++ "), !line.contains("/dev/null") { files[last].path = strip(String(line.dropFirst(4))) }
                else if line.hasPrefix("--- "), files[last].status == "deleted" { files[last].path = strip(String(line.dropFirst(4))) }
                continue
            }
            switch line.first {
            case "+":
                addRow(.add, newNo, String(line.dropFirst()))
                newNo += 1
                files[last].adds += 1
            case "-":
                addRow(.del, oldNo, String(line.dropFirst()))
                oldNo += 1
                files[last].dels += 1
            case " ":
                addRow(.context, newNo, String(line.dropFirst()))
                oldNo += 1
                newNo += 1
            case "\\":
                addRow(.note, nil, line.dropFirst().trimmingCharacters(in: .whitespaces))
            case nil:
                if index < lines.count - 1 {
                    addRow(.context, newNo, "")
                    oldNo += 1
                    newNo += 1
                }
            default:
                break
            }
        }
        return files
    }

    private static func strip(_ path: String) -> String {
        var s = path
        if s.hasPrefix("\"") { s.removeFirst() }
        if s.hasPrefix("a/") || s.hasPrefix("b/") { s.removeFirst(2) }
        if s.hasSuffix("\"") { s.removeLast() }
        return s
    }
}

struct BPDiffSection: View {
    let diff: BPDiff
    @State private var files: [BPDiffFile]?

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            Text("Changes").font(.system(size: 15, weight: .semibold)).foregroundStyle(ChalkTheme.ink)
            if diff.truncated {
                BPNote(tone: .sun, title: "This diff was shortened because it was large.", text: "The files below are only part of what changed. The complete changes are in your repository.")
            }
            if !diff.omittedPaths.isEmpty {
                BPNote(title: "Not shown", text: diff.omittedPaths.joined(separator: ", ") + ". They were left out because they are sensitive or too large.")
            }
            if let files {
                ForEach(files) { file in BPDiffFileView(file: file, startOpen: files.count == 1) }
                if files.isEmpty, !diff.patch.isEmpty {
                    Text("The changes couldn't be displayed.").font(.system(size: 12.5)).foregroundStyle(ChalkTheme.muted)
                }
            } else {
                ProgressView().tint(ChalkTheme.mint)
            }
        }
        .task(id: diff.patch.count) { files = BPDiffParser.parse(diff.patch) }
    }
}

private struct BPDiffFileView: View {
    let file: BPDiffFile
    @State private var open: Bool
    @State private var shown = 400

    init(file: BPDiffFile, startOpen: Bool) {
        self.file = file
        _open = State(initialValue: startOpen)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            Button { open.toggle() } label: {
                HStack(spacing: 8) {
                    Image(systemName: open ? "chevron.down" : "chevron.right").font(.system(size: 10, weight: .bold)).foregroundStyle(ChalkTheme.faint)
                    Text(file.path).font(.chalkMono(12)).foregroundStyle(ChalkTheme.ink).multilineTextAlignment(.leading)
                    if file.status != "modified" {
                        BPChip(text: file.status == "added" ? "New file" : (file.status == "deleted" ? "Deleted" : "Renamed"), tone: .muted)
                    }
                    Spacer(minLength: 4)
                    BPPlusMinus(adds: file.adds, dels: file.dels)
                }
                .padding(10)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            if open {
                Rectangle().fill(ChalkTheme.line).frame(height: 1)
                if file.binary {
                    Text("This is a binary file, so there's no text to show.").font(.system(size: 12)).foregroundStyle(ChalkTheme.muted).padding(10)
                } else if file.rows.isEmpty {
                    Text(file.status == "renamed" ? "Renamed without other changes." : "No line changes to show.").font(.system(size: 12)).foregroundStyle(ChalkTheme.muted).padding(10)
                } else {
                    VStack(alignment: .leading, spacing: 0) {
                        ForEach(file.rows.prefix(shown)) { row in BPDiffRowView(row: row) }
                    }
                    .textSelection(.enabled)
                    if file.rows.count > shown {
                        Button("Show \(file.rows.count - shown) more lines") { shown += 1500 }
                            .buttonStyle(BPButtonStyle(compact: true)).padding(10)
                    }
                }
            }
        }
        .background(RoundedRectangle(cornerRadius: 12, style: .continuous).fill(ChalkTheme.bg2))
        .clipShape(RoundedRectangle(cornerRadius: 12, style: .continuous))
        .overlay(RoundedRectangle(cornerRadius: 12, style: .continuous).strokeBorder(ChalkTheme.line, lineWidth: 1))
    }
}

private struct BPDiffRowView: View {
    let row: BPDiffRow

    var body: some View {
        HStack(alignment: .top, spacing: 6) {
            Text(row.number.map(String.init) ?? "").frame(width: 34, alignment: .trailing).foregroundStyle(ChalkTheme.faint)
            Text(sign).frame(width: 10).foregroundStyle(tint)
            Text(row.text.isEmpty ? " " : row.text).foregroundStyle(row.kind == .hunk || row.kind == .note ? ChalkTheme.faint : ChalkTheme.inkSoft)
                .frame(maxWidth: .infinity, alignment: .leading)
        }
        .font(.chalkMono(11))
        .padding(.horizontal, 8)
        .padding(.vertical, 1)
        .background(background)
        .accessibilityElement(children: .combine)
        .accessibilityLabel(accessibility)
    }

    private var sign: String {
        switch row.kind {
        case .add: return "+"
        case .del: return "−"
        default: return ""
        }
    }

    private var tint: Color { row.kind == .add ? ChalkTheme.mint : ChalkTheme.coral }

    private var background: Color {
        switch row.kind {
        case .add: return ChalkTheme.mint.opacity(0.10)
        case .del: return ChalkTheme.coral.opacity(0.10)
        case .hunk: return ChalkTheme.lilac.opacity(0.08)
        default: return Color.clear
        }
    }

    private var accessibility: String {
        switch row.kind {
        case .add: return "Added: \(row.text)"
        case .del: return "Removed: \(row.text)"
        default: return row.text
        }
    }
}
