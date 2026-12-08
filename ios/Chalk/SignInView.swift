import AuthenticationServices
import SwiftUI

/// Presents the server's Vortice page in the system browser sheet and hands back the
/// one-time `chalk://auth?code=…` callback. There is no code to type.
final class WebAuthCoordinator: NSObject, ObservableObject, ASWebAuthenticationPresentationContextProviding {
    private var session: ASWebAuthenticationSession?

    func start(url: URL, completion: @escaping (URL?, Error?) -> Void) {
        session?.cancel()
        let session = ASWebAuthenticationSession(
            url: url,
            callbackURLScheme: "chalk"
        ) { callbackURL, error in
            completion(callbackURL, error)
        }
        session.presentationContextProvider = self
        session.prefersEphemeralWebBrowserSession = false
        self.session = session
        if !session.start() {
            completion(nil, ASWebAuthenticationSessionError(.presentationContextNotProvided))
        }
    }

    func presentationAnchor(for session: ASWebAuthenticationSession) -> ASPresentationAnchor {
        UIApplication.shared.connectedScenes
            .compactMap { $0 as? UIWindowScene }
            .flatMap(\.windows)
            .first(where: \.isKeyWindow) ?? ASPresentationAnchor()
    }
}

struct SignInView: View {
    @EnvironmentObject private var store: AppStore
    @StateObject private var webAuth = WebAuthCoordinator()

