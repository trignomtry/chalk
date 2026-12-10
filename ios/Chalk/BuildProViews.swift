import SwiftUI
#if canImport(UIKit)
import UIKit
#elseif canImport(AppKit)
import AppKit
#endif

// Chalk Build screens for the native clients.
//
// This file is identical in the iPhone and Mac targets. It only uses the palette both apps share
// (`ChalkTheme`). Build is one page (your computer, what needs you, your projects and their
// tasks) plus a bar above the Build thread in chat. The task screen lives in
// `BuildProTaskViews.swift`.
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

// MARK: - Small controls

/// A ⋯ menu button.
struct BPMoreMenu<Content: View>: View {
    var label = "More"
    @ViewBuilder var content: () -> Content

    var body: some View {
        Menu {
            content()
        } label: {
            Image(systemName: "ellipsis")
                .font(.system(size: 13, weight: .semibold))
                .foregroundStyle(ChalkTheme.muted)
                .frame(width: 28, height: 28)
                .background(RoundedRectangle(cornerRadius: 9, style: .continuous).fill(ChalkTheme.panel3))
                .contentShape(Rectangle())
        }
        #if os(macOS)
        .menuStyle(.borderlessButton)
        #endif
        .menuIndicator(.hidden)
        .fixedSize()
        .accessibilityLabel(label)
    }
}

struct BPBackButton: View {
    @EnvironmentObject private var store: BuildProStore

    var body: some View {
        Button { store.back() } label: { Label("Build", systemImage: "chevron.left") }
            .buttonStyle(.plain).foregroundStyle(ChalkTheme.muted).font(.system(size: 13, weight: .medium))
    }
}

/// Adding a project. On this Mac that is "pick a folder"; anywhere else it searches the folders
/// the computer already allows.
@MainActor
enum BPAdd {
    static func label(_ store: BuildProStore) -> String {
        #if os(macOS)
        if thisMac(store) != nil { return "Add folder…" }
        #endif
        return "Add project"
    }

    static func canAdd(_ store: BuildProStore) -> Bool { store.overview?.agent.state == .online }

    static func start(_ store: BuildProStore) {
        #if os(macOS)
        if let device = thisMac(store) {
            guard let folder = BPLocalAgent.shared.chooseFolder() else { return }
            store.sheet = .discover(deviceId: device.id, relocateProjectId: nil, folder: folder.path)
            return
        }
        #endif
        store.sheet = .discover(deviceId: nil, relocateProjectId: nil, folder: nil)
    }

    #if os(macOS)
    static func thisMac(_ store: BuildProStore) -> BPDevice? {
        guard let id = BPLocalAgent.shared.pairedDeviceID else { return nil }
        return store.overview?.devices.first { $0.id == id }
    }
    #endif
}

// MARK: - Root

/// The Build screen: one page. Your computer, what needs you, and your projects with their tasks.
struct BuildProView: View {
    @EnvironmentObject private var store: BuildProStore

    var body: some View {
        ZStack {
            ChalkTheme.bg.ignoresSafeArea()
            ScrollView {
                page
                    .padding(20)
                    .frame(maxWidth: 760, alignment: .leading)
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
            case .task(let id): BuildProTaskPage(store: store, taskId: id)
            }
        } else {
            BuildProHome()
        }
    }
}

struct BPSheetHost: View {
    let sheet: BPSheet

    var body: some View {
        switch sheet {
        case .pairing:
            BPPairingSheet()
        case .discover(let deviceId, let relocate, let folder):
            BPDiscoverSheet(deviceId: deviceId, relocateProjectId: relocate, folder: folder)
        }
    }
}

// MARK: - Home

struct BuildProHome: View {
    @EnvironmentObject private var store: BuildProStore

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            HStack(alignment: .center, spacing: 12) {
                Text("Build").font(.chalkSerif(30, weight: .medium)).foregroundStyle(ChalkTheme.ink)
                Spacer(minLength: 8)
                if store.entitled {
                    Button { store.messageBuild("", "") } label: { Label("Message Build", systemImage: "bubble.left") }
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

struct BPInviteCard: View {
    let overview: BPOverview

    private static let fallback = "Chalk Pro is invite-only. It includes Build."

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            Text("Build is part of Chalk Pro").font(.system(size: 16, weight: .semibold)).foregroundStyle(ChalkTheme.ink)
            Text(overview.message.isEmpty ? Self.fallback : overview.message)
                .font(.system(size: 13.5)).foregroundStyle(ChalkTheme.inkSoft).fixedSize(horizontal: false, vertical: true)
        }
        .bpSurface(ChalkTheme.lilac)
        .accessibilityElement(children: .contain)
    }
}

struct BPLoadErrorCard: View {
    @EnvironmentObject private var store: BuildProStore
    let error: BuildProError

