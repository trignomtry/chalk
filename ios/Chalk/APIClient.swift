import Foundation
import UIKit
import UserNotifications

enum APIError: LocalizedError {
    case message(String)

    var errorDescription: String? {
        switch self {
        case .message(let text): return text
        }
    }
}

enum ChalkTab: Hashable {
    case chat, feed, apps, build, settings
}

struct ThreadChatState {
    var loaded = false
    var messages: [ChatMessage] = []
    var busy = false
    var activeTurnId: String?
    var activity: String?
    var error: String?
    var pendingUser: ChatMessage?
}

/// Owns the session, every conversation, Today and the feed. Work lives on the server, so
/// switching tabs or threads never cancels a reply: the store keeps following each turn.
@MainActor
final class AppStore: ObservableObject {
    static let defaultServer = "https://chalk.vortice.app"

    @Published var serverURL: String
    @Published var session: String?
    @Published var user: ChalkUser?
    @Published var profile: ChalkProfile?
    @Published var settings: ChalkSettings?
    @Published var model: ChalkModel?

    /// Chat is where Chalk starts. Today is a popup over it, opened from the card Chalk posts.
    @Published var selectedTab: ChalkTab = .chat
    @Published var showToday = false
    /// A Chalk call is on screen.
    @Published var callActive = false
    /// Set while a call is live: the call hears each streamed piece of the reply as it arrives.
    var spokenTextHandler: ((_ thread: String, _ text: String) -> Void)?
    var turnFinishedHandler: ((_ thread: String) -> Void)?
    /// A Build Pro task is waiting on the person (an approval, a paused task).
    @Published var buildNeedsAttention = false
    /// Text for the chat box, set when something sends the person to a thread with a start typed.
    @Published var composerPrefill: String?
    @Published var threads: [ChalkThread] = []
    @Published var activeThreadID = "general"
    @Published var chats: [String: ThreadChatState] = [:]
    @Published var liveReplies: [String: LiveReply] = [:]
    @Published var liveRevision = 0

    @Published var today: TodayPayload? {
        didSet { todayLoadedAt = Date() }
    }
    @Published var todaySheet: TodaySheet?
    private(set) var todayLoadedAt = Date()
    @Published var todayLoading = false
    @Published var todayRefreshing = false
    @Published var todayError: String?

    @Published var feed: FeedPayload?
    @Published var feedLoading = false
    @Published var feedRefreshing = false
    @Published var feedError: String?
    @Published var storyDocs: [String: StoryDoc] = [:]
    @Published var storyLoading: Set<String> = []
    @Published var storyErrors: [String: String] = [:]

    @Published var calendarFeedURL = ""
    @Published var calendarFeedStatus = ""
    @Published var calendarFeedLastSync: Int?

    @Published var pushConfigured = false
    @Published var pushDevices = 0
    @Published var notificationsAuthorized = false

    @Published var starting = false
    @Published var authNotice: String?
    @Published var toast: String?
    @Published var settingsSection: String?

    private let defaults = UserDefaults.standard
    private let decoder = JSONDecoder()
    private var followTasks: [String: Task<Void, Never>] = [:]
    /// Chalk Build: apps, suggestions and usage. Shares this store's session and server.
    private(set) lazy var build: BuildStore = {
        let store = BuildStore { [unowned self] path, method, body in
            try await self.request(path, method: method, body: body)
        }
        store.notify = { [unowned self] text in self.showToast(text) }
        return store
    }()
    /// Chalk Build Pro: the coding agent that works on the person's own computer. Shares this
    /// store's session and server.
    private(set) lazy var buildPro: BuildProStore = {
        let transport = BuildProTransport(
            send: { [unowned self] path, method, body in
                try await self.buildProRequest(path, method: method, body: body)
            },
            lines: { [unowned self] path in self.buildProLines(path) }
        )
        let store = BuildProStore(transport: transport)
        store.notify = { [unowned self] text in self.showToast(text) }
        store.messageBuild = { [unowned self] project, prefill in self.openBuildThread(project: project, prefill: prefill) }
        store.onAttentionChange = { [unowned self] needs in self.buildNeedsAttention = needs }
        return store
    }()

    private var todayPollTask: Task<Void, Never>?
    private var feedPollTask: Task<Void, Never>?
    private var toastTask: Task<Void, Never>?

    init() {
        // The server is not a setting. Drop anything an earlier build may have saved.
        defaults.removeObject(forKey: "serverURL")
        serverURL = Self.defaultServer
        session = Keychain.read("session")
        starting = session != nil
        #if DEBUG
        // UI development only: lets simctl point the app at a local test server.
        let env = ProcessInfo.processInfo.environment
        if let devServer = env["CHALK_DEV_SERVER"], !devServer.isEmpty {
            serverURL = devServer
            if let devSession = env["CHALK_DEV_SESSION"], !devSession.isEmpty {
                session = devSession
            }
            print("Chalk debug: server=\(devServer)")
        }
        if let tab = env["CHALK_START_TAB"] {
            switch tab {
            case "chat": selectedTab = .chat
            case "feed": selectedTab = .feed
            case "settings": selectedTab = .settings
            case "apps": selectedTab = .apps
            case "build": selectedTab = .build
            case "today": showToday = true
            default: selectedTab = .chat
            }
        }
        if let thread = env["CHALK_START_THREAD"], !thread.isEmpty {
            activeThreadID = thread
        }
        if let section = env["CHALK_SETTINGS_SECTION"], !section.isEmpty {
            settingsSection = section
        }
        #endif
    }

