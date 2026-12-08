import SwiftUI

struct SettingsView: View {
    @EnvironmentObject private var store: AppStore

    @State private var draft = SettingsDraft()
    @State private var initialized = false
    @State private var interestInput = ""
    @State private var saving = false
    @State private var savedFlash = false
    @State private var saveError: String?
    @State private var calendarFeedText = ""
    @State private var calendarSaving = false
    @State private var calendarMessage: String?

    @State private var memoryThread = "general"
    @State private var memoryContent = ""
    @State private var memoryPath = "memory.md"
    @State private var memoryFacts: Int?
    @State private var memoryLoading = false
    @State private var memorySaving = false
    @State private var memoryError: String?

    @State private var models: ModelListing?
    @State private var modelsLoading = false
    @State private var modelsError: String?
    @State private var modelAction: String?
    @State private var providerAction: String?

    @State private var signOutConfirm = false

    var body: some View {
        ScrollViewReader { proxy in
            ScrollView {
                VStack(alignment: .leading, spacing: 22) {
                    header
                        .padding(.top, 8)

                    accountSection

                    chatSection
                    todayFeedSection
                    proactiveSection
                    calendarSection
                    memorySection
                    modelSection
                    notificationSection
                    usageSection

                    footer
                }
                .frame(maxWidth: 760, alignment: .leading)
                .padding(.horizontal, 20)
                .padding(.bottom, 90)
                .frame(maxWidth: .infinity)
            }
            .onAppear {
                if let section = store.settingsSection {
                    DispatchQueue.main.asyncAfter(deadline: .now() + 0.15) {
                        withAnimation(.easeOut(duration: 0.25)) {
                            proxy.scrollTo(section, anchor: .top)
                        }
                        store.settingsSection = nil
                    }
                }
            }
            .onChange(of: store.settingsSection) { _, section in
                guard let section else { return }
                withAnimation(.easeOut(duration: 0.25)) {
                    proxy.scrollTo(section, anchor: .top)
                }
                store.settingsSection = nil
            }
        }
        .background(ChalkTheme.bg.ignoresSafeArea())
        .safeAreaInset(edge: .bottom) {
            saveBar
        }
        .task {
            await initialLoad()
        }
        .task(id: modelPollKey) {
            await pollModelsIfNeeded()
        }
        .confirmationDialog(
            "Sign out of Chalk?",
            isPresented: $signOutConfirm,
            titleVisibility: .visible
        ) {
            Button("Sign out", role: .destructive) {
                Task { await store.logout() }
            }
            Button("Cancel", role: .cancel) {}
        } message: {
            Text("Signing out ends this session. Your memory, threads and briefing stay on your server.")
        }
    }

    // MARK: - Header + account

    private var header: some View {
        VStack(alignment: .leading, spacing: 18) {
            ChalkBrandBar(subtitle: "Preferences") {
                ChalkEyebrow(text: "Settings", tint: ChalkTheme.mint)
            }
            VStack(alignment: .leading, spacing: 7) {
                Text("Settings")
                    .font(.chalkSerif(34, weight: .medium))
                    .tracking(-0.9)
                    .foregroundStyle(ChalkTheme.ink)
                Text("How Chalk looks after you, and how it looks after your data.")
                    .font(.system(size: 13))
                    .foregroundStyle(ChalkTheme.muted)
                    .lineSpacing(2.6)
            }
        }
    }

    private var accountSection: some View {
        ChalkCard(padding: 17, cornerRadius: 22) {
            VStack(alignment: .leading, spacing: 0) {
                HStack(spacing: 12) {
                    ZStack {
                        Circle()
                            .fill(
                                LinearGradient(
                                    colors: [ChalkTheme.mint.opacity(0.22), ChalkTheme.mint.opacity(0.06)],
                                    startPoint: .topLeading,
                                    endPoint: .bottomTrailing
                                )
                            )
                        Text(initial)
                            .font(.chalkSerif(21, weight: .semibold))
                            .foregroundStyle(ChalkTheme.mintDeep)
                    }
                    .frame(width: 46, height: 46)

                    VStack(alignment: .leading, spacing: 2) {
                        Text(store.user?.name ?? "You")
                            .font(.chalkSerif(20, weight: .semibold))
                            .foregroundStyle(ChalkTheme.ink)
                        if let username = store.user?.username {
                            Text("@\(username)")
                                .font(.system(size: 11))
                                .foregroundStyle(ChalkTheme.muted)
                        }
                    }
                    Spacer(minLength: 8)
                    Image(systemName: "checkmark.seal.fill")
                        .font(.system(size: 15))
                        .foregroundStyle(ChalkTheme.mint)
                        .accessibilityLabel("Signed in")
                }
                .padding(.bottom, 13)

                detailRow("Server", store.serverURL, mono: true)
                detailRow("Model", store.model?.model ?? "—")
                if store.vision {
                    detailRow("Images", "Supported", tint: ChalkTheme.mintDeep)
                }

                Button {
                    signOutConfirm = true
                } label: {
                    HStack(spacing: 7) {
                        Image(systemName: "rectangle.portrait.and.arrow.right")
                            .font(.system(size: 11.5, weight: .semibold))
                        Text("Sign out of this iPhone")
                            .font(.system(size: 12.5, weight: .semibold))
                    }
                    .foregroundStyle(ChalkTheme.coral)
                    .padding(.horizontal, 12)
                    .padding(.vertical, 9)
                    .background(ChalkTheme.coralSoft, in: RoundedRectangle(cornerRadius: 11, style: .continuous))
                    .overlay(
                        RoundedRectangle(cornerRadius: 11, style: .continuous)
                            .stroke(ChalkTheme.coral.opacity(0.2), lineWidth: 1)
                    )
                }
                .buttonStyle(ChalkPlainButtonStyle())
                .padding(.top, 13)
            }
        }
    }