    var body: some View {
        let missing = error.status == 404
        VStack(alignment: .leading, spacing: 10) {
            Text(missing ? "Build isn't available on this server" : "Couldn't load Build")
                .font(.system(size: 16, weight: .semibold)).foregroundStyle(ChalkTheme.ink)
            if !missing {
                Text(error.message).font(.system(size: 13)).foregroundStyle(ChalkTheme.inkSoft).fixedSize(horizontal: false, vertical: true)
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
        VStack(alignment: .leading, spacing: 16) {
            if store.stale {
                Text("Can't reach Chalk. Showing the last update.")
                    .font(.system(size: 12.5)).foregroundStyle(ChalkTheme.sun)
            }
            BPComputerBar(overview: overview)
            let attention = overview.tasks.filter { $0.needsAttention }
            if !attention.isEmpty {
                VStack(alignment: .leading, spacing: 8) {
                    Text("Needs your OK").font(.system(size: 13, weight: .semibold)).foregroundStyle(ChalkTheme.sun)
                    ForEach(attention) { BPTaskRow(task: $0, boxed: true) }
                }
            }
            BPProjectsSection(overview: overview)
        }
    }
}

// MARK: - Computer

/// The computer Build works on, in one line.
struct BPComputerBar: View {
    @EnvironmentObject private var store: BuildProStore
    let overview: BPOverview
    @State private var revoking: BPDevice?
    #if os(macOS)
    @ObservedObject private var local = BPLocalAgent.shared
    @State private var restarting = false
    #endif

    private var agent: BPAgent { overview.agent }
    private var name: String { agent.deviceName ?? "Your computer" }

    private var label: String {
        switch agent.state {
        case .online: return "\(name) is online"
        case .offline: return "\(name) is offline"
        default: return "No computer connected"
        }
    }

    private var dotColor: Color {
        switch agent.state {
        case .online: return ChalkTheme.mint
        case .offline: return ChalkTheme.sun
        default: return ChalkTheme.faint
        }
    }

    var body: some View {
        HStack(spacing: 10) {
            if agent.state == .online { BPPulse(tone: .mint) } else { Circle().fill(dotColor).frame(width: 7, height: 7) }
            Text(label).font(.system(size: 13.5, weight: .semibold)).foregroundStyle(ChalkTheme.ink).lineLimit(1)
            Spacer(minLength: 8)
            if agent.state == .none {
                Button { store.sheet = .pairing } label: { Label(BPSetupCopy.connectButton, systemImage: "laptopcomputer") }
                    .buttonStyle(BPButtonStyle(kind: .primary, compact: true))
            } else {
                Button { BPAdd.start(store) } label: { Label(BPAdd.label(store), systemImage: "plus") }
                    .buttonStyle(BPButtonStyle(compact: true))
                    .disabled(!BPAdd.canAdd(store))
            }
            if !overview.devices.isEmpty { moreMenu }
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(RoundedRectangle(cornerRadius: 14, style: .continuous).fill(ChalkTheme.panel))
        .overlay(RoundedRectangle(cornerRadius: 14, style: .continuous).strokeBorder(ChalkTheme.line, lineWidth: 1))
        .accessibilityElement(children: .contain)
        .confirmationDialog(
            "Disconnect \(revoking?.name ?? "this computer")? Tasks running there stop. Nothing on the computer is deleted.",
            isPresented: Binding(get: { revoking != nil }, set: { if !$0 { revoking = nil } }),
            titleVisibility: .visible
        ) {
            Button("Disconnect", role: .destructive) {
                if let device = revoking { Task { _ = await store.revoke(device: device) } }
                revoking = nil
            }
            Button("Cancel", role: .cancel) { revoking = nil }
        }
    }

    private var moreMenu: some View {
        BPMoreMenu(label: "Computer options") {
            Button("Connect another computer") { store.sheet = .pairing }
            #if os(macOS)
            if local.isAvailable && local.serviceInstalled {
                Button(restarting ? "Restarting…" : "Restart helper") { restartHelper() }.disabled(restarting)
            }
            #endif
            Divider()
            ForEach(overview.devices) { device in
                Button(overview.devices.count > 1 ? "Disconnect \(device.name)" : "Disconnect", role: .destructive) { revoking = device }
            }
        }
    }

    #if os(macOS)
    private func restartHelper() {
        restarting = true
        Task {
            do {
                try await local.restartService()
                try? await Task.sleep(nanoseconds: 2_500_000_000)
                await store.loadOverview(quiet: true)
            } catch {
                store.notify(error.localizedDescription)
            }
            restarting = false
        }
    }
    #endif
}

// MARK: - Projects, each with its tasks

private struct BPProjectsSection: View {
    @EnvironmentObject private var store: BuildProStore
    let overview: BPOverview

    var body: some View {
        if overview.projects.isEmpty {
            VStack(spacing: 10) {
                Text("No projects yet").font(.system(size: 15, weight: .semibold)).foregroundStyle(ChalkTheme.ink)
                if overview.agent.state != .none {
                    Button { BPAdd.start(store) } label: { Label(BPAdd.label(store), systemImage: "plus") }
                        .buttonStyle(BPButtonStyle(kind: .primary))
                        .disabled(!BPAdd.canAdd(store))
                }
            }
            .frame(maxWidth: .infinity)
            .padding(.vertical, 28)
        } else {
            let byProject = Dictionary(grouping: overview.tasks, by: \.projectId)
            VStack(alignment: .leading, spacing: 10) {
                Text("Projects").font(.system(size: 13, weight: .semibold)).foregroundStyle(ChalkTheme.muted)
                ForEach(overview.projects) { project in
                    BPProjectCard(project: project, tasks: byProject[project.id] ?? [])
                }
            }
        }
    }
}

/// The git line: branch, and a mark when there are uncommitted changes.
private func bpGitLine(_ project: BPProject) -> String? {
    guard let git = project.git else { return nil }
    var bits: [String] = []
    if git.detached {
        bits.append("detached at \(BPFormat.short(git.head))")
    } else if let branch = git.branch {
        bits.append(branch)
    }
    if git.dirty { bits.append(BPFormat.plural(git.changedFiles, "changed file", "changed files")) }
    return bits.isEmpty ? nil : bits.joined(separator: " · ")
}

struct BPProjectCard: View {
    @EnvironmentObject private var store: BuildProStore
    let project: BPProject
    let tasks: [BPTaskSummary]
    @State private var confirmRemove = false

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 8) {
                Text(project.name).font(.system(size: 15, weight: .semibold)).foregroundStyle(ChalkTheme.ink).lineLimit(1)
                if !project.freshness.isEmpty && project.freshness != "current" {
                    let f = BPFreshness.describe(project.freshness)
                    BPChip(text: f.label, tone: f.tone, live: project.isRefreshing)
                }
                Spacer(minLength: 6)
                Button { store.messageBuild(project.id, "") } label: { Label("Message", systemImage: "bubble.left") }
                    .buttonStyle(BPButtonStyle(compact: true))
                    .disabled(project.isUnavailable)
                BPMoreMenu(label: "Options for \(project.name)") {
                    if project.isUnavailable {
                        Button("Find it again") { store.sheet = .discover(deviceId: nil, relocateProjectId: project.id, folder: nil) }
                    } else {
                        Button("Refresh") { Task { await store.refresh(project: project) } }.disabled(project.isRefreshing)
                    }
                    Button("Remove", role: .destructive) { confirmRemove = true }
                }
            }
            HStack(spacing: 10) {
                Text(project.displayPath).font(.chalkMono(11.5)).lineLimit(1).truncationMode(.middle)
                if let git = bpGitLine(project) { Text(git).lineLimit(1) }
            }
            .font(.system(size: 12)).foregroundStyle(ChalkTheme.faint)
            let shown = Array(tasks.prefix(3))
            if !shown.isEmpty {
                VStack(spacing: 0) {
                    ForEach(Array(shown.enumerated()), id: \.element.id) { index, task in
                        if index > 0 { Divider().overlay(ChalkTheme.line) }
                        BPTaskRow(task: task, showProject: false)
                    }
                }
                .padding(.top, 2)
            }
        }
        .bpSurface()
        .confirmationDialog(
            "Remove \(project.name)? Chalk stops working in it. Your files aren't touched.",
            isPresented: $confirmRemove,
            titleVisibility: .visible
        ) {
            Button("Remove", role: .destructive) { Task { _ = await store.disconnect(project: project) } }
            Button("Cancel", role: .cancel) {}
        }
    }
}

// MARK: - Tasks

struct BPTaskRow: View {
    @EnvironmentObject private var store: BuildProStore
    let task: BPTaskSummary
    var showProject = true
    var boxed = false

