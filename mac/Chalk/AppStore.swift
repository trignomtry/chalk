import AppKit
import AuthenticationServices
import Combine
import Foundation
import UniformTypeIdentifiers

enum APIError: LocalizedError {
    case message(String)

    var errorDescription: String? {
        switch self {
        case .message(let text): return text
        }
    }
}

enum AppSection: String, CaseIterable, Identifiable {
    case today
    case chat
    case feed
    case apps
    case build
    case settings

    var id: String { rawValue }

    var title: String {
        switch self {
        case .today: return "Today"
        case .chat: return "Chat"
        case .feed: return "Feed"
        case .apps: return "Bits"
        case .build: return "Build"
        case .settings: return "Settings"
        }
    }

    var symbol: String {
        switch self {
        case .today: return "sun.max"
        case .chat: return "bubble.left"
        case .feed: return "newspaper"
        case .apps: return "square.grid.2x2"
        case .build: return "hammer"
        case .settings: return "slider.horizontal.3"
        }
    }
}

enum SessionPhase: Equatable {
    case starting
    case signedOut
    case ready
    case unreachable(String)
}

struct ThreadState: Equatable {
    var messages: [ChatMessage] = []
    var loaded = false
    var loading = false
    var busy = false
    var activity: String?
    var activeTurnId: String?
    var lastMessageId = ""
    var loadedAt: Int = 0
    var didError = false
}

struct PendingImage: Identifiable {
    let id = UUID()
    let mime: String
    let data: String
    let name: String
    let image: NSImage
}

private struct ThreadCreateResponse: Codable {
    var thread: ThreadMeta?
}

private struct ContextResetResponse: Codable {
    var ok: Bool?
    var thread: String?
    var title: String?
}

@MainActor
final class AppStore: ObservableObject {
    static let shared = AppStore()

    // Account and server
    @Published var serverURL: String
    @Published var session: String?
    @Published var phase: SessionPhase = .starting
    @Published var user: ChalkUser?
    @Published var profile: ChalkProfile?
    @Published var settings = ChalkSettings()
    @Published var life = ChalkLife()
    @Published var modelInfo: ChalkModelInfo?
    @Published var memoryInfo: ChalkMemory?

    // Shell
    /// Chat is where Chalk starts. Today is a popup over it, opened from the card Chalk posts.
    @Published var section: AppSection = .chat
    @Published var showToday = false
    /// A Chalk call is on screen.
    @Published var callActive = false
    /// Set while a call is live: the call hears each streamed piece of the reply as it arrives.
    var spokenTextHandler: ((_ thread: String, _ text: String) -> Void)?
    var turnFinishedHandler: ((_ thread: String) -> Void)?
    @Published var requestedSettingsSection: String?
    @Published var isOnline = true
    @Published var isBootstrapping = false
    @Published var isSigningIn = false
    @Published var authError: String?
    @Published var toast: ChalkToast?
    /// A Build Pro task is waiting on the person (an approval, a paused task).
    @Published var buildNeedsAttention = false
    /// Text for the chat box, set when something sends the person to a thread with a start typed.
    @Published var composerPrefill: String?

    // Today and feed
    @Published var today: TodayData? {
        didSet { todayLoadedAt = Date() }
    }
    @Published var todaySheet: TodaySheet?
    private(set) var todayLoadedAt = Date()
    @Published var todayError: String?
    @Published var refreshingToday = false
    @Published var feedData: FeedData?
    @Published var feedError: String?
    @Published var refreshingFeed = false
    /// The story open in the feed's reader, with its rundown once Chalk has written it.
    @Published var readerItemID: String?
    @Published var storyDocs: [String: StoryDoc] = [:]
    @Published var storyLoading: Set<String> = []
    @Published var storyErrors: [String: String] = [:]

    // Chat
    @Published var threads: [ThreadMeta] = []
    @Published var selectedThread = "general"
    @Published var threadStates: [String: ThreadState] = [:]
    @Published var chatError: String?

    // Settings-adjacent data
    @Published var modelListing: ModelListing?
    @Published var modelLoading = false
    @Published var modelError: String?
    @Published var pushStatus: PushStatus?
    @Published var pushError: String?

    private var usingDevSession = false
    private var authSession: ASWebAuthenticationSession?
    /// True from the moment a sign-in code is in hand until the claim request finishes, so the
    /// sheet and the URL scheme can't both claim the same one-time code.
    private var claimInFlight = false
    private var authPresenter: AuthPresenter?
    private var streamTasks: [String: Task<Void, Never>] = [:]
    private var streamTurnIds: [String: String] = [:]
    private var pollTasks: [String: Task<Void, Never>] = [:]
    private var todayPollTask: Task<Void, Never>?
    private var feedPollTask: Task<Void, Never>?
    private let decoder = JSONDecoder()

    init() {
        ServerConfiguration.purgeLegacyOverride()
        serverURL = ServerConfiguration.displayString(for: ServerConfiguration.defaultURL)
        var storedSession = ChalkSessionStore.readSession()

        #if DEBUG
        // Development only, compiled out of release builds: point a debug build at a local server.
        let env = ProcessInfo.processInfo.environment
        if let devServer = env["CHALK_DEV_SERVER"]?.trimmingCharacters(in: .whitespacesAndNewlines),
           let devURL = URL(string: devServer),
           ["http", "https"].contains(devURL.scheme?.lowercased() ?? ""),
           devURL.host?.isEmpty == false {
            serverURL = ServerConfiguration.displayString(for: devURL)
            if let devSession = env["CHALK_DEV_SESSION"]?.trimmingCharacters(in: .whitespacesAndNewlines),
               !devSession.isEmpty {
                storedSession = devSession
                usingDevSession = true
            }
        }
        #endif

        session = storedSession
        phase = storedSession == nil ? .signedOut : .starting
    }

    // MARK: - Derived values

    var isAuthenticated: Bool {
        phase == .ready && user != nil
    }

    var displayName: String {
        let preferred = profile?.preferredName?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        if !preferred.isEmpty { return preferred }
        if let name = user?.displayName, !name.isEmpty { return name }
        return user?.username ?? "Chalk"
    }

    var canAttachImages: Bool {
        modelListing?.vision ?? modelInfo?.vision ?? false
    }

    var currentModelLabel: String {
        if let active = modelListing?.active, !active.isEmpty { return active }
        if let model = modelInfo?.model, !model.isEmpty { return model }
        return "Chalk model"
    }

    var statusText: String {
        if !isOnline { return "Offline" }
        if let state = threadStates[selectedThread], state.busy {
            return state.activity?.isEmpty == false ? state.activity! : "Thinking"
        }
        return "Ready"
    }

    var statusBusy: Bool {
        isOnline && (threadStates[selectedThread]?.busy ?? false)
    }

    static let buildThreadID = "build"

    /// The Build thread. The server only lists it for people with Chalk Pro.
    var buildThread: ThreadMeta? { threads.first { $0.kind == "build" } }
    var hasBuild: Bool { buildThread != nil }
    /// The project picked in the Build thread ("" for none).
    var buildProjectID: String { buildThread?.project ?? "" }

    var currentThread: ThreadMeta {
        threads.first(where: { $0.id == selectedThread })
            ?? ThreadMeta(id: selectedThread, title: selectedThread == "general" ? "Chalk" : "Thread", purpose: nil, emoji: nil, color: "mint", main: selectedThread == "general", archived: nil, createdAt: nil, updatedAt: nil, messageCount: nil, preview: nil)
    }

