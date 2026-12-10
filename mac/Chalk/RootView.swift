import AppKit
import SwiftUI

struct RootView: View {
    @EnvironmentObject private var store: AppStore

    var body: some View {
        ZStack {
            ChalkTheme.bg.ignoresSafeArea()

            switch store.phase {
            case .starting:
                LaunchView()
            case .signedOut:
                AuthView()
            case .unreachable(let message):
                UnreachableView(message: message)
            case .ready:
                MainShellView()
            }

            if let toast = store.toast {
                VStack {
                    Spacer()
                    HStack {
                        Spacer()
                        ChalkToastView(toast: toast)
                            .padding(.trailing, 26)
                            .padding(.bottom, 24)
                    }
                }
                .transition(.move(edge: .bottom).combined(with: .opacity))
                .allowsHitTesting(false)
            }
        }
        .animation(.easeOut(duration: 0.18), value: store.toast?.id)
        .preferredColorScheme(.dark)
    }
}

// MARK: - Launch

private struct LaunchView: View {
    @EnvironmentObject private var store: AppStore

    var body: some View {
        VStack(spacing: 20) {
            ChalkMarkView(size: 104)
                .shadow(color: ChalkTheme.mint.opacity(0.16), radius: 26)
            VStack(spacing: 5) {
                Text("Chalk")
                    .font(.chalkSerif(34, weight: .semibold))
                    .foregroundStyle(ChalkTheme.ink)
            }
            ChalkSpinner(size: 16)
                .padding(.top, 6)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(
            RadialGradient(
                colors: [ChalkTheme.mint.opacity(0.045), .clear],
                center: .center,
                startRadius: 20,
                endRadius: 460
            )
        )
    }
}

// MARK: - Sign in

private struct AuthView: View {
    @EnvironmentObject private var store: AppStore
    @State private var appeared = false

    var body: some View {
        HStack(spacing: 0) {
            art
                .frame(maxWidth: .infinity, maxHeight: .infinity)

            form
                .frame(width: 520)
                .frame(maxHeight: .infinity)
                .background(ChalkTheme.bg)
                .overlay(alignment: .leading) {
                    Rectangle()
                        .fill(ChalkTheme.line)
                        .frame(width: 1)
                }
        }
        .background(ChalkTheme.bg)
        .onAppear {
            withAnimation(.easeOut(duration: 0.4)) { appeared = true }
        }
        .frame(minWidth: 900, minHeight: 640)
    }

    private var art: some View {
        ZStack(alignment: .topLeading) {
            ChalkTheme.bg2
            RadialGradient(
                colors: [ChalkTheme.mint.opacity(0.085), .clear],
                center: .topTrailing,
                startRadius: 20,
                endRadius: 720
            )
            RadialGradient(
                colors: [ChalkTheme.lilac.opacity(0.070), .clear],
                center: .bottomLeading,
                startRadius: 10,
                endRadius: 620
            )
            DotField()
                .opacity(0.34)

            VStack(alignment: .leading, spacing: 0) {
                HStack(spacing: 11) {
                    ChalkMarkView(size: 42)
                    Text("Chalk")
                        .font(.chalkSerif(25, weight: .semibold))
                        .foregroundStyle(ChalkTheme.ink)
                }

                Spacer()

                Text("Chalk")
                    .font(.chalkSerif(62, weight: .medium))
                    .tracking(-2.1)
                    .foregroundStyle(ChalkTheme.ink)
                    .offset(y: appeared ? 0 : 8)
                    .opacity(appeared ? 1 : 0)

                Spacer()
            }
            .padding(.horizontal, 58)
            .padding(.vertical, 52)
        }
        .clipped()
    }

