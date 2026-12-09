import AppKit
import Combine
import SwiftUI

@main
@MainActor
enum ChalkApplication {
    static func main() {
        let application = NSApplication.shared
        let delegate = AppDelegate()
        application.delegate = delegate
        application.setActivationPolicy(.regular)
        application.run()
    }
}

@MainActor
final class AppDelegate: NSObject, NSApplicationDelegate {
    private let store = AppStore.shared
    private var mainWindowController: MainWindowController?

    func applicationWillFinishLaunching(_ notification: Notification) {
        NSApp.appearance = NSAppearance(named: .darkAqua)
        buildMainMenu()
    }

    func applicationDidFinishLaunching(_ notification: Notification) {
        showMainWindow()
        Task { @MainActor [weak self] in
            await self?.store.start()
        }

        #if DEBUG
        let env = ProcessInfo.processInfo.environment
        if let raw = env["CHALK_DEBUG_SECTION"], let section = AppSection(rawValue: raw) {
            Task { @MainActor [weak self] in
                try? await Task.sleep(nanoseconds: 2_000_000_000)
                self?.store.selectSection(section)
            }
        }
        if let raw = env["CHALK_DEBUG_BUILD_TAB"], let tab = BPTab(rawValue: raw) {
            Task { @MainActor [weak self] in
                try? await Task.sleep(nanoseconds: 2_200_000_000)
                self?.store.buildPro.tab = tab
            }
        }
        if let taskId = env["CHALK_DEBUG_BUILD_TASK"], !taskId.isEmpty {
            Task { @MainActor [weak self] in
                try? await Task.sleep(nanoseconds: 2_600_000_000)
                self?.store.buildPro.open(task: taskId)
            }
        }
        if let path = env["CHALK_DEBUG_SNAPSHOT"], !path.isEmpty {
            let delay = Double(env["CHALK_DEBUG_SNAPSHOT_DELAY"] ?? "") ?? 4.5
            DispatchQueue.main.asyncAfter(deadline: .now() + delay) { [weak self] in
                self?.writeSnapshot(to: path)
            }
        }
        #endif
    }

    #if DEBUG
    private func writeSnapshot(to path: String) {
        guard let view = mainWindowController?.window?.contentView,
              let rep = view.bitmapImageRepForCachingDisplay(in: view.bounds) else { return }
        view.cacheDisplay(in: view.bounds, to: rep)
        guard let data = rep.representation(using: .png, properties: [:]) else { return }
        try? data.write(to: URL(fileURLWithPath: path))
        print("Chalk debug: saved snapshot to \(path)")
    }
    #endif

    /// `chalkmac://auth?code=…` — the end of a Vortice sign-in, when macOS hands the link to the
    /// app itself instead of the sign-in sheet (any default browser that isn't Safari).
    func application(_ application: NSApplication, open urls: [URL]) {
        for url in urls {
            store.handleAuthCallback(url)
        }
    }

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool {
        false
    }