    var selectedState: ThreadState {
        threadStates[selectedThread] ?? ThreadState()
    }

    func state(for thread: String) -> ThreadState {
        threadStates[thread] ?? ThreadState()
    }

    private func mutateState(_ thread: String, _ body: (inout ThreadState) -> Void) {
        var state = threadStates[thread] ?? ThreadState()
        body(&state)
        threadStates[thread] = state
    }

    // MARK: - Startup

    func start() async {
        guard session != nil else {
            phase = .signedOut
            return
        }
        await bootstrap(initial: true)
    }

    func bootstrap(initial: Bool = false) async {
        guard session != nil else {
            phase = .signedOut
            return
        }
        isBootstrapping = true
        defer { isBootstrapping = false }
        do {
            let data = try await requestData("/api/bootstrap")
            let value = try decoder.decode(Bootstrap.self, from: data)
            applyBootstrap(value)
            phase = .ready
            if initial {
                Task { await buildPro.loadOverview(quiet: true) } // one cheap read, so the Build dot is right
                Task { await BPLocalAgent.shared.refreshIfNeeded() } // a newer app brings its helper along
                await loadThreads()
                await loadThread(selectedThread, quiet: true)
                await refreshActivity(thread: selectedThread)
                await loadToday(quiet: true)
            }
        } catch {
            if case APIError.message(let text) = error, text.contains("session expired") {
                return
            }
            let message = error.localizedDescription
            if user != nil {
                phase = .ready
                showToast(message, tone: .error)
            } else {
                phase = .unreachable(message)
            }
        }
    }

    private func applyBootstrap(_ value: Bootstrap) {
        user = value.user
        profile = value.profile
        if let valueSettings = value.settings { settings = valueSettings }
        if let lifeValue = value.life { life = lifeValue }
        if let model = value.model { modelInfo = model }
        if let memory = value.memory { memoryInfo = memory }
    }

    private func reloadBootstrapAfterSettings() async {
        guard session != nil else { return }
        do {
            let data = try await requestData("/api/bootstrap")
            let value = try decoder.decode(Bootstrap.self, from: data)
            applyBootstrap(value)
            await loadToday(quiet: true)
            if feedData != nil { await loadFeed(quiet: true) }
        } catch {
            showToast(error.localizedDescription, tone: .error)
        }
    }

    // MARK: - Sign in / out

    func signIn() {
        guard !isSigningIn else { return }
        guard let url = URL(string: baseURLString + "/auth/vortice?app=mac") else {
            authError = "The Chalk server URL is not valid."
            return
        }
        authError = nil
        isSigningIn = true
        claimInFlight = false

        let presenter = AuthPresenter(window: NSApp.keyWindow ?? NSApp.mainWindow ?? NSApp.windows.first)
        authPresenter = presenter
        let webSession = ASWebAuthenticationSession(url: url, callbackURLScheme: "chalkmac") { [weak self] callbackURL, error in
            Task { @MainActor in
                guard let self else { return }
                self.authPresenter = nil
                self.authSession = nil
                if let callbackURL {
                    self.handleAuthCallback(callbackURL)
                    return
                }
                // The sheet closed without a callback. If the code already arrived through the
                // URL scheme (see handleAuthCallback), this is just the sheet being dismissed.
                guard self.isSigningIn, !self.claimInFlight else { return }
                let cancelled = (error as NSError?)?.code == ASWebAuthenticationSessionError.canceledLogin.rawValue
                self.failSignIn(cancelled
                    ? "Vortice sign-in was cancelled."
                    : (error?.localizedDescription ?? "Vortice did not return a sign-in code."))
            }
        }
        webSession.presentationContextProvider = presenter
        webSession.prefersEphemeralWebBrowserSession = false
        authSession = webSession
        if !webSession.start() {
            failSignIn("Could not open the Vortice sign-in sheet.")
        }
    }

    /// Finishes a sign-in from a `chalkmac://auth?code=…` link. It reaches the app two ways:
    /// the sign-in sheet reports it, or, when the default browser isn't Safari and the sheet
    /// can't see the redirect, macOS opens the link in the app directly. Both land here.
    func handleAuthCallback(_ url: URL) {
        guard url.scheme?.lowercased() == "chalkmac", url.host?.lowercased() == "auth" else { return }
        guard !claimInFlight, session == nil else { return }

        let items = URLComponents(url: url, resolvingAgainstBaseURL: false)?.queryItems ?? []
        if let errorCode = items.first(where: { $0.name == "error" })?.value {
            let message: String
            switch errorCode {
            case "denied": message = "Vortice sign-in was cancelled."
            case "expired": message = "That sign-in link expired. Try again."
            default: message = "Vortice could not complete the sign-in. Try again."
            }
            authSession?.cancel()
            failSignIn(message)
            return
        }
        guard let code = items.first(where: { $0.name == "code" })?.value, !code.isEmpty else {
            failSignIn("Vortice did not return a sign-in code.")
            return
        }

        claimInFlight = true
        isSigningIn = true
        authError = nil
        // Closes the sheet if it is still up; its completion then sees claimInFlight and stands down.
        authSession?.cancel()

        Task { @MainActor [weak self] in
            guard let self else { return }
            defer {
                self.isSigningIn = false
                self.claimInFlight = false
            }
            do {
                let deviceName = Host.current().localizedName ?? "Mac"
                let data = try await self.requestData(
                    "/api/auth/app/claim",
                    method: "POST",
                    body: ["code": code, "deviceName": deviceName],
                    auth: false
                )
                let claim = try self.decoder.decode(ClaimResult.self, from: data)
                guard !claim.session.isEmpty else {
                    throw APIError.message("Chalk did not return a session. Try signing in again.")
                }
                self.session = claim.session
                self.usingDevSession = false
                ChalkSessionStore.saveSession(claim.session)
                self.phase = .starting
                NSApp.activate(ignoringOtherApps: true)
                await self.bootstrap(initial: true)
            } catch {
                self.authError = error.localizedDescription
                self.session = nil
                self.phase = .signedOut
            }
        }
    }

    private func failSignIn(_ message: String) {
        authError = message
        isSigningIn = false
        claimInFlight = false
        session = nil
        phase = .signedOut
    }

    func signOutLocal() {
        session = nil
        user = nil
        profile = nil
        authError = nil
        phase = .signedOut
        section = .chat
        showToday = false
        today = nil
        feedData = nil
        readerItemID = nil
        storyDocs = [:]
        storyErrors = [:]
        threads = []
        threadStates = [:]
        selectedThread = "general"
        modelListing = nil
        pushStatus = nil
        streamTasks.values.forEach { $0.cancel() }
        streamTasks = [:]
        streamTurnIds = [:]
        pollTasks.values.forEach { $0.cancel() }
        pollTasks = [:]
        todayPollTask?.cancel()
        feedPollTask?.cancel()
        buildPro.reset()
        if !usingDevSession {
            ChalkSessionStore.deleteSession()
        }
    }

    func logout() async {
        _ = try? await requestData("/api/logout", method: "POST", body: [:])
        signOutLocal()
    }

    // MARK: - Networking

    private var baseURLString: String {
        serverURL.hasSuffix("/") ? String(serverURL.dropLast()) : serverURL
    }

