import SwiftUI

struct RootView: View {
    @EnvironmentObject private var store: AppStore
    @Environment(\.scenePhase) private var scenePhase
    @State private var didStart = false

    var body: some View {
        ZStack {
            if store.isSignedIn {
                MainView()
                    .transition(.opacity)
            } else if store.session != nil && store.starting {
                LaunchView()
                    .transition(.opacity)
            } else {
                SignInView()
                    .transition(.opacity)
            }
        }
        .animation(.easeOut(duration: 0.22), value: store.isSignedIn)
        .task {
            guard !didStart else { return }
            didStart = true
            if store.session != nil {
                await store.start()
                if store.user != nil && !store.notificationsAuthorized {
                    #if DEBUG
                    if ProcessInfo.processInfo.environment["CHALK_SKIP_NOTIFICATIONS"] != "1" {
                        await store.enableNotifications()
                    }
                    #else
                    await store.enableNotifications()
                    #endif
                }
                #if DEBUG
                if let prompt = ProcessInfo.processInfo.environment["CHALK_DEV_SEND"], !prompt.isEmpty {
                    store.askInChat(prompt, thread: store.activeThreadID)
                }
                #endif
            }
        }
        .onChange(of: scenePhase) { _, phase in
            if phase == .active, store.isSignedIn {
                Task { await store.resume() }
            }
        }
        .onReceive(NotificationCenter.default.publisher(for: .chalkPushToken)) { note in
            guard let token = note.object as? String else { return }
            Task { await store.registerPush(token: token) }
        }
        .onOpenURL { url in
            guard url.scheme == "chalk", store.session == nil else { return }
            Task {
                do {
                    try await store.completeSignIn(callback: url, server: store.serverURL)
                } catch {
                    store.authNotice = error.localizedDescription
                }
            }
        }
    }
}

struct LaunchView: View {
    @State private var settled = false

    var body: some View {
        ZStack {
            ChalkTheme.bg.ignoresSafeArea()
            RadialGradient(
                colors: [ChalkTheme.mint.opacity(0.09), .clear],
                center: .top,
                startRadius: 0,
                endRadius: 380
            )
            .ignoresSafeArea()

            VStack(spacing: 17) {
                ZStack {
                    Circle()
                        .fill(ChalkTheme.mint.opacity(0.07))
                        .frame(width: 108, height: 108)
                        .blur(radius: 18)
                    ChalkLogo(size: 70)
                }
                Text("Chalk")
                    .font(.chalkSerif(33, weight: .semibold))
                    .foregroundStyle(ChalkTheme.ink)
                HStack(spacing: 8) {
                    ActivityPulse()
                    Text("Opening your day…")
                        .font(.system(size: 11.5))
                        .foregroundStyle(ChalkTheme.muted)
                }
                .padding(.top, 3)
            }
            .opacity(settled ? 1 : 0)
            .scaleEffect(settled ? 1 : 0.97)
            .animation(.easeOut(duration: 0.4), value: settled)
        }
        .onAppear { settled = true }
        .accessibilityElement(children: .combine)
        .accessibilityLabel("Chalk is opening")
    }
}

struct MainView: View {
    @EnvironmentObject private var store: AppStore

    var body: some View {
        TabView(selection: $store.selectedTab) {
            TodayView()
                .tag(ChalkTab.today)
                .tabItem {
                    Label("Today", systemImage: "sun.max")
                }

            ChatView()
                .tag(ChalkTab.chat)
                .tabItem {
                    Label("Chat", systemImage: "bubble.left.and.bubble.right")
                }

            FeedView()
                .tag(ChalkTab.feed)
                .tabItem {
                    Label("Feed", systemImage: "newspaper")
                }

            AppsView()
                .environmentObject(store.build)
                .tag(ChalkTab.apps)
                .tabItem {
                    Label("Apps", systemImage: "square.grid.2x2")
                }

            SettingsView()
                .environmentObject(store.build)
                .tag(ChalkTab.settings)
                .tabItem {
                    Label("Settings", systemImage: "gearshape")
                }
        }
        .tint(ChalkTheme.mint)
        .modifier(ChalkTabBarStyle())
        .overlay(alignment: .top) {
            if let toast = store.toast {
                ChalkToastView(text: toast)
                    .padding(.top, 6)
                    .transition(.move(edge: .top).combined(with: .opacity))
                    .zIndex(10)
                    .allowsHitTesting(false)
            }
        }
        .animation(.spring(response: 0.36, dampingFraction: 0.86), value: store.toast)
    }
}
