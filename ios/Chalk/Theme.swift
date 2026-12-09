import SwiftUI

/// The same quiet dark palette as the web app.
enum ChalkTheme {
    static let bg = Color(hex: 0x0a0b0c)
    static let bg2 = Color(hex: 0x0d0f10)
    static let bg3 = Color(hex: 0x101214)
    static let panel = Color(hex: 0x121416)
    static let panel2 = Color(hex: 0x17191c)
    static let panel3 = Color(hex: 0x1e2124)
    static let panel4 = Color(hex: 0x262a2e)
    static let ink = Color(hex: 0xf4f2ed)
    static let inkSoft = Color(hex: 0xc8c6bf)
    static let muted = Color(hex: 0x8d8f92)
    static let faint = Color(hex: 0x7b7e82)
    static let line = Color.white.opacity(0.07)
    static let lineStrong = Color.white.opacity(0.13)
    static let lineBright = Color.white.opacity(0.2)
    static let mint = Color(hex: 0x98d2ba)
    static let mintDeep = Color(hex: 0xbce8d4)
    static let mintSoft = Color(hex: 0x98d2ba).opacity(0.1)
    static let coral = Color(hex: 0xe7a58f)
    static let coralSoft = Color(hex: 0xe7a58f).opacity(0.1)
    static let lilac = Color(hex: 0xb8ade2)
    static let lilacSoft = Color(hex: 0xb8ade2).opacity(0.1)
    static let sun = Color(hex: 0xe5c783)
    static let sunSoft = Color(hex: 0xe5c783).opacity(0.1)

    static func accent(_ name: AccentName) -> Color {
        switch name {
        case .mint: return mint
        case .coral: return coral
        case .lilac: return lilac
        case .sun: return sun
        }
    }

    static func accentSoft(_ name: AccentName) -> Color {
        switch name {
        case .mint: return mintSoft
        case .coral: return coralSoft
        case .lilac: return lilacSoft
        case .sun: return sunSoft
        }
    }
}

extension Color {
    init(hex: UInt32) {
        self.init(
            .sRGB,
            red: Double((hex >> 16) & 0xff) / 255,
            green: Double((hex >> 8) & 0xff) / 255,
            blue: Double(hex & 0xff) / 255,
            opacity: 1
        )
    }
}

extension Font {
    static func chalkSerif(_ size: CGFloat, weight: Font.Weight = .regular) -> Font {
        .system(size: size, weight: weight, design: .serif)
    }

    static func chalkMono(_ size: CGFloat, weight: Font.Weight = .regular) -> Font {
        .system(size: size, weight: weight, design: .monospaced)
    }
}

/// The transparent Chalk mark from Assets.xcassets. It replaces the old hand-drawn shape
/// everywhere the app used to draw its own logo.
struct ChalkLogo: View {
    var size: CGFloat = 26

    var body: some View {
        Image("ChalkMark")
            .resizable()
            .interpolation(.high)
            .antialiased(true)
            .scaledToFit()
            .frame(width: size, height: size)
            .accessibilityHidden(true)
    }
}

/// A quiet brand row used at the top of Today, Chat, Feed and Settings.
struct ChalkBrandBar<Trailing: View>: View {
    var subtitle: String?
    let trailing: () -> Trailing

    init(subtitle: String? = nil, @ViewBuilder trailing: @escaping () -> Trailing) {
        self.subtitle = subtitle
        self.trailing = trailing
    }

    var body: some View {
        HStack(spacing: 10) {
            ChalkLogo(size: 27)
            VStack(alignment: .leading, spacing: 0) {
                Text("Chalk")
                    .font(.chalkSerif(21, weight: .semibold))
                    .foregroundStyle(ChalkTheme.ink)
                if let subtitle {
                    Text(subtitle)
                        .font(.system(size: 10.5, weight: .medium))
                        .foregroundStyle(ChalkTheme.muted)
                        .lineLimit(1)
                }
            }
            Spacer(minLength: 8)
            trailing()
        }
    }
}