    var isSignedIn: Bool { session != nil && user != nil }
    var vision: Bool { model?.vision ?? false }
    var activeThread: ChalkThread? { threads.first { $0.id == activeThreadID } }

    static let buildThreadID = "build"
    /// The Build thread. The server only lists it for people with Chalk Pro.
    var buildThread: ChalkThread? { threads.first { $0.isBuild } }
    var hasBuild: Bool { buildThread != nil }
    /// The project picked in the Build thread ("" for none).
    var buildProjectID: String { buildThread?.project ?? "" }
    var activeThreadTitle: String { activeThread?.displayTitle ?? "Chalk" }

    func chat(_ id: String? = nil) -> ThreadChatState {
        chats[id ?? activeThreadID] ?? ThreadChatState()
    }

    func threadTitle(_ id: String) -> String {
        if id == "general" { return "Chalk" }
        return threads.first { $0.id == id }?.displayTitle ?? "Thread"
    }

    // MARK: - Session

    func start() async {
        guard session != nil else { return }
        starting = true
        defer { starting = false }
        do {
            try await bootstrap()
            await loadThreads()
            await ensureThreadLoaded(activeThreadID)
            await refreshPushStatus()
            Task { await buildPro.loadOverview(quiet: true) } // one cheap read, so the Build dot is right
            async let todayLoad: Void = loadToday(quiet: true)
            async let feedLoad: Void = loadFeed(quiet: true)
            _ = await (todayLoad, feedLoad)
        } catch {
            if session != nil {
                authNotice = error.localizedDescription
            }
            #if DEBUG
            print("Chalk debug: start failed: \(error.localizedDescription)")
            #endif
        }
    }

    func resume() async {
        guard isSignedIn else { return }
        await loadThreads()
        await loadThread(activeThreadID, quiet: true)
        if today == nil { await loadToday(quiet: true) }
        if feed == nil { await loadFeed(quiet: true) }
        await refreshPushStatus()
    }

    func authURL() throws -> URL {
        guard let url = URL(string: serverBase + "/auth/vortice?app=ios") else {
            throw APIError.message("The Chalk server address is not valid.")
        }
        return url
    }

    /// The one-time code can be claimed once. The sign-in sheet and the `chalk://` URL handler can
    /// both deliver the same callback, so whichever arrives second stands down.
    private var claimingSignIn = false

    func completeSignIn(callback: URL) async throws {
        guard !claimingSignIn else { return }
        claimingSignIn = true
        defer { claimingSignIn = false }
        guard let components = URLComponents(url: callback, resolvingAgainstBaseURL: false) else {
            throw APIError.message("Sign-in came back in a form Chalk didn't understand. Try once more.")
        }
        let items = components.queryItems ?? []
        if let error = items.first(where: { $0.name == "error" })?.value {
            switch error {
            case "denied":
                throw APIError.message("Sign-in was cancelled. You can try again whenever you're ready.")
            case "expired":
                throw APIError.message("That sign-in link expired. Try again and it will work.")
            default:
                throw APIError.message("Vortice couldn't finish the sign-in. Try once more.")
            }
        }
        guard let code = items.first(where: { $0.name == "code" })?.value, !code.isEmpty else {
            throw APIError.message("Sign-in didn't come back with a code. Try once more.")
        }

        let data: Data
        do {
            data = try await request(
                "/api/auth/app/claim",
                method: "POST",
                body: ["code": code, "deviceName": UIDevice.current.name],
                auth: false
            )
        } catch {
            throw APIError.message("Couldn't finish signing in. \(error.localizedDescription)")
        }
        let claim = try decoder.decode(AuthClaim.self, from: data)
        session = claim.session
        Keychain.save(claim.session, for: "session")
        authNotice = nil
        starting = true
        defer { starting = false }
        try await bootstrap()
        await loadThreads()
        await ensureThreadLoaded(activeThreadID)
        await refreshPushStatus()
        Task { await buildPro.loadOverview(quiet: true) }
        await loadToday(quiet: true)
        await loadFeed(quiet: true)
        Haptics.success()
    }

    func bootstrap() async throws {
        let data = try await request("/api/bootstrap")
        let value = try decoder.decode(Bootstrap.self, from: data)
        user = value.user
        profile = value.profile
        settings = value.settings
        model = value.model
        if let life = value.life {
            calendarFeedURL = life.calendarFeed ?? ""
            calendarFeedStatus = life.calendarFeedStatus ?? ""
            calendarFeedLastSync = life.calendarFeedLastSync
        }
    }

    func signOutLocal(notice: String? = nil) {
        session = nil
        user = nil
        profile = nil
        settings = nil
        model = nil
        threads = []
        chats = [:]
        liveReplies = [:]
        activeThreadID = "general"
        today = nil
        feed = nil
        storyDocs = [:]
        storyErrors = [:]
        selectedTab = .chat
        showToday = false
        todayPollTask?.cancel()
        feedPollTask?.cancel()
        todayPollTask = nil
        feedPollTask = nil
        for task in followTasks.values { task.cancel() }
        followTasks = [:]
        buildPro.reset()
        Keychain.delete("session")
        authNotice = notice
    }

    func logout() async {
        _ = try? await request("/api/logout", method: "POST", body: [:])
        signOutLocal()
    }

    // MARK: - Threads

