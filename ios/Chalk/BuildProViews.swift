import SwiftUI
#if canImport(UIKit)
import UIKit
#elseif canImport(AppKit)
import AppKit
#endif

// Chalk Build Pro screens for the native clients.
//
// This file is identical in the iPhone and Mac targets. It only uses the palette both apps share
// (`ChalkTheme`), so the same code draws the Build entry point, the connection card, projects,
// tasks, the pairing and composer sheets. The task screen lives in `BuildProTaskViews.swift`.
//
// Rules this file keeps, as the web client does: show only what the server reports, say plainly
// when something is offline, paused or unverified, and never offer an upgrade or a purchase —
// Chalk Pro is invite-only.

// MARK: - Styling

extension BPTone {
    var color: Color {
        switch self {
        case .mint: return ChalkTheme.mint
        case .sun: return ChalkTheme.sun
        case .coral: return ChalkTheme.coral
        case .lilac: return ChalkTheme.lilac
        case .muted: return ChalkTheme.muted
        }
    }

    var soft: Color {
        switch self {
        case .mint: return ChalkTheme.mintSoft
        case .sun: return ChalkTheme.sunSoft
        case .coral: return ChalkTheme.coralSoft
        case .lilac: return ChalkTheme.lilacSoft
        case .muted: return ChalkTheme.panel3
        }
    }
}

struct BPButtonStyle: ButtonStyle {
    enum Kind { case primary, soft, danger, ghost }
    var kind: Kind = .soft
    var compact = false
    @Environment(\.isEnabled) private var isEnabled

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(.system(size: compact ? 12 : 13, weight: .semibold))
            .padding(.horizontal, compact ? 10 : 14)
            .padding(.vertical, compact ? 6 : 9)
            .foregroundStyle(foreground)
            .background(RoundedRectangle(cornerRadius: compact ? 9 : 11, style: .continuous).fill(fill))
            .overlay(
                RoundedRectangle(cornerRadius: compact ? 9 : 11, style: .continuous)
                    .strokeBorder(kind == .danger ? ChalkTheme.coral.opacity(0.4) : (kind == .ghost ? Color.clear : ChalkTheme.lineStrong), lineWidth: 1)
            )
            .opacity(isEnabled ? (configuration.isPressed ? 0.8 : 1) : 0.45)
            .contentShape(Rectangle())
    }

    private var foreground: Color {
        switch kind {
        case .primary: return ChalkTheme.bg
        case .danger: return ChalkTheme.coral
        case .ghost: return ChalkTheme.muted
        case .soft: return ChalkTheme.ink
        }
    }

    private var fill: Color {
        switch kind {
        case .primary: return ChalkTheme.ink
        case .ghost: return Color.clear
        default: return ChalkTheme.panel3
        }
    }
}

struct BPSurface: ViewModifier {
    var accent: Color? = nil
    func body(content: Content) -> some View {
        content
            .padding(16)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(RoundedRectangle(cornerRadius: 18, style: .continuous).fill(ChalkTheme.panel))
            .overlay(RoundedRectangle(cornerRadius: 18, style: .continuous).strokeBorder(ChalkTheme.line, lineWidth: 1))
            .overlay(alignment: .top) {
                if let accent {
                    Rectangle().fill(accent).frame(height: 2).clipShape(RoundedRectangle(cornerRadius: 18, style: .continuous))
                }
            }
    }
}

extension View {
    func bpSurface(_ accent: Color? = nil) -> some View { modifier(BPSurface(accent: accent)) }
}

func bpCopy(_ text: String) {
    #if canImport(UIKit)
    UIPasteboard.general.string = text
    #elseif canImport(AppKit)
    NSPasteboard.general.clearContents()
    NSPasteboard.general.setString(text, forType: .string)
    #endif
}

struct BPPulse: View {
    var tone: BPTone = .mint
    @State private var on = false

    var body: some View {
        Circle()
            .fill(tone.color)
            .frame(width: 7, height: 7)
            .opacity(on ? 0.35 : 1)
            .animation(.easeInOut(duration: 0.9).repeatForever(autoreverses: true), value: on)
            .onAppear { on = true }
            .accessibilityHidden(true)
    }
}

struct BPChip: View {
    let text: String
    var tone: BPTone = .muted
    var live = false
    var symbol: String? = nil

    var body: some View {
        HStack(spacing: 5) {
            if let symbol {
                Image(systemName: symbol).font(.system(size: 10, weight: .semibold))
            } else if live {
                BPPulse(tone: tone)
            } else {
                Circle().fill(tone.color).frame(width: 6, height: 6)
            }
            Text(text).font(.system(size: 11.5, weight: .semibold))
        }
        .foregroundStyle(tone.color)
        .padding(.horizontal, 9)
        .padding(.vertical, 4)
        .background(Capsule().fill(tone.soft))
        .overlay(Capsule().strokeBorder(tone.color.opacity(0.25), lineWidth: 1))
        .fixedSize()
    }
}

struct BPEyebrow: View {
    let text: String
    var color: Color = ChalkTheme.faint
    var body: some View {
        Text(text.uppercased()).font(.system(size: 11, weight: .semibold)).tracking(0.8).foregroundStyle(color)
    }
}

struct BPNote: View {
    var tone: BPTone = .muted
    var title: String? = nil
    let text: String

    var body: some View {
        VStack(alignment: .leading, spacing: 3) {
            if let title { Text(title).font(.system(size: 13, weight: .semibold)).foregroundStyle(ChalkTheme.ink) }
            Text(text).font(.system(size: 13)).foregroundStyle(ChalkTheme.inkSoft).fixedSize(horizontal: false, vertical: true)
        }
        .padding(12)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(RoundedRectangle(cornerRadius: 12, style: .continuous).fill(tone == .muted ? ChalkTheme.bg2 : tone.soft))
        .overlay(RoundedRectangle(cornerRadius: 12, style: .continuous).strokeBorder(tone == .muted ? ChalkTheme.line : tone.color.opacity(0.3), lineWidth: 1))
    }
}

struct BPCommandBox: View {
    @EnvironmentObject private var store: BuildProStore
    let text: String
    var label = "Copy"

    var body: some View {
        HStack(alignment: .top, spacing: 10) {
            Text(text)
                .font(.chalkMono(12.5))
                .foregroundStyle(ChalkTheme.ink)
                .textSelection(.enabled)
                .fixedSize(horizontal: false, vertical: true)
                .frame(maxWidth: .infinity, alignment: .leading)
            Button {
                bpCopy(text)
                store.notify("Copied")
            } label: {
                Label(label, systemImage: "doc.on.doc")
            }
            .buttonStyle(BPButtonStyle(kind: .soft, compact: true))
            .accessibilityLabel("Copy \(BPFormat.clip(text, 60))")
        }
        .padding(12)
        .background(RoundedRectangle(cornerRadius: 12, style: .continuous).fill(ChalkTheme.bg2))
        .overlay(RoundedRectangle(cornerRadius: 12, style: .continuous).strokeBorder(ChalkTheme.line, lineWidth: 1))
    }
}

struct BPSheetFrame: ViewModifier {
    func body(content: Content) -> some View {
        #if os(macOS)
        content.frame(width: 560).frame(minHeight: 440, maxHeight: 700)
        #else
        content
        #endif
    }
}

/// An error that tells the person what happened and what to do next.
struct BPErrorNote: View {
    @EnvironmentObject private var store: BuildProStore
    let error: BuildProError
    var onOpenTask: (String) -> Void = { _ in }

    var body: some View {
        switch error.kind {
        case .limit:
            VStack(alignment: .leading, spacing: 6) {
                BPNote(tone: .sun, title: "You've reached a usage limit", text: error.message)
                if let r = error.resetsAt {
                    Text("Usage resets \(BPFormat.when(r)).").font(.system(size: 12)).foregroundStyle(ChalkTheme.muted)
                }
            }
        case .offline:
            VStack(alignment: .leading, spacing: 6) {
                BPNote(tone: .sun, title: "Your computer is offline", text: error.message)
                Text("You can queue the task until your computer is back. Chalk starts it when the agent returns, for up to 30 minutes.")
                    .font(.system(size: 12)).foregroundStyle(ChalkTheme.muted)
            }
        case .busy:
            VStack(alignment: .leading, spacing: 8) {
                BPNote(tone: .sun, title: "This project is busy", text: error.message)
                Text("Wait for it to finish, or run an Inspect only task, which can run alongside.")
                    .font(.system(size: 12)).foregroundStyle(ChalkTheme.muted)
                if let holder = error.holderTaskId {
                    Button("Open the task that's running") { onOpenTask(holder) }
                        .buttonStyle(BPButtonStyle(kind: .soft, compact: true))
                }
            }
        case .unavailable:
            BPNote(tone: .coral, title: "That project isn't available", text: error.message + " Find the project again from Projects, then retry.")
        case .missing:
            BPNote(tone: .coral, text: "That project isn't connected any more. Go back and pick another.")
        case .pro:
            BPNote(tone: .sun, title: "Build Pro isn't available on your account", text: error.message)
        case .other:
            BPNote(tone: .coral, text: error.message)
        }
    }
}

// MARK: - Root

/// The Build screen: invite-only explanation for everyone else, the real thing for Chalk Pro.
struct BuildProView: View {
    @EnvironmentObject private var store: BuildProStore

    var body: some View {
        ZStack {
            ChalkTheme.bg.ignoresSafeArea()
            ScrollView {
                page
                    .padding(20)
                    .frame(maxWidth: 920, alignment: .leading)
                    .frame(maxWidth: .infinity)
            }
            .id(store.route?.key ?? "home")
            .refreshable { await store.loadOverview(quiet: true) }
        }
        // Polling lives and dies with this screen.
        .task { await store.pollOverview() }
        .sheet(item: $store.sheet) { sheet in
            BPSheetHost(sheet: sheet).environmentObject(store)
        }
    }

