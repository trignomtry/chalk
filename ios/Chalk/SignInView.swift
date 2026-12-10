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

    @State private var busy = false
    @State private var error: String?

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 0) {
                brand
                    .padding(.top, 30)

                authCard
                    .padding(.top, 40)

                Spacer(minLength: 24)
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
                    .frame(width: 84, height: 84)
                    .blur(radius: 12)
                ChalkLogo(size: 70)
            }
            VStack(alignment: .leading, spacing: 2) {
                Text("Chalk")
                    .font(.chalkSerif(34, weight: .semibold))
                    .foregroundStyle(ChalkTheme.ink)
            }
        }
        .accessibilityElement(children: .combine)
        .accessibilityLabel("Chalk")
    }

    private var authCard: some View {
        ChalkCard(padding: 20, cornerRadius: 24) {
            VStack(alignment: .leading, spacing: 0) {
                Text("Sign in")
                    .font(.chalkSerif(28, weight: .medium))
                    .foregroundStyle(ChalkTheme.ink)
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
            }
        }
    }

    private func beginSignIn() {
        guard !busy else { return }
        busy = true
        error = nil

        Task { @MainActor in
            do {
                let url = try store.authURL()
                webAuth.start(url: url) { callbackURL, authError in
                    Task { @MainActor in
                        if let authError {
                            let ns = authError as NSError
                            if ns.domain == ASWebAuthenticationSessionErrorDomain,
                               ns.code == ASWebAuthenticationSessionError.canceledLogin.rawValue {
                                error = "Sign-in was cancelled."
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
                            try await store.completeSignIn(callback: callbackURL)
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