    var body: some View {
        Button { store.open(task: task.id) } label: {
            if boxed {
                rowContent.bpSurface(task.needsAttention ? ChalkTheme.sun : nil)
            } else {
                rowContent.padding(.vertical, 8)
            }
        }
        .buttonStyle(.plain)
    }

    private var rowContent: some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack(spacing: 6) {
                BPChip(text: task.label, tone: task.tone, live: BPState.info(task.state)?.live ?? false)
                Spacer(minLength: 0)
            }
            Text(BPFormat.oneLine(task.instruction).isEmpty ? "Task" : BPFormat.oneLine(task.instruction))
                .font(.system(size: 13.5)).foregroundStyle(ChalkTheme.ink).lineLimit(2).multilineTextAlignment(.leading)
            HStack(spacing: 10) {
                if showProject { Text(task.projectName) }
                Text(BPFormat.ago(task.updatedAt > 0 ? task.updatedAt : task.createdAt, now: store.now))
                if !task.isInspect && (task.isFinal || task.changedFileCount > 0) {
                    Text(BPFormat.plural(task.changedFileCount, "file changed", "files changed"))
                }
            }
            .font(.system(size: 12)).foregroundStyle(ChalkTheme.faint).lineLimit(1)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .contentShape(Rectangle())
    }
}