    private var form: some View {
        VStack {
            Spacer()
            VStack(alignment: .leading, spacing: 0) {
                ChalkMarkView(size: 78)
                    .padding(.bottom, 24)

                Text("Sign in")
                    .font(.chalkSerif(38, weight: .semibold))
                    .tracking(-1.2)
                    .foregroundStyle(ChalkTheme.ink)
                    .padding(.bottom, 24)

                Button(action: signIn) {
                    HStack(spacing: 9) {
                        if store.isSigningIn {
                            ChalkSpinner(size: 13, color: ChalkTheme.bg)
                        } else {
                            Image(systemName: "person.crop.circle.badge.checkmark")
                                .font(.system(size: 14, weight: .semibold))
                        }
                        Text(store.isSigningIn ? "Waiting for Vortice…" : "Sign in with Vortice")
                    }
                    .frame(maxWidth: .infinity)
                    .padding(.vertical, 3)
                }
                .buttonStyle(ChalkButtonStyle(.primary))
                .disabled(store.isSigningIn)

                if let error = store.authError, !error.isEmpty {
                    HStack(alignment: .top, spacing: 8) {
                        Image(systemName: "exclamationmark.circle")
                            .font(.system(size: 12, weight: .semibold))
                            .padding(.top, 1)
                        Text(error)
                            .font(.chalkSans(12))
                            .lineSpacing(2)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                    .foregroundStyle(ChalkTheme.coral)
                    .padding(.top, 15)
                }
            }
            .frame(maxWidth: 382)
            Spacer()
        }
        .padding(.horizontal, 54)
    }

    private func signIn() {
        store.signIn()
    }
}

private struct DotField: View {
    var body: some View {
        Canvas { context, size in
            let spacing: CGFloat = 24
            let color = Color.white.opacity(0.11)
            var y: CGFloat = 0
            while y < size.height {
                var x: CGFloat = 0
                while x < size.width {
                    let rect = CGRect(x: x, y: y, width: 1.1, height: 1.1)
                    context.fill(Path(ellipseIn: rect), with: .color(color))
                    x += spacing
                }
                y += spacing
            }
        }
        .mask(
            LinearGradient(
                colors: [.black, .black.opacity(0.25), .clear],
                startPoint: .topLeading,
                endPoint: .bottomTrailing
            )
        )
        .allowsHitTesting(false)
    }
}

// MARK: - Unreachable

private struct UnreachableView: View {
    @EnvironmentObject private var store: AppStore
    let message: String

    var body: some View {
        VStack(spacing: 0) {
            Spacer()
            VStack(spacing: 18) {
                ChalkMarkView(size: 86)
                Text("Can't reach Chalk")
                    .font(.chalkSerif(42, weight: .semibold))
                    .tracking(-1.4)
                    .foregroundStyle(ChalkTheme.ink)
                Text(message)
                    .font(.chalkSans(13))
                    .lineSpacing(3)
                    .multilineTextAlignment(.center)
                    .foregroundStyle(ChalkTheme.muted)
                    .frame(maxWidth: 480)

                Button("Retry") {
                    Task { await store.bootstrap() }
                }
                .buttonStyle(ChalkButtonStyle(.primary))
                .padding(.top, 10)
            }
            Spacer()
        }
        .background(
            RadialGradient(
                colors: [ChalkTheme.coral.opacity(0.04), .clear],
                center: .center,
                startRadius: 10,
                endRadius: 520
            )
        )
    }
}

// MARK: - Shell

private struct MainShellView: View {
    @EnvironmentObject private var store: AppStore