    func loadThreads() async {
        do {
            let data = try await request("/api/threads")
            let value = try decoder.decode(ThreadsResponse.self, from: data)
            threads = value.threads
            if !threads.contains(where: { $0.id == activeThreadID }) {
                activeThreadID = "general"
            }
        } catch {
            #if DEBUG
            print("Chalk debug: threads failed: \(error.localizedDescription)")
            #endif
        }
    }

    func selectThread(_ id: String) async {
        guard id != activeThreadID else { return }
        activeThreadID = id
        await ensureThreadLoaded(id)
        Haptics.tap()
    }

    func ensureThreadLoaded(_ id: String) async {
        if !chat(id).loaded {
            await loadThread(id, quiet: false)
        }
    }

    @discardableResult
    func loadThread(_ id: String, quiet: Bool = false) async -> Bool {
        let encoded = id.addingPercentEncoding(withAllowedCharacters: .urlQueryAllowed) ?? id
        do {
            let data = try await request("/api/thread?thread=\(encoded)&limit=160")
            let value = try decoder.decode(ThreadResponse.self, from: data)
            var state = chat(id)
            state.messages = value.messages
            state.loaded = true
            state.error = nil
            state.pendingUser = nil
            if let turn = value.activeTurn {
                state.busy = true
                state.activeTurnId = turn.id
                state.activity = turn.status?.label ?? "Thinking"
            } else {
                state.busy = false
                state.activeTurnId = nil
                state.activity = nil
            }
            chats[id] = state
            if let turn = value.activeTurn, followTasks[id] == nil {
                liveReplies[id] = nil
                follow(id: id, turnId: turn.id)
            }
            return true
        } catch {
            if !quiet {
                var state = chat(id)
                state.loaded = true
                state.error = error.localizedDescription
                chats[id] = state
            }
            return false
        }
    }

    func createThread(title: String, purpose: String, color: String) async throws {
        let data = try await request(
            "/api/threads",
            method: "POST",
            body: ["title": title, "purpose": purpose, "emoji": "", "color": color]
        )
        let value = try decoder.decode(ThreadSaveResponse.self, from: data)
        await loadThreads()
        activeThreadID = value.thread.id
        await loadThread(value.thread.id)
        Haptics.success()
    }

    func updateThread(id: String, title: String, purpose: String, color: String) async throws {
        let encoded = id.addingPercentEncoding(withAllowedCharacters: .urlPathAllowed) ?? id
        let data = try await request(
            "/api/threads/\(encoded)",
            method: "PATCH",
            body: ["title": title, "purpose": purpose, "emoji": "", "color": color]
        )
        _ = try decoder.decode(ThreadSaveResponse.self, from: data)
        await loadThreads()
        Haptics.success()
    }

    func archiveThread(_ id: String) async {
        guard id != "general" else { return }
        let encoded = id.addingPercentEncoding(withAllowedCharacters: .urlPathAllowed) ?? id
        do {
            _ = try await request("/api/threads/\(encoded)", method: "DELETE")
            if activeThreadID == id {
                activeThreadID = "general"
                await ensureThreadLoaded("general")
            }
            await loadThreads()
            showToast("Thread archived")
            Haptics.tap()
        } catch {
            showToast(error.localizedDescription)
            Haptics.warning()
        }
    }

    func startNewTopic(thread id: String? = nil) async {
        let target = id ?? activeThreadID
        do {
            _ = try await request(
                "/api/thread/context",
                method: "POST",
                body: ["thread": target, "title": "New topic"]
            )
            await loadThread(target, quiet: true)
            showToast("Fresh context started")
            Haptics.success()
        } catch {
            showToast(error.localizedDescription)
            Haptics.warning()
        }
    }

    // MARK: - Chat

    func send(text: String, images: [StoredImage], thread threadID: String? = nil, voice: Bool = false) async {
        let target = threadID ?? activeThreadID
        let clean = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !clean.isEmpty || !images.isEmpty else { return }
        guard !chat(target).busy else {
            showToast("Chalk is still working on the last message.")
            return
        }

        lastErrorClear(target)
        let turnId = "turn_" + UUID().uuidString.replacingOccurrences(of: "-", with: "").lowercased()
        let pending = ChatMessage(
            id: "local_" + turnId,
            role: "user",
            content: clean,
            at: Int(Date().timeIntervalSince1970),
            images: images.isEmpty ? nil : images,
            proactive: nil,
            stopped: nil,
            segments: nil,
            thinking: nil,
            actions: nil
        )

        var state = chat(target)
        state.busy = true
        state.activity = "Thinking"
        state.activeTurnId = turnId
        state.pendingUser = pending
        chats[target] = state
        liveReplies[target] = nil
        Haptics.tap()

        do {
            let data = try await request(
                "/api/chat",
                method: "POST",
                body: [
                    "message": clean,
                    "thread": target,
                    "images": images.map {
                        ["mime": $0.mime, "data": $0.data, "name": $0.name ?? "Image"]
                    },
                    "turnId": turnId,
                    "voice": voice,
                ]
            )
            let start = try decoder.decode(ChatStart.self, from: data)
            state = chat(target)
            state.activeTurnId = start.turnId
            chats[target] = state
            await loadThread(target, quiet: true)
            follow(id: target, turnId: start.turnId)
        } catch {
            state = chat(target)
            state.busy = false
            state.activity = nil
            state.activeTurnId = nil
            state.error = error.localizedDescription
            chats[target] = state
            liveReplies[target] = nil
            showToast(error.localizedDescription)
            Haptics.warning()
        }
    }

