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
                    try await store.completeSignIn(callback: url)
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

            BuildHubView()
                .tag(ChalkTab.apps)
                .tabItem {
                    Label {
                        Text("Bits")
                    } icon: {
                        Image(uiImage: BitsTabIcon.image)
                    }
                }
                .badge(store.buildNeedsAttention ? 1 : 0)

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

/// The Bits tab: the little tools Chalk builds for you, and Build Pro beside them. The tab bar already holds five
/// tabs, so Build lives here rather than pushing Settings into "More".
struct BuildHubView: View {
    @EnvironmentObject private var store: AppStore

    var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: 8) {
                chip("Bits", section: .apps, attention: false)
                chip("Build", section: .build, attention: store.buildNeedsAttention)
                Spacer(minLength: 0)
            }
            .padding(.horizontal, 20)
            .padding(.top, 10)
            .padding(.bottom, 2)

            switch store.buildHub {
            case .apps:
                AppsView()
                    .environmentObject(store.build)
            case .build:
                BuildProView()
                    .environmentObject(store.buildPro)
            }
        }
        .background(ChalkTheme.bg.ignoresSafeArea())
    }

    private func chip(_ title: String, section: BuildHubSection, attention: Bool) -> some View {
        let selected = store.buildHub == section
        return Button {
            store.buildHub = section
            Haptics.tap()
        } label: {
            HStack(spacing: 6) {
                Text(title)
                if attention {
                    Circle().fill(ChalkTheme.sun).frame(width: 7, height: 7)
                        .accessibilityLabel("A task needs your attention")
                }
            }
            .font(.system(size: 13, weight: .semibold))
            .foregroundStyle(selected ? ChalkTheme.ink : ChalkTheme.muted)
            .padding(.horizontal, 16)
            .padding(.vertical, 8)
            .background(Capsule().fill(selected ? ChalkTheme.panel3 : Color.clear))
            .overlay(Capsule().strokeBorder(selected ? ChalkTheme.lineStrong : ChalkTheme.line, lineWidth: 1))
        }
        .buttonStyle(.plain)
        .accessibilityAddTraits(selected ? .isSelected : [])
    }
}