    var body: some View {
        HStack(spacing: 0) {
            RailView()
            VStack(spacing: 0) {
                TopBarView()
                sectionContent
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
        }
        .background(ChalkTheme.bg)
        .ignoresSafeArea(.container, edges: .top)
        .frame(minWidth: 980, minHeight: 680)
        .sheet(isPresented: $store.showToday) {
            TodayPopup().environmentObject(store)
        }
        .sheet(isPresented: $store.callActive) {
            CallView().environmentObject(store)
        }
    }

    @ViewBuilder
    private var sectionContent: some View {
        ZStack {
            switch store.section {
            case .today:
                TodayView()
                    .transition(.opacity)
            case .chat:
                ChatView()
                    .transition(.opacity)
            case .feed:
                FeedView()
                    .transition(.opacity)
            case .apps:
                AppsView().environmentObject(store.build)
                    .transition(.opacity)
            case .build:
                BuildProView().environmentObject(store.buildPro)
                    .transition(.opacity)
            case .settings:
                SettingsView()
                    .environmentObject(store.build)
                    .transition(.opacity)
            }
        }
        .animation(.easeOut(duration: 0.16), value: store.section)
    }
}

// MARK: - Rail

private struct RailView: View {
    @EnvironmentObject private var store: AppStore

    var body: some View {
        VStack(spacing: 0) {
            Button {
                store.selectSection(.chat)
            } label: {
                ChalkMarkView(size: 36)
                    .frame(width: 42, height: 42)
                    .contentShape(RoundedRectangle(cornerRadius: 12, style: .continuous))
            }
            .buttonStyle(.plain)
            .help("Chalk home")
            .padding(.top, 46)
            .padding(.bottom, 20)

            VStack(spacing: 5) {
                RailButton(section: .chat)
                RailButton(section: .feed)
                RailButton(section: .apps)
                if store.hasBuild { RailButton(section: .build) }
            }

            Spacer(minLength: 12)

            VStack(spacing: 8) {
                if store.isOnline == false {
                    Button {
                        Task { await store.bootstrap() }
                    } label: {
                        Image(systemName: "wifi.exclamationmark")
                            .font(.system(size: 13, weight: .medium))
                            .foregroundStyle(ChalkTheme.coral)
                            .frame(width: 30, height: 26)
                    }
                    .buttonStyle(.plain)
                    .help("Offline — retry")
                }
                RailButton(section: .settings)
            }
            .padding(.bottom, 16)
        }
        .frame(width: 78)
        .frame(maxHeight: .infinity)
        .background(
            ZStack {
                GlassBackground(material: .sidebar, cornerRadius: 0, tint: ChalkTheme.bg.opacity(0.82))
                LinearGradient(
                    colors: [Color.white.opacity(0.012), .clear],
                    startPoint: .top,
                    endPoint: .bottom
                )
            }
        )
        .overlay(alignment: .trailing) {
            Rectangle().fill(ChalkTheme.line).frame(width: 1)
        }
    }
}

private struct RailButton: View {
    @EnvironmentObject private var store: AppStore
    let section: AppSection
    @State private var hovering = false

    private var active: Bool { store.section == section }
    private var label: String { section.title }

    var body: some View {
        Button {
            store.selectSection(section)
        } label: {
            VStack(spacing: 3) {
                SectionIcon(section: section, size: 17, active: active)
                    .foregroundStyle(active ? ChalkTheme.mint : (hovering ? ChalkTheme.inkSoft : ChalkTheme.muted))
                    .frame(height: 22)
                Text(label)
                    .font(.chalkSans(9, weight: .semibold))
                    .foregroundStyle(active ? ChalkTheme.ink : (hovering ? ChalkTheme.inkSoft : ChalkTheme.muted))
            }
            .frame(width: 56, height: 52)
            .background(
                RoundedRectangle(cornerRadius: 13, style: .continuous)
                    .fill(active ? ChalkTheme.panel2 : (hovering ? ChalkTheme.panel.opacity(0.8) : Color.clear))
            )
            .overlay(
                RoundedRectangle(cornerRadius: 13, style: .continuous)
                    .strokeBorder(active ? ChalkTheme.line : (hovering ? ChalkTheme.line : Color.clear), lineWidth: 1)
            )
            .overlay(alignment: .leading) {
                if active {
                    Capsule()
                        .fill(ChalkTheme.mint)
                        .frame(width: 2, height: 26)
                        .offset(x: -11)
                }
            }
            .overlay(alignment: .topTrailing) {
                if section == .build && store.buildNeedsAttention {
                    Circle()
                        .fill(ChalkTheme.sun)
                        .frame(width: 8, height: 8)
                        .padding(8)
                        .accessibilityLabel("A task needs your attention")
                }
            }
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .onHover { hovering = $0 }
        .help(section.title)
        .accessibilityLabel(label)
    }
}

// MARK: - Top bar

private struct TopBarView: View {
    @EnvironmentObject private var store: AppStore