    @ViewBuilder
    private var page: some View {
        if store.entitled, let route = store.route {
            switch route {
            case .project(let id): BuildProProjectPage(projectId: id)
            case .task(let id): BuildProTaskPage(store: store, taskId: id)
            }
        } else {
            BuildProHome()
        }
    }
}

private struct BPSheetHost: View {
    let sheet: BPSheet

    var body: some View {
        switch sheet {
        case .pairing:
            BPPairingSheet()
        case .discover(let deviceId, let relocate):
            BPDiscoverSheet(deviceId: deviceId, relocateProjectId: relocate)
        case .composer(let project, let parent, let kind):
            BPComposerSheet(projectId: project, parentTaskId: parent, initialKind: kind)
        }
    }
}

// MARK: - Home

struct BPHeader<Trailing: View>: View {
    var eyebrow = "Chalk Build Pro"
    let title: String
    var subtitle: String? = nil
    @ViewBuilder var trailing: () -> Trailing

    var body: some View {
        HStack(alignment: .bottom, spacing: 12) {
            VStack(alignment: .leading, spacing: 4) {
                BPEyebrow(text: eyebrow, color: ChalkTheme.mint)
                Text(title).font(.chalkSerif(32, weight: .medium)).foregroundStyle(ChalkTheme.ink)
                if let subtitle {
                    Text(subtitle).font(.system(size: 13)).foregroundStyle(ChalkTheme.muted).fixedSize(horizontal: false, vertical: true)
                }
            }
            Spacer(minLength: 8)
            trailing()
        }
    }
}

struct BuildProHome: View {
    @EnvironmentObject private var store: BuildProStore

    var body: some View {
        VStack(alignment: .leading, spacing: 18) {
            BPHeader(
                title: "Build",
                subtitle: "A coding agent that works on your own computer. Describe a change; Chalk makes it there, checks it, and shows you exactly what happened."
            ) {
                if store.entitled {
                    Button {
                        store.sheet = .composer(projectId: nil, parentTaskId: nil, prefillKind: "edit")
                    } label: {
                        Label("New task", systemImage: "plus")
                    }
                    .buttonStyle(BPButtonStyle(kind: .primary))
                }
            }
            if let overview = store.overview {
                if overview.entitled {
                    BPEntitledHome(overview: overview)
                } else {
                    BPInviteCard(overview: overview)
                }
            } else if let error = store.loadError, !store.loading {
                BPLoadErrorCard(error: error)
            } else {
                ProgressView().tint(ChalkTheme.mint).frame(maxWidth: .infinity).padding(.top, 40)
            }
        }
    }
}

/// What everyone else sees: an honest explanation, and nothing to buy.
struct BPInviteCard: View {
    let overview: BPOverview

    private static let fallback = "Chalk Pro is invite-only; it includes higher limits and advanced capabilities such as Build Pro."

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            BPEyebrow(text: "Chalk Pro · invite-only", color: ChalkTheme.lilac)
            Text("Build Pro isn't on your account").font(.chalkSerif(22, weight: .medium)).foregroundStyle(ChalkTheme.ink)
            Text(overview.message.isEmpty ? Self.fallback : overview.message)
                .font(.system(size: 14)).foregroundStyle(ChalkTheme.inkSoft).fixedSize(horizontal: false, vertical: true)
            VStack(alignment: .leading, spacing: 6) {
                point("Describe a change in plain words; a coding agent makes it on your own computer.")
                point("It asks before anything risky, and you can review every change before you rely on it.")
                point("It tells you honestly when it could not check its own work.")
            }
            Text("Your plan: \(overview.plan.label)").font(.system(size: 12)).foregroundStyle(ChalkTheme.faint)
        }
        .bpSurface(ChalkTheme.lilac)
        .accessibilityElement(children: .contain)
    }

    private func point(_ text: String) -> some View {
        HStack(alignment: .top, spacing: 8) {
            Text("•").foregroundStyle(ChalkTheme.faint)
            Text(text).font(.system(size: 13)).foregroundStyle(ChalkTheme.muted).fixedSize(horizontal: false, vertical: true)
        }
    }
}

struct BPLoadErrorCard: View {
    @EnvironmentObject private var store: BuildProStore
    let error: BuildProError

    var body: some View {
        let missing = error.status == 404
        VStack(alignment: .leading, spacing: 10) {
            Text(missing ? "Build Pro isn't available on this server" : "Couldn't load Build Pro")
                .font(.system(size: 16, weight: .semibold)).foregroundStyle(ChalkTheme.ink)
            Text(missing ? "This Chalk server doesn't have Build Pro turned on." : error.message)
                .font(.system(size: 13)).foregroundStyle(ChalkTheme.inkSoft).fixedSize(horizontal: false, vertical: true)
            if !missing {
                Button { Task { await store.loadOverview() } } label: { Label("Try again", systemImage: "arrow.clockwise") }
                    .buttonStyle(BPButtonStyle())
            }
        }
        .bpSurface(ChalkTheme.coral)
    }
}

private struct BPEntitledHome: View {
    @EnvironmentObject private var store: BuildProStore
    let overview: BPOverview

    var body: some View {
        VStack(alignment: .leading, spacing: 18) {
            if store.stale {
                Text("Can't reach Chalk right now. Showing what it last reported.")
                    .font(.system(size: 12.5)).foregroundStyle(ChalkTheme.sun)
            }
            BPAgentCard(agent: overview.agent)
            let attention = overview.tasks.filter { $0.needsAttention }
            if !attention.isEmpty {
                VStack(alignment: .leading, spacing: 8) {
                    BPEyebrow(text: "Needs your attention", color: ChalkTheme.sun)
                    ForEach(attention) { BPTaskRow(task: $0) }
                }
            }
            BPTabBar(overview: overview)
            switch store.tab {
            case .projects: BPProjectsPanel(overview: overview)
            case .tasks: BPTasksPanel(overview: overview)
            case .computers: BPComputersPanel(overview: overview)
            case .usage: BPUsagePanel(overview: overview)
            }
        }
    }
}

// MARK: - Connection card

struct BPAgentCard: View {
    @EnvironmentObject private var store: BuildProStore
    let agent: BPAgent

    private var name: String { agent.deviceName ?? "your computer" }

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            switch agent.state {
            case .online: online
            case .offline: offline
            case .none, .unknown: none
            }
        }
        .bpSurface(accent)
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Desktop agent status")
    }

    private var accent: Color {
        switch agent.state {
        case .online: return ChalkTheme.mint
        case .offline: return ChalkTheme.sun
        default: return ChalkTheme.muted
        }
    }

    @ViewBuilder private var online: some View {
        HStack(spacing: 8) {
            BPPulse(tone: .mint)
            Text("Connected to \(name)").font(.system(size: 16, weight: .semibold)).foregroundStyle(ChalkTheme.ink)
        }
        Text(agent.explanation.isEmpty ? "The Chalk Desktop Agent is running, so Chalk can read, change and test your connected projects." : agent.explanation)
            .font(.system(size: 13)).foregroundStyle(ChalkTheme.inkSoft).fixedSize(horizontal: false, vertical: true)
        Text("Last heard from \(BPFormat.ago(agent.lastSeenAt, now: store.now))").font(.system(size: 12)).foregroundStyle(ChalkTheme.faint)
        can(
            yes: ["Read the projects you connected", "Make changes and run tests when you ask", "Stop and ask you before anything risky"],
            no: ["Reach folders you haven't authorised", "Give itself more permission than you set on your computer", "Push or publish anything without asking"]
        )
    }

    @ViewBuilder private var offline: some View {
        HStack(spacing: 8) {
            Circle().fill(ChalkTheme.sun).frame(width: 8, height: 8)
            Text("\(name) is offline").font(.system(size: 16, weight: .semibold)).foregroundStyle(ChalkTheme.ink)
        }
        Text(agent.explanation.isEmpty
            ? "Chalk can still talk about your projects from what it last knew, but it can't read, change or test the repository until the Chalk Desktop Agent is running on \(name)."
            : agent.explanation)
            .font(.system(size: 13)).foregroundStyle(ChalkTheme.inkSoft).fixedSize(horizontal: false, vertical: true)
        Text("Last heard from \(BPFormat.ago(agent.lastSeenAt, now: store.now))").font(.system(size: 12)).foregroundStyle(ChalkTheme.faint)
        can(
            yes: ["Discuss your projects from what it last knew", "Queue a task to start when the computer is back (up to 30 minutes)"],
            no: ["Read, change or test the repository", "Start a task right now"]
        )
        Text("Chalk's helper starts by itself when that computer logs in. Make sure it is on, awake and online.")
            .font(.system(size: 12)).foregroundStyle(ChalkTheme.muted).fixedSize(horizontal: false, vertical: true)
        #if os(macOS)
        BPRestartHelperButton()
        #endif
    }

    @ViewBuilder private var none: some View {
        Text("No computer connected yet").font(.system(size: 16, weight: .semibold)).foregroundStyle(ChalkTheme.ink)
        Text(agent.explanation.isEmpty
            ? "Build Pro works on the computer where your projects live. Connect it once and Chalk can read, change and test them from here. Until then Chalk can only chat."
            : agent.explanation)
            .font(.system(size: 13)).foregroundStyle(ChalkTheme.inkSoft).fixedSize(horizontal: false, vertical: true)
        #if os(macOS)
        Button { store.sheet = .pairing } label: { Label("Set up this Mac", systemImage: "laptopcomputer") }
            .buttonStyle(BPButtonStyle(kind: .primary))
        #else
        Button { store.sheet = .pairing } label: { Label("Connect your computer", systemImage: "laptopcomputer") }
            .buttonStyle(BPButtonStyle(kind: .primary))
        #endif
    }

    private func can(yes: [String], no: [String]) -> some View {
        ViewThatFits(in: .horizontal) {
            HStack(alignment: .top, spacing: 20) {
                list("Chalk can right now", yes)
                list("Chalk can't", no)
            }
            VStack(alignment: .leading, spacing: 10) {
                list("Chalk can right now", yes)
                list("Chalk can't", no)
            }
        }
        .padding(.top, 2)
    }

    private func list(_ title: String, _ items: [String]) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(title).font(.system(size: 12, weight: .semibold)).foregroundStyle(ChalkTheme.muted)
            ForEach(items, id: \.self) { item in
                HStack(alignment: .top, spacing: 6) {
                    Text("•").foregroundStyle(ChalkTheme.faint)
                    Text(item).font(.system(size: 12.5)).foregroundStyle(ChalkTheme.muted).fixedSize(horizontal: false, vertical: true)
                }
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}

