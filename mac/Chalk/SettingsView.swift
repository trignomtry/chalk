import AppKit
import SwiftUI

struct SettingsView: View {
    @EnvironmentObject private var store: AppStore

    @State private var active: SettingsSection = .account
    @State private var draft = SettingsDraft()
    @State private var saving = false
    @State private var serverText = ""
    @State private var confirmServer = false
    @State private var confirmSignOut = false
    @State private var interestInput = ""

    @State private var memoryThread = "general"
    @State private var memoryContent = ""
    @State private var memoryPath = "memory.md"
    @State private var memoryFacts = 0
    @State private var memoryChars = 0
    @State private var memoryLoading = false
    @State private var memorySaving = false
    @State private var memoryError: String?

    @State private var calendarSaving = false

    private enum SettingsSection: String, CaseIterable, Identifiable {
        case account
        case chat
        case today
        case proactive
        case calendar
        case memory
        case model
        case usage
        case devices

        var id: String { rawValue }

        var title: String {
            switch self {
            case .account: return "Account"
            case .chat: return "Chat"
            case .today: return "Today & Feed"
            case .proactive: return "Proactive"
            case .calendar: return "Calendar"
            case .memory: return "Memory"
            case .model: return "Model"
            case .usage: return "Usage"
            case .devices: return "Notifications"
            }
        }

        var symbol: String {
            switch self {
            case .account: return "person.crop.circle"
            case .chat: return "bubble.left"
            case .today: return "sun.max"
            case .proactive: return "moon.stars"
            case .calendar: return "calendar"
            case .memory: return "book.closed"
            case .model: return "cpu"
            case .usage: return "chart.bar"
            case .devices: return "bell.badge"
            }
        }
    }

    var body: some View {
        HStack(spacing: 0) {
            settingsNav
            Rectangle().fill(ChalkTheme.line).frame(width: 1)
            VStack(spacing: 0) {
                ScrollViewReader { proxy in
                    ScrollView {
                        VStack(alignment: .leading, spacing: 0) {
                            header
                            accountSection
                            chatSection
                            todaySection
                            proactiveSection
                            calendarSection
                            memorySection
                            modelSection
                            usageSection
                            devicesSection
                        }
                        .frame(maxWidth: 760, alignment: .leading)
                        .padding(.horizontal, 38)
                        .padding(.top, 34)
                        .padding(.bottom, 40)
                        .frame(maxWidth: .infinity, alignment: .leading)
                    }
                    .onChange(of: active) { value in
                        withAnimation(.easeOut(duration: 0.18)) {
                            proxy.scrollTo(value.rawValue, anchor: .top)
                        }
                    }
                }
                saveBar
            }
        }
        .background(SettingsBackground())
        .onAppear {
            syncDraft()
            serverText = store.serverURL
            memoryThread = store.selectedThread
            if !store.threads.contains(where: { $0.id == memoryThread }) {
                memoryThread = "general"
            }
            if let requested = store.requestedSettingsSection,
               let value = SettingsSection(rawValue: requested) {
                active = value
                store.requestedSettingsSection = nil
            }
            #if DEBUG
            if let raw = ProcessInfo.processInfo.environment["CHALK_DEBUG_SETTINGS"],
               let value = SettingsSection(rawValue: raw) {
                active = value
            }
            #endif
        }
        .onChange(of: store.requestedSettingsSection) { value in
            if let value, let section = SettingsSection(rawValue: value) {
                active = section
                store.requestedSettingsSection = nil
            }
        }
        .onChange(of: store.settings) { _ in
            if !saving { syncDraft() }
        }
        .task {
            if store.modelListing == nil { await store.loadModels() }
            await store.loadPushStatus()
            while !Task.isCancelled {
                try? await Task.sleep(nanoseconds: 7_000_000_000)
                if Task.isCancelled { return }
                await store.loadModels(quiet: true)
            }
        }
        .task(id: memoryThread) {
            loadMemory()
        }
        .confirmationDialog("Change Chalk server?", isPresented: $confirmServer) {
            Button("Change Server & Sign Out", role: .destructive) {
                do {
                    try store.changeServer(serverText)
                } catch {
                    store.showToast(error.localizedDescription, tone: .error)
                }
            }
            Button("Cancel", role: .cancel) {
                serverText = store.serverURL
            }
        } message: {
            Text("The current session belongs to \(store.serverURL). You will sign in again on the new server.")
        }
        .confirmationDialog("Sign out of Chalk?", isPresented: $confirmSignOut) {
            Button("Sign Out", role: .destructive) {
                Task { await store.logout() }
            }
            Button("Cancel", role: .cancel) {}
        } message: {
            Text("Your data stays on the server. This Mac will need to sign in with Vortice again.")
        }
    }

    // MARK: - Navigation