    private func url(for path: String) -> URL? {
        URL(string: baseURLString + path)
    }

    /// Chalk Build: apps, suggestions and usage. Shares this store's session and server.
    private(set) lazy var build: BuildStore = {
        let store = BuildStore { [unowned self] path, method, body in
            try await self.requestData(path, method: method, body: body)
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
        store.serverURLProvider = { [unowned self] in self.baseURLString }
        return store
    }()

    private func buildProURLRequest(_ path: String, method: String, body: Any?, timeout: TimeInterval) throws -> URLRequest {
        guard let url = url(for: path) else {
            throw BuildProError(status: 0, message: "The Chalk server URL is not valid.")
        }
        var request = URLRequest(url: url)
        request.httpMethod = method
        request.timeoutInterval = timeout
        request.setValue("application/json", forHTTPHeaderField: "Accept")
        request.setValue("no-store", forHTTPHeaderField: "Cache-Control")
        request.setValue(String(TimeZone.current.secondsFromGMT() / 60), forHTTPHeaderField: "X-Chalk-TZ-Offset")
        if let body {
            request.httpBody = try JSONSerialization.data(withJSONObject: body)
            request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        }
        if let session, !session.isEmpty {
            request.setValue("Bearer \(session)", forHTTPHeaderField: "Authorization")
        }
        return request
    }

    /// A Build Pro request. Unlike `requestData`, a failure keeps its HTTP status and the server's
    /// `code`, `resetsAt` and `holderTaskId`, so the screens can explain limits and offline agents.
    private func buildProRequest(_ path: String, method: String, body: Any?) async throws -> Data {
        let request = try buildProURLRequest(path, method: method, body: body, timeout: 50)
        let data: Data
        let response: URLResponse
        do {
            (data, response) = try await URLSession.shared.data(for: request)
        } catch let urlError as URLError {
            if urlError.code != .cancelled { isOnline = false }
            throw BuildProError.connection(urlError)
        } catch {
            isOnline = false
            throw BuildProError(status: 0, message: connectionMessage(error))
        }
        guard let http = response as? HTTPURLResponse else {
            isOnline = false
            throw BuildProError(status: 0, message: "Chalk did not answer.")
        }
        isOnline = true
        if http.statusCode == 401 {
            signOutLocal()
            throw BuildProError(status: 401, message: "Your session expired. Sign in again.")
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
                    var request = try self.buildProURLRequest(path, method: "GET", body: nil, timeout: 15 * 60)
                    request.setValue("application/x-ndjson, application/json", forHTTPHeaderField: "Accept")
                    let (bytes, response) = try await URLSession.shared.bytes(for: request)
                    guard let http = response as? HTTPURLResponse else {
                        throw BuildProError(status: 0, message: "Chalk did not answer.")
                    }
                    if http.statusCode == 401 {
                        self.signOutLocal()
                        throw BuildProError(status: 401, message: "Your session expired. Sign in again.")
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

    private func requestData(
        _ path: String,
        method: String = "GET",
        body: Any? = nil,
        auth: Bool = true,
        timeout: TimeInterval = 50
    ) async throws -> Data {
        guard let url = url(for: path) else {
            throw APIError.message("The Chalk server URL is not valid.")
        }
        var request = URLRequest(url: url)
        request.httpMethod = method
        request.timeoutInterval = timeout
        request.setValue("application/json", forHTTPHeaderField: "Accept")
        request.setValue("no-store", forHTTPHeaderField: "Cache-Control")
        request.setValue(String(TimeZone.current.secondsFromGMT() / 60), forHTTPHeaderField: "X-Chalk-TZ-Offset")
        if let body {
            request.httpBody = try JSONSerialization.data(withJSONObject: body)
            request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        }
        if auth, let session, !session.isEmpty {
            request.setValue("Bearer \(session)", forHTTPHeaderField: "Authorization")
        }

        let data: Data
        let response: URLResponse
        do {
            (data, response) = try await URLSession.shared.data(for: request)
        } catch let urlError as URLError where urlError.code == .cancelled {
            throw APIError.message("Request cancelled.")
        } catch {
            isOnline = false
            throw APIError.message(connectionMessage(error))
        }
        guard let http = response as? HTTPURLResponse else {
            isOnline = false
            throw APIError.message("Chalk did not answer.")
        }
        isOnline = true
        if http.statusCode == 401 {
            signOutLocal()
            throw APIError.message("Your session expired. Sign in again.")
        }
        guard (200..<300).contains(http.statusCode) else {
            if let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
               let message = object["error"] as? String,
               !message.isEmpty {
                throw APIError.message(message)
            }
            let text = String(data: data, encoding: .utf8) ?? ""
            throw APIError.message(text.isEmpty ? "Chalk returned HTTP \(http.statusCode)." : text)
        }
        return data
    }

    func todayRequest(_ path: String, _ method: String, _ body: Any?) async throws -> Data {
        try await requestData(path, method: method, body: body)
    }

    private func get<T: Decodable>(_ path: String) async throws -> T {
        let data = try await requestData(path)
        return try decoder.decode(T.self, from: data)
    }

    private func post<T: Decodable>(_ path: String, body: Any) async throws -> T {
        let data = try await requestData(path, method: "POST", body: body)
        return try decoder.decode(T.self, from: data)
    }

    private func connectionMessage(_ error: Error) -> String {
        if let urlError = error as? URLError {
            switch urlError.code {
            case .notConnectedToInternet: return "You're offline. Chalk will reconnect when the network is back."
            case .cannotConnectToHost, .cannotFindHost, .networkConnectionLost:
                return "Can't reach Chalk at \(serverURL). Check your connection and try again."
            case .timedOut: return "Chalk took too long to answer. Try again."
            default: return urlError.localizedDescription
            }
        }
        return error.localizedDescription
    }

    // MARK: - Navigation

    func selectSection(_ value: AppSection) {
        if value == .today {
            // Today is a popup over chat, not a place of its own.
            showToday = true
            if today == nil { Task { await loadToday() } }
            return
        }
        section = value
        switch value {
        case .today:
            break
        case .feed:
            if feedData == nil { Task { await loadFeed() } }
        case .chat:
            Task {
                await ensureThreadLoaded(selectedThread)
                await refreshActivity(thread: selectedThread)
            }
        case .apps:
            Task { await build.load(quiet: true) }
        case .build:
            Task { await buildPro.loadOverview(quiet: true) }
        case .settings:
            Task {
                if modelListing == nil { await loadModels() }
                await loadPushStatus()
            }
        }
    }

    func openSettings(section: String) {
        requestedSettingsSection = section
        selectSection(.settings)
    }

    func refreshCurrentSection() {
        switch section {
        case .today:
            Task { await loadToday(force: true) }
        case .feed:
            Task { await loadFeed(force: true) }
        case .chat:
            Task {
                await loadThread(selectedThread, quiet: false, force: true)
                await refreshActivity(thread: selectedThread)
            }
        case .apps:
            Task { await build.load(quiet: true) }
        case .build:
            Task { await buildPro.loadOverview(quiet: true) }
        case .settings:
            Task {
                await loadModels()
                await loadPushStatus()
            }
        }
    }

    /// Opens the Build thread in chat. `project` picks the project there; `prefill` is typed into
    /// the message box for the person and never sent.
    func openBuildThread(project: String = "", prefill: String = "") {
        section = .chat
        selectThread(Self.buildThreadID)
        if !project.isEmpty && project != buildProjectID {
            Task { await setBuildProject(project) }
        }
        if !prefill.isEmpty { composerPrefill = prefill }
    }

    /// Opens one Build task on the Build page (from a card in the Build thread).
    func openBuildTask(_ id: String) {
        guard !id.isEmpty else { return }
        buildPro.goHome()
        selectSection(.build)
        buildPro.open(task: id)
    }

    func setBuildProject(_ id: String) async {
        do {
            let data = try await requestData(
                "/api/threads/\(Self.buildThreadID)",
                method: "PATCH",
                body: ["project": id]
            )
            let response = try decoder.decode(ThreadCreateResponse.self, from: data)
            if let thread = response.thread, let index = threads.firstIndex(where: { $0.id == thread.id }) {
                threads[index] = thread
            }
        } catch {
            showToast(error.localizedDescription, tone: .error)
        }
    }

    func askInChat(_ prompt: String) {
        let clean = prompt.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !clean.isEmpty else { return }
        section = .chat
        if selectedThread != "general" {
            selectedThread = "general"
        }
        Task { @MainActor [weak self] in
            guard let self else { return }
            await self.ensureThreadLoaded("general")
            if self.state(for: "general").busy {
                self.showToast("Chalk is still working on the last message.", tone: .info)
                return
            }
            self.send(text: clean, images: [])
        }
    }

    func showToast(_ text: String, tone: ChalkToast.Tone = .info) {
        let value = ChalkToast(text: text, tone: tone)
        toast = value
        Task { @MainActor [weak self] in
            try? await Task.sleep(nanoseconds: 3_400_000_000)
            if self?.toast?.id == value.id { self?.toast = nil }
        }
    }

    // MARK: - Threads

    func loadThreads() async {
        do {
            let response: ThreadsResponse = try await get("/api/threads")
            threads = response.threads ?? []
            if !threads.contains(where: { $0.id == selectedThread }) {
                selectedThread = "general"
            }
            if !threads.contains(where: { $0.id == "general" }) {
                threads.insert(
                    ThreadMeta(id: "general", title: "Chalk", purpose: "Your main conversation", emoji: "", color: "mint", main: true, archived: false, createdAt: nil, updatedAt: nil, messageCount: nil, preview: nil),
                    at: 0
                )
            }
        } catch {
            if threads.isEmpty {
                threads = [
                    ThreadMeta(id: "general", title: "Chalk", purpose: "Your main conversation", emoji: "", color: "mint", main: true, archived: false, createdAt: nil, updatedAt: nil, messageCount: nil, preview: nil)
                ]
            }
        }
    }

    func ensureThreadLoaded(_ id: String) async {
        if let state = threadStates[id], state.loaded { return }
        await loadThread(id, quiet: false)
    }

    func selectThread(_ id: String) {
        guard id != selectedThread else { return }
        selectedThread = id
        Task { @MainActor [weak self] in
            guard let self else { return }
            let existing = self.state(for: id)
            if !existing.busy || self.streamTurnIds[id] == nil {
                await self.loadThread(id, quiet: false, force: existing.busy == false)
            }
            await self.refreshActivity(thread: id)
        }
    }

    func loadThread(_ id: String, quiet: Bool = false, force: Bool = false) async {
        if streamTurnIds[id] != nil && !force { return }
        if !quiet {
            mutateState(id) { $0.loading = true }
        }
        defer {
            if !quiet { mutateState(id) { $0.loading = false } }
        }
        do {
            let data = try await requestData(
                "/api/thread?thread=\(queryEncoded(id))&limit=120"
            )
            let response = try decoder.decode(ThreadResponse.self, from: data)
            chatError = nil
            let fetched = response.messages ?? []
            if fetched.isEmpty && id == selectedThread {
                // A brand-new thread legitimately has no history.
            }
            var active = response.activeTurn
            if active == nil, streamTurnIds[id] != nil {
                active = ActiveTurn(id: streamTurnIds[id]!, startedAt: nil, status: ActivityStatus(label: "Thinking", phase: "thinking", updatedAt: nil))
            }
            mutateState(id) { state in
                state.messages = fetched
                state.loaded = true
                state.didError = false
                state.loadedAt = Int(Date().timeIntervalSince1970)
                state.lastMessageId = fetched.last(where: { $0.role != "divider" })?.id ?? ""
                if let active {
                    state.busy = true
                    state.activeTurnId = active.id
                    state.activity = active.status?.label?.isEmpty == false ? active.status?.label : "Thinking"
                } else if self.streamTurnIds[id] == nil {
                    state.busy = false
                    state.activeTurnId = nil
                    state.activity = nil
                }
            }
            if let active, streamTurnIds[id] == nil {
                startPolling(id, turn: active.id)
            }
            if let thread = response.thread {
                if let index = threads.firstIndex(where: { $0.id == thread.id }) {
                    threads[index] = thread
                }
            }
            if response.activeTurn == nil, streamTurnIds[id] == nil, threadStates[id]?.busy == true {
                mutateState(id) { $0.busy = false; $0.activity = nil; $0.activeTurnId = nil }
            }
        } catch {
            if !quiet {
                chatError = error.localizedDescription
            }
        }
    }

    func refreshActivity(thread: String) async {
        guard session != nil else { return }
        do {
            let response: ActivityResponse = try await get("/api/activity?thread=\(queryEncoded(thread))")
            let active = response.activeTurn
            let previousLast = state(for: thread).lastMessageId
            let streaming = streamTurnIds[thread] != nil
            mutateState(thread) { state in
                if let active {
                    state.busy = true
                    state.activeTurnId = active.id
                    let label = active.status?.label ?? "Thinking"
                    state.activity = label.isEmpty ? "Thinking" : label
                } else if !streaming {
                    state.busy = false
                    state.activeTurnId = nil
                    state.activity = nil
                }
                if let last = response.lastMessage?.id, !last.isEmpty {
                    state.lastMessageId = last
                }
            }
            if let active {
                if streamTurnIds[thread] == nil {
                    startPolling(thread, turn: active.id)
                }
            } else if streamTurnIds[thread] == nil {
                pollTasks[thread]?.cancel()
                pollTasks[thread] = nil
                let last = response.lastMessage?.id ?? ""
                if !last.isEmpty, !previousLast.isEmpty, last != previousLast {
                    await loadThread(thread, quiet: true, force: true)
                }
            }
        } catch {
            if !isOnline { return }
        }
    }

    func createThread(title: String, purpose: String, color: ChalkAccent) async -> ThreadMeta? {
        do {
            let data = try await requestData(
                "/api/threads",
                method: "POST",
                body: ["title": title, "purpose": purpose, "emoji": "", "color": color.rawValue]
            )
            let response = try decoder.decode(ThreadCreateResponse.self, from: data)
            await loadThreads()
            guard let thread = response.thread else { return nil }
            selectedThread = thread.id
            await loadThread(thread.id, force: true)
            showToast("Thread created", tone: .success)
            return thread
        } catch {
            showToast(error.localizedDescription, tone: .error)
            return nil
        }
    }

    func updateThread(_ id: String, title: String, purpose: String, color: ChalkAccent) async -> Bool {
        do {
            let data = try await requestData(
                "/api/threads/\(queryEncoded(id))",
                method: "PATCH",
                body: ["title": title, "purpose": purpose, "emoji": "", "color": color.rawValue]
            )
            let response = try decoder.decode(ThreadCreateResponse.self, from: data)
            if let thread = response.thread,
               let index = threads.firstIndex(where: { $0.id == id }) {
                threads[index] = thread
            }
            showToast("Thread updated", tone: .success)
            return true
        } catch {
            showToast(error.localizedDescription, tone: .error)
            return false
        }
    }

    func archiveThread(_ id: String) async {
        guard id != "general" else { return }
        do {
            _ = try await requestData("/api/threads/\(queryEncoded(id))", method: "DELETE", body: nil)
            if selectedThread == id {
                selectedThread = "general"
                await loadThread("general", force: true)
            }
            await loadThreads()
            showToast("Thread archived", tone: .info)
        } catch {
            showToast(error.localizedDescription, tone: .error)
        }
    }

    func newTopic() async {
        let thread = selectedThread
        if state(for: thread).busy {
            showToast("Let Chalk finish this reply first.", tone: .info)
            return
        }
        do {
            let response: ContextResetResponse = try await post(
                "/api/thread/context",
                body: ["thread": thread, "title": "New topic"]
            )
            let title = response.title?.isEmpty == false ? response.title! : "New topic"
            mutateState(thread) { state in
                state.messages.append(
                    ChatMessage(
                        id: "local_divider_\(UUID().uuidString)",
                        role: "divider",
                        content: title,
                        at: Int(Date().timeIntervalSince1970)
                    )
                )
            }
            await loadThreads()
            showToast("Fresh context started", tone: .success)
        } catch {
            showToast(error.localizedDescription, tone: .error)
        }
    }

    // MARK: - Chat sending and streaming

    func send(text: String, images: [PendingImage], voice: Bool = false) {
        let clean = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !clean.isEmpty || !images.isEmpty else { return }
        guard images.count <= 4 else {
            showToast("You can attach up to 4 images to one message.", tone: .info)
            return
        }

        let thread = selectedThread
        if !state(for: thread).loaded {
            Task { @MainActor [weak self] in
                guard let self else { return }
                await self.ensureThreadLoaded(thread)
                guard self.state(for: thread).loaded else {
                    self.chatError = "Could not open that conversation."
                    self.showToast("Could not open that conversation.", tone: .error)
                    return
                }
                if self.selectedThread == thread {
                    self.send(text: text, images: images, voice: voice)
                }
            }
            return
        }
        if state(for: thread).busy {
            showToast("Chalk is still working on the last message.", tone: .info)
            return
        }

        let now = Int(Date().timeIntervalSince1970)
        let localUser = ChatMessage(
            id: "local_user_\(UUID().uuidString)",
            role: "user",
            content: clean,
            at: now,
            images: images.map { StoredImage(mime: $0.mime, data: $0.data, name: $0.name) }
        )
        mutateState(thread) { state in
            state.messages.append(localUser)
            state.busy = true
            state.activity = "Thinking"
            state.activeTurnId = nil
            state.loaded = true
        }
        chatError = nil

        let turnId = "turn_" + UUID().uuidString.replacingOccurrences(of: "-", with: "").lowercased()
        let payload: [String: Any] = [
            "message": clean,
            "thread": thread,
            "images": images.map { ["mime": $0.mime, "data": $0.data, "name": $0.name] },
            "turnId": turnId,
            "voice": voice,
        ]

        Task { @MainActor [weak self] in
            guard let self else { return }
            do {
                let data = try await self.requestData("/api/chat", method: "POST", body: payload)
                let started = try self.decoder.decode(ChatStart.self, from: data)
                let id = started.turnId.isEmpty ? turnId : started.turnId
                self.mutateState(thread) { $0.activeTurnId = id }
                self.attachStream(turnId: id, thread: thread)
            } catch {
                self.mutateState(thread) { state in
                    state.busy = false
                    state.activity = nil
                    state.activeTurnId = nil
                    state.messages.removeAll { $0.id == localUser.id }
                }
                self.chatError = error.localizedDescription
                self.showToast(error.localizedDescription, tone: .error)
                await self.refreshActivity(thread: thread)
            }
        }
    }

    private func attachStream(turnId: String, thread: String) {
        guard streamTurnIds[thread] != turnId else { return }
        streamTurnIds[thread] = turnId
        mutateState(thread) { state in
            if !state.busy {
                state.busy = true
                state.activity = "Thinking"
            }
            state.activeTurnId = turnId
        }
        let task = Task { @MainActor [weak self] in
            guard let self else { return }
            await self.streamTurn(turnId: turnId, thread: thread)
            if self.streamTurnIds[thread] == turnId {
                self.streamTurnIds[thread] = nil
            }
            self.streamTasks[thread] = nil
        }
        streamTasks[thread] = task
    }

    private func streamTurn(turnId: String, thread: String) async {
        guard let url = url(for: "/api/chat/turn/\(queryEncoded(turnId))?offset=0") else {
            await recoverTurn(turnId: turnId, thread: thread)
            return
        }
        var request = URLRequest(url: url)
        request.timeoutInterval = 300
        request.setValue("application/json", forHTTPHeaderField: "Accept")
        if let session, !session.isEmpty {
            request.setValue("Bearer \(session)", forHTTPHeaderField: "Authorization")
        }

        var sawDone = false
        do {
            let (bytes, response) = try await URLSession.shared.bytes(for: request)
            guard let http = response as? HTTPURLResponse, (200..<300).contains(http.statusCode) else {
                await recoverTurn(turnId: turnId, thread: thread)
                return
            }
            isOnline = true
            for try await line in bytes.lines {
                if Task.isCancelled { return }
                guard !line.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty,
                      let data = line.data(using: .utf8),
                      let event = try? decoder.decode(StreamEvent.self, from: data) else { continue }
                if event.type == "done" { sawDone = true }
                applyStreamEvent(event, thread: thread, turnId: turnId)
            }
        } catch {
            if Task.isCancelled { return }
            if !isOnline {
                showToast("Lost the connection to that reply. Chalk will keep working on the server.", tone: .error)
            }
            await recoverTurn(turnId: turnId, thread: thread)
            return
        }

        if Task.isCancelled { return }
        if !sawDone {
            await recoverTurn(turnId: turnId, thread: thread)
            return
        }
        await finishStream(thread: thread, turnId: turnId)
    }

    private func applyStreamEvent(_ event: StreamEvent, thread: String, turnId: String) {
        guard let type = event.type else { return }
        let assistantId = "local_asst_\(turnId)"
        let now = Int(Date().timeIntervalSince1970)

        mutateState(thread) { state in
            func assistantIndex() -> Int {
                if let index = state.messages.firstIndex(where: { $0.id == assistantId }) {
                    return index
                }
                state.messages.append(
                    ChatMessage(
                        id: assistantId,
                        role: "assistant",
                        content: "",
                        at: now,
                        segments: []
                    )
                )
                return state.messages.count - 1
            }

            switch type {
            case "start":
                if state.activity == nil { state.activity = "Thinking" }
            case "notice":
                if let text = event.text, !text.isEmpty { state.activity = text }
            case "thinking":
                break
            case "tool":
                let label = event.label?.isEmpty == false ? event.label! : "Working"
                state.activity = label
                if let detail = event.detail, !detail.isEmpty, event.state == "done" {
                    state.activity = label
                }
            case "content":
                let text = event.text ?? ""
                guard !text.isEmpty else { break }
                let index = assistantIndex()
                var message = state.messages[index]
                message.content += text
                var segments = message.segments ?? []
                if let last = segments.indices.last, segments[last].type == "text" {
                    segments[last].text = (segments[last].text ?? "") + text
                } else {
                    segments.append(ChatSegment(type: "text", text: text, panel: nil))
                }
                message.segments = segments
                state.messages[index] = message
                spokenTextHandler?(thread, text)
            case "panel":
                guard let panel = event.panel else { break }
                let index = assistantIndex()
                var message = state.messages[index]
                var segments = message.segments ?? []
                segments.append(ChatSegment(type: "panel", text: nil, panel: panel))
                message.segments = segments
                state.messages[index] = message
            case "divider":
                let title = event.title?.isEmpty == false ? event.title! : "New topic"
                state.messages.append(
                    ChatMessage(id: "local_divider_\(UUID().uuidString)", role: "divider", content: title, at: now)
                )
            case "sources":
                guard let items = event.items, !items.isEmpty else { break }
                let index = assistantIndex()
                var message = state.messages[index]
                var actions = message.actions ?? []
                actions.append(ChatAction(type: "sources", items: items))
                message.actions = actions
                state.messages[index] = message
            case "ask":
                guard let question = event.question, !question.isEmpty else { break }
                let index = assistantIndex()
                var message = state.messages[index]
                var actions = message.actions ?? []
                actions.append(ChatAction(type: "ask", question: question, options: event.options ?? []))
                message.actions = actions
                state.messages[index] = message
            case "error":
                let text = event.error?.isEmpty == false ? event.error! : "Chalk's reply ended early."
                let index = assistantIndex()
                var message = state.messages[index]
                if message.content.isEmpty {
                    message.content = text
                } else {
                    message.content += "\n\n" + text
                }
                if var segments = message.segments, !segments.isEmpty {
                    if let last = segments.indices.last, segments[last].type == "text" {
                        segments[last].text = (segments[last].text ?? "") + "\n\n" + text
                    } else {
                        segments.append(ChatSegment(type: "text", text: text, panel: nil))
                    }
                    message.segments = segments
                }
                state.messages[index] = message
                state.didError = true
                state.activity = nil
                chatError = text
            case "done":
                state.activity = nil
            default:
                break
            }
        }
    }

    /// A call ended: leave "Call · 4:12" in the conversation and reload it so the spoken turns show.
    func callEnded(thread: String, seconds: Int) async {
        _ = try? await requestData("/api/call/end", method: "POST", body: ["thread": thread, "seconds": seconds])
        await loadThread(thread, quiet: true, force: true)
    }

    /// Stop the reply in `thread` (a call being interrupted or hung up), without touching the
    /// visible conversation the way the chat's Stop button does.
    func stopTurn(thread: String) async {
        guard let turn = state(for: thread).activeTurnId ?? streamTurnIds[thread] else { return }
        streamTasks[thread]?.cancel()
        streamTasks[thread] = nil
        streamTurnIds[thread] = nil
        pollTasks[thread]?.cancel()
        pollTasks[thread] = nil
        _ = try? await requestData("/api/chat/stop", method: "POST", body: ["turn": turn])
        try? await Task.sleep(nanoseconds: 550_000_000)
        await loadThread(thread, quiet: true, force: true)
        mutateState(thread) { state in
            state.busy = false
            state.activity = nil
            state.activeTurnId = nil
        }
    }

    private func finishStream(thread: String, turnId: String) async {
        defer { turnFinishedHandler?(thread) }
        streamTurnIds[thread] = nil
        let errored = state(for: thread).didError
        mutateState(thread) { state in
            state.busy = false
            state.activity = nil
            state.activeTurnId = nil
        }
        if errored {
            mutateState(thread) { $0.didError = false }
            await refreshActivity(thread: thread)
            await loadThreads()
            return
        }
        await loadThread(thread, quiet: true, force: true)
        await refreshActivity(thread: thread)
        await loadThreads()
    }

    private func recoverTurn(turnId: String, thread: String) async {
        guard session != nil else { return }
        mutateState(thread) { state in
            state.busy = true
            state.activity = "Reconnecting"
        }
        for _ in 0..<150 {
            if Task.isCancelled { return }
            try? await Task.sleep(nanoseconds: 1_200_000_000)
            if Task.isCancelled { return }
            do {
                let activity: ActivityResponse = try await get("/api/activity?thread=\(queryEncoded(thread))")
                if activity.activeTurn == nil {
                    streamTurnIds[thread] = nil
                    await finishStream(thread: thread, turnId: turnId)
                    return
                }
                await loadThread(thread, quiet: true, force: true)
            } catch {
                if !isOnline { return }
            }
        }
        streamTurnIds[thread] = nil
        mutateState(thread) { $0.busy = false; $0.activity = nil }
    }

    private func startPolling(_ thread: String, turn: String) {
        guard pollTasks[thread] == nil, streamTurnIds[thread] == nil else { return }
        let task = Task { @MainActor [weak self] in
            guard let self else { return }
            defer { self.pollTasks[thread] = nil }
            for _ in 0..<240 {
                if Task.isCancelled { return }
                try? await Task.sleep(nanoseconds: 1_300_000_000)
                if Task.isCancelled { return }
                do {
                    let data = try await self.requestData("/api/thread?thread=\(self.queryEncoded(thread))&limit=120")
                    let response = try self.decoder.decode(ThreadResponse.self, from: data)
                    self.mutateState(thread) { state in
                        state.messages = response.messages ?? state.messages
                        state.loaded = true
                        if let active = response.activeTurn {
                            state.busy = true
                            state.activeTurnId = active.id
                            state.activity = active.status?.label ?? "Thinking"
                        } else {
                            state.busy = false
                            state.activeTurnId = nil
                            state.activity = nil
                        }
                    }
                    if response.activeTurn == nil {
                        await self.loadThreads()
                        return
                    }
                } catch {
                    if !self.isOnline { return }
                }
            }
        }
        pollTasks[thread] = task
    }

    func stopReply() {
        let thread = selectedThread
        guard let turn = state(for: thread).activeTurnId ?? streamTurnIds[thread] else { return }
        mutateState(thread) { $0.activity = "Stopping" }
        streamTasks[thread]?.cancel()
        streamTasks[thread] = nil
        streamTurnIds[thread] = nil
        pollTasks[thread]?.cancel()
        pollTasks[thread] = nil
        Task { @MainActor [weak self] in
            guard let self else { return }
            _ = try? await self.requestData("/api/chat/stop", method: "POST", body: ["turn": turn])
            try? await Task.sleep(nanoseconds: 650_000_000)
            await self.loadThread(thread, quiet: false, force: true)
            self.mutateState(thread) { state in
                state.busy = false
                state.activity = nil
                state.activeTurnId = nil
            }
        }
    }

    // MARK: - Today

    func loadToday(quiet: Bool = false, force: Bool = false) async {
        guard user != nil else { return }
        do {
            let value: TodayData = try await get("/api/today")
            today = value
            todayError = nil
            let status = value.view?.status ?? ""
            if value.ready == true || status == "ready" || status == "failed" {
                todayPollTask?.cancel()
                todayPollTask = nil
            } else {
                startTodayPolling()
            }
        } catch {
            if !quiet {
                todayError = error.localizedDescription
            }
        }
    }

    func refreshToday() async {
        guard !refreshingToday else { return }
        refreshingToday = true
        defer { refreshingToday = false }
        if var value = today {
            value.view?.status = "generating"
            today = value
        }
        do {
            _ = try await requestData("/api/today/refresh", method: "POST", body: [:])
            showToast("Chalk is preparing a fresh briefing", tone: .info)
            startTodayPolling()
        } catch {
            showToast(error.localizedDescription, tone: .error)
            if var value = today {
                value.view?.status = "preparing"
                today = value
            }
        }
    }

    private func startTodayPolling() {
        guard todayPollTask == nil else { return }
        todayPollTask = Task { @MainActor [weak self] in
            guard let self else { return }
            defer { self.todayPollTask = nil }
            for _ in 0..<45 {
                if Task.isCancelled { return }
                try? await Task.sleep(nanoseconds: 4_000_000_000)
                if Task.isCancelled { return }
                do {
                    let value: TodayData = try await self.get("/api/today")
                    self.today = value
                    let status = value.view?.status ?? ""
                    if value.ready == true || status == "ready" || status == "failed" {
                        return
                    }
                } catch {
                    if !self.isOnline { return }
                }
            }
        }
    }

    // MARK: - Feed

    func loadFeed(quiet: Bool = false, force: Bool = false) async {
        guard user != nil else { return }
        do {
            let value: FeedData = try await get("/api/feed")
            feedData = value
            feedError = nil
            if value.feed?.status == "refreshing" {
                startFeedPolling()
            }
        } catch {
            if !quiet {
                feedError = error.localizedDescription
            }
        }
    }

    func refreshFeed() async {
        guard !refreshingFeed else { return }
        refreshingFeed = true
        if var value = feedData {
            value.feed?.status = "refreshing"
            feedData = value
        }
        do {
            let data = try await requestData("/api/feed/refresh", method: "POST", body: [:])
            let reply = try? decoder.decode(FeedRefreshResponse.self, from: data)
            if reply?.status == "ready" {
                // The server only rebuilds a feed that is stale; a fresh one is returned as is.
                refreshingFeed = false
                await loadFeed(quiet: true)
                showToast(reply?.message ?? "Your feed is already up to date.", tone: .info)
            } else {
                showToast("Finding fresh stories", tone: .info)
                startFeedPolling()
            }
        } catch {
            refreshingFeed = false
            await loadFeed(quiet: true)
            showToast(error.localizedDescription, tone: .error)
        }
    }

    /// A thumb on a story. Tapping the thumb you already gave takes it back. The change shows at
    /// once and is rolled back if the server doesn't take it.
    func voteFeedItem(_ id: String, _ vote: String) {
        guard let current = feedData?.feed?.items?.first(where: { $0.id == id }) else { return }
        let prior = current.vote ?? ""
        let next = prior == vote ? "none" : vote
        setFeedVote(id, next == "none" ? "" : next)
        Task { @MainActor in
            do {
                _ = try await requestData("/api/feed/items/\(id)/vote", method: "POST", body: ["vote": next])
            } catch {
                setFeedVote(id, prior)
                showToast(error.localizedDescription, tone: .error)
            }
        }
    }

    private func setFeedVote(_ id: String, _ vote: String) {
        guard var data = feedData, var items = data.feed?.items,
              let index = items.firstIndex(where: { $0.id == id }) else { return }
        items[index].vote = vote
        data.feed?.items = items
        feedData = data
    }

    func openStory(_ id: String) {
        readerItemID = id
        Task { await loadStory(id) }
    }

    func closeStory() {
        readerItemID = nil
    }

    func loadStory(_ id: String, force: Bool = false) async {
        if storyDocs[id] != nil && !force { return }
        guard !storyLoading.contains(id) else { return }
        storyLoading.insert(id)
        storyErrors[id] = nil
        defer { storyLoading.remove(id) }
        do {
            let response: StoryResponse = try await get("/api/feed/items/\(id)/story")
            if let story = response.story { storyDocs[id] = story }
            if let item = response.item, var data = feedData, var items = data.feed?.items,
               let index = items.firstIndex(where: { $0.id == id }) {
                items[index] = item
                data.feed?.items = items
                feedData = data
            }
        } catch {
            storyErrors[id] = error.localizedDescription
        }
    }

    func refreshDaily() async {
        do {
            async let todayRefresh: Data = requestData("/api/today/refresh", method: "POST", body: [:])
            async let feedRefresh: Data = requestData("/api/feed/refresh", method: "POST", body: [:])
            _ = try await (todayRefresh, feedRefresh)
            if var value = today { value.view?.status = "generating"; today = value }
            if var value = feedData { value.feed?.status = "refreshing"; feedData = value }
            startTodayPolling()
            startFeedPolling()
            showToast("A fresh briefing and feed are on the way", tone: .success)
        } catch {
            showToast(error.localizedDescription, tone: .error)
        }
    }

    private func startFeedPolling() {
        guard feedPollTask == nil else { return }
        feedPollTask = Task { @MainActor [weak self] in
            guard let self else { return }
            defer { self.feedPollTask = nil }
            for _ in 0..<45 {
                if Task.isCancelled { return }
                try? await Task.sleep(nanoseconds: 4_500_000_000)
                if Task.isCancelled { return }
                do {
                    let value: FeedData = try await self.get("/api/feed")
                    self.feedData = value
                    if value.feed?.status != "refreshing" {
                        self.refreshingFeed = false
                        return
                    }
                } catch {
                    if !self.isOnline { return }
                }
            }
        }
    }

    // MARK: - Settings data

    func saveSettings(_ patch: [String: Any]) async -> Bool {
        guard !patch.isEmpty else { return true }
        do {
            let data = try await requestData("/api/settings", method: "PATCH", body: patch)
            if let response = try? decoder.decode(SettingsResponse.self, from: data),
               let value = response.settings {
                settings = value
            }
            await reloadBootstrapAfterSettings()
            return true
        } catch {
            showToast(error.localizedDescription, tone: .error)
            return false
        }
    }

    func saveCalendarFeed(_ url: String) async -> Bool {
        do {
            let data = try await requestData(
                "/api/calendar/feed",
                method: "POST",
                body: ["url": url, "sync": !url.isEmpty]
            )
            if let response = try? decoder.decode(CalendarFeedResponse.self, from: data) {
                if let feed = response.feed { life = feed }
                if let count = response.synced {
                    showToast(url.isEmpty ? "Calendar feed removed" : "Calendar synced (\(count) events)", tone: .success)
                } else {
                    showToast("Calendar feed saved", tone: .success)
                }
            } else {
                showToast("Calendar feed saved", tone: .success)
            }
            await loadToday(quiet: true)
            return true
        } catch {
            showToast(error.localizedDescription, tone: .error)
            return false
        }
    }

    func exportCalendar() async {
        do {
            let data = try await requestData("/api/calendar/export.ics")
            let panel = NSSavePanel()
            panel.nameFieldStringValue = "chalk-calendar.ics"
            panel.title = "Export Chalk calendar"
            if let type = UTType(filenameExtension: "ics") {
                panel.allowedContentTypes = [type]
            }
            guard panel.runModal() == .OK, let url = panel.url else { return }
            try data.write(to: url, options: .atomic)
            showToast("Calendar exported", tone: .success)
        } catch {
            showToast(error.localizedDescription, tone: .error)
        }
    }

    func loadMemory(thread: String) async throws -> MemoryFile {
        let data = try await requestData("/api/memory-file?thread=\(queryEncoded(thread))")
        return try decoder.decode(MemoryFile.self, from: data)
    }

    func saveMemory(content: String, thread: String) async throws -> MemoryFile {
        let data = try await requestData(
            "/api/memory-file",
            method: "POST",
            body: ["content": content, "thread": thread]
        )
        return try decoder.decode(MemoryFile.self, from: data)
    }

    // MARK: - Models

    func loadModels(quiet: Bool = false) async {
        guard session != nil else { return }
        if !quiet { modelLoading = true }
        defer { if !quiet { modelLoading = false } }
        do {
            let value: ModelListing = try await get("/api/models")
            modelListing = value
            modelError = nil
        } catch {
            if !quiet { modelError = error.localizedDescription }
        }
    }

    func selectProvider(_ provider: String) async {
        do {
            let value: ModelListing = try await post("/api/models/provider", body: ["provider": provider])
            modelListing = value
            modelError = nil
            showToast("Model engine switched", tone: .success)
        } catch {
            showToast(error.localizedDescription, tone: .error)
        }
    }

    func selectModel(_ model: String) async {
        do {
            let value: ModelListing = try await post("/api/models/select", body: ["model": model])
            modelListing = value
            modelError = nil
            showToast("Model selected", tone: .success)
        } catch {
            showToast(error.localizedDescription, tone: .error)
        }
    }

    func installModel(_ model: String) async {
        do {
            let value: ModelListing = try await post("/api/models/install", body: ["model": model])
            modelListing = value
            modelError = nil
            showToast("Model download started", tone: .success)
        } catch {
            showToast(error.localizedDescription, tone: .error)
        }
    }

    func loadPushStatus() async {
        guard session != nil else { return }
        do {
            let value: PushStatus = try await get("/api/push/status")
            pushStatus = value
            pushError = nil
        } catch {
            pushError = error.localizedDescription
        }
    }

    // MARK: - Images

    func prepareImage(from url: URL) throws -> PendingImage {
        guard let image = NSImage(contentsOf: url) else {
            throw APIError.message("That image could not be read. Try a JPEG or PNG.")
        }
        guard let cgImage = image.cgImage(forProposedRect: nil, context: nil, hints: nil) else {
            throw APIError.message("That image could not be read.")
        }
        let maxEdge: CGFloat = 1600
        let sourceWidth = CGFloat(cgImage.width)
        let sourceHeight = CGFloat(cgImage.height)
        guard sourceWidth > 0, sourceHeight > 0 else {
            throw APIError.message("That image is empty.")
        }
        let scale = min(1, maxEdge / max(sourceWidth, sourceHeight))
        let width = max(1, Int((sourceWidth * scale).rounded()))
        let height = max(1, Int((sourceHeight * scale).rounded()))
        let colorSpace = CGColorSpaceCreateDeviceRGB()
        guard let context = CGContext(
            data: nil,
            width: width,
            height: height,
            bitsPerComponent: 8,
            bytesPerRow: 0,
            space: colorSpace,
            bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
        ) else {
            throw APIError.message("That image could not be prepared.")
        }
        context.setFillColor(NSColor.white.cgColor)
        context.fill(CGRect(x: 0, y: 0, width: width, height: height))
        context.draw(cgImage, in: CGRect(x: 0, y: 0, width: width, height: height))
        guard let scaled = context.makeImage() else {
            throw APIError.message("That image could not be prepared.")
        }
        let rep = NSBitmapImageRep(cgImage: scaled)
        guard let jpeg = rep.representation(using: .jpeg, properties: [.compressionFactor: 0.86]) else {
            throw APIError.message("That image could not be prepared.")
        }
        guard jpeg.count < 2_900_000 else {
            throw APIError.message("That image is still too large after resizing.")
        }
        let preview = NSImage(cgImage: scaled, size: NSSize(width: width, height: height))
        let name = url.deletingPathExtension().lastPathComponent
        return PendingImage(
            mime: "image/jpeg",
            data: jpeg.base64EncodedString(),
            name: name.isEmpty ? "Image" : name,
            image: preview
        )
    }

    // MARK: - Helpers

    private func queryEncoded(_ value: String) -> String {
        let allowed = CharacterSet.alphanumerics.union(CharacterSet(charactersIn: "-._~"))
        return value.addingPercentEncoding(withAllowedCharacters: allowed) ?? value
    }
}

private final class AuthPresenter: NSObject, ASWebAuthenticationPresentationContextProviding {
    weak var window: NSWindow?

    init(window: NSWindow?) {
        self.window = window
    }

    func presentationAnchor(for session: ASWebAuthenticationSession) -> ASPresentationAnchor {
        if let window { return window }
        return NSApp.windows.first ?? NSWindow()
    }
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
    /// Seconds on the server's clock right now, from the snapshot in the last /api/today.
    func serverSeconds(at date: Date = Date()) -> Double {
        (today?.live?.serverNow ?? Date().timeIntervalSince1970) + date.timeIntervalSince(todayLoadedAt)
    }

    /// Sends a change and reloads Today so every card is true again. Returns whether it worked.
    @discardableResult
    func todayAction(_ path: String, method: String = "POST", body: [String: Any] = [:]) async -> Bool {
        do {
            _ = try await requestDataForToday(path, method: method, body: body)
            await loadToday(quiet: true)
            return true
        } catch {
            showToast(error.localizedDescription, tone: .error)
            await loadToday(quiet: true)
            return false
        }
    }

    func toggleTask(_ id: String, done: Bool) async {
        await todayAction("/api/calendar/\(id)", method: "PATCH", body: ["completed": done])
    }

    func toggleSubtask(event: String, subtask: String) async {
        await todayAction("/api/events/\(event)/subtasks/\(subtask)", method: "PATCH")
    }

    func saveEvent(_ id: String, fields: [String: Any]) async -> String? {
        do {
            _ = try await requestDataForToday("/api/calendar/\(id)", method: "PATCH", body: fields)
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
            let data = try await requestDataForToday("/api/memory/entries?thread=all", method: "GET", body: nil)
            return try JSONDecoder().decode(MemoryEntriesResponse.self, from: data).entries ?? []
        } catch {
            showToast(error.localizedDescription, tone: .error)
            return []
        }
    }

    func correctMemory(_ id: String, text: String) async -> Bool {
        let ok = await todayAction("/api/memory/entries/\(id)", method: "PATCH", body: ["text": text])
        if ok { showToast("Corrected", tone: .success) }
        return ok
    }

    func forgetMemory(_ id: String) async -> Bool {
        let ok = await todayAction("/api/memory/entries/\(id)", method: "DELETE")
        if ok { showToast("Forgotten", tone: .success) }
        return ok
    }

    /// The same request path every other call uses, exposed to this extension.
    fileprivate func requestDataForToday(_ path: String, method: String, body: Any?) async throws -> Data {
        try await todayRequest(path, method, body)
    }
}