    /// A call ended: leave "Call · 4:12" in the conversation and reload it so the spoken turns show.
    func callEnded(thread: String, seconds: Int) async {
        _ = try? await request("/api/call/end", method: "POST", body: ["thread": thread, "seconds": seconds])
        await loadThread(thread, quiet: true)
    }

    func stop(thread threadID: String? = nil) async {
        let target = threadID ?? activeThreadID
        var state = chat(target)
        guard let turn = state.activeTurnId else {
            await loadThread(target, quiet: true)
            return
        }
        state.activity = "Stopping"
        chats[target] = state
        _ = try? await request("/api/chat/stop", method: "POST", body: ["turn": turn])
        try? await Task.sleep(nanoseconds: 550_000_000)
        await loadThread(target, quiet: true)
        Haptics.tap()
    }

    /// Opens the Build thread in chat. `project` picks the project there; `prefill` is typed into
    /// the message box for the person and never sent.
    func openBuildThread(project: String = "", prefill: String = "") {
        selectedTab = .chat
        Task {
            if activeThreadID != Self.buildThreadID {
                await selectThread(Self.buildThreadID)
            }
            if !project.isEmpty && project != buildProjectID {
                await setBuildProject(project)
            }
            if !prefill.isEmpty { composerPrefill = prefill }
        }
    }

    /// Opens one Build task on the Build tab (from a card in the Build thread).
    func openBuildTask(_ id: String) {
        guard !id.isEmpty else { return }
        buildPro.goHome()
        selectedTab = .build
        buildPro.open(task: id)
    }

    func setBuildProject(_ id: String) async {
        do {
            let data = try await request(
                "/api/threads/\(Self.buildThreadID)",
                method: "PATCH",
                body: ["project": id]
            )
            let value = try decoder.decode(ThreadSaveResponse.self, from: data)
            if let index = threads.firstIndex(where: { $0.id == value.thread.id }) {
                threads[index] = value.thread
            }
        } catch {
            showToast(error.localizedDescription)
            Haptics.warning()
        }
    }

    func askInChat(_ prompt: String, thread target: String? = nil) {
        let clean = prompt.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !clean.isEmpty else { return }
        let thread = target ?? "general"
        Task {
            selectedTab = .chat
            if activeThreadID != thread {
                await selectThread(thread)
            } else {
                await ensureThreadLoaded(thread)
            }
            await send(text: clean, images: [], thread: thread)
        }
    }

    func clearChatError(_ id: String? = nil) {
        let target = id ?? activeThreadID
        var state = chat(target)
        state.error = nil
        chats[target] = state
    }

    private func lastErrorClear(_ id: String) {
        var state = chat(id)
        state.error = nil
        chats[id] = state
    }

    private func follow(id: String, turnId: String) {
        if followTasks[id] != nil { return }
        followTasks[id] = Task { [weak self] in
            guard let self else { return }
            await self.streamTurn(id: id, turnId: turnId)
            guard !Task.isCancelled else { return }
            await self.settleTurn(id: id)
            guard !Task.isCancelled else { return }
            self.followTasks[id] = nil
            self.turnFinishedHandler?(id)
        }
    }

    private func streamTurn(id: String, turnId: String) async {
        let encoded = turnId.addingPercentEncoding(withAllowedCharacters: .urlPathAllowed) ?? turnId
        guard let url = URL(string: serverBase + "/api/chat/turn/\(encoded)?offset=0") else { return }
        var request = URLRequest(url: url)
        request.httpMethod = "GET"
        request.timeoutInterval = 60 * 60
        request.setValue("application/json", forHTTPHeaderField: "Accept")
        request.setValue(String(TimeZone.current.secondsFromGMT() / 60), forHTTPHeaderField: "X-Chalk-TZ-Offset")
        if let session {
            request.setValue("Bearer \(session)", forHTTPHeaderField: "Authorization")
        }

        var finished = false
        do {
            let (bytes, response) = try await URLSession.shared.bytes(for: request)
            guard let http = response as? HTTPURLResponse else { throw APIError.message("Chalk didn't answer.") }
            if http.statusCode == 401 {
                signOutLocal(notice: "Your session needs a fresh sign-in. Nothing was lost.")
                return
            }
            guard (200..<300).contains(http.statusCode) else {
                throw APIError.message("Chalk couldn't attach to that reply.")
            }
            for try await line in bytes.lines {
                if Task.isCancelled { return }
                guard !line.isEmpty, let data = line.data(using: .utf8),
                      let event = try? decoder.decode(StreamEvent.self, from: data)
                else { continue }
                apply(event, thread: id)
                if event.type == "done" {
                    finished = true
                    break
                }
            }
        } catch {
            if Task.isCancelled { return }
            #if DEBUG
            print("Chalk debug: stream fell back to polling: \(error.localizedDescription)")
            #endif
        }

        if !finished {
            await pollUntilFinished(id: id)
        }
    }