    func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows flag: Bool) -> Bool {
        if !flag {
            showMainWindow()
        }
        return true
    }

    func applicationSupportsSecureRestorableState(_ app: NSApplication) -> Bool {
        true
    }

    @discardableResult
    private func showMainWindow() -> MainWindowController {
        if let mainWindowController {
            mainWindowController.showWindow(nil)
            mainWindowController.window?.makeKeyAndOrderFront(nil)
            activateApplication()
            return mainWindowController
        }
        let controller = MainWindowController(store: store)
        mainWindowController = controller
        controller.showWindow(nil)
        controller.window?.makeKeyAndOrderFront(nil)
        activateApplication()
        return controller
    }

    private func activateApplication() {
        if #available(macOS 14.0, *) {
            NSApp.activate()
        } else {
            NSApp.activate(ignoringOtherApps: true)
        }
    }

    // MARK: - Menu actions

    @objc private func showAbout(_ sender: Any?) {
        let version = Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? "2.0"
        let build = Bundle.main.object(forInfoDictionaryKey: "CFBundleVersion") as? String ?? "2"
        let credits = NSAttributedString(
            string: "A native client for Chalk.\n\(store.serverURL)",
            attributes: [
                .font: NSFont.systemFont(ofSize: 11),
                .foregroundColor: NSColor.secondaryLabelColor,
            ]
        )
        NSApp.orderFrontStandardAboutPanel(options: [
            .applicationName: "Chalk",
            .applicationVersion: version,
            .version: build,
            .credits: credits,
        ])
        activateApplication()
    }

    @objc private func openSettings(_ sender: Any?) {
        store.selectSection(.settings)
        showMainWindow()
    }

    @objc private func goToday(_ sender: Any?) {
        store.selectSection(.today)
        showMainWindow()
    }

    @objc private func goChat(_ sender: Any?) {
        store.selectSection(.chat)
        showMainWindow()
    }

    @objc private func goFeed(_ sender: Any?) {
        store.selectSection(.feed)
        showMainWindow()
    }

    @objc private func goBits(_ sender: Any?) {
        store.selectSection(.apps)
        showMainWindow()
    }

    @objc private func goBuild(_ sender: Any?) {
        store.selectSection(.build)
        showMainWindow()
    }

    @objc private func refreshSection(_ sender: Any?) {
        store.refreshCurrentSection()
    }

    @objc private func newTopic(_ sender: Any?) {
        Task { @MainActor [weak self] in
            self?.store.selectSection(.chat)
            await self?.store.newTopic()
        }
    }

    @objc private func signOut(_ sender: Any?) {
        let alert = NSAlert()
        alert.messageText = "Sign out of Chalk?"
        alert.informativeText = "Your Chalk data stays on the server. This Mac will need to sign in with Vortice again."
        alert.addButton(withTitle: "Sign Out")
        alert.addButton(withTitle: "Cancel")
        guard alert.runModal() == .alertFirstButtonReturn else { return }
        Task { @MainActor [weak self] in
            await self?.store.logout()
        }
    }

    @objc private func openWeb(_ sender: Any?) {
        if let url = URL(string: store.serverURL) {
            NSWorkspace.shared.open(url)
        }
    }

    // MARK: - Menus

    private func buildMainMenu() {
        let mainMenu = NSMenu()
        NSApp.mainMenu = mainMenu

        let appItem = NSMenuItem()
        appItem.title = "Chalk"
        mainMenu.addItem(appItem)
        let appMenu = NSMenu(title: "Chalk")
        appItem.submenu = appMenu

        add(to: appMenu, title: "About Chalk", action: #selector(showAbout(_:)), target: self)
        appMenu.addItem(.separator())
        add(to: appMenu, title: "Settings…", action: #selector(openSettings(_:)), key: ",", target: self)
        add(to: appMenu, title: "Sign Out", action: #selector(signOut(_:)), target: self)
        appMenu.addItem(.separator())

        let servicesItem = NSMenuItem(title: "Services", action: nil, keyEquivalent: "")
        let servicesMenu = NSMenu(title: "Services")
        servicesItem.submenu = servicesMenu
        appMenu.addItem(servicesItem)
        NSApp.servicesMenu = servicesMenu
        appMenu.addItem(.separator())

        add(to: appMenu, title: "Hide Chalk", action: #selector(NSApplication.hide(_:)), key: "h", target: NSApp)
        add(to: appMenu, title: "Hide Others", action: #selector(NSApplication.hideOtherApplications(_:)), key: "h", modifiers: [.command, .option], target: NSApp)
        add(to: appMenu, title: "Show All", action: #selector(NSApplication.unhideAllApplications(_:)), target: NSApp)
        appMenu.addItem(.separator())
        add(to: appMenu, title: "Quit Chalk", action: #selector(NSApplication.terminate(_:)), key: "q", target: NSApp)

        let fileItem = NSMenuItem()
        fileItem.title = "File"
        mainMenu.addItem(fileItem)
        let fileMenu = NSMenu(title: "File")
        fileItem.submenu = fileMenu
        add(to: fileMenu, title: "New Topic", action: #selector(newTopic(_:)), key: "n", modifiers: [.command, .shift], target: self)
        add(to: fileMenu, title: "Close Window", action: #selector(NSWindow.performClose(_:)), key: "w", target: nil)

        let editItem = NSMenuItem()
        editItem.title = "Edit"
        mainMenu.addItem(editItem)
        let editMenu = NSMenu(title: "Edit")
        editItem.submenu = editMenu
        addResponder(to: editMenu, title: "Undo", action: NSSelectorFromString("undo:"), key: "z")
        addResponder(to: editMenu, title: "Redo", action: NSSelectorFromString("redo:"), key: "z", modifiers: [.command, .shift])
        editMenu.addItem(.separator())
        addResponder(to: editMenu, title: "Cut", action: #selector(NSText.cut(_:)), key: "x")
        addResponder(to: editMenu, title: "Copy", action: #selector(NSText.copy(_:)), key: "c")
        addResponder(to: editMenu, title: "Paste", action: #selector(NSText.paste(_:)), key: "v")
        addResponder(to: editMenu, title: "Delete", action: #selector(NSText.delete(_:)))
        editMenu.addItem(.separator())
        addResponder(to: editMenu, title: "Select All", action: #selector(NSText.selectAll(_:)), key: "a")

        let viewItem = NSMenuItem()
        viewItem.title = "View"
        mainMenu.addItem(viewItem)
        let viewMenu = NSMenu(title: "View")
        viewItem.submenu = viewMenu
        add(to: viewMenu, title: "Today", action: #selector(goToday(_:)), key: "1", target: self)
        add(to: viewMenu, title: "Chat", action: #selector(goChat(_:)), key: "2", target: self)
        add(to: viewMenu, title: "Feed", action: #selector(goFeed(_:)), key: "3", target: self)
        add(to: viewMenu, title: "Bits", action: #selector(goBits(_:)), key: "4", target: self)
        add(to: viewMenu, title: "Build", action: #selector(goBuild(_:)), key: "5", target: self)
        add(to: viewMenu, title: "Settings", action: #selector(openSettings(_:)), key: "6", target: self)
        viewMenu.addItem(.separator())
        add(to: viewMenu, title: "Refresh", action: #selector(refreshSection(_:)), key: "r", target: self)
        viewMenu.addItem(.separator())
        add(to: viewMenu, title: "Enter Full Screen", action: #selector(NSWindow.toggleFullScreen(_:)), key: "f", modifiers: [.command, .control], target: nil)

        let windowItem = NSMenuItem()
        windowItem.title = "Window"
        mainMenu.addItem(windowItem)
        let windowMenu = NSMenu(title: "Window")
        windowItem.submenu = windowMenu
        NSApp.windowsMenu = windowMenu
        add(to: windowMenu, title: "Minimize", action: #selector(NSWindow.performMiniaturize(_:)), key: "m", target: nil)
        add(to: windowMenu, title: "Zoom", action: #selector(NSWindow.performZoom(_:)), target: nil)
        windowMenu.addItem(.separator())
        add(to: windowMenu, title: "Bring All to Front", action: #selector(NSApplication.arrangeInFront(_:)), target: NSApp)

        let helpItem = NSMenuItem()
        helpItem.title = "Help"
        mainMenu.addItem(helpItem)
        let helpMenu = NSMenu(title: "Help")
        helpItem.submenu = helpMenu
        NSApp.helpMenu = helpMenu
        add(to: helpMenu, title: "Open Chalk on the Web", action: #selector(openWeb(_:)), target: self)
    }

    private func add(
        to menu: NSMenu,
        title: String,
        action: Selector,
        key: String = "",
        modifiers: NSEvent.ModifierFlags = [.command],
        target: AnyObject?
    ) {
        let item = NSMenuItem(title: title, action: action, keyEquivalent: key)
        item.target = target
        if !key.isEmpty { item.keyEquivalentModifierMask = modifiers }
        menu.addItem(item)
    }

    private func addResponder(
        to menu: NSMenu,
        title: String,
        action: Selector,
        key: String = "",
        modifiers: NSEvent.ModifierFlags = [.command]
    ) {
        let item = NSMenuItem(title: title, action: action, keyEquivalent: key)
        item.target = nil
        if !key.isEmpty { item.keyEquivalentModifierMask = modifiers }
        menu.addItem(item)
    }
}

final class MainWindowController: NSWindowController {
    private var sectionObserver: AnyCancellable?

    init(store: AppStore) {
        let root = RootView().environmentObject(store)
        let hosting = NSHostingController(rootView: root)
        let window = NSWindow(contentViewController: hosting)
        window.title = "Chalk"
        window.styleMask = [.titled, .closable, .miniaturizable, .resizable, .fullSizeContentView]
        window.titleVisibility = .hidden
        window.titlebarAppearsTransparent = true
        window.isMovableByWindowBackground = true
        window.isReleasedWhenClosed = false
        window.backgroundColor = ChalkTheme.nsBackground
        window.appearance = NSAppearance(named: .darkAqua)
        window.minSize = NSSize(width: 980, height: 680)
        window.tabbingMode = .disallowed
        window.collectionBehavior = [.fullScreenPrimary]
        if !window.setFrameUsingName("ChalkMainWindow") {
            window.setContentSize(NSSize(width: 1240, height: 820))
            window.center()
        }
        window.setFrameAutosaveName("ChalkMainWindow")
        super.init(window: window)
        shouldCascadeWindows = false
        // The title bar is transparent, but the Window menu and Mission Control still show it.
        sectionObserver = store.$section
            .receive(on: DispatchQueue.main)
            .sink { [weak window] section in
                window?.title = section == .today ? "Chalk" : "Chalk — \(section.title)"
            }
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) {
        fatalError("init(coder:) has not been implemented")
    }
}