    private var settingsNav: some View {
        VStack(alignment: .leading, spacing: 0) {
            VStack(alignment: .leading, spacing: 4) {
                EyebrowText(text: "Preferences")
                Text("Settings")
                    .font(.chalkSerif(30, weight: .semibold))
                    .tracking(-0.9)
                    .foregroundStyle(ChalkTheme.ink)
            }
            .padding(.horizontal, 18)
            .padding(.top, 34)
            .padding(.bottom, 22)

            VStack(spacing: 2) {
                ForEach(SettingsSection.allCases) { section in
                    Button {
                        active = section
                    } label: {
                        HStack(spacing: 9) {
                            Image(systemName: section.symbol)
                                .font(.system(size: 12.5, weight: .medium))
                                .frame(width: 18)
                                .foregroundStyle(active == section ? ChalkTheme.mint : ChalkTheme.muted)
                            Text(section.title)
                                .font(.chalkSans(12, weight: .semibold))
                                .foregroundStyle(active == section ? ChalkTheme.ink : ChalkTheme.muted)
                            Spacer(minLength: 0)
                        }
                        .padding(.horizontal, 11)
                        .padding(.vertical, 9)
                        .background(
                            RoundedRectangle(cornerRadius: 9, style: .continuous)
                                .fill(active == section ? ChalkTheme.panel2 : Color.clear)
                        )
                        .overlay(alignment: .leading) {
                            if active == section {
                                Capsule().fill(ChalkTheme.mint).frame(width: 2, height: 16).offset(x: -1)
                            }
                        }
                        .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                }
            }
            .padding(.horizontal, 9)

            Spacer()

            VStack(alignment: .leading, spacing: 3) {
                Text(store.displayName)
                    .font(.chalkSans(11, weight: .semibold))
                    .foregroundStyle(ChalkTheme.inkSoft)
                Text(store.serverURL.replacingOccurrences(of: "https://", with: "").replacingOccurrences(of: "http://", with: ""))
                    .font(.chalkSans(9.5))
                    .foregroundStyle(ChalkTheme.faint)
                    .lineLimit(1)
            }
            .padding(.horizontal, 18)
            .padding(.bottom, 18)
        }
        .frame(width: 206)
        .frame(maxHeight: .infinity, alignment: .top)
        .background(
            ZStack {
                GlassBackground(material: .sidebar, cornerRadius: 0, tint: ChalkTheme.bg.opacity(0.80))
                Color.black.opacity(0.08)
            }
        )
    }

    // MARK: - Header and save bar

    private var header: some View {
        VStack(alignment: .leading, spacing: 6) {
            EyebrowText(text: "How Chalk looks after you")
            Text("A quiet place, tuned.")
                .font(.chalkSerif(38, weight: .semibold))
                .tracking(-1.2)
                .foregroundStyle(ChalkTheme.ink)
            Text("Every setting here belongs to this Chalk server and this account.")
                .font(.chalkSans(12.5))
                .foregroundStyle(ChalkTheme.muted)
        }
        .padding(.bottom, 30)
    }

    private var saveBar: some View {
        HStack(spacing: 12) {
            Text("Changes apply to this Chalk server.")
                .font(.chalkSans(10.5))
                .foregroundStyle(ChalkTheme.faint)
            Spacer()
            if saving {
                ChalkSpinner(size: 12)
            }
            Button(saving ? "Saving…" : "Save changes") {
                save()
            }
            .buttonStyle(ChalkButtonStyle(.primary, compact: true))
            .disabled(saving)
        }
        .padding(.horizontal, 32)
        .frame(height: 62)
        .background(
            ZStack {
                GlassBackground(material: .headerView, cornerRadius: 0, tint: ChalkTheme.bg.opacity(0.80))
            }
        )
        .overlay(alignment: .top) {
            Rectangle().fill(ChalkTheme.line).frame(height: 1)
        }
    }

    // MARK: - Account

    private var accountSection: some View {
        sectionView(.account, title: "Account", description: "The Chalk server, your Vortice identity, and this Mac’s session.") {
            VStack(alignment: .leading, spacing: 14) {
                HStack(alignment: .center, spacing: 12) {
                    Text(ChalkFormat.initials(store.displayName))
                        .font(.chalkSans(16, weight: .bold))
                        .foregroundStyle(ChalkTheme.ink)
                        .frame(width: 42, height: 42)
                        .background(ChalkTheme.panel2)
                        .clipShape(Circle())
                        .overlay(Circle().strokeBorder(ChalkTheme.lineStrong, lineWidth: 1))
                    VStack(alignment: .leading, spacing: 2) {
                        Text(store.displayName)
                            .font(.chalkSans(14, weight: .semibold))
                            .foregroundStyle(ChalkTheme.ink)
                        Text("@\(store.user?.username ?? "chalk")")
                            .font(.chalkSans(11.5))
                            .foregroundStyle(ChalkTheme.muted)
                    }
                    Spacer()
                    HStack(spacing: 6) {
                        StatusDot(color: ChalkTheme.mint, size: 6)
                        Text("Signed in")
                            .font(.chalkSans(10.5, weight: .semibold))
                            .foregroundStyle(ChalkTheme.muted)
                    }
                }
                .padding(.bottom, 4)

                VStack(alignment: .leading, spacing: 6) {
                    EyebrowText(text: "Server URL")
                    HStack(spacing: 8) {
                        TextField("https://chalk.vortice.app", text: $serverText)
                            .textFieldStyle(.plain)
                            .chalkField(monospaced: true)
                        Button("Save") {
                            guard let normalized = ServerConfiguration.normalize(serverText) else {
                                store.showToast(ServerConfigurationError.invalidURL.localizedDescription, tone: .error)
                                return
                            }
                            let display = ServerConfiguration.displayString(for: normalized)
                            if display == store.serverURL {
                                store.showToast("Already using this server.", tone: .info)
                                serverText = store.serverURL
                            } else {
                                confirmServer = true
                            }
                        }
                        .buttonStyle(ChalkButtonStyle(.secondary, compact: true))
                    }
                    Text("The default is https://chalk.vortice.app. Bare localhost and LAN addresses use http automatically.")
                        .font(.chalkSans(10.5))
                        .lineSpacing(2)
                        .foregroundStyle(ChalkTheme.faint)
                        .tint(ChalkTheme.mint)
                }

                HStack {
                    VStack(alignment: .leading, spacing: 2) {
                        Text("Session")
                            .font(.chalkSans(12, weight: .semibold))
                            .foregroundStyle(ChalkTheme.inkSoft)
                        Text("A bearer session in the macOS Keychain. Revocable from Chalk like any device.")
                            .font(.chalkSans(10.5))
                            .foregroundStyle(ChalkTheme.muted)
                    }
                    Spacer()
                    Button("Sign Out") {
                        confirmSignOut = true
                    }
                    .buttonStyle(ChalkButtonStyle(.danger, compact: true))
                }
                .padding(.top, 4)
            }
        }
    }

    // MARK: - Chat

    private var chatSection: some View {
        sectionView(.chat, title: "Chat", description: "How Chalk sounds, and how much it shows.") {
            VStack(alignment: .leading, spacing: 16) {
                VStack(alignment: .leading, spacing: 7) {
                    EyebrowText(text: "Reply style")
                    Picker("", selection: $draft.tutorStyle) {
                        Text("Short and direct").tag("concise")
                        Text("Balanced").tag("balanced")
                        Text("More detail").tag("detailed")
                    }
                    .pickerStyle(.segmented)
                    .labelsHidden()
                    .frame(maxWidth: 420)
                }

                SettingToggleRow(
                    title: "Chalk Canvas cards",
                    description: "Let Chalk add small, quiet cards to answers when they genuinely help.",
                    isOn: $draft.adaptiveUi
                )
            }
        }
    }

    // MARK: - Today and feed

    private var todaySection: some View {
        sectionView(.today, title: "Today & Feed", description: "Your briefing and the little things worth reading.") {
            VStack(alignment: .leading, spacing: 0) {
                SettingToggleRow(
                    title: "Today",
                    description: "Prepare a personal briefing during quiet hours and open Chalk on it.",
                    isOn: $draft.todayEnabled
                )
                SettingToggleRow(
                    title: "Briefing notification",
                    description: "Send one quiet notification when the briefing is ready and quiet hours end.",
                    isOn: $draft.todayNotify
                )
                SettingToggleRow(
                    title: "Feed",
                    description: "A considered set of links and local cards, chosen from your interests.",
                    isOn: $draft.feedEnabled
                )

                VStack(alignment: .leading, spacing: 0) {
                    EyebrowText(text: "Interests")
                        .padding(.top, 16)
                        .padding(.bottom, 8)

                    if draft.interests.isEmpty {
                        Text("No interests yet — Chalk will use a calm general mix.")
                            .font(.chalkSans(11.5))
                            .foregroundStyle(ChalkTheme.faint)
                            .padding(.bottom, 8)
                    } else {
                        FlowLayout(spacing: 7, lineSpacing: 7) {
                            ForEach(draft.interests, id: \.self) { interest in
                                HStack(spacing: 4) {
                                    Text(interest)
                                        .font(.chalkSans(11.5))
                                        .foregroundStyle(ChalkTheme.inkSoft)
                                    Button {
                                        draft.interests.removeAll { $0 == interest }
                                    } label: {
                                        Image(systemName: "xmark")
                                            .font(.system(size: 7.5, weight: .bold))
                                            .foregroundStyle(ChalkTheme.muted)
                                            .frame(width: 16, height: 16)
                                            .contentShape(Circle())
                                    }
                                    .buttonStyle(.plain)
                                }
                                .padding(.leading, 10)
                                .padding(.trailing, 4)
                                .padding(.vertical, 4)
                                .background(ChalkTheme.panel2)
                                .clipShape(Capsule())
                                .overlay(Capsule().strokeBorder(ChalkTheme.line, lineWidth: 1))
                            }
                        }
                        .padding(.bottom, 9)
                    }

                    HStack(spacing: 8) {
                        TextField("Add an interest, like typography or climate", text: $interestInput)
                            .textFieldStyle(.plain)
                            .chalkField()
                            .onSubmit(addInterest)
                        Button("Add", action: addInterest)
                            .buttonStyle(ChalkButtonStyle(.secondary, compact: true))
                            .disabled(interestInput.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                    }
                    .frame(maxWidth: 480)

                    Text("Chalk uses these to choose feed topics. Up to 12.")
                        .font(.chalkSans(10.5))
                        .foregroundStyle(ChalkTheme.faint)
                        .padding(.top, 7)
                }

                HStack {
                    VStack(alignment: .leading, spacing: 2) {
                        Text("Fresh start")
                            .font(.chalkSans(12, weight: .semibold))
                            .foregroundStyle(ChalkTheme.inkSoft)
                        Text("Regenerate today’s briefing and the feed in the background.")
                            .font(.chalkSans(10.5))
                            .foregroundStyle(ChalkTheme.muted)
                    }
                    Spacer()
                    Button("Refresh now") {
                        Task { await store.refreshDaily() }
                    }
                    .buttonStyle(ChalkButtonStyle(.secondary, compact: true))
                }
                .padding(.top, 16)
            }
        }
    }

    // MARK: - Proactive

    private var proactiveSection: some View {
        sectionView(.proactive, title: "Proactive", description: "Chalk can start a conversation when it has something genuinely useful.") {
            VStack(alignment: .leading, spacing: 0) {
                SettingToggleRow(
                    title: "Proactive messages",
                    description: "Allow quiet follow-through and occasional notes from Chalk.",
                    isOn: $draft.proactiveEnabled
                )

                HStack(alignment: .bottom, spacing: 14) {
                    VStack(alignment: .leading, spacing: 6) {
                        EyebrowText(text: "Quiet from")
                        TextField("22:00", text: $draft.quietStart)
                            .textFieldStyle(.plain)
                            .chalkField(monospaced: true)
                            .frame(width: 110)
                    }
                    VStack(alignment: .leading, spacing: 6) {
                        EyebrowText(text: "Quiet until")
                        TextField("07:00", text: $draft.quietEnd)
                            .textFieldStyle(.plain)
                            .chalkField(monospaced: true)
                            .frame(width: 110)
                    }
                }
                .padding(.top, 16)

                Text("During quiet hours Chalk prepares your briefing and feed without interrupting you. These hours drive briefing generation; a notification only arrives when quiet hours end.")
                    .font(.chalkSans(10.5))
                    .lineSpacing(2.5)
                    .foregroundStyle(ChalkTheme.faint)
                    .frame(maxWidth: 560, alignment: .leading)
                    .padding(.top, 10)
            }
        }
    }

    // MARK: - Calendar

    private var calendarSection: some View {
        sectionView(.calendar, title: "Calendar", description: "Calendar data lives inside Today and the conversation. There is no separate calendar screen.") {
            VStack(alignment: .leading, spacing: 0) {
                SettingToggleRow(
                    title: "Let Chalk write directly",
                    description: "Add and change events without asking first. Every change still appears as an artifact in chat.",
                    isOn: $draft.aiCalendarWrite
                )

                VStack(alignment: .leading, spacing: 6) {
                    EyebrowText(text: "Private iCal feed")
                        .padding(.top, 16)
                    TextField("https://calendar.google.com/calendar/ical/…/basic.ics", text: $draft.calendarFeedUrl)
                        .textFieldStyle(.plain)
                        .chalkField(monospaced: false)
                    Text("A read-only subscription. Google, Apple and Outlook all offer a secret iCal address under calendar settings. \(calendarFeedStatus)")
                        .font(.chalkSans(10.5))
                        .lineSpacing(2.5)
                        .foregroundStyle(ChalkTheme.faint)
                        .frame(maxWidth: 580, alignment: .leading)
                        .padding(.top, 2)
                }

                HStack(spacing: 8) {
                    Button(calendarSaving ? "Saving…" : "Save & sync") {
                        saveCalendarFeed()
                    }
                    .buttonStyle(ChalkButtonStyle(.secondary, compact: true))
                    .disabled(calendarSaving)
                    Button("Export .ics") {
                        Task { await store.exportCalendar() }
                    }
                    .buttonStyle(ChalkButtonStyle(.ghost, compact: true))
                }
                .padding(.top, 12)
            }
        }
    }

    private var calendarFeedStatus: String {
        guard let sync = store.life.calendarFeedLastSync, sync > 0 else {
            return store.life.calendarFeedStatus?.nilIfEmpty ?? ""
        }
        return "Last sync \(ChalkFormat.relative(epoch: sync)) · \(store.life.calendarFeedStatus ?? "")"
    }

    // MARK: - Memory

    private var memorySection: some View {
        sectionView(.memory, title: "Memory", description: "The one file Chalk reads at the start of every new context window. Each thread keeps its own.") {
            VStack(alignment: .leading, spacing: 10) {
                HStack(alignment: .bottom, spacing: 14) {
                    VStack(alignment: .leading, spacing: 6) {
                        EyebrowText(text: "Thread")
                        Picker("", selection: $memoryThread) {
                            ForEach(store.threads) { thread in
                                Text(thread.main == true ? "Chalk" : thread.displayTitle)
                                    .tag(thread.id)
                            }
                        }
                        .labelsHidden()
                        .frame(width: 230)
                    }
                    Spacer()
                    Text(memoryStats)
                        .font(.chalkSans(10.5))
                        .foregroundStyle(ChalkTheme.muted)
                        .padding(.bottom, 8)
                }

                ZStack(alignment: .topLeading) {
                    TextEditor(text: $memoryContent)
                        .font(.chalkMono(12))
                        .foregroundStyle(ChalkTheme.inkSoft)
                        .scrollContentBackground(.hidden)
                        .padding(10)
                        .frame(height: 300)
                        .background(ChalkTheme.panel)
                        .clipShape(RoundedRectangle(cornerRadius: 13, style: .continuous))
                        .overlay(
                            RoundedRectangle(cornerRadius: 13, style: .continuous)
                                .strokeBorder(ChalkTheme.lineStrong, lineWidth: 1)
                        )
                        .onChange(of: memoryContent) { value in
                            memoryChars = value.count
                            memoryFacts = value.components(separatedBy: "\n").filter { $0.trimmingCharacters(in: .whitespaces).hasPrefix("-") }.count
                        }

                    if memoryLoading {
                        HStack(spacing: 8) {
                            ChalkSpinner(size: 12)
                            Text("Loading memory…")
                                .font(.chalkSans(11.5))
                                .foregroundStyle(ChalkTheme.muted)
                        }
                        .padding(16)
                    } else if let memoryError, memoryContent.isEmpty {
                        Text(memoryError)
                            .font(.chalkSans(11.5))
                            .foregroundStyle(ChalkTheme.coral)
                            .padding(16)
                    }
                }

                HStack {
                    Text(memoryPath)
                        .font(.chalkMono(9.5))
                        .foregroundStyle(ChalkTheme.faint)
                        .lineLimit(1)
                    Spacer()
                    Button(memorySaving ? "Saving…" : "Save memory") {
                        saveMemory()
                    }
                    .buttonStyle(ChalkButtonStyle(.primary, compact: true))
                    .disabled(memorySaving || memoryLoading)
                }

                Text("Facts are the lines beginning with a dash. Edit them by hand if Chalk gets something wrong.")
                    .font(.chalkSans(10.5))
                    .foregroundStyle(ChalkTheme.faint)
            }
        }
    }

    private var memoryStats: String {
        "\(memoryFacts) \(memoryFacts == 1 ? "fact" : "facts") · \(memoryChars) characters"
    }

    // MARK: - Model

    private var modelSection: some View {
        sectionView(.model, title: "Model", description: "The engine behind Chalk. Switch providers and choose a model without leaving Settings.") {
            VStack(alignment: .leading, spacing: 14) {
                if let listing = store.modelListing {
                    modelPanel(listing)
                } else if let error = store.modelError {
                    VStack(alignment: .leading, spacing: 8) {
                        Text(error)
                            .font(.chalkSans(11.5))
                            .foregroundStyle(ChalkTheme.coral)
                        Button("Try again") {
                            Task { await store.loadModels() }
                        }
                        .buttonStyle(ChalkButtonStyle(.secondary, compact: true))
                    }
                    .padding(14)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(ChalkTheme.coralSoft)
                    .clipShape(RoundedRectangle(cornerRadius: 12, style: .continuous))
                } else {
                    HStack(spacing: 8) {
                        ChalkSpinner(size: 13)
                        Text("Reading the model list…")
                            .font(.chalkSans(11.5))
                            .foregroundStyle(ChalkTheme.muted)
                    }
                    .padding(.vertical, 12)
                }
            }
        }
    }

    @ViewBuilder
    private func modelPanel(_ listing: ModelListing) -> some View {
        let engine = listing.reachable == false
            ? "\(listing.providerLabel ?? listing.provider ?? "Engine") · not reachable"
            : "\(listing.providerLabel ?? listing.provider ?? "Engine")\(listing.thinking?.isEmpty == false ? " · thinking \(listing.thinking!)" : "")"

        VStack(alignment: .leading, spacing: 12) {
            HStack(alignment: .firstTextBaseline, spacing: 12) {
                Text(engine)
                    .font(.chalkSans(12, weight: .semibold))
                    .foregroundStyle(ChalkTheme.inkSoft)
                Text("Current: \(store.currentModelLabel)")
                    .font(.chalkSans(10.5))
                    .foregroundStyle(ChalkTheme.muted)
                if listing.vision == true {
                    Text("IMAGES")
                        .font(.chalkSans(8.5, weight: .bold))
                        .tracking(0.8)
                        .foregroundStyle(ChalkTheme.mintDeep)
                        .padding(.horizontal, 7)
                        .padding(.vertical, 2)
                        .background(ChalkTheme.mintSoft)
                        .clipShape(Capsule())
                }
                Spacer()
            }

            if let error = listing.error?.nilIfEmpty {
                Text(error)
                    .font(.chalkSans(11))
                    .lineSpacing(2)
                    .foregroundStyle(ChalkTheme.coral)
                    .padding(10)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(ChalkTheme.coralSoft)
                    .clipShape(RoundedRectangle(cornerRadius: 10, style: .continuous))
            }

            if let providers = listing.providers, !providers.isEmpty {
                FlowLayout(spacing: 4, lineSpacing: 4) {
                    ForEach(providers) { provider in
                        Button {
                            if provider.current != true {
                                Task { await store.selectProvider(provider.id) }
                            }
                        } label: {
                            Text(provider.label ?? provider.id)
                                .font(.chalkSans(11, weight: .semibold))
                                .foregroundStyle(provider.current == true ? ChalkTheme.bg : ChalkTheme.muted)
                                .padding(.horizontal, 10)
                                .padding(.vertical, 6)
                                .background(provider.current == true ? ChalkTheme.ink : ChalkTheme.panel)
                                .clipShape(RoundedRectangle(cornerRadius: 8, style: .continuous))
                                .overlay(
                                    RoundedRectangle(cornerRadius: 8, style: .continuous)
                                        .strokeBorder(provider.current == true ? Color.clear : ChalkTheme.line, lineWidth: 1)
                                )
                        }
                        .buttonStyle(.plain)
                        .disabled(provider.available == false)
                        .opacity(provider.available == false ? 0.38 : 1)
                    }
                }
            }

            VStack(spacing: 6) {
                ForEach(listing.models ?? []) { model in
                    modelRow(model, listing: listing)
                }
            }

            if let downloading = listing.downloading?.nilIfEmpty {
                HStack(spacing: 7) {
                    ChalkSpinner(size: 11, color: ChalkTheme.sun)
                    Text("Downloading \(downloading) · \(Int(listing.downloadDone ?? 0))%")
                        .font(.chalkSans(10.5, weight: .medium))
                        .foregroundStyle(ChalkTheme.sun)
                }
            }
            if let hint = listing.hint?.nilIfEmpty {
                Text(hint)
                    .font(.chalkSans(10.5))
                    .lineSpacing(2)
                    .foregroundStyle(ChalkTheme.faint)
            }
        }
    }

    @ViewBuilder
    private func modelRow(_ model: ModelRow, listing: ModelListing) -> some View {
        let active = model.active == true || model.id == listing.active
        let loading = model.activity
        HStack(spacing: 10) {
            Image(systemName: "cpu")
                .font(.system(size: 13, weight: .medium))
                .foregroundStyle(active ? ChalkTheme.mint : ChalkTheme.muted)
                .frame(width: 30, height: 30)
                .background(active ? ChalkTheme.mintSoft : ChalkTheme.panel2)
                .clipShape(RoundedRectangle(cornerRadius: 9, style: .continuous))

            VStack(alignment: .leading, spacing: 1) {
                HStack(spacing: 6) {
                    Text(model.displayLabel)
                        .font(.chalkSans(12, weight: .semibold))
                        .foregroundStyle(ChalkTheme.ink)
                    if model.vision == true {
                        Text("IMAGES")
                            .font(.chalkSans(7.5, weight: .bold))
                            .tracking(0.6)
                            .foregroundStyle(ChalkTheme.mintDeep)
                            .padding(.horizontal, 5)
                            .padding(.vertical, 1)
                            .background(ChalkTheme.mintSoft)
                            .clipShape(Capsule())
                    }
                    if model.recommended == true && !active {
                        Text("SUGGESTED")
                            .font(.chalkSans(7.5, weight: .bold))
                            .tracking(0.6)
                            .foregroundStyle(ChalkTheme.muted)
                            .padding(.horizontal, 5)
                            .padding(.vertical, 1)
                            .background(ChalkTheme.panel3)
                            .clipShape(Capsule())
                    }
                }
                Text(modelNote(model, loading: loading))
                    .font(.chalkSans(10.5))
                    .foregroundStyle(model.installError?.isEmpty == false ? ChalkTheme.coral : ChalkTheme.muted)
                    .lineLimit(2)
            }

            Spacer(minLength: 8)

            if let loading {
                HStack(spacing: 6) {
                    ChalkSpinner(size: 10, color: ChalkTheme.sun)
                    Text(loading.percent != nil ? "\(Int(loading.percent!))%" : "Working")
                        .font(.chalkSans(10.5, weight: .semibold))
                        .foregroundStyle(ChalkTheme.sun)
                }
            } else if active {
                Text("In use")
                    .font(.chalkSans(9.5, weight: .bold))
                    .foregroundStyle(ChalkTheme.mintDeep)
                    .padding(.horizontal, 7)
                    .padding(.vertical, 3)
                    .background(ChalkTheme.mintSoft)
                    .clipShape(Capsule())
            } else if !model.isInstalled && listing.canInstall == true {
                Button(model.installError?.isEmpty == false ? "Retry" : "Install") {
                    Task { await store.installModel(model.id) }
                }
                .buttonStyle(ChalkButtonStyle(.secondary, compact: true))
            } else if !model.isInstalled {
                Text("Unavailable")
                    .font(.chalkSans(10))
                    .foregroundStyle(ChalkTheme.faint)
            } else {
                Button("Use") {
                    Task { await store.selectModel(model.id) }
                }
                .buttonStyle(ChalkButtonStyle(.secondary, compact: true))
            }
        }
        .padding(.horizontal, 11)
        .padding(.vertical, 9)
        .background(
            RoundedRectangle(cornerRadius: 12, style: .continuous)
                .fill(active ? ChalkTheme.mintSoft.opacity(0.55) : ChalkTheme.panel)
        )
        .overlay(
            RoundedRectangle(cornerRadius: 12, style: .continuous)
                .strokeBorder(active ? ChalkTheme.mint.opacity(0.24) : ChalkTheme.line, lineWidth: 1)
        )
    }

    private func modelNote(_ model: ModelRow, loading: ModelLoadingState?) -> String {
        if let loading, let status = loading.status?.nilIfEmpty { return status }
        if let error = model.installError?.nilIfEmpty { return error }
        if let note = model.note?.nilIfEmpty { return note }
        if !model.isInstalled { return "Not installed" }
        return "Ready"
    }

    // MARK: - Devices

    private var usageSection: some View {
        sectionView(.usage, title: "Usage", description: "What you've used today, the same on the web, iPhone and Mac.") {
            UsageSection()
        }
    }

    private var devicesSection: some View {
        sectionView(.devices, title: "Notifications & Devices", description: "The phone shares the same account and the same quiet briefing. There is no pairing code.") {
            VStack(alignment: .leading, spacing: 14) {
                if let status = store.pushStatus {
                    HStack(spacing: 8) {
                        StatusDot(color: status.configured == true ? ChalkTheme.mint : ChalkTheme.muted, size: 6)
                        Text(status.configured == true ? "Push is configured on this server" : "Push is not configured on this server")
                            .font(.chalkSans(11.5, weight: .semibold))
                            .foregroundStyle(ChalkTheme.inkSoft)
                        Spacer()
                        Text("\(status.count ?? status.devices?.count ?? 0) connected")
                            .font(.chalkSans(10.5))
                            .foregroundStyle(ChalkTheme.muted)
                    }

                    if let devices = status.devices, !devices.isEmpty {
                        VStack(spacing: 0) {
                            ForEach(devices) { device in
                                HStack(spacing: 10) {
                                    Image(systemName: "iphone")
                                        .font(.system(size: 12, weight: .medium))
                                        .foregroundStyle(ChalkTheme.mint)
                                    Text(device.deviceName?.nilIfEmpty ?? "iPhone")
                                        .font(.chalkSans(11.5, weight: .semibold))
                                        .foregroundStyle(ChalkTheme.inkSoft)
                                    Text((device.environment ?? "").uppercased())
                                        .font(.chalkSans(8, weight: .bold))
                                        .tracking(0.6)
                                        .foregroundStyle(ChalkTheme.mint)
                                    Spacer()
                                    Text(device.lastOk.map { "Seen \(ChalkFormat.relative(epoch: $0))" } ?? "Not seen yet")
                                        .font(.chalkSans(10))
                                        .foregroundStyle(ChalkTheme.muted)
                                }
                                .padding(.horizontal, 12)
                                .padding(.vertical, 9)
                                if device.id != devices.last?.id {
                                    Rectangle().fill(ChalkTheme.line).frame(height: 1)
                                }
                            }
                        }
                        .background(ChalkTheme.panel)
                        .clipShape(RoundedRectangle(cornerRadius: 12, style: .continuous))
                        .overlay(
                            RoundedRectangle(cornerRadius: 12, style: .continuous)
                                .strokeBorder(ChalkTheme.line, lineWidth: 1)
                        )
                    } else {
                        Text("No devices have registered for notifications yet.")
                            .font(.chalkSans(11))
                            .foregroundStyle(ChalkTheme.muted)
                    }
                } else if let error = store.pushError {
                    Text(error)
                        .font(.chalkSans(11.5))
                        .foregroundStyle(ChalkTheme.coral)
                } else {
                    HStack(spacing: 8) {
                        ChalkSpinner(size: 12)
                        Text("Reading notification status…")
                            .font(.chalkSans(11.5))
                            .foregroundStyle(ChalkTheme.muted)
                    }
                }

                HStack(alignment: .top, spacing: 12) {
                    Image(systemName: "bell.badge")
                        .font(.system(size: 16, weight: .medium))
                        .foregroundStyle(ChalkTheme.mint)
                        .frame(width: 38, height: 38)
                        .background(ChalkTheme.mintSoft)
                        .clipShape(RoundedRectangle(cornerRadius: 11, style: .continuous))
                    VStack(alignment: .leading, spacing: 3) {
                        Text("No pairing code, ever")
                            .font(.chalkSans(12.5, weight: .semibold))
                            .foregroundStyle(ChalkTheme.ink)
                        Text("Open Chalk on your phone and sign in with Vortice. The app exchanges that sign-in for its own session, and the same briefing follows you. The Mac app is the same Chalk in its own window.")
                            .font(.chalkSans(11))
                            .lineSpacing(2.8)
                            .foregroundStyle(ChalkTheme.muted)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                }
                .padding(14)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(ChalkTheme.panel)
                .clipShape(RoundedRectangle(cornerRadius: 14, style: .continuous))
                .overlay(
                    RoundedRectangle(cornerRadius: 14, style: .continuous)
                        .strokeBorder(ChalkTheme.line, lineWidth: 1)
                )

                HStack(spacing: 10) {
                    Button("Refresh status") {
                        Task { await store.loadPushStatus() }
                    }
                    .buttonStyle(ChalkButtonStyle(.secondary, compact: true))
                    Text("Signed in as \(store.displayName) (@\(store.user?.username ?? "chalk"))")
                        .font(.chalkSans(10.5))
                        .foregroundStyle(ChalkTheme.faint)
                }
            }
        }
    }

    // MARK: - Section chrome

    @ViewBuilder
    private func sectionView<Content: View>(
        _ section: SettingsSection,
        title: String,
        description: String,
        @ViewBuilder content: () -> Content
    ) -> some View {
        VStack(alignment: .leading, spacing: 0) {
            VStack(alignment: .leading, spacing: 4) {
                Text(title)
                    .font(.chalkSerif(23, weight: .semibold))
                    .tracking(-0.5)
                    .foregroundStyle(ChalkTheme.ink)
                Text(description)
                    .font(.chalkSans(11.5))
                    .lineSpacing(2.5)
                    .foregroundStyle(ChalkTheme.muted)
                    .frame(maxWidth: 600, alignment: .leading)
            }
            .padding(.bottom, 15)

            VStack(alignment: .leading, spacing: 0) {
                content()
            }
            .padding(18)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(ChalkTheme.panel.opacity(0.72))
            .clipShape(RoundedRectangle(cornerRadius: 18, style: .continuous))
            .overlay(
                RoundedRectangle(cornerRadius: 18, style: .continuous)
                    .strokeBorder(ChalkTheme.line, lineWidth: 1)
            )
        }
        .padding(.top, 16)
        .id(section.rawValue)
        .padding(.bottom, 32)
    }

    private struct SettingToggleRow: View {
        let title: String
        let description: String
        @Binding var isOn: Bool

        var body: some View {
            HStack(alignment: .center, spacing: 20) {
                VStack(alignment: .leading, spacing: 2) {
                    Text(title)
                        .font(.chalkSans(12.5, weight: .semibold))
                        .foregroundStyle(ChalkTheme.inkSoft)
                    Text(description)
                        .font(.chalkSans(10.5))
                        .lineSpacing(2.2)
                        .foregroundStyle(ChalkTheme.muted)
                        .frame(maxWidth: 540, alignment: .leading)
                }
                Spacer(minLength: 12)
                ChalkSwitch(isOn: $isOn)
            }
            .padding(.vertical, 9)
        }
    }

    // MARK: - Actions

    private func syncDraft() {
        draft = SettingsDraft(settings: store.settings, life: store.life)
    }

    private func addInterest() {
        let parts = interestInput
            .split(separator: ",")
            .map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
            .filter { !$0.isEmpty }
        for part in parts {
            if draft.interests.count >= 12 {
                store.showToast("Up to 12 interests.", tone: .info)
                break
            }
            if !draft.interests.contains(where: { $0.caseInsensitiveCompare(part) == .orderedSame }) {
                draft.interests.append(part)
            }
        }
        interestInput = ""
    }

    private func save() {
        let patch = draft.patch(settings: store.settings, life: store.life)
        guard !patch.isEmpty else {
            store.showToast("Everything is already saved.", tone: .info)
            return
        }
        saving = true
        Task { @MainActor in
            let ok = await store.saveSettings(patch)
            saving = false
            if ok {
                syncDraft()
                store.showToast("Settings saved", tone: .success)
            }
        }
    }

    private func saveCalendarFeed() {
        calendarSaving = true
        Task { @MainActor in
            _ = await store.saveCalendarFeed(draft.calendarFeedUrl.trimmingCharacters(in: .whitespacesAndNewlines))
            calendarSaving = false
            syncDraft()
        }
    }

    private func loadMemory() {
        memoryLoading = true
        memoryError = nil
        Task { @MainActor in
            do {
                let file = try await store.loadMemory(thread: memoryThread)
                memoryContent = file.content ?? ""
                memoryPath = file.path ?? "memory.md"
                memoryFacts = file.facts ?? memoryContent.components(separatedBy: "\n").filter { $0.trimmingCharacters(in: .whitespaces).hasPrefix("-") }.count
                memoryChars = file.chars ?? memoryContent.count
            } catch {
                memoryError = error.localizedDescription
            }
            memoryLoading = false
        }
    }

    private func saveMemory() {
        memorySaving = true
        let content = memoryContent
        let thread = memoryThread
        Task { @MainActor in
            do {
                let file = try await store.saveMemory(content: content, thread: thread)
                memoryFacts = file.facts ?? memoryFacts
                memoryChars = file.chars ?? content.count
                store.showToast("Memory saved", tone: .success)
            } catch {
                memoryError = error.localizedDescription
                store.showToast(error.localizedDescription, tone: .error)
            }
            memorySaving = false
        }
    }
}

// MARK: - Draft

private struct SettingsDraft: Equatable {
    var tutorStyle = "concise"
    var adaptiveUi = true
    var todayEnabled = true
    var todayNotify = true
    var feedEnabled = true
    var interests: [String] = []
    var proactiveEnabled = true
    var quietStart = "22:00"
    var quietEnd = "07:00"
    var aiCalendarWrite = true
    var calendarFeedUrl = ""

    init() {}

    init(settings: ChalkSettings, life: ChalkLife) {
        tutorStyle = settings.tutorStyle
        adaptiveUi = settings.adaptiveUi
        todayEnabled = settings.todayEnabled
        todayNotify = settings.todayNotify
        feedEnabled = settings.feedEnabled
        interests = settings.interests
        proactiveEnabled = settings.proactiveEnabled
        quietStart = settings.quietStart
        quietEnd = settings.quietEnd
        aiCalendarWrite = settings.aiCalendarWrite
        calendarFeedUrl = life.calendarFeed ?? ""
    }

    func patch(settings: ChalkSettings, life: ChalkLife) -> [String: Any] {
        var payload: [String: Any] = [:]
        if tutorStyle != settings.tutorStyle { payload["tutorStyle"] = tutorStyle }
        if adaptiveUi != settings.adaptiveUi { payload["adaptiveUi"] = adaptiveUi }
        if todayEnabled != settings.todayEnabled { payload["todayEnabled"] = todayEnabled }
        if todayNotify != settings.todayNotify { payload["todayNotify"] = todayNotify }
        if feedEnabled != settings.feedEnabled { payload["feedEnabled"] = feedEnabled }
        if proactiveEnabled != settings.proactiveEnabled { payload["proactiveEnabled"] = proactiveEnabled }
        if quietStart != settings.quietStart { payload["quietStart"] = quietStart }
        if quietEnd != settings.quietEnd { payload["quietEnd"] = quietEnd }
        if aiCalendarWrite != settings.aiCalendarWrite { payload["aiCalendarWrite"] = aiCalendarWrite }
        if calendarFeedUrl.trimmingCharacters(in: .whitespacesAndNewlines)
            != (life.calendarFeed ?? "").trimmingCharacters(in: .whitespacesAndNewlines) {
            payload["calendarFeedUrl"] = calendarFeedUrl.trimmingCharacters(in: .whitespacesAndNewlines)
        }
        let currentInterests = settings.interests
        let sameInterests = currentInterests.count == interests.count
            && zip(currentInterests, interests).allSatisfy { $0.caseInsensitiveCompare($1) == .orderedSame }
        if !sameInterests { payload["interests"] = interests }
        return payload
    }
}

// MARK: - Background

private struct SettingsBackground: View {
    var body: some View {
        ZStack {
            ChalkTheme.bg
            RadialGradient(
                colors: [ChalkTheme.mint.opacity(0.022), .clear],
                center: UnitPoint(x: 0.86, y: -0.12),
                startRadius: 10,
                endRadius: 680
            )
            RadialGradient(
                colors: [ChalkTheme.lilac.opacity(0.018), .clear],
                center: UnitPoint(x: 0.12, y: 1.04),
                startRadius: 10,
                endRadius: 600
            )
        }
        .ignoresSafeArea()
    }
}