extension ChalkBrandBar where Trailing == EmptyView {
    init(subtitle: String? = nil) {
        self.init(subtitle: subtitle) { EmptyView() }
    }
}

struct ChalkCard<Content: View>: View {
    var padding: CGFloat
    var cornerRadius: CGFloat
    var accent: AccentName?
    let content: Content

    init(
        padding: CGFloat = 16,
        cornerRadius: CGFloat = 20,
        accent: AccentName? = nil,
        @ViewBuilder content: () -> Content
    ) {
        self.padding = padding
        self.cornerRadius = cornerRadius
        self.accent = accent
        self.content = content()
    }

    var body: some View {
        content
            .padding(padding)
            .background(
                ZStack {
                    RoundedRectangle(cornerRadius: cornerRadius, style: .continuous)
                        .fill(
                            LinearGradient(
                                colors: [ChalkTheme.panel, ChalkTheme.bg2],
                                startPoint: .topLeading,
                                endPoint: .bottomTrailing
                            )
                        )
                    if let accent {
                        RoundedRectangle(cornerRadius: cornerRadius, style: .continuous)
                            .fill(
                                RadialGradient(
                                    colors: [ChalkTheme.accent(accent).opacity(0.13), .clear],
                                    center: .topTrailing,
                                    startRadius: 0,
                                    endRadius: 230
                                )
                            )
                    }
                }
            )
            .overlay(
                RoundedRectangle(cornerRadius: cornerRadius, style: .continuous)
                    .stroke(accent == nil ? ChalkTheme.line : ChalkTheme.accent(accent!).opacity(0.13), lineWidth: 1)
            )
    }
}

// MARK: - Liquid Glass with a material fallback

extension View {
    /// Liquid Glass where the SDK knows it, and a dark translucent material on iOS 17/18.
    @ViewBuilder
    func chalkGlass<S: InsettableShape>(
        in shape: S,
        tint: Color = .clear,
        stroke: Bool = true
    ) -> some View {
        #if compiler(>=6.2)
        if #available(iOS 26.0, *) {
            self.glassEffect(.regular.tint(tint), in: shape)
        } else {
            self.chalkMaterial(in: shape, stroke: stroke)
        }
        #else
        self.chalkMaterial(in: shape, stroke: stroke)
        #endif
    }

    func chalkMaterial<S: InsettableShape>(in shape: S, stroke: Bool = true) -> some View {
        self
            .background(.ultraThinMaterial, in: shape)
            .background(ChalkTheme.bg2.opacity(0.55), in: shape)
            .overlay {
                if stroke {
                    shape.stroke(ChalkTheme.lineStrong, lineWidth: 1)
                }
            }
    }

    func chalkScreen() -> some View {
        self
            .background(ChalkTheme.bg.ignoresSafeArea())
            .preferredColorScheme(.dark)
    }

    func chalkPressable() -> some View {
        self.buttonStyle(ChalkPlainButtonStyle())
    }
}

struct ChalkPlainButtonStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .scaleEffect(configuration.isPressed ? 0.985 : 1)
            .opacity(configuration.isPressed ? 0.82 : 1)
            .animation(.easeOut(duration: 0.12), value: configuration.isPressed)
    }
}

/// On iOS 26 the system tab bar is already Liquid Glass, so leave it alone. Older SDKs get
/// the closest dark translucent material.
struct ChalkTabBarStyle: ViewModifier {
    @ViewBuilder
    func body(content: Content) -> some View {
        #if compiler(>=6.2)
        if #available(iOS 26.0, *) {
            content.tint(ChalkTheme.mint)
        } else {
            legacy(content)
        }
        #else
        legacy(content)
        #endif
    }

    private func legacy<S: View>(_ content: S) -> some View {
        content
            .tint(ChalkTheme.mint)
            .toolbarBackground(.visible, for: .tabBar)
            .toolbarBackground(.ultraThinMaterial, for: .tabBar)
            .toolbarColorScheme(.dark, for: .tabBar)
    }
}