// MARK: - The Build bar above the Build thread in chat

/// Computer status, project picker and a Tasks button. Shown above the Build thread.
struct BPChatBar: View {
    @ObservedObject var build: BuildProStore
    let picked: String
    let onPick: (String) -> Void
    let onTasks: () -> Void

    var body: some View {
        Group {
            if let overview = build.overview, overview.entitled {
                content(overview)
            }
        }
        // Keeps the overview fresh while the Build thread is on screen.
        .task { await build.pollOverview() }
        .sheet(item: $build.sheet) { sheet in
            BPSheetHost(sheet: sheet).environmentObject(build)
        }
    }

    private func content(_ overview: BPOverview) -> some View {
        let usable = overview.projects.filter { !$0.isUnavailable }
        let current = usable.first { $0.id == picked }
        let attention = overview.tasks.filter { $0.needsAttention }.count
        return HStack(spacing: 8) {
            Menu {
                ForEach(usable) { project in
                    Button {
                        onPick(project.id)
                    } label: {
                        if project.id == picked { Label(project.name, systemImage: "checkmark") } else { Text(project.name) }
                    }
                }
                if !picked.isEmpty { Button("No project") { onPick("") } }
                if !usable.isEmpty { Divider() }
                if overview.agent.state == .none {
                    Button(BPSetupCopy.connectButton) { build.sheet = .pairing }
                } else {
                    Button(BPAdd.label(build)) { BPAdd.start(build) }.disabled(!BPAdd.canAdd(build))
                }
            } label: {
                HStack(spacing: 7) {
                    Circle().fill(dot(overview.agent.state)).frame(width: 7, height: 7)
                    Text(current?.name ?? (usable.isEmpty ? "Add a project" : "Pick a project"))
                        .font(.system(size: 13, weight: .semibold)).foregroundStyle(ChalkTheme.ink).lineLimit(1)
                    Image(systemName: "chevron.down").font(.system(size: 9, weight: .bold)).foregroundStyle(ChalkTheme.faint)
                }
                .padding(.horizontal, 11)
                .padding(.vertical, 6)
                .background(Capsule().fill(ChalkTheme.panel3))
                .overlay(Capsule().strokeBorder(ChalkTheme.line, lineWidth: 1))
            }
            #if os(macOS)
            .menuStyle(.borderlessButton)
            #endif
            .menuIndicator(.hidden)
            .fixedSize()
            if overview.agent.state == .offline {
                Text("Offline").font(.system(size: 12)).foregroundStyle(ChalkTheme.sun)
            }
            Spacer(minLength: 6)
            Button(action: onTasks) { Text(attention > 0 ? "Tasks · \(attention)" : "Tasks") }
                .buttonStyle(BPButtonStyle(kind: attention > 0 ? .primary : .soft, compact: true))
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 8)
    }