    private func apply(_ event: StreamEvent, thread id: String) {
        switch event.type {
        case "start":
            setActivity(id, event.note ?? "Thinking")
            if let note = event.note, !note.isEmpty {
                var live = liveReplies[id] ?? LiveReply()
                live.modelNote = note
                liveReplies[id] = live
            }
        case "notice":
            if let text = event.text, !text.isEmpty { setActivity(id, text) }
        case "thinking":
            setActivity(id, "Thinking")
        case "tool", "phase":
            if let label = event.label, !label.isEmpty {
                setActivity(id, label)
            }
        case "content":
            if let text = event.text, !text.isEmpty {
                appendLiveText(text, thread: id)
                setActivity(id, "Writing")
                spokenTextHandler?(id, text)
            }
        case "panel":
            if let panel = event.panel {
                var live = liveReplies[id] ?? LiveReply()
                live.segments.append(.panel(id: UUID(), panel: panel))
                liveReplies[id] = live
                liveRevision += 1
                setActivity(id, "Thinking")
            }
        case "divider", "ui", "sources", "artifact", "ask":
            break
        case "error":
            if let text = event.error, !text.isEmpty {
                var live = liveReplies[id] ?? LiveReply()
                live.error = text
                liveReplies[id] = live
                liveRevision += 1
                setActivity(id, "Something went wrong")
            }
        case "done":
            setActivity(id, nil)
            if var live = liveReplies[id] {
                live.finished = true
                liveReplies[id] = live
            }
        default:
            break
        }
    }

    private func appendLiveText(_ text: String, thread id: String) {
        var live = liveReplies[id] ?? LiveReply()
        if let last = live.segments.indices.last,
           case .text(let segmentID, let existing) = live.segments[last] {
            live.segments[last] = .text(id: segmentID, text: existing + text)
        } else {
            live.segments.append(.text(id: UUID(), text: text))
        }
        liveReplies[id] = live
        liveRevision += 1
    }

    private func setActivity(_ id: String, _ label: String?) {
        var state = chat(id)
        state.activity = label
        if state.busy == false, label != nil { state.busy = true }
        chats[id] = state
    }

    private func pollUntilFinished(id: String) async {
        for _ in 0..<240 {
            if Task.isCancelled { return }
            try? await Task.sleep(nanoseconds: 1_500_000_000)
            let loaded = await loadThread(id, quiet: true)
            if loaded, !chat(id).busy { return }
        }
    }

    private func settleTurn(id: String) async {
        try? await Task.sleep(nanoseconds: 350_000_000)
        var loaded = await loadThread(id, quiet: true)
        var state = chat(id)
        if loaded, state.busy {
            // The final event and the turn bookkeeping can land a beat apart. Wait for the
            // server to call the turn finished before clearing the live reply.
            await pollUntilFinished(id: id)
            loaded = await loadThread(id, quiet: true)
            state = chat(id)
        }
        if loaded {
            state.busy = state.activeTurnId != nil
            if !state.busy {
                state.activity = nil
                liveReplies[id] = nil
                liveRevision += 1
                Haptics.success()
            }
            chats[id] = state
        } else {
            state.busy = false
            state.activity = nil
            chats[id] = state
            if var live = liveReplies[id] {
                live.finished = true
                liveReplies[id] = live
            }
        }
    }

    // MARK: - Today

    func loadToday(quiet: Bool = false) async {
        if !quiet { todayLoading = today == nil }
        do {
            let data = try await request("/api/today")
            today = try decoder.decode(TodayPayload.self, from: data)
            todayError = nil
            if today?.view?.status == "generating" {
                startTodayPoll()
            }
        } catch {
            if !quiet { todayError = error.localizedDescription }
        }
        todayLoading = false
    }

    func refreshToday() async {
        guard !todayRefreshing else { return }
        todayRefreshing = true
        do {
            _ = try await request("/api/today/refresh", method: "POST", body: [:])
            await loadToday(quiet: true)
            startTodayPoll()
            showToast("Chalk is preparing a fresh briefing")
        } catch {
            todayRefreshing = false
            todayError = error.localizedDescription
            showToast(error.localizedDescription)
            Haptics.warning()
        }
    }

    private func startTodayPoll() {
        if todayPollTask != nil { return }
        todayPollTask = Task { [weak self] in
            guard let self else { return }
            for _ in 0..<36 {
                if Task.isCancelled { break }
                try? await Task.sleep(nanoseconds: 4_000_000_000)
                if Task.isCancelled { break }
                await self.loadToday(quiet: true)
                let status = self.today?.view?.status
                if self.today?.ready == true || status == "ready" || status == "failed" {
                    break
                }
            }
            self.todayRefreshing = false
            self.todayPollTask = nil
        }
    }

    // MARK: - Feed

    func loadFeed(quiet: Bool = false) async {
        if !quiet { feedLoading = feed == nil }
        do {
            let data = try await request("/api/feed")
            feed = try decoder.decode(FeedPayload.self, from: data)
            feedError = nil
            if feed?.feed.status == "refreshing" {
                feedRefreshing = true
                startFeedPoll()
            }
        } catch {
            if !quiet { feedError = error.localizedDescription }
        }
        feedLoading = false
    }

    func refreshFeed() async {
        guard !feedRefreshing else { return }
        feedRefreshing = true
        do {
            let data = try await request("/api/feed/refresh", method: "POST", body: [:])
            let reply = try? JSONSerialization.jsonObject(with: data) as? [String: Any]
            if (reply?["status"] as? String) == "ready" {
                // The server only rebuilds a stale feed; a fresh one comes back as it is.
                feedRefreshing = false
                await loadFeed(quiet: true)
                showToast((reply?["message"] as? String) ?? "Your feed is already up to date.")
            } else {
                startFeedPoll()
                showToast("Finding fresh stories")
            }
        } catch {
            feedRefreshing = false
            feedError = error.localizedDescription
            showToast(error.localizedDescription)
            Haptics.warning()
        }
    }