struct ChalkPrimaryButtonStyle: ButtonStyle {
    var enabled: Bool = true

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(.system(size: 15, weight: .semibold))
            .foregroundStyle(ChalkTheme.bg)
            .frame(maxWidth: .infinity)
            .padding(.vertical, 14)
            .background(
                RoundedRectangle(cornerRadius: 15, style: .continuous)
                    .fill(ChalkTheme.ink)
            )
            .opacity(enabled ? (configuration.isPressed ? 0.8 : 1) : 0.35)
            .scaleEffect(configuration.isPressed ? 0.99 : 1)
            .animation(.easeOut(duration: 0.12), value: configuration.isPressed)
    }
}

struct ChalkSoftButtonStyle: ButtonStyle {
    var tint: Color = ChalkTheme.mint
    var enabled: Bool = true

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(.system(size: 13, weight: .semibold))
            .foregroundStyle(tint)
            .padding(.horizontal, 14)
            .padding(.vertical, 9)
            .background(tint.opacity(0.1), in: Capsule())
            .overlay(Capsule().stroke(tint.opacity(0.22), lineWidth: 1))
            .opacity(enabled ? (configuration.isPressed ? 0.7 : 1) : 0.4)
    }
}

// MARK: - Small pieces

struct ChalkEyebrow: View {
    let text: String
    var tint: Color = ChalkTheme.muted

    var body: some View {
        Text(text)
            .font(.system(size: 10.5, weight: .bold))
            .textCase(.uppercase)
            .tracking(1.35)
            .foregroundStyle(tint)
    }
}

struct AccentDot: View {
    var accent: AccentName = .mint
    var size: CGFloat = 6

    var body: some View {
        Circle()
            .fill(ChalkTheme.accent(accent))
            .frame(width: size, height: size)
    }
}

struct ChalkSectionHeading: View {
    let title: String
    var subtitle: String? = nil
    var body: some View {
        VStack(alignment: .leading, spacing: 3) {
            ChalkEyebrow(text: title)
            if let subtitle {
                Text(subtitle)
                    .font(.system(size: 11.5))
                    .foregroundStyle(ChalkTheme.muted)
                    .lineSpacing(2)
            }
        }
    }
}

struct ActivityPulse: View {
    @State private var on = false

    var body: some View {
        Circle()
            .fill(ChalkTheme.mint)
            .frame(width: 6, height: 6)
            .opacity(on ? 1 : 0.35)
            .scaleEffect(on ? 1 : 0.8)
            .animation(.easeInOut(duration: 1.15).repeatForever(autoreverses: true), value: on)
            .onAppear { on = true }
            .accessibilityHidden(true)
    }
}

struct TypingDots: View {
    @State private var phase = 0.0

    var body: some View {
        HStack(spacing: 3) {
            ForEach(0..<3) { index in
                Circle()
                    .fill(ChalkTheme.muted)
                    .frame(width: 3.5, height: 3.5)
                    .opacity(0.45 + 0.25 * sin(phase + Double(index) * 1.2))
            }
        }
        .onAppear {
            withAnimation(.linear(duration: 1.2).repeatForever(autoreverses: false)) {
                phase = .pi * 2
            }
        }
        .accessibilityHidden(true)
    }
}

enum Haptics {
    static func tap() {
        let generator = UIImpactFeedbackGenerator(style: .light)
        generator.prepare()
        generator.impactOccurred()
    }

    static func success() {
        UINotificationFeedbackGenerator().notificationOccurred(.success)
    }

    static func warning() {
        UINotificationFeedbackGenerator().notificationOccurred(.warning)
    }
}

// MARK: - Calm skeleton

struct SkeletonBar: View {
    var width: CGFloat? = nil
    var height: CGFloat = 12
    @State private var lit = false