    @State private var server: String = {
        let stored = UserDefaults.standard.string(forKey: "serverURL")?
            .trimmingCharacters(in: .whitespacesAndNewlines)
        return stored?.isEmpty == false ? stored! : AppStore.defaultServer
    }()
    @State private var showServer = false
    @State private var busy = false
    @State private var error: String?
    @FocusState private var serverFocused: Bool

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 0) {
                brand
                    .padding(.top, 30)

                hero
                    .padding(.top, 30)

                features
                    .padding(.top, 24)

                authCard
                    .padding(.top, 30)

                footer
                    .padding(.top, 24)
                    .padding(.bottom, 24)
            }
            .frame(maxWidth: 560, alignment: .leading)
            .padding(.horizontal, 24)
            .frame(maxWidth: .infinity)
        }
        .scrollDismissesKeyboard(.interactively)
        .background(background)
        .onAppear {
            if !store.authNotice.isNilOrEmpty, let notice = store.authNotice {
                error = notice
            }
        }
    }

    private var background: some View {
        ZStack {
            ChalkTheme.bg
            RadialGradient(
                colors: [ChalkTheme.mint.opacity(0.11), .clear],
                center: UnitPoint(x: 0.82, y: 0.02),
                startRadius: 0,
                endRadius: 420
            )
            RadialGradient(
                colors: [ChalkTheme.coral.opacity(0.05), .clear],
                center: UnitPoint(x: 0.08, y: 0.48),
                startRadius: 0,
                endRadius: 360
            )
        }
        .ignoresSafeArea()
    }

    private var brand: some View {
        HStack(spacing: 13) {
            ZStack {
                Circle()
                    .fill(ChalkTheme.mint.opacity(0.08))
                    .frame(width: 70, height: 70)
                    .blur(radius: 12)
                ChalkLogo(size: 58)
            }
            VStack(alignment: .leading, spacing: 2) {
                Text("Chalk")
                    .font(.chalkSerif(34, weight: .semibold))
                    .foregroundStyle(ChalkTheme.ink)
                ChalkEyebrow(text: "A calmer way to run your days", tint: ChalkTheme.mint)
            }
        }
        .accessibilityElement(children: .combine)
        .accessibilityLabel("Chalk")
    }

    private var hero: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("Your life,\nhandled.")
                .font(.chalkSerif(43, weight: .medium))
                .tracking(-1.4)
                .lineSpacing(-2)
                .foregroundStyle(ChalkTheme.ink)
            Text("Chalk keeps the long story, prepares a quiet briefing for your day, and follows through while you get on with it.")
                .font(.system(size: 15))
                .foregroundStyle(ChalkTheme.inkSoft)
                .lineSpacing(4)
                .fixedSize(horizontal: false, vertical: true)
                .padding(.top, 2)
        }
    }

    private var features: some View {
        VStack(alignment: .leading, spacing: 11) {
            feature(.mint, "A personal briefing, ready when you wake")
            feature(.coral, "One long conversation, with room for side threads")
            feature(.lilac, "Background follow-through, even when the app is closed")
        }
        .padding(.top, 2)
    }

    private func feature(_ accent: AccentName, _ text: String) -> some View {
        HStack(spacing: 10) {
            Circle()
                .fill(ChalkTheme.accent(accent))
                .frame(width: 5, height: 5)
                .padding(.leading, 2)
            Text(text)
                .font(.system(size: 12.5))
                .foregroundStyle(ChalkTheme.inkSoft)
                .fixedSize(horizontal: false, vertical: true)
        }
    }

    private var authCard: some View {
        ChalkCard(padding: 20, cornerRadius: 24) {
            VStack(alignment: .leading, spacing: 0) {
                Text("Welcome back")
                    .font(.chalkSerif(28, weight: .medium))
                    .foregroundStyle(ChalkTheme.ink)
                Text("Sign in with your Vortice account to pick up where you left off.")
                    .font(.system(size: 13))
                    .foregroundStyle(ChalkTheme.muted)
                    .lineSpacing(2.5)
                    .padding(.top, 5)
                    .padding(.bottom, 19)

                Button(action: beginSignIn) {
                    HStack(spacing: 9) {
                        if busy {
                            ProgressView()
                                .controlSize(.small)
                                .tint(ChalkTheme.bg)
                        } else {
                            Image(systemName: "arrow.up.right")
                                .font(.system(size: 11.5, weight: .bold))
                                .foregroundStyle(ChalkTheme.bg)
                                .frame(width: 24, height: 24)
                                .background(ChalkTheme.bg.opacity(0.09), in: Circle())
                        }
                        Text(busy ? "Opening Vortice…" : "Sign in with Vortice")
                            .font(.system(size: 15, weight: .semibold))
                            .foregroundStyle(ChalkTheme.bg)
                        Spacer(minLength: 0)
                    }
                    .padding(.horizontal, 17)
                    .padding(.vertical, 13)
                    .background(ChalkTheme.ink, in: RoundedRectangle(cornerRadius: 15, style: .continuous))
                    .opacity(busy ? 0.72 : 1)
                    .contentShape(Rectangle())
                }
                .buttonStyle(ChalkPlainButtonStyle())
                .disabled(busy)
                .accessibilityLabel("Sign in with Vortice")
                .accessibilityHint("Opens Vortice in a secure browser sheet, then returns to Chalk.")

                if let error {
                    HStack(alignment: .top, spacing: 7) {
                        Image(systemName: "info.circle")
                            .font(.system(size: 11.5, weight: .medium))
                            .padding(.top, 1)
                        Text(error)
                            .font(.system(size: 12.5))
                            .lineSpacing(2)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                    .foregroundStyle(ChalkTheme.coral)
                    .padding(.top, 13)
                    .transition(.opacity)
                }

                Button {
                    withAnimation(.easeInOut(duration: 0.18)) {
                        showServer.toggle()
                    }
                    if showServer { serverFocused = true }
                } label: {
                    HStack(spacing: 6) {
                        Image(systemName: "server.rack")
                            .font(.system(size: 10.5))
                        Text("Server")
                            .font(.system(size: 11.5, weight: .semibold))
                        Text(displayServer)
                            .font(.system(size: 11, design: .monospaced))
                            .foregroundStyle(ChalkTheme.muted)
                            .lineLimit(1)
                        Spacer(minLength: 0)
                        Image(systemName: "chevron.down")
                            .font(.system(size: 9, weight: .bold))
                            .rotationEffect(.degrees(showServer ? 180 : 0))
                    }
                    .foregroundStyle(ChalkTheme.muted)
                    .padding(.top, 17)
                    .contentShape(Rectangle())
                }
                .buttonStyle(ChalkPlainButtonStyle())
                .accessibilityLabel("Server address")
                .accessibilityHint("Shows an optional field for a local Chalk server.")

                if showServer {
                    VStack(alignment: .leading, spacing: 7) {
                        TextField(AppStore.defaultServer, text: $server)
                            .textInputAutocapitalization(.never)
                            .autocorrectionDisabled()
                            .keyboardType(.URL)
                            .focused($serverFocused)
                            .font(.system(size: 13, design: .monospaced))
                            .foregroundStyle(ChalkTheme.ink)
                            .padding(.horizontal, 12)
                            .padding(.vertical, 10)
                            .background(ChalkTheme.bg.opacity(0.55), in: RoundedRectangle(cornerRadius: 11, style: .continuous))
                            .overlay(
                                RoundedRectangle(cornerRadius: 11, style: .continuous)
                                    .stroke(ChalkTheme.lineStrong, lineWidth: 1)
                            )
                        Text("Only change this when you're running Chalk on your own machine.")
                            .font(.system(size: 10.5))
                            .foregroundStyle(ChalkTheme.muted)
                    }
                    .padding(.top, 9)
                    .transition(.opacity.combined(with: .move(edge: .top)))
                }

                Text("Chalk has no password of its own. You'll sign in at vortice.app, then come straight back here.")
                    .font(.system(size: 11))
                    .foregroundStyle(ChalkTheme.muted)
                    .lineSpacing(2.3)
                    .padding(.top, 16)
            }
        }
    }

    private var footer: some View {
        HStack {
            Text("Runs on your machine. Your life stays yours.")
                .font(.system(size: 10.5))
                .foregroundStyle(ChalkTheme.faint)
            Spacer()
            ChalkLogo(size: 18)
                .opacity(0.5)
        }
    }

    private var displayServer: String {
        let clean = server.trimmingCharacters(in: .whitespacesAndNewlines)
        if clean.isEmpty { return AppStore.defaultServer }
        return clean.replacingOccurrences(of: "https://", with: "")
            .replacingOccurrences(of: "http://", with: "")
    }

    private func beginSignIn() {
        guard !busy else { return }
        busy = true
        error = nil
        serverFocused = false
        let target = server.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            ? AppStore.defaultServer
            : server

        Task { @MainActor in
            do {
                let url = try store.authURL(server: target)
                webAuth.start(url: url) { callbackURL, authError in
                    Task { @MainActor in
                        if let authError {
                            let ns = authError as NSError
                            if ns.domain == ASWebAuthenticationSessionErrorDomain,
                               ns.code == ASWebAuthenticationSessionError.canceledLogin.rawValue {
                                error = "Sign-in was cancelled. Take your time — you can try again whenever you're ready."
                            } else {
                                error = "The Vortice page couldn't finish signing in. Try once more."
                            }
                            busy = false
                            return
                        }
                        guard let callbackURL else {
                            error = "Sign-in didn't come back with a result. Try once more."
                            busy = false
                            return
                        }
                        do {
                            try await store.completeSignIn(callback: callbackURL, server: target)
                            busy = false
                        } catch {
                            self.error = error.localizedDescription
                            busy = false
                        }
                    }
                }
            } catch {
                self.error = error.localizedDescription
                busy = false
            }
        }
    }
}

private extension Optional where Wrapped == String {
    var isNilOrEmpty: Bool { self?.isEmpty ?? true }
}