// MARK: - Tabs

private struct BPTabBar: View {
    @EnvironmentObject private var store: BuildProStore
    let overview: BPOverview

    var body: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 8) {
                ForEach(BPTab.allCases) { tab in
                    Button { store.tab = tab } label: {
                        HStack(spacing: 6) {
                            Text(tab.title)
                            if let n = count(tab), n > 0 {
                                Text("\(n)").font(.system(size: 11, weight: .semibold)).foregroundStyle(ChalkTheme.faint)
                            }
                        }
                        .font(.system(size: 13, weight: .semibold))
                        .foregroundStyle(store.tab == tab ? ChalkTheme.ink : ChalkTheme.muted)
                        .padding(.horizontal, 14)
                        .padding(.vertical, 8)
                        .background(Capsule().fill(store.tab == tab ? ChalkTheme.panel3 : Color.clear))
                        .overlay(Capsule().strokeBorder(store.tab == tab ? ChalkTheme.lineStrong : ChalkTheme.line, lineWidth: 1))
                    }
                    .buttonStyle(.plain)
                    .accessibilityAddTraits(store.tab == tab ? .isSelected : [])
                }
            }
        }
    }

    private func count(_ tab: BPTab) -> Int? {
        switch tab {
        case .projects: return overview.projects.count
        case .computers: return overview.devices.count
        default: return nil
        }
    }
}

// MARK: - Projects

private struct BPProjectsPanel: View {
    @EnvironmentObject private var store: BuildProStore
    let overview: BPOverview

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack {
                Text("Your projects").font(.system(size: 15, weight: .semibold)).foregroundStyle(ChalkTheme.ink)
                Spacer()
                if !overview.devices.isEmpty {
                    Button { store.sheet = .discover(deviceId: nil, relocateProjectId: nil) } label: {
                        Label("Find projects", systemImage: "magnifyingglass")
                    }
                    .buttonStyle(BPButtonStyle(compact: true))
                }
            }
            if overview.projects.isEmpty {
                empty
            } else {
                ForEach(overview.projects) { BPProjectCard(project: $0) }
            }
        }
    }

    private var empty: some View {
        let noComputer = overview.agent.state == .none
        return VStack(spacing: 10) {
            Text(noComputer ? "Connect a computer to begin" : "No projects connected yet")
                .font(.system(size: 16, weight: .semibold)).foregroundStyle(ChalkTheme.ink)
            Text(noComputer
                ? "Chalk works inside project folders on your own computer. Connect the computer first, then choose which projects Chalk may work in."
                : "A project is a folder of code on your computer. Chalk can look inside the folders you've authorised and offer the ones it finds.")
                .font(.system(size: 13)).foregroundStyle(ChalkTheme.muted).multilineTextAlignment(.center)
            if noComputer {
                Button { store.sheet = .pairing } label: { Label("Connect your computer", systemImage: "laptopcomputer") }
                    .buttonStyle(BPButtonStyle(kind: .primary))
            } else {
                Button { store.sheet = .discover(deviceId: nil, relocateProjectId: nil) } label: { Label("Find projects on this computer", systemImage: "magnifyingglass") }
                    .buttonStyle(BPButtonStyle(kind: .primary))
            }
        }
        .frame(maxWidth: .infinity)
        .padding(.vertical, 28)
        .padding(.horizontal, 12)
    }
}

/// The git line: branch and whether there are uncommitted changes.
private func bpGitLine(_ project: BPProject) -> String? {
    guard let git = project.git else { return nil }
    var bits: [String] = []
    if git.detached {
        bits.append("detached at \(BPFormat.short(git.head))")
    } else if let branch = git.branch {
        bits.append(branch)
    }
    if git.dirty {
        bits.append(BPFormat.plural(git.changedFiles, "file", "files") + " with uncommitted changes")
    } else if git.branch != nil {
        bits.append("no uncommitted changes")
    }
    return bits.isEmpty ? nil : bits.joined(separator: " · ")
}

struct BPFreshnessChip: View {
    let freshness: String
    var body: some View {
        let f = BPFreshness.describe(freshness)
        BPChip(text: f.label, tone: f.tone, live: freshness == "refreshing")
            .accessibilityLabel("Freshness: \(f.label). \(f.note)")
    }
}

struct BPProjectCard: View {
    @EnvironmentObject private var store: BuildProStore
    let project: BPProject

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(alignment: .firstTextBaseline, spacing: 8) {
                Button { store.open(project: project.id) } label: {
                    Text(project.name).font(.system(size: 16, weight: .semibold)).foregroundStyle(ChalkTheme.ink).multilineTextAlignment(.leading)
                }
                .buttonStyle(.plain)
                .accessibilityLabel("Open project \(project.name)")
                Spacer(minLength: 6)
                BPFreshnessChip(freshness: project.freshness)
            }
            meta("folder", project.displayPath, mono: true)
            if !project.stack.isEmpty { meta(nil, project.stack) }
            if let git = bpGitLine(project) { meta("arrow.triangle.branch", git) }
            meta("laptopcomputer", project.deviceName + (project.online == false ? " (offline)" : ""))
            meta("clock", checkedLine)
            if let active = project.activeTaskId {
                Button("A task is running — open it") { store.open(task: active) }
                    .buttonStyle(BPButtonStyle(compact: true))
            }
            HStack(spacing: 8) {
                Button("New task") { store.sheet = .composer(projectId: project.id, parentTaskId: nil, prefillKind: "edit") }
                    .buttonStyle(BPButtonStyle(kind: .primary, compact: true))
                    .disabled(project.isUnavailable)
                if project.isUnavailable {
                    Button { store.sheet = .discover(deviceId: nil, relocateProjectId: project.id) } label: { Label("Find it again", systemImage: "magnifyingglass") }
                        .buttonStyle(BPButtonStyle(compact: true))
                } else {
                    Button { Task { await store.refresh(project: project) } } label: { Label("Refresh", systemImage: "arrow.clockwise") }
                        .buttonStyle(BPButtonStyle(compact: true))
                        .disabled(project.isRefreshing)
                }
                Button("Details") { store.open(project: project.id) }
                    .buttonStyle(BPButtonStyle(kind: .ghost, compact: true))
            }
            .padding(.top, 2)
        }
        .bpSurface()
    }

    private var checkedLine: String {
        var line = "Checked \(BPFormat.ago(project.updatedAt, now: store.now))"
        if let active = project.lastActivityAt { line += " · active \(BPFormat.ago(active, now: store.now))" }
        return line
    }

    private func meta(_ symbol: String?, _ text: String, mono: Bool = false) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: 6) {
            if let symbol {
                Image(systemName: symbol).font(.system(size: 11)).foregroundStyle(ChalkTheme.faint).frame(width: 14)
            }
            Text(text)
                .font(mono ? .chalkMono(12) : .system(size: 12.5))
                .foregroundStyle(ChalkTheme.muted)
                .fixedSize(horizontal: false, vertical: true)
        }
    }
}

// MARK: - Tasks

struct BPTaskRow: View {
    @EnvironmentObject private var store: BuildProStore
    let task: BPTaskSummary
    var showProject = true