    /// A thumb on a story. Tapping the thumb you already gave takes it back. It shows at once and
    /// is rolled back if the server doesn't take it.
    func voteFeedItem(_ id: String, _ vote: String) {
        guard let current = feed?.feed.items.first(where: { $0.id == id }) else { return }
        let prior = current.vote
        let next = prior == vote ? "none" : vote
        setFeedVote(id, next == "none" ? "" : next)
        Haptics.tap()
        Task { [weak self] in
            guard let self else { return }
            do {
                _ = try await self.request("/api/feed/items/\(id)/vote", method: "POST", body: ["vote": next])
            } catch {
                self.setFeedVote(id, prior)
                self.showToast(error.localizedDescription)
                Haptics.warning()
            }
        }
    }

    private func setFeedVote(_ id: String, _ vote: String) {
        guard var payload = feed, let index = payload.feed.items.firstIndex(where: { $0.id == id }) else { return }
        payload.feed.items[index].vote = vote
        feed = payload
    }

    func loadStory(_ id: String, force: Bool = false) async {
        if storyDocs[id] != nil && !force { return }
        guard !storyLoading.contains(id) else { return }
        storyLoading.insert(id)
        storyErrors[id] = nil
        defer { storyLoading.remove(id) }
        do {
            let data = try await request("/api/feed/items/\(id)/story")
            let response = try decoder.decode(StoryResponse.self, from: data)
            if let story = response.story { storyDocs[id] = story }
            if let item = response.item, var payload = feed,
               let index = payload.feed.items.firstIndex(where: { $0.id == id }) {
                payload.feed.items[index] = item
                feed = payload
            }
        } catch {
            storyErrors[id] = error.localizedDescription
        }
    }

    private func startFeedPoll() {
        if feedPollTask != nil { return }
        feedPollTask = Task { [weak self] in
            guard let self else { return }
            for _ in 0..<36 {
                if Task.isCancelled { break }
                try? await Task.sleep(nanoseconds: 4_500_000_000)
                if Task.isCancelled { break }
                await self.loadFeed(quiet: true)
                let status = self.feed?.feed.status
                if status == "ready" || status == "failed" {
                    break
                }
            }
            self.feedRefreshing = false
            self.feedPollTask = nil
        }
    }

    // MARK: - Settings

    func saveSettings(_ values: [String: Any]) async throws -> ChalkSettings {
        let data = try await request("/api/settings", method: "PATCH", body: values)
        let value = try decoder.decode(SettingsResponse.self, from: data)
        settings = value.settings
        Task {
            await loadToday(quiet: true)
            await loadFeed(quiet: true)
        }
        Haptics.success()
        return value.settings
    }