    private var statusColor: Color {
        if !store.isOnline { return ChalkTheme.coral }
        return store.statusBusy ? ChalkTheme.mint : ChalkTheme.muted
    }

    var body: some View {
        HStack(spacing: 11) {
            // The rail already carries the Chalk mark, so the bar names where you are instead,
            // the way a Mac app's title does.
            VStack(alignment: .leading, spacing: 0) {
                Text(store.section.title)
                    .font(.chalkSerif(18, weight: .semibold))
                    .tracking(-0.35)
                    .foregroundStyle(ChalkTheme.ink)
                    .id(store.section)
                    .transition(.opacity)
                HStack(spacing: 5) {
                    if store.statusBusy {
                        PulseDot()
                    } else {
                        StatusDot(color: statusColor, size: 5)
                    }
                    Text(store.isOnline ? store.statusText : "Offline")
                        .font(.chalkSans(10.5, weight: .medium))
                        .foregroundStyle(store.statusBusy ? ChalkTheme.mint : statusColor)
                        .lineLimit(1)
                }
                .frame(height: 15)
            }
            .animation(.easeOut(duration: 0.14), value: store.section)

            Spacer(minLength: 12)

            if !store.isOnline {
                Button {
                    Task { await store.bootstrap() }
                } label: {
                    Label("Retry", systemImage: "arrow.clockwise")
                }
                .buttonStyle(ChalkButtonStyle(.secondary, compact: true))
            }

            if store.isAuthenticated && store.section == .chat {
                Button {
                    store.selectSection(.today)
                } label: {
                    Image(systemName: "sun.max")
                        .font(.system(size: 14, weight: .medium))
                        .foregroundStyle(ChalkTheme.sun)
                        .frame(width: 31, height: 31)
                        .background(ChalkTheme.sunSoft, in: Circle())
                }
                .buttonStyle(.plain)
                .help("Open today")

                Button {
                    store.callActive = true
                } label: {
                    Image(systemName: "phone.fill")
                        .font(.system(size: 13, weight: .semibold))
                        .foregroundStyle(ChalkTheme.mintDeep)
                        .frame(width: 31, height: 31)
                        .background(ChalkTheme.mint.opacity(0.14), in: Circle())
                        .overlay(Circle().strokeBorder(ChalkTheme.mint.opacity(0.28), lineWidth: 1))
                }
                .buttonStyle(.plain)
                .help("Call Chalk")
            }

            if store.isAuthenticated {
                Button {
                    store.selectSection(.settings)
                } label: {
                    Text(ChalkFormat.initials(store.displayName))
                        .font(.chalkSans(11, weight: .bold))
                        .foregroundStyle(ChalkTheme.ink)
                        .frame(width: 31, height: 31)
                        .background(ChalkTheme.panel2)
                        .clipShape(Circle())
                        .overlay(Circle().strokeBorder(ChalkTheme.lineStrong, lineWidth: 1))
                }
                .buttonStyle(.plain)
                .help("\(store.displayName) · Settings")
            }
        }
        .padding(.horizontal, 26)
        .frame(height: 68)
        .background(
            ZStack {
                GlassBackground(material: .headerView, cornerRadius: 0, tint: ChalkTheme.bg.opacity(0.78))
                LinearGradient(
                    colors: [Color.white.opacity(0.015), .clear],
                    startPoint: .top,
                    endPoint: .bottom
                )
            }
        )
        .overlay(alignment: .bottom) {
            Rectangle().fill(ChalkTheme.line).frame(height: 1)
        }
    }
}