    var body: some View {
        RoundedRectangle(cornerRadius: height / 2, style: .continuous)
            .fill(ChalkTheme.panel3)
            .frame(width: width, height: height)
            .overlay(alignment: .leading) {
                RoundedRectangle(cornerRadius: height / 2, style: .continuous)
                    .fill(
                        LinearGradient(
                            colors: [.clear, Color.white.opacity(0.05), .clear],
                            startPoint: .leading,
                            endPoint: .trailing
                        )
                    )
                    .scaleEffect(x: lit ? 1 : 0.2, anchor: .leading)
                    .opacity(lit ? 0.9 : 0.3)
            }
            .clipShape(RoundedRectangle(cornerRadius: height / 2, style: .continuous))
            .onAppear {
                withAnimation(.easeInOut(duration: 1.6).repeatForever(autoreverses: true)) {
                    lit = true
                }
            }
            .accessibilityHidden(true)
    }
}

// MARK: - Bits icon

/// The Bits icon: a short stick of chalk with its end snapped off and two crumbs falling away.
/// Drawn on the same 24-point grid as the web icon so Mac, iPhone and web match exactly.
struct BitsStick: Shape {
    func path(in rect: CGRect) -> Path {
        let k = rect.width / 24
        func p(_ x: CGFloat, _ y: CGFloat) -> CGPoint { CGPoint(x: rect.minX + x * k, y: rect.minY + y * k) }
        var path = Path()
        path.move(to: p(8.19, 4.42))
        path.addLine(to: p(17.1, 11.37))
        path.addLine(to: p(17.23, 13.64))
        path.addLine(to: p(14.91, 13.85))
        path.addLine(to: p(15.11, 16.03))
        path.addLine(to: p(13.32, 16.54))
        path.addLine(to: p(4.25, 9.46))
        path.addQuadCurve(to: p(3.87, 6.37), control: p(2.52, 8.1))
        path.addLine(to: p(5.11, 4.79))
        path.addQuadCurve(to: p(8.19, 4.42), control: p(6.46, 3.06))
        path.closeSubpath()
        return path
    }
}

struct BitsCrumbs: Shape {
    func path(in rect: CGRect) -> Path {
        let k = rect.width / 24
        func p(_ x: CGFloat, _ y: CGFloat) -> CGPoint { CGPoint(x: rect.minX + x * k, y: rect.minY + y * k) }
        var path = Path()
        path.move(to: p(20.31, 17.73))
        path.addLine(to: p(18.47, 18.31))
        path.addLine(to: p(17.69, 17.07))
        path.addLine(to: p(19.53, 16.49))
        path.closeSubpath()
        path.move(to: p(16.32, 20.89))
        path.addLine(to: p(14.92, 20.59))
        path.addLine(to: p(14.88, 19.51))
        path.addLine(to: p(16.28, 19.81))
        path.closeSubpath()
        return path
    }
}

struct BitsGlyph: View {
    var size: CGFloat = 17
    var bold = false

    var body: some View {
        let line = size * (bold ? 1.95 : 1.7) / 24
        ZStack {
            BitsStick()
                .stroke(style: StrokeStyle(lineWidth: line, lineCap: .round, lineJoin: .round))
            BitsCrumbs()
                .stroke(style: StrokeStyle(lineWidth: line * 0.6, lineCap: .round, lineJoin: .round))
            BitsCrumbs()
                .fill()
        }
        .frame(width: size, height: size)
        .accessibilityHidden(true)
    }
}

/// The Bits tab icon as a template image, so the tab bar can tint it like an SF Symbol.
@MainActor
enum BitsTabIcon {
    static let image: UIImage = {
        let renderer = ImageRenderer(content: BitsGlyph(size: 25, bold: false).foregroundStyle(Color.black))
        renderer.scale = UIScreen.main.scale
        return (renderer.uiImage ?? UIImage()).withRenderingMode(.alwaysTemplate)
    }()
}