    @discardableResult
    func saveCalendarFeed(_ raw: String) async throws -> Int {
        let url = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        let data = try await request("/api/calendar/feed", method: "POST", body: ["url": url, "sync": true])
        let object = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any]
        let synced = object?["synced"] as? Int ?? 0
        calendarFeedURL = url
        calendarFeedStatus = url.isEmpty ? "Off" : "Synced"
        calendarFeedLastSync = Int(Date().timeIntervalSince1970)
        await loadToday(quiet: true)
        Haptics.success()
        return synced
    }

    // MARK: - Memory

    func loadMemory(thread id: String) async throws -> MemoryFile {
        let encoded = id.addingPercentEncoding(withAllowedCharacters: .urlQueryAllowed) ?? id
        let data = try await request("/api/memory-file?thread=\(encoded)")
        return try decoder.decode(MemoryFile.self, from: data)
    }

    @discardableResult
    func saveMemory(thread id: String, content: String) async throws -> MemoryFile {
        let data = try await request(
            "/api/memory-file",
            method: "POST",
            body: ["content": content, "thread": id]
        )
        Haptics.success()
        return try decoder.decode(MemoryFile.self, from: data)
    }

    // MARK: - Models

    func loadModels() async throws -> ModelListing {
        let data = try await request("/api/models")
        let listing = try decoder.decode(ModelListing.self, from: data)
        applyModel(listing)
        return listing
    }

    func selectProvider(_ id: String) async throws -> ModelListing {
        let data = try await request("/api/models/provider", method: "POST", body: ["provider": id])
        let listing = try decoder.decode(ModelListing.self, from: data)
        applyModel(listing)
        Haptics.success()
        return listing
    }

    func selectModel(_ id: String) async throws -> ModelListing {
        let data = try await request("/api/models/select", method: "POST", body: ["model": id])
        let listing = try decoder.decode(ModelListing.self, from: data)
        applyModel(listing)
        Haptics.success()
        return listing
    }

    func installModel(_ id: String) async throws -> ModelListing {
        let data = try await request("/api/models/install", method: "POST", body: ["model": id])
        let listing = try decoder.decode(ModelListing.self, from: data)
        applyModel(listing)
        Haptics.tap()
        return listing
    }

    private func applyModel(_ listing: ModelListing) {
        model = ChalkModel(
            provider: listing.provider,
            providerId: listing.providerId,
            model: listing.active,
            thinking: listing.thinking,
            vision: listing.vision
        )
    }

    // MARK: - Notifications

    func enableNotifications() async {
        let center = UNUserNotificationCenter.current()
        let granted = (try? await center.requestAuthorization(options: [.alert, .sound, .badge])) ?? false
        notificationsAuthorized = granted
        if granted {
            UIApplication.shared.registerForRemoteNotifications()
        }
    }

    func refreshPushStatus() async {
        let center = UNUserNotificationCenter.current()
        let notificationSettings = await center.notificationSettings()
        notificationsAuthorized = notificationSettings.authorizationStatus == .authorized
            || notificationSettings.authorizationStatus == .provisional
        guard session != nil else { return }
        if let data = try? await request("/api/push/status"),
           let value = try? decoder.decode(PushStatus.self, from: data) {
            pushConfigured = value.configured
            pushDevices = value.count
        }
    }

    func registerPush(token: String) async {
        guard session != nil else { return }
        let environment: String
        #if DEBUG
        environment = "sandbox"
        #else
        environment = "production"
        #endif
        _ = try? await request(
            "/api/push/register",
            method: "POST",
            body: [
                "token": token,
                "environment": environment,
                "bundleId": Bundle.main.bundleIdentifier ?? "app.chalk.ios",
                "deviceName": UIDevice.current.name,
            ]
        )
        await refreshPushStatus()
    }

    // MARK: - Build Pro transport

    /// A Build Pro request. Unlike `request`, a failure keeps its HTTP status and the server's
    /// `code`, `resetsAt` and `holderTaskId`, so the screens can explain limits and offline agents.
    private func buildProRequest(_ path: String, method: String, body: Any?) async throws -> Data {
        let request: URLRequest
        do {
            request = try makeRequest(path, method: method, body: body)
        } catch {
            throw BuildProError(status: 0, message: error.localizedDescription)
        }
        let data: Data
        let response: URLResponse
        do {
            (data, response) = try await URLSession.shared.data(for: request)
        } catch let error as URLError {
            throw BuildProError.connection(error)
        } catch {
            throw BuildProError(status: 0, message: "Can't reach Chalk right now. Check your connection and try again.")
        }
        guard let http = response as? HTTPURLResponse else {
            throw BuildProError(status: 0, message: "Chalk didn't answer.")
        }
        if http.statusCode == 401 {
            signOutLocal(notice: "Your session needs a fresh sign-in. Nothing was lost.")
            throw BuildProError(status: 401, message: "Your session expired. Sign in again to pick up where you left off.")
        }
        guard (200..<300).contains(http.statusCode) else {
            throw BuildProError(status: http.statusCode, body: data)
        }
        return data
    }

    /// The NDJSON event stream of a Build Pro task. Ends when the server closes it.
    private func buildProLines(_ path: String) -> AsyncThrowingStream<String, Error> {
        AsyncThrowingStream { continuation in
            let task = Task { @MainActor [weak self] in
                guard let self else {
                    continuation.finish()
                    return
                }
                do {
                    var request = try self.makeRequest(path, method: "GET", timeout: 15 * 60)
                    request.setValue("application/x-ndjson, application/json", forHTTPHeaderField: "Accept")
                    let (bytes, response) = try await URLSession.shared.bytes(for: request)
                    guard let http = response as? HTTPURLResponse else {
                        throw BuildProError(status: 0, message: "Chalk didn't answer.")
                    }
                    if http.statusCode == 401 {
                        self.signOutLocal(notice: "Your session needs a fresh sign-in. Nothing was lost.")
                        throw BuildProError(status: 401, message: "Your session expired. Sign in again to pick up where you left off.")
                    }
                    guard (200..<300).contains(http.statusCode) else {
                        var body = Data()
                        for try await byte in bytes {
                            body.append(byte)
                            if body.count >= 8192 { break }
                        }
                        throw BuildProError(status: http.statusCode, body: body)
                    }
                    for try await line in bytes.lines {
                        continuation.yield(line)
                    }
                    continuation.finish()
                } catch let error as URLError {
                    continuation.finish(throwing: BuildProError.connection(error))
                } catch is CancellationError {
                    continuation.finish()
                } catch {
                    continuation.finish(throwing: error)
                }
            }
            continuation.onTermination = { _ in task.cancel() }
        }
    }

    // MARK: - Toast

    func showToast(_ text: String) {
        toast = text
        toastTask?.cancel()
        toastTask = Task { [weak self] in
            try? await Task.sleep(nanoseconds: 3_200_000_000)
            guard !Task.isCancelled else { return }
            self?.toast = nil
        }
    }

    func openSettings(section: String? = nil) {
        settingsSection = section
        selectedTab = .settings
    }

    // MARK: - Networking

    private var serverBase: String {
        var base = serverURL.trimmingCharacters(in: .whitespacesAndNewlines)
        while base.hasSuffix("/") { base.removeLast() }
        return base
    }

    private func makeRequest(
        _ path: String,
        method: String = "GET",
        body: Any? = nil,
        auth: Bool = true,
        timeout: TimeInterval = 40
    ) throws -> URLRequest {
        guard let url = URL(string: serverBase + path) else {
            throw APIError.message("The Chalk server address is not valid.")
        }
        var request = URLRequest(url: url)
        request.httpMethod = method
        request.timeoutInterval = timeout
        request.setValue("application/json", forHTTPHeaderField: "Accept")
        request.setValue(String(TimeZone.current.secondsFromGMT() / 60), forHTTPHeaderField: "X-Chalk-TZ-Offset")
        if let body {
            request.httpBody = try JSONSerialization.data(withJSONObject: body)
            request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        }
        if auth, let session {
            request.setValue("Bearer \(session)", forHTTPHeaderField: "Authorization")
        }
        return request
    }

    func todayRequest(_ path: String, _ method: String, _ body: Any?) async throws -> Data {
        try await request(path, method: method, body: body)
    }

    private func request(
        _ path: String,
        method: String = "GET",
        body: Any? = nil,
        auth: Bool = true
    ) async throws -> Data {
        let request = try makeRequest(path, method: method, body: body, auth: auth)
        let data: Data
        let response: URLResponse
        do {
            (data, response) = try await URLSession.shared.data(for: request)
        } catch let error as URLError {
            if error.code == .cancelled { throw APIError.message("That request was interrupted.") }
            if error.code == .timedOut {
                throw APIError.message("Chalk is taking longer than usual. Try again in a moment.")
            }
            throw APIError.message("Can't reach Chalk right now. Check your connection and try again.")
        }
        guard let http = response as? HTTPURLResponse else {
            throw APIError.message("Chalk didn't answer.")
        }
        if http.statusCode == 401 {
            if auth {
                signOutLocal(notice: "Your session needs a fresh sign-in. Nothing was lost.")
                throw APIError.message("Your session expired. Sign in again to pick up where you left off.")
            }
            throw APIError.message("Chalk couldn't verify that sign-in. Try again.")
        }
        guard (200..<300).contains(http.statusCode) else {
            if let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
               let message = object["error"] as? String, !message.isEmpty {
                throw APIError.message(message)
            }
            let text = String(data: data, encoding: .utf8) ?? ""
            throw APIError.message(text.isEmpty ? "Chalk returned HTTP \(http.statusCode)." : text)
        }
        return data
    }
}

