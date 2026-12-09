import AppKit
import Foundation

// Set Build Pro up on this Mac without a Terminal.
//
// The Mac app carries the Chalk Desktop Agent and the OpenCode engine in Contents/Helpers. Setting
// up copies them to a stable folder (the app can be moved or updated without breaking the login
// service), pairs this Mac with the signed-in account, lets the agent look in one folder the person
// picks, switches on the login service, and waits until Chalk sees the Mac online.

struct LocalAgentError: LocalizedError {
    let message: String
    var errorDescription: String? { message }
}

@MainActor
final class BPLocalAgent: ObservableObject {
    static let shared = BPLocalAgent()

    /// What the setup is doing right now, in plain words; nil when idle.
    @Published private(set) var stage: String?
    @Published private(set) var busy = false

    private let fm = FileManager.default

    // MARK: - Where things live

    private var home: URL { fm.homeDirectoryForCurrentUser }
    private var bundledHelpers: URL { Bundle.main.bundleURL.appendingPathComponent("Contents/Helpers", isDirectory: true) }
    /// The agent and OpenCode live here, outside the app, so the login service keeps working when the
    /// app is moved, replaced or run from a disk image.
    private var installDir: URL {
        home.appendingPathComponent("Library/Application Support/Chalk/Agent", isDirectory: true)
    }
    private var agentExe: URL { installDir.appendingPathComponent("chalk-agent") }
    private var devDir: URL { home.appendingPathComponent(".chalk/build-pro", isDirectory: true) }
    private var credentialsURL: URL { devDir.appendingPathComponent("credentials.json") }
    private var servicePlist: URL {
        home.appendingPathComponent("Library/LaunchAgents/app.vortice.chalk-agent.plist")
    }

    /// This build of Chalk carries the helpers (a debug build usually doesn't).
    var isAvailable: Bool {
        fm.isExecutableFile(atPath: bundledHelpers.appendingPathComponent("chalk-agent").path)
    }

    /// This Mac already has a pairing on disk.
    var isPairedHere: Bool { pairedDeviceID != nil }

    /// The id Chalk gave this Mac when it was paired, if it has been.
    var pairedDeviceID: String? {
        guard let data = try? Data(contentsOf: credentialsURL),
              let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let id = object["deviceId"] as? String, !id.isEmpty else { return nil }
        return id
    }

    var serviceInstalled: Bool { fm.fileExists(atPath: servicePlist.path) }

    // MARK: - Developer tools

    /// git comes with Apple's command line tools (or Homebrew). Without it Chalk can't read a project.
    var hasGit: Bool {
        if fm.isExecutableFile(atPath: "/opt/homebrew/bin/git") || fm.isExecutableFile(atPath: "/usr/local/bin/git") {
            return true
        }
        // /usr/bin/git is a stub that opens the installer until the tools are installed.
        let result = Self.runSync("/usr/bin/xcode-select", ["-p"])
        return result.status == 0
    }

    func installDeveloperTools() {
        _ = Self.runSync("/usr/bin/xcode-select", ["--install"])
    }

    // MARK: - Installing the helpers

    private struct Manifest: Codable, Equatable {
        var agent: String?
        var agentSha256: String?
        var opencode: String?
    }

    private func readManifest(_ url: URL) -> Manifest? {
        guard let data = try? Data(contentsOf: url) else { return nil }
        return try? JSONDecoder().decode(Manifest.self, from: data)
    }

    private var isAppleSilicon: Bool {
        var value: Int32 = 0
        var size = MemoryLayout<Int32>.size
        if sysctlbyname("hw.optional.arm64", &value, &size, nil, 0) == 0 { return value == 1 }
        return false
    }

    /// True when the copies in Application Support are the ones this app carries.
    private var helpersCurrent: Bool {
        guard let bundled = readManifest(bundledHelpers.appendingPathComponent("helpers.json")),
              let installed = readManifest(installDir.appendingPathComponent("helpers.json")) else { return false }
        return bundled == installed
            && fm.isExecutableFile(atPath: agentExe.path)
            && fm.isExecutableFile(atPath: installDir.appendingPathComponent("opencode").path)
    }