    private func detailRow(_ label: String, _ value: String, mono: Bool = false, tint: Color = ChalkTheme.inkSoft) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: 12) {
            Text(label)
                .font(.system(size: 11.5))
                .foregroundStyle(ChalkTheme.muted)
            Spacer(minLength: 8)
            Text(value)
                .font(mono ? .system(size: 10.5, design: .monospaced) : .system(size: 11.5))
                .foregroundStyle(tint)
                .multilineTextAlignment(.trailing)
                .lineLimit(2)
        }
        .padding(.vertical, 4)
    }

    // MARK: - Chat

    private var chatSection: some View {
        section("chat", title: "Chat", subtitle: "How Chalk sounds, and how much it shows.") {
            VStack(alignment: .leading, spacing: 9) {
                ChalkEyebrow(text: "Reply style")
                HStack(spacing: 3) {
                    ForEach(Array(Self.styles.enumerated()), id: \.offset) { pair in
                        styleButton(pair.element.0, label: pair.element.1)
                    }
                }
                .padding(3)
                .background(ChalkTheme.bg.opacity(0.55), in: RoundedRectangle(cornerRadius: 12, style: .continuous))
                .overlay(
                    RoundedRectangle(cornerRadius: 12, style: .continuous)
                        .stroke(ChalkTheme.line, lineWidth: 1)
                )
            }
            .padding(.bottom, 8)

            settingsDivider

            toggleRow(
                "Chalk Canvas cards",
                "Let Chalk add small, quiet cards to answers when they genuinely help.",
                isOn: $draft.adaptiveUi
            )
        }
    }

    private func styleButton(_ value: String, label: String) -> some View {
        let active = draft.tutorStyle == value
        return Button {
            draft.tutorStyle = value
            Haptics.tap()
        } label: {
            Text(label)
                .font(.system(size: 11.5, weight: .semibold))
                .foregroundStyle(active ? ChalkTheme.ink : ChalkTheme.muted)
                .frame(maxWidth: .infinity)
                .padding(.vertical, 8)
                .background(active ? ChalkTheme.panel3 : Color.clear, in: RoundedRectangle(cornerRadius: 9, style: .continuous))
        }
        .buttonStyle(ChalkPlainButtonStyle())
        .accessibilityAddTraits(active ? .isSelected : [])
    }

    // MARK: - Today & Feed

    private var todayFeedSection: some View {
        section("today", title: "Today & Feed", subtitle: "Your morning briefing and the little things worth reading.") {
            toggleRow("Today", "Prepare a personal briefing during quiet hours and open Chalk on it.", isOn: $draft.todayEnabled)
            settingsDivider
            toggleRow("Phone notification", "Send one quiet notification when the briefing is ready.", isOn: $draft.todayNotify)
            settingsDivider
            toggleRow("Feed", "A considered set of links and local cards, chosen from your interests.", isOn: $draft.feedEnabled)

            settingsDivider

            VStack(alignment: .leading, spacing: 9) {
                HStack {
                    ChalkEyebrow(text: "Interests")
                    Spacer()
                    Text("\(draft.interests.count)/12")
                        .font(.chalkMono(9.5))
                        .foregroundStyle(draft.interests.count >= 12 ? ChalkTheme.sun : ChalkTheme.faint)
                }

                if draft.interests.isEmpty {
                    Text("No interests yet — Chalk will use a calm general mix.")
                        .font(.system(size: 11.5))
                        .foregroundStyle(ChalkTheme.muted)
                        .padding(.vertical, 2)
                } else {
                    FlowLayout(spacing: 6, lineSpacing: 6) {
                        ForEach(draft.interests, id: \.self) { interest in
                            interestChip(interest)
                        }
                    }
                }

                HStack(spacing: 7) {
                    TextField("Add an interest, like typography or climate", text: $interestInput)
                        .font(.system(size: 12.5))
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                        .submitLabel(.done)
                        .onSubmit(addInterest)
                        .padding(.horizontal, 11)
                        .padding(.vertical, 9)
                        .background(ChalkTheme.panel2, in: RoundedRectangle(cornerRadius: 10, style: .continuous))
                        .overlay(
                            RoundedRectangle(cornerRadius: 10, style: .continuous)
                                .stroke(ChalkTheme.line, lineWidth: 1)
                        )
                    Button("Add") {
                        addInterest()
                    }
                    .font(.system(size: 12, weight: .semibold))
                    .foregroundStyle(ChalkTheme.mintDeep)
                    .padding(.horizontal, 12)
                    .padding(.vertical, 9)
                    .background(ChalkTheme.mintSoft, in: RoundedRectangle(cornerRadius: 10, style: .continuous))
                    .overlay(
                        RoundedRectangle(cornerRadius: 10, style: .continuous)
                            .stroke(ChalkTheme.mint.opacity(0.22), lineWidth: 1)
                    )
                    .buttonStyle(ChalkPlainButtonStyle())
                    .disabled(draft.interests.count >= 12 || interestInput.trimmingCharacters(in: .whitespaces).isEmpty)
                    .opacity(draft.interests.count >= 12 ? 0.45 : 1)
                }
                Text("Chalk uses these to choose feed topics. Up to 12.")
                    .font(.system(size: 10.5))
                    .foregroundStyle(ChalkTheme.faint)
            }
            .padding(.top, 10)

            settingsDivider

            HStack(alignment: .center, spacing: 12) {
                VStack(alignment: .leading, spacing: 2) {
                    Text("Fresh start")
                        .font(.system(size: 13, weight: .medium))
                        .foregroundStyle(ChalkTheme.ink)
                    Text("Regenerate today's briefing and the feed in the background.")
                        .font(.system(size: 11))
                        .foregroundStyle(ChalkTheme.muted)
                        .lineSpacing(2)
                }
                Spacer(minLength: 4)
                Button("Refresh now") {
                    Task {
                        await store.refreshToday()
                        await store.refreshFeed()
                        Haptics.success()
                    }
                }
                .buttonStyle(ChalkSoftButtonStyle())
            }
            .padding(.top, 10)
        }
    }

    private func interestChip(_ interest: String) -> some View {
        HStack(spacing: 5) {
            Text(interest)
                .font(.system(size: 11, weight: .medium))
                .foregroundStyle(ChalkTheme.inkSoft)
            Button {
                withAnimation(.easeOut(duration: 0.15)) {
                    draft.interests.removeAll { $0 == interest }
                }
                Haptics.tap()
            } label: {
                Image(systemName: "xmark")
                    .font(.system(size: 7.5, weight: .bold))
                    .foregroundStyle(ChalkTheme.muted)
                    .frame(width: 14, height: 14)
                    .background(Color.white.opacity(0.06), in: Circle())
            }
            .buttonStyle(ChalkPlainButtonStyle())
            .accessibilityLabel("Remove \(interest)")
        }
        .padding(.leading, 9)
        .padding(.trailing, 4)
        .padding(.vertical, 5)
        .background(ChalkTheme.panel2, in: Capsule())
        .overlay(Capsule().stroke(ChalkTheme.line, lineWidth: 1))
    }

    // MARK: - Proactive

    private var proactiveSection: some View {
        section("proactive", title: "Proactive", subtitle: "Chalk can start a conversation when it has something genuinely useful.") {
            toggleRow(
                "Proactive messages",
                "Allow quiet follow-through and occasional notes from Chalk.",
                isOn: $draft.proactiveEnabled
            )
            settingsDivider
            HStack(spacing: 10) {
                timeField("Quiet from", binding: timeBinding(get: { draft.quietStart }, set: { draft.quietStart = $0 }))
                timeField("Quiet until", binding: timeBinding(get: { draft.quietEnd }, set: { draft.quietEnd = $0 }))
            }
            .padding(.top, 10)
            Text("During quiet hours Chalk works on your briefing and feed without interrupting you.")
                .font(.system(size: 10.5))
                .foregroundStyle(ChalkTheme.faint)
                .lineSpacing(2)
                .padding(.top, 9)
        }
    }

    private func timeField(_ title: String, binding: Binding<Date>) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            ChalkEyebrow(text: title)
            HStack {
                DatePicker("", selection: binding, displayedComponents: .hourAndMinute)
                    .labelsHidden()
                    .datePickerStyle(.compact)
                    .tint(ChalkTheme.mint)
                Spacer(minLength: 0)
            }
            .padding(.horizontal, 10)
            .padding(.vertical, 6)
            .background(ChalkTheme.panel2, in: RoundedRectangle(cornerRadius: 10, style: .continuous))
            .overlay(
                RoundedRectangle(cornerRadius: 10, style: .continuous)
                    .stroke(ChalkTheme.line, lineWidth: 1)
            )
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    // MARK: - Calendar

    private var calendarSection: some View {
        section("calendar", title: "Calendar", subtitle: "Calendar data lives inside Today and the conversation. There is no separate calendar screen.") {
            toggleRow(
                "Let Chalk write directly",
                "Add and change events without asking first. Every change is still visible as an artifact in chat.",
                isOn: $draft.aiCalendarWrite
            )
            settingsDivider

            VStack(alignment: .leading, spacing: 7) {
                ChalkEyebrow(text: "Private iCal feed")
                TextField("https://calendar.google.com/calendar/ical/…/basic.ics", text: $calendarFeedText)
                    .font(.system(size: 11.5, design: .monospaced))
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                    .keyboardType(.URL)
                    .padding(.horizontal, 11)
                    .padding(.vertical, 10)
                    .background(ChalkTheme.panel2, in: RoundedRectangle(cornerRadius: 10, style: .continuous))
                    .overlay(
                        RoundedRectangle(cornerRadius: 10, style: .continuous)
                            .stroke(ChalkTheme.line, lineWidth: 1)
                    )

                HStack(spacing: 10) {
                    Button {
                        saveCalendarFeed()
                    } label: {
                        HStack(spacing: 6) {
                            if calendarSaving { ProgressView().controlSize(.mini).tint(ChalkTheme.inkSoft) }
                            Text(calendarSaving ? "Syncing…" : "Save & sync")
                        }
                    }
                    .buttonStyle(ChalkSoftButtonStyle(tint: ChalkTheme.inkSoft, enabled: !calendarSaving))
                    .disabled(calendarSaving)

                    if let calendarMessage {
                        Text(calendarMessage)
                            .font(.system(size: 10.5))
                            .foregroundStyle(ChalkTheme.mintDeep)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                }
                .padding(.top, 2)

                Text(calendarDetail)
                    .font(.system(size: 10.5))
                    .foregroundStyle(ChalkTheme.faint)
                    .lineSpacing(2)
            }
            .padding(.top, 10)
        }
    }

    private var calendarDetail: String {
        if calendarFeedText.trimmingCharacters(in: .whitespaces).isEmpty {
            return "Read-only subscription. Google, Apple and Outlook all offer a secret iCal address under calendar settings."
        }
        if let last = store.calendarFeedLastSync, last > 0 {
            return "Read-only subscription. Last sync \(chalkAgo(last)) · \(store.calendarFeedStatus)."
        }
        return "Read-only subscription. \(store.calendarFeedStatus.isEmpty ? "Save to sync it with Chalk." : store.calendarFeedStatus)."
    }

    // MARK: - Memory

    private var memorySection: some View {
        section("memory", title: "Memory", subtitle: "The one file Chalk reads at the start of every new context window. Each thread keeps its own.") {
            HStack(spacing: 10) {
                Menu {
                    ForEach(memoryThreads) { thread in
                        Button(thread.isMain ? "Main conversation" : thread.displayTitle) {
                            memoryThread = thread.id
                            Task { await loadMemory() }
                        }
                    }
                } label: {
                    HStack(spacing: 7) {
                        Image(systemName: "bubble.left.and.text.bubble.right")
                            .font(.system(size: 10.5))
                        Text(memoryThreadTitle)
                            .font(.system(size: 11.5, weight: .medium))
                            .lineLimit(1)
                        Image(systemName: "chevron.down")
                            .font(.system(size: 8, weight: .bold))
                    }
                    .foregroundStyle(ChalkTheme.inkSoft)
                    .padding(.horizontal, 11)
                    .padding(.vertical, 8)
                    .background(ChalkTheme.panel2, in: Capsule())
                    .overlay(Capsule().stroke(ChalkTheme.line, lineWidth: 1))
                }
                .accessibilityLabel("Memory thread")
                .layoutPriority(1)

                Spacer(minLength: 0)

                Text(memoryStats)
                    .font(.chalkMono(9.5))
                    .foregroundStyle(ChalkTheme.muted)
                    .lineLimit(1)
            }
            .padding(.bottom, 10)

            ZStack(alignment: .topLeading) {
                TextEditor(text: $memoryContent)
                    .font(.chalkMono(11.5))
                    .foregroundStyle(ChalkTheme.inkSoft)
                    .scrollContentBackground(.hidden)
                    .lineSpacing(3)
                    .padding(10)
                    .frame(height: 260)
                    .background(ChalkTheme.bg.opacity(0.55))
                    .clipShape(RoundedRectangle(cornerRadius: 12, style: .continuous))
                    .overlay(
                        RoundedRectangle(cornerRadius: 12, style: .continuous)
                            .stroke(ChalkTheme.line, lineWidth: 1)
                    )
                    .disabled(memoryLoading || memorySaving)

                if memoryLoading {
                    HStack(spacing: 7) {
                        ProgressView().controlSize(.mini).tint(ChalkTheme.mint)
                        Text("Loading memory…")
                            .font(.system(size: 11))
                            .foregroundStyle(ChalkTheme.muted)
                    }
                    .padding(14)
                } else if memoryContent.isEmpty {
                    Text("Nothing in this thread's memory yet. Chalk will add facts as you talk.")
                        .font(.system(size: 11.5))
                        .foregroundStyle(ChalkTheme.muted)
                        .padding(14)
                        .allowsHitTesting(false)
                }
            }

            if let memoryError {
                Text(memoryError)
                    .font(.system(size: 11))
                    .foregroundStyle(ChalkTheme.coral)
                    .padding(.top, 7)
            }

            HStack(spacing: 10) {
                HStack(spacing: 6) {
                    Image(systemName: "doc.text")
                        .font(.system(size: 9.5))
                    Text("\(memoryPath) · \(memoryContent.count) chars")
                        .font(.chalkMono(9.5))
                }
                .foregroundStyle(ChalkTheme.faint)
                .lineLimit(1)

                Spacer(minLength: 4)

                Button {
                    saveMemory()
                } label: {
                    HStack(spacing: 6) {
                        if memorySaving { ProgressView().controlSize(.mini).tint(ChalkTheme.bg) }
                        Text(memorySaving ? "Saving…" : "Save memory")
                    }
                    .font(.system(size: 11.5, weight: .semibold))
                    .foregroundStyle(ChalkTheme.bg)
                    .padding(.horizontal, 13)
                    .padding(.vertical, 8)
                    .background(ChalkTheme.ink.opacity(memorySaving ? 0.5 : 1), in: Capsule())
                }
                .buttonStyle(ChalkPlainButtonStyle())
                .disabled(memoryLoading || memorySaving)
            }
            .padding(.top, 9)

            Text("Facts are the lines beginning with a dash. Edit them by hand if Chalk gets something wrong.")
                .font(.system(size: 10.5))
                .foregroundStyle(ChalkTheme.faint)
                .lineSpacing(2)
                .padding(.top, 6)
        }
    }

    private var memoryThreads: [ChalkThread] {
        if store.threads.isEmpty {
            return [
                ChalkThread(
                    id: "general", title: "Chalk", purpose: "Your main conversation",
                    emoji: "", color: "mint", main: true, archived: false,
                    createdAt: nil, updatedAt: nil, messageCount: nil, preview: nil
                )
            ]
        }
        return store.threads
    }

    private var memoryThreadTitle: String {
        let thread = memoryThreads.first { $0.id == memoryThread }
        if memoryThread == "general" { return "Main conversation" }
        return thread?.displayTitle ?? "Thread"
    }

    private var memoryStats: String {
        let facts = memoryFacts ?? memoryContent.split(separator: "\n").filter { $0.trimmingCharacters(in: .whitespaces).hasPrefix("-") }.count
        return "\(facts) \(facts == 1 ? "fact" : "facts")"
    }

    // MARK: - Model

    private var modelSection: some View {
        section("model", title: "Model", subtitle: "The engine behind Chalk. Switch providers and choose a model without leaving settings.") {
            if let models {
                modelContent(models)
            } else if modelsLoading {
                HStack(spacing: 8) {
                    ProgressView().controlSize(.small).tint(ChalkTheme.mint)
                    Text("Looking at the available models…")
                        .font(.system(size: 12))
                        .foregroundStyle(ChalkTheme.muted)
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.vertical, 8)
            } else if let modelsError {
                VStack(alignment: .leading, spacing: 9) {
                    Text(modelsError)
                        .font(.system(size: 12))
                        .foregroundStyle(ChalkTheme.coral)
                        .fixedSize(horizontal: false, vertical: true)
                    Button("Try again") {
                        Task { await loadModels() }
                    }
                    .buttonStyle(ChalkSoftButtonStyle(tint: ChalkTheme.inkSoft))
                }
                .padding(.vertical, 4)
            }
        }
    }

    private func modelContent(_ listing: ModelListing) -> some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(alignment: .firstTextBaseline, spacing: 8) {
                Text(listing.providerLabel ?? listing.provider ?? "Engine")
                    .font(.system(size: 13, weight: .semibold))
                    .foregroundStyle(ChalkTheme.ink)
                if let thinking = listing.thinking, !thinking.isEmpty {
                    Text("· thinking \(thinking)")
                        .font(.system(size: 10.5))
                        .foregroundStyle(ChalkTheme.muted)
                }
                Spacer(minLength: 4)
                if listing.reachable == false {
                    Text("Not reachable")
                        .font(.system(size: 9.5, weight: .semibold))
                        .foregroundStyle(ChalkTheme.coral)
                        .padding(.horizontal, 7)
                        .padding(.vertical, 3)
                        .background(ChalkTheme.coralSoft, in: Capsule())
                }
            }

            if let error = listing.error, !error.isEmpty {
                Text(error)
                    .font(.system(size: 11.5))
                    .foregroundStyle(ChalkTheme.coral)
                    .lineSpacing(2)
                    .padding(.top, 7)
            } else if let hint = listing.hint, !hint.isEmpty {
                Text(hint)
                    .font(.system(size: 10.5))
                    .foregroundStyle(ChalkTheme.faint)
                    .lineSpacing(2)
                    .padding(.top, 5)
            }

            if !listing.providers.isEmpty {
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 6) {
                        ForEach(listing.providers) { provider in
                            providerChip(provider)
                        }
                    }
                    .padding(.vertical, 1)
                }
                .padding(.top, 13)
            }

            if let downloading = listing.downloading, !downloading.isEmpty {
                VStack(alignment: .leading, spacing: 6) {
                    HStack {
                        Text("Downloading \(downloading)")
                            .font(.system(size: 10.5, weight: .medium))
                            .foregroundStyle(ChalkTheme.mintDeep)
                            .lineLimit(1)
                        Spacer()
                        if let done = listing.downloadDone, let total = listing.downloadTotal, total > 0 {
                            Text("\(Int(min(100, max(0, done / total * 100))))%")
                                .font(.chalkMono(9.5))
                                .foregroundStyle(ChalkTheme.muted)
                        }
                    }
                    ProgressView(value: downloadFraction(listing))
                        .tint(ChalkTheme.mint)
                }
                .padding(10)
                .background(ChalkTheme.mintSoft, in: RoundedRectangle(cornerRadius: 11, style: .continuous))
                .padding(.top, 11)
            }

            if let downloadError = listing.downloadError, !downloadError.isEmpty {
                Text(downloadError)
                    .font(.system(size: 11))
                    .foregroundStyle(ChalkTheme.coral)
                    .padding(.top, 8)
            }

            VStack(spacing: 6) {
                ForEach(listing.models) { model in
                    modelRow(model, listing: listing)
                }
            }
            .padding(.top, 13)

            HStack(spacing: 8) {
                if let active = listing.active, !active.isEmpty {
                    Text("Using \(active)")
                        .font(.chalkMono(9.5))
                        .foregroundStyle(ChalkTheme.muted)
                        .lineLimit(1)
                }
                Spacer()
                Button {
                    Task { await loadModels() }
                } label: {
                    HStack(spacing: 5) {
                        Image(systemName: "arrow.clockwise")
                            .font(.system(size: 9.5, weight: .semibold))
                        Text("Refresh")
                    }
                }
                .buttonStyle(ChalkSoftButtonStyle(tint: ChalkTheme.inkSoft, enabled: !modelsLoading))
            }
            .padding(.top, 12)
        }
    }

    private func providerChip(_ provider: ModelProvider) -> some View {
        let active = provider.current == true
        let disabled = provider.available == false && !active
        return Button {
            selectProvider(provider.id)
        } label: {
            Text(provider.label)
                .font(.system(size: 11, weight: .semibold))
                .foregroundStyle(active ? ChalkTheme.ink : (disabled ? ChalkTheme.faint : ChalkTheme.muted))
                .padding(.horizontal, 11)
                .padding(.vertical, 7)
                .background(active ? ChalkTheme.panel3 : ChalkTheme.panel2.opacity(0.6), in: Capsule())
                .overlay(Capsule().stroke(active ? ChalkTheme.mint.opacity(0.28) : ChalkTheme.line, lineWidth: 1))
                .opacity(providerAction == provider.id ? 0.55 : 1)
        }
        .buttonStyle(ChalkPlainButtonStyle())
        .disabled(disabled || providerAction != nil)
        .accessibilityAddTraits(active ? .isSelected : [])
    }

    private func modelRow(_ model: ModelEntry, listing: ModelListing) -> some View {
        let active = listing.active == model.id
        return HStack(alignment: .center, spacing: 10) {
            ZStack {
                RoundedRectangle(cornerRadius: 9, style: .continuous)
                    .fill(active ? ChalkTheme.mintSoft : ChalkTheme.panel2)
                Image(systemName: "cpu")
                    .font(.system(size: 11, weight: .medium))
                    .foregroundStyle(active ? ChalkTheme.mint : ChalkTheme.muted)
            }
            .frame(width: 31, height: 31)

            VStack(alignment: .leading, spacing: 2) {
                HStack(spacing: 5) {
                    Text(model.label)
                        .font(.system(size: 12, weight: .semibold))
                        .foregroundStyle(ChalkTheme.ink)
                        .lineLimit(2)
                        .layoutPriority(1)
                    if model.vision == true {
                        miniBadge("images", tint: ChalkTheme.mint)
                    }
                    if model.recommended == true && !active {
                        miniBadge("recommended", tint: ChalkTheme.muted)
                    }
                }
                Text(modelMeta(model))
                    .font(.system(size: 10))
                    .foregroundStyle(ChalkTheme.muted)
                    .lineLimit(2)
                if let error = model.installError, !error.isEmpty {
                    Text(error)
                        .font(.system(size: 10))
                        .foregroundStyle(ChalkTheme.coral)
                        .lineLimit(2)
                }
            }

            Spacer(minLength: 5)

            if model.installStatus != nil || model.loadingStatus != nil {
                HStack(spacing: 4) {
                    ProgressView().controlSize(.mini).tint(ChalkTheme.mint)
                    if let percent = model.installPercent {
                        Text("\(Int(percent))%")
                            .font(.chalkMono(9))
                            .foregroundStyle(ChalkTheme.muted)
                    }
                }
            } else if modelAction == model.id {
                ProgressView()
                    .controlSize(.mini)
                    .tint(ChalkTheme.mint)
            } else if active {
                Text("In use")
                    .font(.system(size: 9.5, weight: .bold))
                    .textCase(.uppercase)
                    .tracking(0.5)
                    .foregroundStyle(ChalkTheme.mintDeep)
                    .padding(.horizontal, 8)
                    .padding(.vertical, 4)
                    .background(ChalkTheme.mintSoft, in: Capsule())
            } else if model.installed == false {
                if listing.canInstall == true {
                    Button(model.installError == nil ? "Install" : "Retry") {
                        installModel(model.id)
                    }
                    .buttonStyle(ChalkSoftButtonStyle(tint: ChalkTheme.mint, enabled: modelAction == nil))
                    .disabled(modelAction != nil)
                } else {
                    Text("Unavailable")
                        .font(.system(size: 9.5))
                        .foregroundStyle(ChalkTheme.faint)
                }
            } else {
                Button("Use") {
                    useModel(model.id)
                }
                .buttonStyle(ChalkSoftButtonStyle(tint: ChalkTheme.inkSoft, enabled: modelAction == nil))
                .disabled(modelAction != nil)
            }
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 9)
        .background(
            RoundedRectangle(cornerRadius: 12, style: .continuous)
                .fill(active ? ChalkTheme.mintSoft.opacity(0.55) : ChalkTheme.panel2.opacity(0.45))
        )
        .overlay(
            RoundedRectangle(cornerRadius: 12, style: .continuous)
                .stroke(active ? ChalkTheme.mint.opacity(0.18) : ChalkTheme.line, lineWidth: 1)
        )
    }

    private func miniBadge(_ text: String, tint: Color) -> some View {
        Text(text)
            .font(.system(size: 8, weight: .bold))
            .textCase(.uppercase)
            .tracking(0.3)
            .lineLimit(1)
            .fixedSize()
            .foregroundStyle(tint)
            .padding(.horizontal, 5)
            .padding(.vertical, 2)
            .background(tint.opacity(0.1), in: Capsule())
    }

    private func modelMeta(_ model: ModelEntry) -> String {
        var parts: [String] = []
        if let status = model.installStatus, !status.isEmpty {
            parts.append(status)
        } else if let loading = model.loadingStatus, !loading.isEmpty {
            parts.append(loading)
        } else if model.installed == false {
            parts.append("Not installed")
        } else if let note = model.note, !note.isEmpty {
            parts.append(note)
        }
        if let size = model.sizeGb, size > 0 {
            parts.append(String(format: "%.1f GB", size))
        }
        return parts.joined(separator: " · ")
    }

    private func downloadFraction(_ listing: ModelListing) -> Double {
        guard let done = listing.downloadDone, let total = listing.downloadTotal, total > 0 else { return 0 }
        return min(1, max(0, done / total))
    }

    private var modelPollKey: String {
        guard let listing = models else { return "none" }
        let busyCount = listing.models.filter(\.isBusy).count
        return "\(listing.downloading ?? "")-\(listing.starting == true)-\(listing.prefetching == true)-\(busyCount)"
    }

    // MARK: - Notifications

    private var usageSection: some View {
        section("usage", title: "Usage", subtitle: "What you've used today, the same on the web, iPhone and Mac.") {
            UsageSection()
        }
    }

    private var notificationSection: some View {
        section("notifications", title: "Notifications", subtitle: "One quiet note when your day is ready, and occasional notes when something genuinely matters.") {
            HStack(spacing: 10) {
                ZStack {
                    Circle()
                        .fill(store.notificationsAuthorized ? ChalkTheme.mintSoft : ChalkTheme.panel2)
                    Image(systemName: store.notificationsAuthorized ? "bell.badge.fill" : "bell")
                        .font(.system(size: 14, weight: .medium))
                        .foregroundStyle(store.notificationsAuthorized ? ChalkTheme.mint : ChalkTheme.muted)
                }
                .frame(width: 38, height: 38)

                VStack(alignment: .leading, spacing: 2) {
                    Text(store.notificationsAuthorized ? "Notifications are on" : "Notifications are off")
                        .font(.system(size: 13, weight: .semibold))
                        .foregroundStyle(ChalkTheme.ink)
                    Text(notificationDetail)
                        .font(.system(size: 10.5))
                        .foregroundStyle(ChalkTheme.muted)
                        .lineSpacing(2)
                        .fixedSize(horizontal: false, vertical: true)
                }
                Spacer(minLength: 4)
            }

            if !store.notificationsAuthorized {
                Button("Turn on notifications") {
                    Task { await store.enableNotifications() }
                }
                .buttonStyle(ChalkSoftButtonStyle())
                .padding(.top, 11)
            }

            HStack(spacing: 6) {
                Circle()
                    .fill(store.pushConfigured ? ChalkTheme.mint : ChalkTheme.faint)
                    .frame(width: 5, height: 5)
                Text(store.pushConfigured
                     ? "Push is configured · \(store.pushDevices) \(store.pushDevices == 1 ? "device" : "devices")"
                     : "Push is not configured on this server")
                    .font(.system(size: 10))
                    .foregroundStyle(ChalkTheme.muted)
            }
            .padding(.top, 11)
            .accessibilityElement(children: .combine)
        }
    }

    private var notificationDetail: String {
        if !store.pushConfigured {
            return "Everything still syncs when you open the app. Push notes are simply unavailable right now."
        }
        if store.pushDevices > 0 {
            return "A quiet note can reach this iPhone when Chalk has something worth saying. Notes respect your proactive and quiet-hours settings."
        }
        return "Notifications still need to reach the server once. Open the app again after turning them on."
    }

    // MARK: - Footer + save

    private var footer: some View {
        VStack(alignment: .leading, spacing: 8) {
            if let saveError {
                Text(saveError)
                    .font(.system(size: 11.5))
                    .foregroundStyle(ChalkTheme.coral)
                    .fixedSize(horizontal: false, vertical: true)
            }
            HStack {
                Text("Chalk for iPhone 1.0")
                    .font(.system(size: 10.5))
                    .foregroundStyle(ChalkTheme.faint)
                Spacer()
                Text("Your data stays on your server")
                    .font(.system(size: 10.5))
                    .foregroundStyle(ChalkTheme.faint)
            }
        }
        .padding(.top, 2)
    }

    private var saveBar: some View {
        HStack(spacing: 12) {
            if savedFlash {
                Label("Saved", systemImage: "checkmark")
                    .font(.system(size: 11.5, weight: .semibold))
                    .foregroundStyle(ChalkTheme.mintDeep)
                    .transition(.opacity)
            } else {
                Text("Changes apply to this Chalk server.")
                    .font(.system(size: 10.5))
                    .foregroundStyle(ChalkTheme.muted)
                    .lineLimit(1)
            }
            Spacer(minLength: 4)
            Button {
                saveSettings()
            } label: {
                HStack(spacing: 6) {
                    if saving { ProgressView().controlSize(.mini).tint(ChalkTheme.bg) }
                    Text(saving ? "Saving…" : "Save changes")
                        .font(.system(size: 12.5, weight: .semibold))
                        .foregroundStyle(ChalkTheme.bg)
                }
                .padding(.horizontal, 15)
                .padding(.vertical, 10)
                .background(ChalkTheme.ink.opacity(saving ? 0.55 : 1), in: Capsule())
            }
            .buttonStyle(ChalkPlainButtonStyle())
            .disabled(saving)
        }
        .padding(.horizontal, 18)
        .padding(.top, 10)
        .padding(.bottom, 8)
        .background(
            Rectangle()
                .fill(.ultraThinMaterial)
                .overlay(ChalkTheme.bg.opacity(0.58))
                .overlay(alignment: .top) {
                    Rectangle().fill(ChalkTheme.line).frame(height: 1)
                }
                .ignoresSafeArea(edges: .bottom)
        )
    }

    // MARK: - Helpers

    private func section<Content: View>(
        _ id: String,
        title: String,
        subtitle: String,
        @ViewBuilder content: () -> Content
    ) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            ChalkSectionHeading(title: title, subtitle: subtitle)
            ChalkCard(padding: 16, cornerRadius: 20) {
                VStack(alignment: .leading, spacing: 0) {
                    content()
                }
            }
        }
        .id(id)
    }

    private var settingsDivider: some View {
        Rectangle()
            .fill(ChalkTheme.line)
            .frame(height: 1)
            .padding(.vertical, 11)
    }

    private func toggleRow(_ title: String, _ description: String, isOn: Binding<Bool>) -> some View {
        HStack(alignment: .center, spacing: 14) {
            VStack(alignment: .leading, spacing: 2) {
                Text(title)
                    .font(.system(size: 13, weight: .medium))
                    .foregroundStyle(ChalkTheme.ink)
                Text(description)
                    .font(.system(size: 11))
                    .foregroundStyle(ChalkTheme.muted)
                    .lineSpacing(2)
                    .fixedSize(horizontal: false, vertical: true)
            }
            Spacer(minLength: 4)
            Toggle("", isOn: isOn)
                .labelsHidden()
                .tint(ChalkTheme.mint)
                .accessibilityLabel(title)
        }
    }

    private var initial: String {
        let name = store.user?.name ?? "C"
        return String(name.prefix(1)).uppercased()
    }

    // MARK: - Lifecycle

    private func initialLoad() async {
        if !initialized {
            if let settings = store.settings {
                draft = SettingsDraft(settings)
            }
            calendarFeedText = store.calendarFeedURL
            memoryThread = store.activeThreadID.isEmpty ? "general" : store.activeThreadID
            if !store.threads.contains(where: { $0.id == memoryThread }) {
                memoryThread = "general"
            }
            initialized = true
            await loadMemory()
            await loadModels()
        }
        await store.refreshPushStatus()
    }

    private func saveSettings() {
        guard !saving else { return }
        saving = true
        saveError = nil

        var values: [String: Any] = [
            "tutorStyle": draft.tutorStyle,
            "adaptiveUi": draft.adaptiveUi,
            "todayEnabled": draft.todayEnabled,
            "todayNotify": draft.todayNotify,
            "feedEnabled": draft.feedEnabled,
            "proactiveEnabled": draft.proactiveEnabled,
            "quietStart": draft.quietStart,
            "quietEnd": draft.quietEnd,
            "aiCalendarWrite": draft.aiCalendarWrite,
            "interests": draft.interests,
            "heartbeatEnabled": draft.heartbeatEnabled,
            "heartbeatMinutes": draft.heartbeatMinutes,
        ]
        let feedURL = calendarFeedText.trimmingCharacters(in: .whitespacesAndNewlines)
        if feedURL != store.calendarFeedURL {
            values["calendarFeedUrl"] = feedURL
        }

        Task {
            do {
                let saved = try await store.saveSettings(values)
                draft = SettingsDraft(saved)
                if values["calendarFeedUrl"] != nil {
                    store.calendarFeedURL = feedURL
                    store.calendarFeedStatus = feedURL.isEmpty ? "Off" : "Saved, waiting to sync"
                    store.calendarFeedLastSync = 0
                }
                saving = false
                withAnimation(.easeOut(duration: 0.2)) { savedFlash = true }
                store.showToast("Settings saved")
                try? await Task.sleep(nanoseconds: 1_700_000_000)
                withAnimation(.easeOut(duration: 0.2)) { savedFlash = false }
            } catch {
                saving = false
                saveError = error.localizedDescription
                store.showToast(error.localizedDescription)
                Haptics.warning()
            }
        }
    }

    private func addInterest() {
        guard draft.interests.count < 12 else { return }
        let parts = interestInput
            .split(separator: ",")
            .map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
            .filter { !$0.isEmpty }

        for part in parts {
            guard draft.interests.count < 12 else { break }
            let exists = draft.interests.contains { $0.caseInsensitiveCompare(part) == .orderedSame }
            if !exists { draft.interests.append(String(part.prefix(40))) }
        }
        interestInput = ""
        Haptics.tap()
    }

    private func saveCalendarFeed() {
        guard !calendarSaving else { return }
        calendarSaving = true
        calendarMessage = nil
        let url = calendarFeedText.trimmingCharacters(in: .whitespacesAndNewlines)
        Task {
            do {
                let synced = try await store.saveCalendarFeed(url)
                calendarSaving = false
                calendarMessage = url.isEmpty ? "Calendar feed removed" : "Synced \(synced) \(synced == 1 ? "event" : "events")"
                store.showToast(calendarMessage ?? "Calendar synced")
            } catch {
                calendarSaving = false
                calendarMessage = error.localizedDescription
                store.showToast(error.localizedDescription)
                Haptics.warning()
            }
        }
    }

    private func loadMemory() async {
        memoryLoading = true
        memoryError = nil
        do {
            let file = try await store.loadMemory(thread: memoryThread)
            memoryContent = file.content
            memoryFacts = file.facts
            memoryPath = file.path.map { ($0 as NSString).lastPathComponent } ?? "memory.md"
            if memoryPath.isEmpty { memoryPath = "memory.md" }
        } catch {
            memoryContent = ""
            memoryFacts = 0
            memoryError = error.localizedDescription
        }
        memoryLoading = false
    }

    private func saveMemory() {
        guard !memorySaving else { return }
        memorySaving = true
        memoryError = nil
        Task {
            do {
                let saved = try await store.saveMemory(thread: memoryThread, content: memoryContent)
                memoryFacts = saved.facts
                memorySaving = false
                store.showToast("Memory saved")
            } catch {
                memorySaving = false
                memoryError = error.localizedDescription
                store.showToast(error.localizedDescription)
                Haptics.warning()
            }
        }
    }

    private func loadModels() async {
        modelsLoading = true
        do {
            models = try await store.loadModels()
            modelsError = nil
        } catch {
            modelsError = error.localizedDescription
        }
        modelsLoading = false
    }

    private func selectProvider(_ id: String) {
        guard providerAction == nil else { return }
        providerAction = id
        Task {
            do {
                models = try await store.selectProvider(id)
                modelsError = nil
                store.showToast("Model engine switched")
            } catch {
                modelsError = error.localizedDescription
                store.showToast(error.localizedDescription)
                Haptics.warning()
            }
            providerAction = nil
        }
    }

    private func useModel(_ id: String) {
        guard modelAction == nil else { return }
        modelAction = id
        Task {
            do {
                models = try await store.selectModel(id)
                modelsError = nil
                store.showToast("Model selected")
            } catch {
                modelsError = error.localizedDescription
                store.showToast(error.localizedDescription)
                Haptics.warning()
            }
            modelAction = nil
        }
    }

    private func installModel(_ id: String) {
        guard modelAction == nil else { return }
        modelAction = id
        Task {
            do {
                models = try await store.installModel(id)
                modelsError = nil
                store.showToast("Model download started")
            } catch {
                modelsError = error.localizedDescription
                store.showToast(error.localizedDescription)
                Haptics.warning()
            }
            modelAction = nil
        }
    }

    private func pollModelsIfNeeded() async {
        guard let listing = models else { return }
        let busy = listing.downloading != nil
            || listing.starting == true
            || listing.prefetching == true
            || listing.models.contains(where: \.isBusy)
        guard busy else { return }
        while !Task.isCancelled {
            try? await Task.sleep(nanoseconds: 4_500_000_000)
            if Task.isCancelled { return }
            do {
                let next = try await store.loadModels()
                models = next
                let stillBusy = next.downloading != nil
                    || next.starting == true
                    || next.prefetching == true
                    || next.models.contains(where: \.isBusy)
                if !stillBusy { return }
            } catch {
                return
            }
        }
    }

    private func timeBinding(get: @escaping () -> String, set: @escaping (String) -> Void) -> Binding<Date> {
        Binding(
            get: { Self.date(from: get()) },
            set: { set(Self.timeString(from: $0)) }
        )
    }

    private static func date(from raw: String) -> Date {
        let parts = raw.split(separator: ":")
        var components = Calendar.current.dateComponents([.year, .month, .day], from: Date())
        components.hour = parts.count > 0 ? Int(parts[0]) ?? 22 : 22
        components.minute = parts.count > 1 ? Int(parts[1]) ?? 0 : 0
        return Calendar.current.date(from: components) ?? Date()
    }

    private static func timeString(from date: Date) -> String {
        let components = Calendar.current.dateComponents([.hour, .minute], from: date)
        return String(format: "%02d:%02d", components.hour ?? 0, components.minute ?? 0)
    }

    private static let styles: [(String, String)] = [
        ("concise", "Short"),
        ("balanced", "Balanced"),
        ("detailed", "More detail"),
    ]
}

private struct SettingsDraft {
    var tutorStyle = "concise"
    var adaptiveUi = true
    var todayEnabled = true
    var todayNotify = true
    var feedEnabled = true
    var proactiveEnabled = true
    var quietStart = "22:00"
    var quietEnd = "07:00"
    var aiCalendarWrite = true
    var interests: [String] = []
    var heartbeatEnabled = true
    var heartbeatMinutes = 15

    init() {}

    init(_ settings: ChalkSettings) {
        tutorStyle = settings.tutorStyle
        adaptiveUi = settings.adaptiveUi
        todayEnabled = settings.todayEnabled
        todayNotify = settings.todayNotify
        feedEnabled = settings.feedEnabled
        proactiveEnabled = settings.proactiveEnabled
        quietStart = settings.quietStart
        quietEnd = settings.quietEnd
        aiCalendarWrite = settings.aiCalendarWrite
        interests = settings.interests
        heartbeatEnabled = settings.heartbeatEnabled
        heartbeatMinutes = settings.heartbeatMinutes
    }
}