extension Notification.Name {
    static let chalkPushToken = Notification.Name("chalk.pushToken")
    static let chalkPushFailed = Notification.Name("chalk.pushFailed")
}


// MARK: - Today actions

enum TodaySheet: Identifiable, Equatable {
    case event(String)
    case memory(String?)
    case chooser

    var id: String {
        switch self {
        case .event(let id): return "event-\(id)"
        case .memory(let id): return "memory-\(id ?? "")"
        case .chooser: return "chooser"
        }
    }
}

extension AppStore {
    func serverSeconds(at date: Date = Date()) -> Double {
        (today?.live?.serverNow ?? Date().timeIntervalSince1970) + date.timeIntervalSince(todayLoadedAt)
    }

    @discardableResult
    func todayAction(_ path: String, method: String = "POST", body: [String: Any] = [:]) async -> Bool {
        do {
            _ = try await todayRequest(path, method, body)
            await loadToday(quiet: true)
            return true
        } catch {
            showToast(error.localizedDescription)
            Haptics.warning()
            await loadToday(quiet: true)
            return false
        }
    }

    func toggleTask(_ id: String, done: Bool) async {
        Haptics.tap()
        await todayAction("/api/calendar/\(id)", method: "PATCH", body: ["completed": done])
    }

    func toggleSubtask(event: String, subtask: String) async {
        await todayAction("/api/events/\(event)/subtasks/\(subtask)", method: "PATCH")
    }

    func saveEvent(_ id: String, fields: [String: Any]) async -> String? {
        do {
            _ = try await todayRequest("/api/calendar/\(id)", "PATCH", fields)
            await loadToday(quiet: true)
            return nil
        } catch {
            return error.localizedDescription
        }
    }

    func deleteEvent(_ id: String) async {
        await todayAction("/api/calendar/\(id)", method: "DELETE")
    }

    func pinOne(kind: String, id: String) async {
        await todayAction("/api/today/one", body: ["kind": kind, "id": id])
    }

    func unpinOne() async {
        await todayAction("/api/today/one", method: "DELETE")
    }

    func startFocus(minutes: Int) async {
        let one = today?.live?.one
        var body: [String: Any] = ["minutes": minutes, "title": one?.title ?? "Focus"]
        if let one, let source = one.source, source != "free", let id = one.id, !id.isEmpty {
            body["source"] = source
            body["sourceId"] = id
        } else {
            body["source"] = "free"
        }
        Haptics.tap()
        await todayAction("/api/focus", body: body)
    }

    func focusCommand(_ id: String, _ command: String, body: [String: Any] = [:]) async {
        await todayAction("/api/focus/\(id)/\(command)", body: body)
    }

    func focusPatch(_ id: String, body: [String: Any]) async {
        await todayAction("/api/focus/\(id)", method: "PATCH", body: body)
    }

    func loadMemoryEntries() async -> [MemoryEntry] {
        do {
            let data = try await todayRequest("/api/memory/entries?thread=all", "GET", nil)
            return try JSONDecoder().decode(MemoryEntriesResponse.self, from: data).entries ?? []
        } catch {
            showToast(error.localizedDescription)
            return []
        }
    }

    func correctMemory(_ id: String, text: String) async -> Bool {
        let ok = await todayAction("/api/memory/entries/\(id)", method: "PATCH", body: ["text": text])
        if ok { showToast("Corrected") }
        return ok
    }

    func forgetMemory(_ id: String) async -> Bool {
        let ok = await todayAction("/api/memory/entries/\(id)", method: "DELETE")
        if ok { showToast("Forgotten") }
        return ok
    }
}