    /// Copies the agent next to OpenCode in Application Support. Safe to run again; it only does the
    /// work when what the app carries is newer than what is installed.
    func installHelpers() async throws {
        guard isAvailable else {
            throw LocalAgentError(message: "This copy of Chalk doesn't include the Build Pro helper. Download the latest Chalk for Mac from the Chalk website.")
        }
        if helpersCurrent { return }
        let bundled = bundledHelpers
        let target = installDir
        let arch = isAppleSilicon ? "arm64" : "x64"
        try await Task.detached(priority: .userInitiated) {
            let fm = FileManager.default
            try fm.createDirectory(at: target, withIntermediateDirectories: true)

            // The agent: copy beside the old one, then swap, so a running agent keeps its file.
            let agentTmp = target.appendingPathComponent("chalk-agent.new")
            try? fm.removeItem(at: agentTmp)
            try fm.copyItem(at: bundled.appendingPathComponent("chalk-agent"), to: agentTmp)
            try Self.prepare(agentTmp)
            let agent = target.appendingPathComponent("chalk-agent")
            if fm.fileExists(atPath: agent.path) { try fm.removeItem(at: agent) }
            try fm.moveItem(at: agentTmp, to: agent)

            // OpenCode: the zip for this Mac's processor, unpacked once.
            let zip = bundled.appendingPathComponent("opencode-\(arch).zip")
            guard fm.fileExists(atPath: zip.path) else {
                throw LocalAgentError(message: "This copy of Chalk doesn't include the coding engine for your Mac. Download the latest Chalk for Mac from the Chalk website.")
            }
            let scratch = target.appendingPathComponent("engine-unpack", isDirectory: true)
            try? fm.removeItem(at: scratch)
            try fm.createDirectory(at: scratch, withIntermediateDirectories: true)
            let unzip = Self.runSync("/usr/bin/ditto", ["-x", "-k", zip.path, scratch.path])
            guard unzip.status == 0, fm.fileExists(atPath: scratch.appendingPathComponent("opencode").path) else {
                try? fm.removeItem(at: scratch)
                throw LocalAgentError(message: "The coding engine could not be unpacked. \(unzip.output)")
            }
            let engine = target.appendingPathComponent("opencode")
            if fm.fileExists(atPath: engine.path) { try fm.removeItem(at: engine) }
            try fm.moveItem(at: scratch.appendingPathComponent("opencode"), to: engine)
            try Self.prepare(engine)
            try? fm.removeItem(at: scratch)

            let manifest = target.appendingPathComponent("helpers.json")
            try? fm.removeItem(at: manifest)
            try fm.copyItem(at: bundled.appendingPathComponent("helpers.json"), to: manifest)
        }.value
    }