    var body: some View {
        Button { store.open(task: task.id) } label: {
            VStack(alignment: .leading, spacing: 6) {
                HStack(spacing: 6) {
                    BPChip(text: task.label, tone: task.tone, live: BPState.info(task.state)?.live ?? false)
                    if task.isInspect { BPChip(text: "Inspect only", tone: .muted) }
                    Spacer(minLength: 0)
                }
                Text(BPFormat.oneLine(task.instruction).isEmpty ? "Task" : BPFormat.oneLine(task.instruction))
                    .font(.system(size: 14)).foregroundStyle(ChalkTheme.ink).lineLimit(2).multilineTextAlignment(.leading)
                HStack(spacing: 10) {
                    if showProject { Text(task.projectName) }
                    if !task.deviceName.isEmpty { Text(task.deviceName) }
                    Text(BPFormat.ago(task.updatedAt > 0 ? task.updatedAt : task.createdAt, now: store.now))
                    if !task.isInspect && (task.isFinal || task.changedFileCount > 0) {
                        Text(BPFormat.plural(task.changedFileCount, "file changed", "files changed"))
                    }
                }
                .font(.system(size: 12)).foregroundStyle(ChalkTheme.faint).lineLimit(1)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .bpSurface(task.needsAttention ? ChalkTheme.sun : nil)
        }
        .buttonStyle(.plain)
    }
}

private struct BPTasksPanel: View {
    @EnvironmentObject private var store: BuildProStore
    let overview: BPOverview

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack {
                Text("History").font(.system(size: 15, weight: .semibold)).foregroundStyle(ChalkTheme.ink)
                Spacer()
                if overview.projects.count > 1 {
                    Picker("Project", selection: $store.historyFilter) {
                        Text("All projects").tag("")
                        ForEach(overview.projects) { Text($0.name).tag($0.id) }
                    }
                    .pickerStyle(.menu)
                    .labelsHidden()
                    .tint(ChalkTheme.mint)
                }
            }
            let tasks = store.visibleTasks
            if tasks.isEmpty {
                VStack(spacing: 10) {
                    Text("No tasks yet").font(.system(size: 16, weight: .semibold)).foregroundStyle(ChalkTheme.ink)
                    Text("When you ask Chalk to do something in a project, it shows up here, and you can reopen it any time.")
                        .font(.system(size: 13)).foregroundStyle(ChalkTheme.muted).multilineTextAlignment(.center)
                    if !overview.projects.isEmpty {
                        Button { store.sheet = .composer(projectId: nil, parentTaskId: nil, prefillKind: "edit") } label: { Label("New task", systemImage: "plus") }
                            .buttonStyle(BPButtonStyle(kind: .primary))
                    }
                }
                .frame(maxWidth: .infinity).padding(.vertical, 28)
            } else {
                ForEach(tasks) { BPTaskRow(task: $0) }
            }
            if store.canShowOlder && !tasks.isEmpty {
                Button(store.loadingOlder ? "Loading…" : "Show older tasks") { Task { await store.loadOlderTasks() } }
                    .buttonStyle(BPButtonStyle())
                    .disabled(store.loadingOlder)
            }
        }
    }
}

// MARK: - Computers and access

private struct BPComputersPanel: View {
    @EnvironmentObject private var store: BuildProStore
    let overview: BPOverview

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack {
                Text("Your computers").font(.system(size: 15, weight: .semibold)).foregroundStyle(ChalkTheme.ink)
                Spacer()
                Button { store.sheet = .pairing } label: { Label(BPSetupCopy.connectButton, systemImage: "laptopcomputer") }
                    .buttonStyle(BPButtonStyle(compact: true))
            }
            if overview.devices.isEmpty {
                Text("No computers connected.").font(.system(size: 13)).foregroundStyle(ChalkTheme.muted)
            }
            ForEach(overview.devices) { BPDeviceCard(device: $0) }
            access
        }
    }

    @ViewBuilder private var access: some View {
        VStack(alignment: .leading, spacing: 8) {
            Text("What the agent can access").font(.system(size: 15, weight: .semibold)).foregroundStyle(ChalkTheme.ink)
            Text("Chalk can only do what these permissions allow, and only inside folders you chose on your computer. To allow more, you change it on the computer itself, so nobody can widen access remotely.")
                .font(.system(size: 12.5)).foregroundStyle(ChalkTheme.muted).fixedSize(horizontal: false, vertical: true)
            if overview.capabilities.isEmpty {
                Text("The server didn't list any permissions.").font(.system(size: 12.5)).foregroundStyle(ChalkTheme.faint)
            }
            ForEach(overview.capabilities) { cap in
                VStack(alignment: .leading, spacing: 1) {
                    Text(cap.label).font(.system(size: 13, weight: .semibold)).foregroundStyle(ChalkTheme.ink)
                    if !cap.description.isEmpty {
                        Text(cap.description).font(.system(size: 12.5)).foregroundStyle(ChalkTheme.muted).fixedSize(horizontal: false, vertical: true)
                    }
                }
                .padding(.vertical, 2)
            }
        }
        .bpSurface()
        .padding(.top, 6)
    }
}

private struct BPDeviceCard: View {
    @EnvironmentObject private var store: BuildProStore
    let device: BPDevice
    @State private var confirmRevoke = false
    @State private var revoking = false

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(alignment: .firstTextBaseline) {
                Text(device.name).font(.system(size: 16, weight: .semibold)).foregroundStyle(ChalkTheme.ink)
                Spacer(minLength: 6)
                BPChip(text: device.online ? "Online" : "Offline", tone: device.online ? .mint : .muted, live: device.online)
            }
            let system = [device.platform, device.agentVersion.isEmpty ? nil : "agent \(device.agentVersion)"].compactMap { $0 }.filter { !$0.isEmpty }.joined(separator: " · ")
            Text(system.isEmpty ? "Unknown system" : system).font(.system(size: 12.5)).foregroundStyle(ChalkTheme.muted)
            Text((device.online ? "Online now" : "Last seen \(BPFormat.ago(device.lastSeenAt, now: store.now))") + (device.createdAt.map { " · connected \(BPFormat.day($0))" } ?? ""))
                .font(.system(size: 12)).foregroundStyle(ChalkTheme.faint)
            ForEach(device.engines) { engine in
                Text("\(engine.name)\(engine.version.map { " \($0)" } ?? ""): \(engine.available ? "ready" : (engine.note ?? "not available"))")
                    .font(.system(size: 12)).foregroundStyle(engine.available ? ChalkTheme.muted : ChalkTheme.sun)
            }
            if device.authorizedRoots.isEmpty {
                Text("No folders yet. Chalk can only look inside folders you choose on the computer itself.")
                    .font(.system(size: 12)).foregroundStyle(ChalkTheme.faint).fixedSize(horizontal: false, vertical: true)
            } else {
                VStack(alignment: .leading, spacing: 2) {
                    Text("Folders Chalk may look in (set on the computer):").font(.system(size: 12)).foregroundStyle(ChalkTheme.faint)
                    ForEach(device.authorizedRoots, id: \.self) { Text($0).font(.chalkMono(11.5)).foregroundStyle(ChalkTheme.muted) }
                }
            }
            HStack(spacing: 8) {
                #if os(macOS)
                BPAddFolderButton(deviceID: device.id)
                #endif
                Button { store.sheet = .discover(deviceId: device.id, relocateProjectId: nil) } label: { Label("Find projects", systemImage: "magnifyingglass") }
                    .buttonStyle(BPButtonStyle(compact: true))
                    .disabled(!device.online)
                Button("Revoke") { confirmRevoke = true }
                    .buttonStyle(BPButtonStyle(kind: .danger, compact: true))
                    .disabled(revoking)
            }
            .padding(.top, 2)
        }
        .bpSurface()
        .confirmationDialog(
            "Revoke \(device.name)? Any task running there stops and is marked Interrupted. Chalk can't reach this computer until you pair it again. Nothing on the computer is deleted.",
            isPresented: $confirmRevoke,
            titleVisibility: .visible
        ) {
            Button("Revoke this computer", role: .destructive) {
                revoking = true
                Task {
                    _ = await store.revoke(device: device)
                    revoking = false
                }
            }
            Button("Cancel", role: .cancel) {}
        }
    }
}

// MARK: - Usage

private struct BPUsagePanel: View {
    let overview: BPOverview

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("Build Pro usage").font(.system(size: 15, weight: .semibold)).foregroundStyle(ChalkTheme.ink)
            if overview.usage.isEmpty {
                Text("Nothing used yet this period.").font(.system(size: 13)).foregroundStyle(ChalkTheme.muted)
            }
            ForEach(overview.usage) { meter in
                VStack(alignment: .leading, spacing: 4) {
                    HStack {
                        Text(meter.label).font(.system(size: 13)).foregroundStyle(ChalkTheme.ink)
                        Spacer()
                        Text(meter.limit.map { "\(BPFormat.count(meter.used)) of \(BPFormat.count($0))" } ?? BPFormat.count(meter.used))
                            .font(.system(size: 12.5)).monospacedDigit().foregroundStyle(ChalkTheme.muted)
                    }
                    GeometryReader { geo in
                        let pct = meter.limit.map { min(1, Double(meter.used) / Double(max($0, 1))) } ?? 0
                        ZStack(alignment: .leading) {
                            Capsule().fill(ChalkTheme.panel3)
                            Capsule().fill(pct >= 0.9 ? ChalkTheme.coral : ChalkTheme.mint).frame(width: geo.size.width * pct)
                        }
                    }
                    .frame(height: 6)
                    if meter.limit != nil, let r = meter.resetsAt {
                        Text("Resets \(BPFormat.day(r))").font(.system(size: 11.5)).foregroundStyle(ChalkTheme.faint)
                    }
                }
            }
            Text("These limits exist to prevent runaway use, not to ration it. Model usage is counted when a task asks the model to work.")
                .font(.system(size: 11.5)).foregroundStyle(ChalkTheme.faint)
        }
    }
}

// MARK: - Project page

struct BPBackButton: View {
    @EnvironmentObject private var store: BuildProStore

    var body: some View {
        let previous: String = {
            guard store.path.count >= 2 else { return "Build" }
            if case .project = store.path[store.path.count - 2] { return "Project" }
            return "Task"
        }()
        Button { store.back() } label: { Label(previous, systemImage: "chevron.left") }
            .buttonStyle(.plain).foregroundStyle(ChalkTheme.muted).font(.system(size: 13, weight: .medium))
    }
}