    private func dot(_ state: BPAgent.State) -> Color {
        switch state {
        case .online: return ChalkTheme.mint
        case .offline: return ChalkTheme.sun
        default: return ChalkTheme.faint
        }
    }
}

// MARK: - Connect a computer

/// Words that differ between a Mac (everything is included) and any other device.
enum BPSetupCopy {
    #if os(macOS)
    static let connectButton = "Set up this Mac"
    #else
    static let connectButton = "Connect a computer"
    #endif
}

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

    // MARK: This Mac

    #if os(macOS)
    @ViewBuilder private var macContent: some View {
        Text("Set up this Mac").font(.chalkSerif(26, weight: .medium)).foregroundStyle(ChalkTheme.ink)
        if !local.isAvailable {
            Text("This copy of Chalk doesn't include the helper. Get the latest Chalk for Mac, or connect with a code.")
                .font(.system(size: 13)).foregroundStyle(ChalkTheme.muted).fixedSize(horizontal: false, vertical: true)
            codeFlow
        } else {
            switch macPhase {
            case .ready: macReady
            case .working: macWorking
            case .failed(let message):
                VStack(alignment: .leading, spacing: 10) {
                    BPNote(tone: .coral, text: message)
                    Button("Try again") { macPhase = .ready }.buttonStyle(BPButtonStyle())
                }
            }
            if case .ready = macPhase { otherComputer }
        }
    }

    private var macReady: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("Choose the folder where your projects live. Chalk looks only inside it.")
                .font(.system(size: 13.5)).foregroundStyle(ChalkTheme.inkSoft).fixedSize(horizontal: false, vertical: true)
            if !hasGit {
                BPNote(tone: .sun, text: "git isn't installed yet. You can set up now and install Apple's developer tools after.")
                Button("Install developer tools") { local.installDeveloperTools() }.buttonStyle(BPButtonStyle(compact: true))
            }
            Button { Task { await runMacSetup() } } label: { Label("Choose folder…", systemImage: "folder") }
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

    private func runMacSetup() async {
        guard let folder = local.chooseFolder() else { return }
        macPhase = .working
        do {
            let id = try await local.setUp(with: store, folder: folder)
            dismiss()
            try? await Task.sleep(nanoseconds: 450_000_000)
            store.sheet = .discover(deviceId: id, relocateProjectId: nil, folder: nil)
        } catch let error as BuildProError {
            macPhase = error.cancelled ? .ready : .failed(error.message)
        } catch {
            macPhase = .failed(error.localizedDescription)
        }
    }

    private var otherComputer: some View {
        DisclosureGroup(isExpanded: $showOtherComputer) {
            VStack(alignment: .leading, spacing: 14) { codeFlow }.padding(.top, 10)
        } label: {
            Text("Use a different computer").font(.system(size: 13, weight: .semibold)).foregroundStyle(ChalkTheme.muted)
        }
        .tint(ChalkTheme.muted)
        .padding(.top, 4)
    }
    #else
    @ViewBuilder private var phoneContent: some View {
        Text("Connect a computer").font(.chalkSerif(26, weight: .medium)).foregroundStyle(ChalkTheme.ink)
        Text("Build runs on a computer, not your phone. On a Mac, open Chalk and choose Set up this Mac in Build.")
            .font(.system(size: 13)).foregroundStyle(ChalkTheme.muted).fixedSize(horizontal: false, vertical: true)
        DisclosureGroup(isExpanded: $showOtherComputer) {
            VStack(alignment: .leading, spacing: 14) { codeFlow }.padding(.top, 10)
        } label: {
            Text("Linux or Windows").font(.system(size: 13, weight: .semibold)).foregroundStyle(ChalkTheme.muted)
        }
        .tint(ChalkTheme.muted)
    }
    #endif

    // MARK: Another computer: a one-time code

    @ViewBuilder private var codeFlow: some View {
        switch phase {
        case .intro: intro
        case .creating: HStack(spacing: 10) { ProgressView().tint(ChalkTheme.mint); Text("Creating a code…").font(.system(size: 13)).foregroundStyle(ChalkTheme.muted) }
        case .code(let pairing): code(pairing)
        case .expired: expired
        case .connected(let device): connected(device)
        case .failed(let error): failed(error)
        }
    }

    private var intro: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("Create a one-time code, then run one line on that computer.")
                .font(.system(size: 13.5)).foregroundStyle(ChalkTheme.inkSoft).fixedSize(horizontal: false, vertical: true)
            Button("Create a code") { Task { await create() } }.buttonStyle(BPButtonStyle(kind: .primary))
        }
    }

    private func code(_ pairing: BPPairing) -> some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("Run this in a terminal on that computer:").font(.system(size: 13.5)).foregroundStyle(ChalkTheme.ink)
            BPCommandBox(text: pairing.command)
            HStack(spacing: 10) {
                ProgressView().controlSize(.small).tint(ChalkTheme.mint)
                TimelineView(.periodic(from: .now, by: 1)) { _ in
                    let left = max(0, pairing.expiresAt - Int(store.now))
                    Text("Waiting · expires in \(left / 60):\(String(format: "%02d", left % 60))")
                        .font(.system(size: 12.5)).monospacedDigit().foregroundStyle(left < 60 ? ChalkTheme.sun : ChalkTheme.muted)
                }
            }
        }
        .task(id: pairing.code) { await watch(pairing) }
    }

    private var expired: some View {
        VStack(alignment: .leading, spacing: 10) {
            BPNote(tone: .sun, text: "That code expired.")
            Button("Make a new code") { Task { await create() } }.buttonStyle(BPButtonStyle(kind: .primary))
        }
    }

    private func connected(_ device: BPDevice) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            BPNote(tone: .mint, text: "\(device.name) is connected.")
            Button { openDiscovery(deviceID: device.id) } label: { Label("Find projects", systemImage: "magnifyingglass") }
                .buttonStyle(BPButtonStyle(kind: .primary))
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
            store.sheet = .discover(deviceId: deviceID, relocateProjectId: nil, folder: nil)
        }
    }
}