    /// Marks a binary runnable and clears the "downloaded from the internet" flag that a copy of a
    /// downloaded app inherits, so macOS doesn't stop the login service at its first start.
    private nonisolated static func prepare(_ url: URL) throws {
        try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: url.path)
        _ = runSync("/usr/bin/xattr", ["-d", "com.apple.quarantine", url.path])
    }

    // MARK: - Running the agent

    /// Runs the installed agent with these arguments and returns what it printed.
    @discardableResult
    func agent(_ arguments: [String], environment: [String: String] = [:]) async throws -> String {
        let exe = agentExe
        guard fm.isExecutableFile(atPath: exe.path) else {
            throw LocalAgentError(message: "The Chalk helper isn't installed yet.")
        }
        var env = ProcessInfo.processInfo.environment
        for (key, value) in environment { env[key] = value }
        let result = await Self.run(exe.path, arguments, environment: env)
        guard result.status == 0 else {
            let text = result.output.trimmingCharacters(in: .whitespacesAndNewlines)
            throw LocalAgentError(message: text.isEmpty ? "The Chalk helper stopped with an error (\(result.status))." : Self.lastLines(text))
        }
        return result.output
    }

    private nonisolated static func lastLines(_ text: String, _ count: Int = 3) -> String {
        text.split(separator: "\n").suffix(count).joined(separator: "\n")
    }

    /// The tools a project needs (node, cargo, Homebrew's git) live on the PATH from the person's own
    /// shell setup, which a login service doesn't get. Ask a login shell for it once.
    private func loginShellPath() async -> String? {
        let result = await Self.run("/bin/zsh", ["-lc", "printf %s \"$PATH\""], environment: ProcessInfo.processInfo.environment, timeout: 5)
        let value = result.output.trimmingCharacters(in: .whitespacesAndNewlines)
        return result.status == 0 && !value.isEmpty ? value : nil
    }

    // MARK: - One-click setup

    /// Sets this Mac up for Build Pro. `folder` is where the person keeps their projects.
    /// Returns the id of this Mac's device once Chalk sees it online (or nil if it is still starting).
    func setUp(with store: BuildProStore, folder: URL?) async throws -> String? {
        guard !busy else { return nil }
        busy = true
        defer {
            busy = false
            stage = nil
        }

        stage = "Getting Chalk's helper ready"
        try await installHelpers()

        // Pair, unless this Mac is already paired with an account that still knows it.
        var deviceID = pairedDeviceID
        let known = (try? await store.devices()) ?? []
        if let id = deviceID, !known.contains(where: { $0.id == id }) { deviceID = nil }
        if deviceID == nil {
            stage = "Connecting this Mac to your Chalk account"
            let pairing = try await store.createPairingCode()
            var arguments = ["pair", pairing.code]
            let server = store.serverURLProvider()
            if !server.isEmpty { arguments += ["--server", server] }
            try await agent(arguments)
            deviceID = pairedDeviceID
        }

        if let folder {
            stage = "Letting Chalk look in \(folder.lastPathComponent)"
            try await agent(["roots", "add", folder.path])
        }

        stage = "Starting Chalk's helper"
        var environment: [String: String] = [:]
        if let path = await loginShellPath() { environment["PATH"] = path }
        try await agent(["install-service", "--enable"], environment: environment)

        stage = "Waiting for it to come online"
        guard let deviceID else { return nil }
        for _ in 0..<20 {
            if let devices = try? await store.devices(), devices.first(where: { $0.id == deviceID })?.online == true {
                await store.loadOverview(quiet: true)
                return deviceID
            }
            try? await Task.sleep(nanoseconds: 1_500_000_000)
        }
        await store.loadOverview(quiet: true)
        return deviceID
    }

    /// Lets Chalk look for projects in one more folder.
    func addFolder(_ folder: URL) async throws {
        try await installHelpers()
        try await agent(["roots", "add", folder.path])
    }

    /// Starts the helper again (for example after a restart that didn't bring it back).
    func restartService() async throws {
        try await installHelpers()
        let uid = getuid()
        let label = "gui/\(uid)/app.vortice.chalk-agent"
        if serviceInstalled {
            let kicked = await Self.run("/bin/launchctl", ["kickstart", "-k", label], environment: ProcessInfo.processInfo.environment)
            if kicked.status == 0 { return }
        }
        var environment: [String: String] = [:]
        if let path = await loginShellPath() { environment["PATH"] = path }
        try await agent(["install-service", "--enable"], environment: environment)
    }

    /// When the app is newer than the helper installed on this Mac, install the new one and restart it.
    /// Only touches a Mac that was already set up.
    func refreshIfNeeded() async {
        guard isAvailable, isPairedHere, serviceInstalled, !helpersCurrent else { return }
        do {
            try await installHelpers()
            _ = await Self.run("/bin/launchctl", ["kickstart", "-k", "gui/\(getuid())/app.vortice.chalk-agent"], environment: ProcessInfo.processInfo.environment)
        } catch {
            // Leave the working install as it is; the next launch tries again.
        }
    }

    // MARK: - Choosing a folder

    /// The "which folder are your projects in?" sheet.
    func chooseFolder() -> URL? {
        let panel = NSOpenPanel()
        panel.title = "Where are your projects?"
        panel.message = "Chalk will only look inside this folder. You can add more later."
        panel.prompt = "Allow Chalk Here"
        panel.canChooseFiles = false
        panel.canChooseDirectories = true
        panel.canCreateDirectories = false
        panel.allowsMultipleSelection = false
        let dev = home.appendingPathComponent("dev", isDirectory: true)
        let candidates = ["dev", "Developer", "Projects", "Code", "src", "Documents/GitHub"].map {
            home.appendingPathComponent($0, isDirectory: true)
        }
        panel.directoryURL = candidates.first(where: { fm.fileExists(atPath: $0.path) }) ?? (fm.fileExists(atPath: dev.path) ? dev : home)
        NSApp.activate(ignoringOtherApps: true)
        return panel.runModal() == .OK ? panel.url : nil
    }

    // MARK: - Processes

    struct Result {
        var status: Int32
        var output: String
    }

    /// Runs a program and waits for it without blocking the main thread.
    private nonisolated static func run(_ path: String, _ arguments: [String], environment: [String: String], timeout: TimeInterval = 120) async -> Result {
        await withCheckedContinuation { continuation in
            DispatchQueue.global(qos: .userInitiated).async {
                continuation.resume(returning: runSync(path, arguments, environment: environment, timeout: timeout))
            }
        }
    }

    nonisolated static func runSync(_ path: String, _ arguments: [String], environment: [String: String]? = nil, timeout: TimeInterval = 120) -> Result {
        let process = Process()
        process.executableURL = URL(fileURLWithPath: path)
        process.arguments = arguments
        if let environment { process.environment = environment }
        let pipe = Pipe()
        process.standardOutput = pipe
        process.standardError = pipe
        process.standardInput = FileHandle.nullDevice
        do {
            try process.run()
        } catch {
            return Result(status: -1, output: error.localizedDescription)
        }
        let deadline = Date().addingTimeInterval(timeout)
        var collected = Data()
        let reader = DispatchQueue(label: "chalk.localagent.read")
        let group = DispatchGroup()
        group.enter()
        reader.async {
            collected = pipe.fileHandleForReading.readDataToEndOfFile()
            group.leave()
        }
        while process.isRunning {
            if Date() > deadline {
                process.terminate()
                break
            }
            Thread.sleep(forTimeInterval: 0.05)
        }
        process.waitUntilExit()
        group.wait()
        return Result(status: process.terminationStatus, output: String(data: collected, encoding: .utf8) ?? "")
    }
}