struct BuildProProjectPage: View {
    @EnvironmentObject private var store: BuildProStore
    let projectId: String
    @State private var detail: BPProjectDetail?
    @State private var failure: BuildProError?
    @State private var confirmDisconnect = false

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            BPBackButton()
            if let detail {
                content(detail)
            } else if let failure {
                VStack(alignment: .leading, spacing: 10) {
                    Text(failure.status == 404 ? "That project isn't connected" : "Couldn't load this project")
                        .font(.system(size: 16, weight: .semibold)).foregroundStyle(ChalkTheme.ink)
                    Text(failure.message).font(.system(size: 13)).foregroundStyle(ChalkTheme.inkSoft)
                    Button("Try again") { Task { await load() } }.buttonStyle(BPButtonStyle())
                }
                .bpSurface(ChalkTheme.coral)
            } else {
                ProgressView().tint(ChalkTheme.mint).frame(maxWidth: .infinity).padding(.top, 30)
            }
        }
        .task(id: projectId) {
            await load()
            while !Task.isCancelled {
                try? await Task.sleep(nanoseconds: 12_000_000_000)
                if Task.isCancelled { break }
                await load()
            }
        }
    }

    private func load() async {
        do {
            let next = try await store.loadProject(projectId)
            detail = next
            failure = nil
        } catch let error as BuildProError {
            if error.cancelled { return }
            if detail == nil { failure = error }
        } catch {
            if detail == nil { failure = BuildProError(status: 0, message: error.localizedDescription) }
        }
    }

    @ViewBuilder
    private func content(_ detail: BPProjectDetail) -> some View {
        let p = store.project(projectId) ?? detail.project
        let fresh = BPFreshness.describe(p.freshness)
        VStack(alignment: .leading, spacing: 16) {
            VStack(alignment: .leading, spacing: 6) {
                BPEyebrow(text: "Project", color: ChalkTheme.mint)
                Text(p.name).font(.chalkSerif(28, weight: .medium)).foregroundStyle(ChalkTheme.ink)
                Text(p.displayPath).font(.chalkMono(12)).foregroundStyle(ChalkTheme.muted)
                if !p.stack.isEmpty { Text(p.stack).font(.system(size: 12.5)).foregroundStyle(ChalkTheme.muted) }
                if let git = bpGitLine(p) { Text(git).font(.system(size: 12.5)).foregroundStyle(ChalkTheme.muted) }
                HStack(spacing: 8) {
                    BPFreshnessChip(freshness: p.freshness)
                    Text("Checked \(BPFormat.ago(p.updatedAt, now: store.now))").font(.system(size: 12)).foregroundStyle(ChalkTheme.faint)
                }
            }
            BPNote(
                tone: p.freshness == "current" ? .muted : (p.isUnavailable || p.freshness == "needs_attention" ? .coral : .sun),
                title: fresh.label,
                text: (p.freshnessNote ?? fresh.note) + (p.online == false ? " The computer this project lives on is offline." : "")
            )
            HStack(spacing: 8) {
                Button { store.sheet = .composer(projectId: p.id, parentTaskId: nil, prefillKind: "edit") } label: { Label("Ask Chalk to do something", systemImage: "plus") }
                    .buttonStyle(BPButtonStyle(kind: .primary))
                    .disabled(p.isUnavailable)
                if p.isUnavailable {
                    Button { store.sheet = .discover(deviceId: nil, relocateProjectId: p.id) } label: { Label("Find it again", systemImage: "magnifyingglass") }
                        .buttonStyle(BPButtonStyle())
                } else {
                    Button { Task { await store.refresh(project: p) } } label: { Label("Refresh", systemImage: "arrow.clockwise") }
                        .buttonStyle(BPButtonStyle())
                        .disabled(p.isRefreshing)
                }
            }
            if p.isUnavailable {
                Text("Reconnect the project first. It can't run tasks while its folder is unavailable.").font(.system(size: 12)).foregroundStyle(ChalkTheme.muted)
            }
            about(p)
            checks(p)
            recent(detail)
            if !detail.memory.isEmpty { memory(detail) }
            Button("Disconnect this project") { confirmDisconnect = true }
                .buttonStyle(BPButtonStyle(kind: .danger, compact: true))
        }
        .confirmationDialog(
            "Disconnect \(p.name)? Chalk will stop working in this project and forget its notes. Your files, git history and folders on the computer are not touched. You can connect it again by searching for projects.",
            isPresented: $confirmDisconnect,
            titleVisibility: .visible
        ) {
            Button("Disconnect", role: .destructive) {
                Task {
                    if await store.disconnect(project: p) { store.goHome(tab: .projects) }
                }
            }
            Button("Cancel", role: .cancel) {}
        }
    }

    private func about(_ p: BPProject) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            Text("About this project").font(.system(size: 15, weight: .semibold)).foregroundStyle(ChalkTheme.ink)
            if let summary = p.summary {
                Text(summary).font(.system(size: 13.5)).foregroundStyle(ChalkTheme.inkSoft).fixedSize(horizontal: false, vertical: true)
            } else {
                Text("Chalk hasn't written a summary of this project yet. Run a refresh, or ask it to look around with an Inspect only task.")
                    .font(.system(size: 12.5)).foregroundStyle(ChalkTheme.muted)
            }
            if !p.description.isEmpty { Text(p.description).font(.system(size: 12.5)).foregroundStyle(ChalkTheme.muted) }
            if !p.entryPoints.isEmpty {
                Text("Where the project starts").font(.system(size: 12)).foregroundStyle(ChalkTheme.faint)
                ForEach(p.entryPoints, id: \.self) { Text($0).font(.chalkMono(12)).foregroundStyle(ChalkTheme.muted) }
            }
        }
        .bpSurface()
    }

    private func checks(_ p: BPProject) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            Text("How Chalk checks its work").font(.system(size: 15, weight: .semibold)).foregroundStyle(ChalkTheme.ink)
            Text("Chalk only calls a task \"verified\" when one of these actually ran and passed.").font(.system(size: 12.5)).foregroundStyle(ChalkTheme.muted)
            commandGroup("Build", p.buildCommands, empty: "No build command found.")
            commandGroup("Tests", p.testCommands, empty: "No test command found. Tasks here can finish, but only as \"not verified\".")
        }
        .bpSurface()
    }

    private func commandGroup(_ title: String, _ list: [BPCommand], empty: String) -> some View {
        VStack(alignment: .leading, spacing: 5) {
            Text(title).font(.system(size: 12)).foregroundStyle(ChalkTheme.faint)
            if list.isEmpty {
                Text(empty).font(.system(size: 12.5)).foregroundStyle(ChalkTheme.muted)
            }
            ForEach(list) { c in
                VStack(alignment: .leading, spacing: 2) {
                    HStack(spacing: 6) {
                        Text(c.label).font(.system(size: 13, weight: .semibold)).foregroundStyle(ChalkTheme.ink)
                        if c.lastOk == true { Image(systemName: "checkmark").font(.system(size: 11, weight: .bold)).foregroundStyle(ChalkTheme.mint).accessibilityLabel("The last run passed") }
                        if c.lastOk == false { Image(systemName: "xmark").font(.system(size: 11, weight: .bold)).foregroundStyle(ChalkTheme.coral).accessibilityLabel("The last run failed") }
                        Text(c.verifiedAt.map { "Verified \(BPFormat.ago($0, now: store.now))" } ?? "Not verified yet").font(.system(size: 11.5)).foregroundStyle(ChalkTheme.faint)
                    }
                    Text(c.command).font(.chalkMono(12)).foregroundStyle(ChalkTheme.muted).textSelection(.enabled)
                }
            }
        }
    }

    private func recent(_ detail: BPProjectDetail) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            Text("Recent tasks").font(.system(size: 15, weight: .semibold)).foregroundStyle(ChalkTheme.ink)
            if detail.tasks.isEmpty {
                Text("No tasks in this project yet.").font(.system(size: 12.5)).foregroundStyle(ChalkTheme.muted)
            }
            ForEach(detail.tasks) { BPTaskRow(task: $0, showProject: false) }
        }
    }

    private func memory(_ detail: BPProjectDetail) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            Text("What Chalk remembers").font(.system(size: 15, weight: .semibold)).foregroundStyle(ChalkTheme.ink)
            ForEach(detail.memory) { note in
                HStack(alignment: .top, spacing: 8) {
                    Text("•").foregroundStyle(ChalkTheme.faint)
                    Text(note.text).font(.system(size: 13)).foregroundStyle(ChalkTheme.inkSoft).fixedSize(horizontal: false, vertical: true)
                }
            }
        }
        .bpSurface()
    }
}

// MARK: - Composer

struct BPComposerSheet: View {
    @EnvironmentObject private var store: BuildProStore
    @Environment(\.dismiss) private var dismiss
    let projectId: String?
    let parentTaskId: String?
    let initialKind: String

    @State private var choice = ""
    @State private var kind = "edit"
    @State private var text = ""
    @State private var queue = false
    @State private var busy = false
    @State private var error: BuildProError?
    @State private var forcedOffline = false

    private let maxLength = 8000