// MARK: - Add a project

struct BPDiscoverSheet: View {
    @EnvironmentObject private var store: BuildProStore
    @Environment(\.dismiss) private var dismiss
    let deviceId: String?
    let relocateProjectId: String?
    /// Mac: a folder the person just chose. It is allowed first, then searched.
    let folder: String?

    private enum Phase {
        case choose([BPDevice])
        case noneOnline
        case working(String)
        case results([BPCandidate], deviceId: String)
        case failed(String, deviceId: String?)
    }

    @State private var phase: Phase = .working("Looking…")
    @State private var pick = ""
    @State private var connecting: Set<String> = []
    @State private var connected: Set<String> = []

    private var relocating: BPProject? { relocateProjectId.flatMap { store.project($0) } }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 14) {
                Text(relocating.map { "Find \($0.name)" } ?? "Add a project")
                    .font(.chalkSerif(26, weight: .medium)).foregroundStyle(ChalkTheme.ink)
                switch phase {
                case .choose(let devices): choose(devices)
                case .noneOnline: noneOnline
                case .working(let text): HStack(spacing: 10) { ProgressView().tint(ChalkTheme.mint); Text(text).font(.system(size: 13)).foregroundStyle(ChalkTheme.muted) }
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
            Picker("Computer", selection: $pick) {
                ForEach(devices) { Text($0.name).tag($0.id) }
            }
            .pickerStyle(.menu).labelsHidden().tint(ChalkTheme.mint)
            Button("Look for projects") { Task { await scan(pick) } }.buttonStyle(BPButtonStyle(kind: .primary))
        }
    }

    private var noneOnline: some View {
        VStack(alignment: .leading, spacing: 10) {
            BPNote(tone: .sun, text: "Your computer is offline.")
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
        let sorted = relocating == nil ? list : list.sorted { ($0.matchesProject == relocateProjectId ? 0 : 1) < ($1.matchesProject == relocateProjectId ? 0 : 1) }
        VStack(alignment: .leading, spacing: 10) {
            if sorted.isEmpty {
                Text(relocating != nil ? "No match found." : "No projects found.")
                    .font(.system(size: 13.5)).foregroundStyle(ChalkTheme.muted)
            }
            ForEach(sorted) { candidate in row(candidate, deviceId: deviceId) }
            HStack(spacing: 8) {
                Button { Task { await scan(deviceId) } } label: { Label("Search again", systemImage: "arrow.clockwise") }
                    .buttonStyle(BPButtonStyle(compact: true))
                #if os(macOS)
                if BPAdd.thisMac(store)?.id == deviceId {
                    Button { Task { await pickAnotherFolder(deviceId) } } label: { Label("Add folder…", systemImage: "folder.badge.plus") }
                        .buttonStyle(BPButtonStyle(compact: true))
                }
                #endif
            }
        }
    }

    private func row(_ c: BPCandidate, deviceId: String) -> some View {
        let already = store.projects.contains { $0.deviceId == deviceId && $0.displayPath == c.displayPath } || connected.contains(c.id)
        let isMatch = relocateProjectId != nil && c.matchesProject == relocateProjectId
        return HStack(alignment: .center, spacing: 10) {
            VStack(alignment: .leading, spacing: 2) {
                Text(c.name).font(.system(size: 14, weight: .semibold)).foregroundStyle(ChalkTheme.ink)
                Text(c.displayPath).font(.chalkMono(11.5)).foregroundStyle(ChalkTheme.muted).lineLimit(1).truncationMode(.middle)
                if isMatch { BPChip(text: "Looks like the same project", tone: .mint) }
            }
            Spacer(minLength: 6)
            if relocateProjectId != nil {
                Button("Use this folder") { Task { await relocate(c) } }
                    .buttonStyle(BPButtonStyle(kind: isMatch ? .primary : .soft, compact: true))
                    .disabled(connecting.contains(c.id))
            } else if already {
                Label("Added", systemImage: "checkmark").font(.system(size: 12, weight: .semibold)).foregroundStyle(ChalkTheme.mint)
            } else {
                Button(connecting.contains(c.id) ? "Adding…" : "Add") { Task { await connect(c, deviceId: deviceId) } }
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
        #if os(macOS)
        if let folder, let deviceId {
            phase = .working("Allowing Chalk in \(URL(fileURLWithPath: folder).lastPathComponent)…")
            do {
                try await BPLocalAgent.shared.addFolder(URL(fileURLWithPath: folder, isDirectory: true))
            } catch {
                phase = .failed(error.localizedDescription, deviceId: deviceId)
                return
            }
        }
        #endif
        let online = (store.overview?.devices ?? []).filter { $0.online }
        if let relocating {
            guard let device = store.overview?.devices.first(where: { $0.id == relocating.deviceId }), device.online else {
                phase = .failed("\(relocating.deviceName) is offline.", deviceId: nil)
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

    #if os(macOS)
    private func pickAnotherFolder(_ id: String) async {
        guard let url = BPLocalAgent.shared.chooseFolder() else { return }
        phase = .working("Allowing Chalk in \(url.lastPathComponent)…")
        do {
            try await BPLocalAgent.shared.addFolder(url)
        } catch {
            phase = .failed(error.localizedDescription, deviceId: id)
            return
        }
        await scan(id)
    }
    #endif

    private func scan(_ id: String) async {
        phase = .working("Looking for projects…")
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
        phase = .failed("The search is taking too long. Check that your computer is online.", deviceId: id)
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
        store.notify("Still waiting for your computer to confirm.")
    }

    private func relocate(_ c: BPCandidate) async {
        guard let id = relocateProjectId else { return }
        connecting.insert(c.id)
        defer { connecting.remove(c.id) }
        do {
            try await store.relocate(projectId: id, candidateId: c.id)
            store.notify("Reconnecting…")
            dismiss()
        } catch let error as BuildProError {
            if !error.cancelled { store.notify(error.message) }
        } catch {
            store.notify(error.localizedDescription)
        }
    }
}