    private var selected: BPProject? { store.project(choice) }
    private var offline: Bool {
        if forcedOffline { return true }
        if let p = selected { return p.online == false }
        return store.overview?.agent.state == .offline
    }
    private var trimmed: String { text.trimmingCharacters(in: .whitespacesAndNewlines) }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                Text(parentTaskId == nil ? "New task" : "Keep going").font(.chalkSerif(26, weight: .medium)).foregroundStyle(ChalkTheme.ink)
                Text(parentTaskId == nil
                    ? "Say what you want in your own words. Chalk will check your project first, then work on your computer."
                    : "Start a follow-up in the same project. It remembers the earlier task.")
                    .font(.system(size: 13)).foregroundStyle(ChalkTheme.muted).fixedSize(horizontal: false, vertical: true)
                if store.projects.isEmpty {
                    BPNote(tone: .sun, text: store.overview?.agent.state == BPAgent.State.none
                        ? "Connect your computer first, then choose a project for Chalk to work in."
                        : "Chalk needs a project to work in. Find the ones on your computer first.")
                } else {
                    projectPicker
                    kindPicker
                    Text("What should Chalk do?").font(.system(size: 12)).foregroundStyle(ChalkTheme.faint)
                    TextField("e.g. Fix the login button so it works on phones, then run the tests.", text: $text, axis: .vertical)
                        .lineLimit(5...12)
                        .textFieldStyle(.roundedBorder)
                    if text.count > maxLength - 500 {
                        Text("\(text.count) of \(maxLength) characters").font(.system(size: 11.5)).foregroundStyle(text.count > maxLength ? ChalkTheme.coral : ChalkTheme.faint)
                    }
                    if offline {
                        Toggle(isOn: $queue) {
                            VStack(alignment: .leading, spacing: 1) {
                                Text("Queue it until my computer is back").font(.system(size: 13.5))
                                Text("It waits up to 30 minutes for the agent to come online, then starts by itself.").font(.system(size: 11.5)).foregroundStyle(ChalkTheme.faint)
                            }
                        }
                        .tint(ChalkTheme.mint)
                    }
                    if let error {
                        BPErrorNote(error: error) { holder in
                            dismiss()
                            store.open(task: holder)
                        }
                    }
                }
                HStack {
                    Spacer()
                    Button("Cancel") { dismiss() }.buttonStyle(BPButtonStyle())
                    Button(busy ? "Starting…" : (parentTaskId == nil ? "Start task" : "Continue")) { Task { await submit() } }
                        .buttonStyle(BPButtonStyle(kind: .primary))
                        .disabled(busy || selected == nil || trimmed.isEmpty || text.count > maxLength || selected?.isUnavailable == true)
                }
            }
            .padding(22)
        }
        .background(ChalkTheme.bg)
        .modifier(BPSheetFrame())
        .onAppear {
            kind = initialKind == "inspect" ? "inspect" : "edit"
            if choice.isEmpty {
                let usable = store.projects.filter { !$0.isUnavailable }
                choice = usable.first(where: { $0.id == projectId })?.id ?? usable.first?.id ?? ""
            }
        }
    }

    @ViewBuilder private var projectPicker: some View {
        if parentTaskId != nil || projectId != nil && store.projects.count == 1 {
            if let p = selected {
                Text("In \(p.name)").font(.system(size: 13, weight: .semibold)).foregroundStyle(ChalkTheme.ink)
            }
        } else {
            Text("Project").font(.system(size: 12)).foregroundStyle(ChalkTheme.faint)
            Picker("Project", selection: $choice) {
                ForEach(store.projects) { p in
                    Text(p.name + (p.isUnavailable ? " (unavailable)" : "")).tag(p.id)
                }
            }
            .pickerStyle(.menu)
            .labelsHidden()
            .tint(ChalkTheme.mint)
        }
    }

    private var kindPicker: some View {
        VStack(alignment: .leading, spacing: 8) {
            Text("What may Chalk do?").font(.system(size: 12)).foregroundStyle(ChalkTheme.faint)
            option("edit", "Make changes", "Chalk may edit files and run commands. Anything risky asks you first.")
            option("inspect", "Inspect only (no changes)", "Chalk reads and explains. It never writes.")
        }
    }

    private func option(_ value: String, _ title: String, _ detail: String) -> some View {
        Button { kind = value } label: {
            HStack(alignment: .top, spacing: 10) {
                Image(systemName: kind == value ? "largecircle.fill.circle" : "circle")
                    .foregroundStyle(kind == value ? ChalkTheme.mint : ChalkTheme.faint)
                VStack(alignment: .leading, spacing: 2) {
                    Text(title).font(.system(size: 13.5, weight: .semibold)).foregroundStyle(ChalkTheme.ink)
                    Text(detail).font(.system(size: 12)).foregroundStyle(ChalkTheme.muted).fixedSize(horizontal: false, vertical: true)
                }
                Spacer(minLength: 0)
            }
            .padding(12)
            .background(RoundedRectangle(cornerRadius: 12, style: .continuous).fill(kind == value ? ChalkTheme.mintSoft : ChalkTheme.bg2))
            .overlay(RoundedRectangle(cornerRadius: 12, style: .continuous).strokeBorder(kind == value ? ChalkTheme.mint.opacity(0.4) : ChalkTheme.line, lineWidth: 1))
        }
        .buttonStyle(.plain)
        .accessibilityAddTraits(kind == value ? .isSelected : [])
    }

    private func submit() async {
        guard let p = selected, !busy else { return }
        busy = true
        error = nil
        defer { busy = false }
        do {
            let task = try await store.startTask(
                projectId: p.id,
                instruction: trimmed,
                kind: kind,
                parentTaskId: parentTaskId,
                queueIfOffline: offline && queue
            )
            dismiss()
            store.open(task: task.id)
        } catch let failure as BuildProError {
            if failure.cancelled { return }
            error = failure
            if failure.kind == .offline { forcedOffline = true }
        } catch {
            self.error = BuildProError(status: 0, message: error.localizedDescription)
        }
    }
}

// MARK: - Pairing

/// Words that differ between a Mac (everything is included) and any other device.
enum BPSetupCopy {
    #if os(macOS)
    static let connectButton = "Set up this Mac"
    #else
    static let connectButton = "Connect a computer"
    #endif
}

#if os(macOS)
/// "Restart the helper", shown when this Mac already has Chalk's helper installed.
struct BPRestartHelperButton: View {
    @EnvironmentObject private var store: BuildProStore
    @ObservedObject private var local = BPLocalAgent.shared
    @State private var working = false

    var body: some View {
        if local.isAvailable && local.serviceInstalled {
            Button {
                working = true
                Task {
                    do {
                        try await local.restartService()
                        store.notify("Restarted Chalk's helper on this Mac.")
                        try? await Task.sleep(nanoseconds: 2_500_000_000)
                        await store.loadOverview(quiet: true)
                    } catch {
                        store.notify(error.localizedDescription)
                    }
                    working = false
                }
            } label: {
                Label(working ? "Restarting…" : "Restart the helper on this Mac", systemImage: "arrow.clockwise")
            }
            .buttonStyle(BPButtonStyle(compact: true))
            .disabled(working)
        }
    }
}

/// Lets Chalk look in one more folder on this Mac. Only shown on this Mac's own card.
struct BPAddFolderButton: View {
    @EnvironmentObject private var store: BuildProStore
    @ObservedObject private var local = BPLocalAgent.shared
    let deviceID: String
    @State private var working = false

    var body: some View {
        if local.pairedDeviceID == deviceID {
            Button {
                guard let folder = local.chooseFolder() else { return }
                working = true
                Task {
                    do {
                        try await local.addFolder(folder)
                        store.notify("Chalk can now look in \(folder.lastPathComponent).")
                        await store.loadOverview(quiet: true)
                    } catch {
                        store.notify(error.localizedDescription)
                    }
                    working = false
                }
            } label: {
                Label(working ? "Adding…" : "Add a folder…", systemImage: "folder.badge.plus")
            }
            .buttonStyle(BPButtonStyle(compact: true))
            .disabled(working)
        }
    }
}
#endif

struct BPPairingSheet: View {
    @EnvironmentObject private var store: BuildProStore
    @Environment(\.dismiss) private var dismiss

    private enum Phase {
        case intro
        case creating
        case code(BPPairing)
        case expired
        case connected(BPDevice)
        case failed(BuildProError)
    }

    @State private var phase: Phase = .intro
    @State private var known: Set<String> = []
    @State private var showOtherComputer = false

    #if os(macOS)
    private enum MacPhase: Equatable {
        case ready
        case working
        case done(deviceID: String?)
        case failed(String)
    }
    @ObservedObject private var local = BPLocalAgent.shared
    @State private var macPhase: MacPhase = .ready
    @State private var hasGit = true
    #endif

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                #if os(macOS)
                macContent
                #else
                phoneContent
                #endif
                HStack { Spacer(); Button("Close") { dismiss() }.buttonStyle(BPButtonStyle(kind: .ghost)) }
            }
            .padding(22)
        }
        .background(ChalkTheme.bg)
        .modifier(BPSheetFrame())
    }

    // MARK: This Mac: a few clicks

    #if os(macOS)
    @ViewBuilder private var macContent: some View {
        Text("Set up Build Pro on this Mac").font(.chalkSerif(26, weight: .medium)).foregroundStyle(ChalkTheme.ink)
        if !local.isAvailable {
            Text("This copy of Chalk doesn't include Chalk's helper, so it can't set itself up. Download the latest Chalk for Mac from the Chalk website, or connect this Mac with a code below.")
                .font(.system(size: 13)).foregroundStyle(ChalkTheme.muted).fixedSize(horizontal: false, vertical: true)
            otherComputer(open: true)
        } else {
            Text("Chalk for Mac includes everything it needs: the Chalk Desktop Agent and the OpenCode coding engine. There's nothing to install and no Terminal.")
                .font(.system(size: 13)).foregroundStyle(ChalkTheme.muted).fixedSize(horizontal: false, vertical: true)
            switch macPhase {
            case .ready: macReady
            case .working: macWorking
            case .done(let id): macDone(deviceID: id)
            case .failed(let message): macFailed(message)
            }
            if case .ready = macPhase { otherComputer(open: false) }
        }
    }

    private var macReady: some View {
        VStack(alignment: .leading, spacing: 14) {
            VStack(alignment: .leading, spacing: 10) {
                macStep(1, "You choose the folder where your projects live", "Chalk only ever looks inside it, and asks before anything risky.")
                macStep(2, "Chalk connects this Mac and starts its helper", "It runs quietly in the background and starts when you log in.")
                macStep(3, "Chalk finds your projects", "Pick the ones you want it to work on.")
            }
            if !hasGit {
                BPNote(tone: .sun, title: "Apple's developer tools are missing.", text: "Chalk reads projects with git, which comes with Apple's developer tools. You can set up now and install them after.")
                Button("Install developer tools") { local.installDeveloperTools() }.buttonStyle(BPButtonStyle(compact: true))
            }
            Button { Task { await runMacSetup() } } label: { Label("Set up this Mac", systemImage: "laptopcomputer") }
                .buttonStyle(BPButtonStyle(kind: .primary))
        }
        .task { hasGit = local.hasGit }
    }

    private var macWorking: some View {
        HStack(spacing: 10) {
            ProgressView().controlSize(.small).tint(ChalkTheme.mint)
            Text((local.stage ?? "Setting up") + "…").font(.system(size: 13)).foregroundStyle(ChalkTheme.inkSoft)
        }
    }

    private func macDone(deviceID: String?) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            let device = store.overview?.devices.first { $0.id == deviceID }
            if device?.online == true || deviceID == nil {
                BPNote(tone: .mint, title: "This Mac is connected.", text: "Next, let Chalk look for the projects in your folder.")
            } else {
                BPNote(tone: .sun, title: "This Mac is set up.", text: "Its helper is still starting. Find your projects in a moment; if it doesn't come online, restart it from Your computers.")
            }
            HStack(spacing: 8) {
                Button { openDiscovery(deviceID: deviceID) } label: { Label("Find my projects", systemImage: "magnifyingglass") }
                    .buttonStyle(BPButtonStyle(kind: .primary))
                Button("Done") { dismiss() }.buttonStyle(BPButtonStyle())
            }
        }
    }

    private func macFailed(_ message: String) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            BPNote(tone: .coral, text: message)
            Button("Try again") { macPhase = .ready }.buttonStyle(BPButtonStyle())
        }
    }

    private func macStep(_ n: Int, _ text: String, _ hint: String) -> some View {
        step(n, text, hint)
    }

    private func runMacSetup() async {
        guard let folder = local.chooseFolder() else { return }
        macPhase = .working
        do {
            let id = try await local.setUp(with: store, folder: folder)
            macPhase = .done(deviceID: id)
        } catch let error as BuildProError {
            macPhase = error.cancelled ? .ready : .failed(error.message)
        } catch {
            macPhase = .failed(error.localizedDescription)
        }
    }

    private func otherComputer(open: Bool) -> some View {
        DisclosureGroup(isExpanded: open ? .constant(true) : $showOtherComputer) {
            VStack(alignment: .leading, spacing: 14) { codeFlow }.padding(.top, 10)
        } label: {
            Text("Set up a different computer").font(.system(size: 13, weight: .semibold)).foregroundStyle(ChalkTheme.muted)
        }
        .tint(ChalkTheme.muted)
        .padding(.top, 4)
    }
    #else
    @ViewBuilder private var phoneContent: some View {
        Text("Connect a computer").font(.chalkSerif(26, weight: .medium)).foregroundStyle(ChalkTheme.ink)
        Text("Build Pro works on a computer, not on your phone. The easy way is Chalk for Mac: open it, go to Build, and choose Set up this Mac. It includes everything it needs.")
            .font(.system(size: 13)).foregroundStyle(ChalkTheme.muted).fixedSize(horizontal: false, vertical: true)
        DisclosureGroup(isExpanded: $showOtherComputer) {
            VStack(alignment: .leading, spacing: 14) { codeFlow }.padding(.top, 10)
        } label: {
            Text("Connect a Linux or Windows computer").font(.system(size: 13, weight: .semibold)).foregroundStyle(ChalkTheme.muted)
        }
        .tint(ChalkTheme.muted)
    }
    #endif

    // MARK: Another computer: a one-time code

    @ViewBuilder private var codeFlow: some View {
        switch phase {
        case .intro: intro
        case .creating: HStack(spacing: 10) { ProgressView().tint(ChalkTheme.mint); Text("Creating your code…").font(.system(size: 13)).foregroundStyle(ChalkTheme.muted) }
        case .code(let pairing): code(pairing)
        case .expired: expired
        case .connected(let device): connected(device)
        case .failed(let error): failed(error)
        }
    }

    private var intro: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("For a Linux or Windows computer, or a Mac without Chalk installed. Chalk gives you a one-time code, you paste a single line into a terminal on that computer, and the two connect. The code works once and expires after 10 minutes.")
                .font(.system(size: 13.5)).foregroundStyle(ChalkTheme.inkSoft).fixedSize(horizontal: false, vertical: true)
            Button("Create a code") { Task { await create() } }.buttonStyle(BPButtonStyle(kind: .primary))
        }
    }

    private func code(_ pairing: BPPairing) -> some View {
        VStack(alignment: .leading, spacing: 14) {
            step(1, "On the computer you want Chalk to work on, open a terminal window.", "On Windows: open the Start menu and search for \"PowerShell\".")
            step(2, "Make sure the Chalk Desktop Agent and OpenCode are installed there. If you're not sure, step 3 will tell you.", nil)
            VStack(alignment: .leading, spacing: 6) {
                step(3, "Paste this line into the terminal and press Return:", nil)
                BPCommandBox(text: pairing.command)
            }
            HStack(spacing: 10) {
                Text("Your code").font(.system(size: 12)).foregroundStyle(ChalkTheme.faint)
                Text(pairing.code).font(.chalkMono(18, weight: .semibold)).foregroundStyle(ChalkTheme.ink).textSelection(.enabled)
                Button { bpCopy(pairing.code); store.notify("Copied") } label: { Label("Copy code", systemImage: "doc.on.doc") }
                    .buttonStyle(BPButtonStyle(compact: true))
            }
            TimelineView(.periodic(from: .now, by: 1)) { _ in
                let left = max(0, pairing.expiresAt - Int(store.now))
                Text("Expires in \(left / 60):\(String(format: "%02d", left % 60))").font(.system(size: 12)).monospacedDigit().foregroundStyle(left < 60 ? ChalkTheme.sun : ChalkTheme.faint)
            }
            HStack(spacing: 10) {
                ProgressView().controlSize(.small).tint(ChalkTheme.mint)
                Text("Keep this window open. It notices as soon as your computer connects.").font(.system(size: 12.5)).foregroundStyle(ChalkTheme.muted)
            }
        }
        .task(id: pairing.code) { await watch(pairing) }
    }

    private func step(_ n: Int, _ text: String, _ hint: String?) -> some View {
        HStack(alignment: .top, spacing: 10) {
            Text("\(n)").font(.system(size: 12, weight: .bold)).foregroundStyle(ChalkTheme.bg)
                .frame(width: 22, height: 22).background(Circle().fill(ChalkTheme.mint))
            VStack(alignment: .leading, spacing: 3) {
                Text(text).font(.system(size: 13.5)).foregroundStyle(ChalkTheme.ink).fixedSize(horizontal: false, vertical: true)
                if let hint { Text(hint).font(.system(size: 12)).foregroundStyle(ChalkTheme.faint).fixedSize(horizontal: false, vertical: true) }
            }
        }
    }

    private var expired: some View {
        VStack(alignment: .leading, spacing: 10) {
            BPNote(tone: .sun, text: "This code has expired. Codes only work for 10 minutes.")
            Button("Make a new code") { Task { await create() } }.buttonStyle(BPButtonStyle(kind: .primary))
        }
    }

    private func connected(_ device: BPDevice) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            BPNote(tone: .mint, title: "\(device.name) is connected.", text: "Next, let Chalk look for the projects on it.")
            HStack(spacing: 8) {
                Button { openDiscovery(deviceID: device.id) } label: { Label("Find my projects", systemImage: "magnifyingglass") }
                    .buttonStyle(BPButtonStyle(kind: .primary))
                Button("Done") { dismiss() }.buttonStyle(BPButtonStyle())
            }
        }
    }

    private func failed(_ error: BuildProError) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            BPNote(tone: .coral, text: error.message)
            Button("Try again") { Task { await create() } }.buttonStyle(BPButtonStyle())
        }
    }

    private func create() async {
        phase = .creating
        // Baseline from the server right now, not from a possibly stale overview.
        var baseline = Set((store.overview?.devices ?? []).map(\.id))
        if let fresh = try? await store.devices() { baseline.formUnion(fresh.map(\.id)) }
        known = baseline
        do {
            phase = .code(try await store.createPairingCode())
        } catch let error as BuildProError {
            if !error.cancelled { phase = .failed(error) }
        } catch {
            phase = .failed(BuildProError(status: 0, message: error.localizedDescription))
        }
    }

    private func watch(_ pairing: BPPairing) async {
        while !Task.isCancelled {
            if Int(store.now) >= pairing.expiresAt {
                phase = .expired
                return
            }
            try? await Task.sleep(nanoseconds: 3_000_000_000)
            if Task.isCancelled { return }
            if let list = try? await store.devices(), let fresh = list.first(where: { !known.contains($0.id) }) {
                phase = .connected(fresh)
                await store.loadOverview(quiet: true)
                return
            }
        }
    }

    private func openDiscovery(deviceID: String?) {
        dismiss()
        Task {
            try? await Task.sleep(nanoseconds: 450_000_000)
            store.sheet = .discover(deviceId: deviceID, relocateProjectId: nil)
        }
    }
}

// MARK: - Discovery

struct BPDiscoverSheet: View {
    @EnvironmentObject private var store: BuildProStore
    @Environment(\.dismiss) private var dismiss
    let deviceId: String?
    let relocateProjectId: String?

    private enum Phase {
        case choose([BPDevice])
        case noneOnline
        case scanning
        case results([BPCandidate], deviceId: String)
        case failed(String, deviceId: String?)
    }

    @State private var phase: Phase = .scanning
    @State private var pick = ""
    @State private var connecting: Set<String> = []
    @State private var connected: Set<String> = []

    private var relocating: BPProject? { relocateProjectId.flatMap { store.project($0) } }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                Text(relocating.map { "Find \($0.name) again" } ?? "Find projects on this computer")
                    .font(.chalkSerif(26, weight: .medium)).foregroundStyle(ChalkTheme.ink)
                Text(relocating != nil
                    ? "Chalk looks inside the folders you authorised for the project's new home."
                    : "Chalk only looks inside the folders you authorised on your computer, and only for code projects.")
                    .font(.system(size: 13)).foregroundStyle(ChalkTheme.muted).fixedSize(horizontal: false, vertical: true)
                switch phase {
                case .choose(let devices): choose(devices)
                case .noneOnline: noneOnline
                case .scanning: HStack(spacing: 10) { ProgressView().tint(ChalkTheme.mint); Text("Asking your computer to look…").font(.system(size: 13)).foregroundStyle(ChalkTheme.muted) }
                case .results(let list, let id): results(list, deviceId: id)
                case .failed(let message, let id): failed(message, deviceId: id)
                }
                HStack { Spacer(); Button("Done") { dismiss() }.buttonStyle(BPButtonStyle(kind: .primary)) }
            }
            .padding(22)
        }
        .background(ChalkTheme.bg)
        .modifier(BPSheetFrame())
        .task { await begin() }
    }

    // MARK: Phases

    private func choose(_ devices: [BPDevice]) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            Text("Which computer?").font(.system(size: 12)).foregroundStyle(ChalkTheme.faint)
            Picker("Computer", selection: $pick) {
                ForEach(devices) { Text($0.name).tag($0.id) }
            }
            .pickerStyle(.menu).labelsHidden().tint(ChalkTheme.mint)
            Button("Look for projects") { Task { await scan(pick) } }.buttonStyle(BPButtonStyle(kind: .primary))
        }
    }

    private var noneOnline: some View {
        VStack(alignment: .leading, spacing: 10) {
            BPNote(tone: .sun, text: "Your computer needs to be on and online so Chalk's helper can look. It starts by itself when the computer logs in.")
            #if os(macOS)
            BPRestartHelperButton()
            #endif
            Button("Check again") { Task { await store.loadOverview(quiet: true); await begin() } }.buttonStyle(BPButtonStyle())
        }
    }

    private func failed(_ message: String, deviceId: String?) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            BPNote(tone: .coral, text: message)
            if let deviceId { Button("Try again") { Task { await scan(deviceId) } }.buttonStyle(BPButtonStyle()) }
        }
    }

    @ViewBuilder
    private func results(_ list: [BPCandidate], deviceId: String) -> some View {
        let device = store.overview?.devices.first { $0.id == deviceId }
        let roots = device?.authorizedRoots ?? []
        let sorted = relocating == nil ? list : list.sorted { ($0.matchesProject == relocateProjectId ? 0 : 1) < ($1.matchesProject == relocateProjectId ? 0 : 1) }
        VStack(alignment: .leading, spacing: 10) {
            if sorted.isEmpty {
                BPNote(text: relocating != nil
                    ? "Chalk didn't find a project to replace this one in the folders you authorised. If it moved somewhere else, add that folder from Your computers (Build, then Computers), then try again."
                    : "Chalk didn't find any projects\(roots.isEmpty ? "" : " in \(roots.joined(separator: ", "))"). To let it look somewhere else, add a folder from Your computers (Build, then Computers), then search again.")
            }
            ForEach(sorted) { candidate in row(candidate, deviceId: deviceId) }
            if !roots.isEmpty {
                Text("Searched: \(roots.joined(separator: ", ")). To search another folder, add it from Your computers (Build, then Computers).")
                    .font(.system(size: 12)).foregroundStyle(ChalkTheme.faint).fixedSize(horizontal: false, vertical: true)
            }
            Button { Task { await scan(deviceId) } } label: { Label("Search again", systemImage: "arrow.clockwise") }
                .buttonStyle(BPButtonStyle(compact: true))
        }
    }

    private func row(_ c: BPCandidate, deviceId: String) -> some View {
        let already = store.projects.contains { $0.deviceId == deviceId && $0.displayPath == c.displayPath } || connected.contains(c.id)
        let isMatch = relocateProjectId != nil && c.matchesProject == relocateProjectId
        return HStack(alignment: .center, spacing: 10) {
            VStack(alignment: .leading, spacing: 2) {
                Text(c.name).font(.system(size: 14, weight: .semibold)).foregroundStyle(ChalkTheme.ink)
                Text(c.displayPath).font(.chalkMono(11.5)).foregroundStyle(ChalkTheme.muted)
                Text([c.language, c.remote].compactMap { $0 }.joined(separator: " · ").nonEmptyOr("Git repository")).font(.system(size: 12)).foregroundStyle(ChalkTheme.faint)
                if isMatch { BPChip(text: "Looks like the same project", tone: .mint) }
            }
            Spacer(minLength: 6)
            if relocateProjectId != nil {
                Button("Use this folder") { Task { await relocate(c) } }
                    .buttonStyle(BPButtonStyle(kind: isMatch ? .primary : .soft, compact: true))
                    .disabled(connecting.contains(c.id))
            } else if already {
                Label("Connected", systemImage: "checkmark").font(.system(size: 12, weight: .semibold)).foregroundStyle(ChalkTheme.mint)
            } else {
                Button(connecting.contains(c.id) ? "Connecting…" : "Connect") { Task { await connect(c, deviceId: deviceId) } }
                    .buttonStyle(BPButtonStyle(kind: .primary, compact: true))
                    .disabled(connecting.contains(c.id))
            }
        }
        .padding(12)
        .background(RoundedRectangle(cornerRadius: 14, style: .continuous).fill(ChalkTheme.panel))
        .overlay(RoundedRectangle(cornerRadius: 14, style: .continuous).strokeBorder(isMatch ? ChalkTheme.mint.opacity(0.4) : ChalkTheme.line, lineWidth: 1))
    }

    // MARK: Actions

    private func begin() async {
        let online = (store.overview?.devices ?? []).filter { $0.online }
        if let relocating {
            guard let device = store.overview?.devices.first(where: { $0.id == relocating.deviceId }), device.online else {
                phase = .failed("\(relocating.deviceName) is offline, so Chalk can't look for the project. Make sure it is on and online (Chalk's helper starts when it logs in), then try again.", deviceId: nil)
                return
            }
            await scan(relocating.deviceId)
        } else if let deviceId {
            await scan(deviceId)
        } else if online.count == 1, let only = online.first {
            await scan(only.id)
        } else if online.isEmpty {
            phase = .noneOnline
        } else {
            pick = online[0].id
            phase = .choose(online)
        }
    }

    private func scan(_ id: String) async {
        phase = .scanning
        let started = store.now
        do {
            try await store.startDiscovery(deviceId: id)
        } catch let error as BuildProError {
            if !error.cancelled { phase = .failed(error.message, deviceId: id) }
            return
        } catch {
            phase = .failed(error.localizedDescription, deviceId: id)
            return
        }
        for attempt in 1...30 {
            try? await Task.sleep(nanoseconds: attempt == 1 ? 1_200_000_000 : 1_500_000_000)
            if Task.isCancelled { return }
            do {
                let r = try await store.candidates(deviceId: id)
                // A result only counts if the agent finished the scan after we asked.
                if let at = r.at, TimeInterval(at) >= started - 3 { phase = .results(r.candidates, deviceId: id); return }
                if r.at == nil, !r.candidates.isEmpty { phase = .results(r.candidates, deviceId: id); return }
            } catch let error as BuildProError {
                if error.cancelled { return }
                if attempt > 3 { phase = .failed(error.message, deviceId: id); return }
            } catch {
                if attempt > 3 { phase = .failed(error.localizedDescription, deviceId: id); return }
            }
        }
        phase = .failed("The scan is taking longer than expected. Make sure the Chalk Desktop Agent is running on your computer.", deviceId: id)
    }

    private func connect(_ c: BPCandidate, deviceId: String) async {
        connecting.insert(c.id)
        defer { connecting.remove(c.id) }
        do {
            try await store.connect(deviceId: deviceId, candidateId: c.id)
        } catch let error as BuildProError {
            if !error.cancelled { store.notify(error.message) }
            return
        } catch {
            store.notify(error.localizedDescription)
            return
        }
        // The agent answers through its next report, so wait for the project to appear.
        for _ in 0..<12 {
            try? await Task.sleep(nanoseconds: 1_500_000_000)
            if Task.isCancelled { return }
            if let list = try? await store.fetchProjects(), list.contains(where: { $0.deviceId == deviceId && $0.displayPath == c.displayPath }) {
                connected.insert(c.id)
                await store.loadOverview(quiet: true)
                return
            }
        }
        store.notify("Still waiting for your computer to confirm. Check Projects in a moment.")
    }

    private func relocate(_ c: BPCandidate) async {
        guard let id = relocateProjectId else { return }
        connecting.insert(c.id)
        defer { connecting.remove(c.id) }
        do {
            try await store.relocate(projectId: id, candidateId: c.id)
            store.notify("Reconnecting the project…")
            dismiss()
        } catch let error as BuildProError {
            if !error.cancelled { store.notify(error.message) }
        } catch {
            store.notify(error.localizedDescription)
        }
    }
}

private extension String {
    func nonEmptyOr(_ fallback: String) -> String { isEmpty ? fallback : self }
}
