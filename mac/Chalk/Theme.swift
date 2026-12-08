import AppKit
import SwiftUI

/// The quiet dark palette shared with the Chalk web app.
enum ChalkTheme {
    static let bg = Color(hex: 0x0b0c0d)
    static let bg2 = Color(hex: 0x0f1012)
    static let bg3 = Color(hex: 0x101214)
    static let panel = Color(hex: 0x141517)
    static let panel2 = Color(hex: 0x191a1d)
    static let panel3 = Color(hex: 0x202124)
    static let panel4 = Color(hex: 0x262a2e)
    static let ink = Color(hex: 0xf2f1ed)
    static let inkSoft = Color(hex: 0xd2d1cc)
    static let muted = Color(hex: 0x8f9095)
    static let faint = Color(hex: 0x6f7276)
    static let line = Color.white.opacity(0.075)
    static let lineStrong = Color.white.opacity(0.14)
    static let lineBright = Color.white.opacity(0.20)
    static let mint = Color(hex: 0x8fcbb4)
    static let mintDeep = Color(hex: 0xb5e4d1)
    static let mintSoft = Color(hex: 0x8fcbb4).opacity(0.11)
    static let coral = Color(hex: 0xe9a28b)
    static let coralSoft = Color(hex: 0xe9a28b).opacity(0.11)
    static let lilac = Color(hex: 0xb4a8e0)
    static let lilacSoft = Color(hex: 0xb4a8e0).opacity(0.11)
    static let sun = Color(hex: 0xe7c57e)
    static let sunSoft = Color(hex: 0xe7c57e).opacity(0.11)

    static let nsBackground = NSColor(srgbRed: 11 / 255, green: 12 / 255, blue: 13 / 255, alpha: 1)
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

enum ChalkAccent: String, CaseIterable {
    case mint
    case coral
    case lilac
    case sun

    var color: Color {
        switch self {
        case .mint: return ChalkTheme.mint
        case .coral: return ChalkTheme.coral
        case .lilac: return ChalkTheme.lilac
        case .sun: return ChalkTheme.sun
        }
    }

    var soft: Color { color.opacity(0.11) }

    var title: String { rawValue.capitalized }

    static func named(_ raw: String?) -> ChalkAccent {
        guard let raw, let value = ChalkAccent(rawValue: raw.lowercased()) else { return .mint }
        return value
    }
}

extension Font {
    static func chalkSerif(_ size: CGFloat, weight: Font.Weight = .medium) -> Font {
        .system(size: size, weight: weight, design: .serif)
    }

    static func chalkSans(_ size: CGFloat, weight: Font.Weight = .regular) -> Font {
        .system(size: size, weight: weight)
    }

    static func chalkMono(_ size: CGFloat, weight: Font.Weight = .regular) -> Font {
        .system(size: size, weight: weight, design: .monospaced)
    }
}

// MARK: - Mark

enum ChalkAssets {
    static let mark: NSImage? = {
        if let url = Bundle.main.url(forResource: "ChalkMark", withExtension: "png") {
            return NSImage(contentsOf: url)
        }
        return NSImage(named: "ChalkMark")
    }()
}

struct ChalkMarkView: View {
    var size: CGFloat = 28

    var body: some View {
        Group {
            if let image = ChalkAssets.mark {
                Image(nsImage: image)
                    .resizable()
                    .interpolation(.high)
                    .aspectRatio(contentMode: .fit)
            } else {
                Circle()
                    .fill(ChalkTheme.ink)
                    .overlay(
                        Circle()
                            .trim(from: 0.06, to: 0.82)
                            .stroke(ChalkTheme.mint, style: StrokeStyle(lineWidth: size * 0.15, lineCap: .round))
                            .padding(size * 0.22)
                    )
            }
        }
        .frame(width: size, height: size)
        .accessibilityHidden(true)
    }
}

// MARK: - Liquid Glass surface

/// A reusable glass material. On a macOS 26 SDK + Swift 6.2 compiler this uses
/// Apple's real Liquid Glass view; on older toolchains it falls back to an
/// `NSVisualEffectView` material, never a flat fill.
struct GlassSurface: NSViewRepresentable {
    var material: NSVisualEffectView.Material = .headerView
    var blendingMode: NSVisualEffectView.BlendingMode = .withinWindow
    var cornerRadius: CGFloat = 0

    func makeNSView(context: Context) -> NSView {
        #if compiler(>=6.2)
        if #available(macOS 26.0, *) {
            let glass = NSGlassEffectView()
            glass.cornerRadius = cornerRadius
            return glass
        }
        #endif
        let view = NSVisualEffectView()
        view.material = material
        view.blendingMode = blendingMode
        view.state = .active
        view.wantsLayer = true
        view.layer?.cornerRadius = cornerRadius
        view.layer?.masksToBounds = true
        return view
    }

    func updateNSView(_ nsView: NSView, context: Context) {
        #if compiler(>=6.2)
        if #available(macOS 26.0, *), let glass = nsView as? NSGlassEffectView {
            glass.cornerRadius = cornerRadius
            return
        }
        #endif
        guard let view = nsView as? NSVisualEffectView else { return }
        view.material = material
        view.blendingMode = blendingMode
        view.state = .active
        view.layer?.cornerRadius = cornerRadius
        view.layer?.masksToBounds = true
    }
}

struct GlassBackground: View {
    var material: NSVisualEffectView.Material = .headerView
    var blendingMode: NSVisualEffectView.BlendingMode = .withinWindow
    var cornerRadius: CGFloat = 0
    var tint: Color = ChalkTheme.bg.opacity(0.52)

    var body: some View {
        ZStack {
            GlassSurface(material: material, blendingMode: blendingMode, cornerRadius: cornerRadius)
            LinearGradient(
                colors: [Color.white.opacity(0.022), tint],
                startPoint: .topLeading,
                endPoint: .bottomTrailing
            )
        }
        .clipShape(RoundedRectangle(cornerRadius: cornerRadius, style: .continuous))
    }
}

// MARK: - Cards

struct ChalkCardSurface: View {
    var accent: ChalkAccent = .mint
    var cornerRadius: CGFloat = 22

    var body: some View {
        RoundedRectangle(cornerRadius: cornerRadius, style: .continuous)
            .fill(
                LinearGradient(
                    colors: [ChalkTheme.panel, ChalkTheme.bg2],
                    startPoint: .topLeading,
                    endPoint: .bottomTrailing
                )
            )
            .overlay(
                RadialGradient(
                    colors: [accent.color.opacity(0.10), .clear],
                    center: .topTrailing,
                    startRadius: 2,
                    endRadius: 440
                )
            )
            .overlay(
                RoundedRectangle(cornerRadius: cornerRadius, style: .continuous)
                    .strokeBorder(ChalkTheme.line, lineWidth: 1)
            )
    }
}

// MARK: - Buttons and fields

struct ChalkButtonStyle: ButtonStyle {
    enum Variant {
        case primary
        case secondary
        case ghost
        case danger
        case accent(ChalkAccent)
    }

    var variant: Variant = .secondary
    var compact = false

    init(_ variant: Variant = .secondary, compact: Bool = false) {
        self.variant = variant
        self.compact = compact
    }

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(.chalkSans(compact ? 11.5 : 12.5, weight: .semibold))
            .foregroundStyle(foreground)
            .padding(.horizontal, compact ? 10 : 14)
            .padding(.vertical, compact ? 6 : 9)
            .background(background)
            .clipShape(RoundedRectangle(cornerRadius: compact ? 9 : 11, style: .continuous))
            .overlay(
                RoundedRectangle(cornerRadius: compact ? 9 : 11, style: .continuous)
                    .strokeBorder(border, lineWidth: 1)
            )
            .opacity(configuration.isPressed ? 0.78 : 1)
            .scaleEffect(configuration.isPressed ? 0.985 : 1)
            .animation(.easeOut(duration: 0.12), value: configuration.isPressed)
    }

    private var foreground: Color {
        switch variant {
        case .primary: return ChalkTheme.bg
        case .secondary, .ghost: return ChalkTheme.ink
        case .danger: return ChalkTheme.coral
        case .accent(let accent): return accent.color
        }
    }

    private var background: Color {
        switch variant {
        case .primary: return ChalkTheme.ink
        case .secondary: return ChalkTheme.panel2
        case .ghost: return .clear
        case .danger: return .clear
        case .accent(let accent): return accent.soft
        }
    }

    private var border: Color {
        switch variant {
        case .primary: return ChalkTheme.ink
        case .secondary: return ChalkTheme.lineStrong
        case .ghost: return .clear
        case .danger: return ChalkTheme.coral.opacity(0.30)
        case .accent(let accent): return accent.color.opacity(0.22)
        }
    }
}

struct ChalkFieldModifier: ViewModifier {
    var monospaced = false

    func body(content: Content) -> some View {
        content
            .font(monospaced ? .chalkMono(12) : .chalkSans(13))
            .foregroundStyle(ChalkTheme.ink)
            .padding(.horizontal, 11)
            .padding(.vertical, 9)
            .background(ChalkTheme.panel2)
            .clipShape(RoundedRectangle(cornerRadius: 10, style: .continuous))
            .overlay(
                RoundedRectangle(cornerRadius: 10, style: .continuous)
                    .strokeBorder(ChalkTheme.lineStrong, lineWidth: 1)
            )
    }
}

extension View {
    func chalkField(monospaced: Bool = false) -> some View {
        modifier(ChalkFieldModifier(monospaced: monospaced))
    }
}

// MARK: - Small shared pieces

struct EyebrowText: View {
    let text: String
    var color: Color = ChalkTheme.muted

    var body: some View {
        Text(text.uppercased())
            .font(.chalkSans(9.5, weight: .bold))
            .tracking(1.45)
            .foregroundStyle(color)
    }
}

struct StatusDot: View {
    var color: Color = ChalkTheme.mint
    var size: CGFloat = 6
    var glowing = false

    var body: some View {
        Circle()
            .fill(color)
            .frame(width: size, height: size)
            .shadow(color: glowing ? color.opacity(0.6) : .clear, radius: glowing ? 5 : 0)
    }
}

struct ChalkSpinner: View {
    var size: CGFloat = 12
    var color: Color = ChalkTheme.mint
    @State private var spin = false

    var body: some View {
        Circle()
            .trim(from: 0.08, to: 0.78)
            .stroke(color, style: StrokeStyle(lineWidth: max(1.4, size * 0.12), lineCap: .round))
            .frame(width: size, height: size)
            .rotationEffect(.degrees(spin ? 360 : 0))
            .animation(.linear(duration: 0.9).repeatForever(autoreverses: false), value: spin)
            .onAppear { spin = true }
            .accessibilityHidden(true)
    }
}

struct PulseDot: View {
    var color: Color = ChalkTheme.mint
    @State private var pulse = false

    var body: some View {
        Circle()
            .fill(color)
            .frame(width: 6, height: 6)
            .scaleEffect(pulse ? 1.08 : 0.86)
            .opacity(pulse ? 1 : 0.55)
            .shadow(color: color.opacity(0.45), radius: pulse ? 8 : 3)
            .animation(.easeInOut(duration: 1.7).repeatForever(autoreverses: true), value: pulse)
            .onAppear { pulse = true }
    }
}

struct IconBadge: View {
    let symbol: String
    var accent: ChalkAccent = .mint
    var size: CGFloat = 32

    var body: some View {
        Image(systemName: symbol)
            .font(.system(size: size * 0.48, weight: .medium))
            .foregroundStyle(accent.color)
            .frame(width: size, height: size)
            .background(accent.soft)
            .clipShape(RoundedRectangle(cornerRadius: size * 0.30, style: .continuous))
    }
}

struct ChipButton: View {
    let text: String
    var active = false
    var accent: ChalkAccent = .mint
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            Text(text)
                .font(.chalkSans(11.5, weight: .semibold))
                .foregroundStyle(active ? ChalkTheme.bg : ChalkTheme.muted)
                .padding(.horizontal, 12)
                .padding(.vertical, 6)
                .background(active ? ChalkTheme.ink : Color.clear)
                .clipShape(Capsule())
                .overlay(
                    Capsule()
                        .strokeBorder(active ? Color.clear : ChalkTheme.line, lineWidth: 1)
                )
        }
        .buttonStyle(.plain)
        .onHover { hovering in
            if hovering && !active { NSCursor.pointingHand.push() } else if !active { NSCursor.pop() }
        }
    }
}

/// The small mint switch used by the web settings panel, drawn as a native
/// SwiftUI control so the on state is unmistakable on macOS.
struct ChalkSwitch: View {
    @Binding var isOn: Bool

    var body: some View {
        Button {
            withAnimation(.easeOut(duration: 0.16)) { isOn.toggle() }
        } label: {
            ZStack(alignment: isOn ? .trailing : .leading) {
                Capsule()
                    .fill(isOn ? ChalkTheme.mint.opacity(0.22) : ChalkTheme.panel3)
                    .overlay(
                        Capsule().strokeBorder(isOn ? ChalkTheme.mint.opacity(0.45) : ChalkTheme.lineStrong, lineWidth: 1)
                    )
                Circle()
                    .fill(isOn ? ChalkTheme.mint : Color(hex: 0xa4a7aa))
                    .frame(width: 16, height: 16)
                    .padding(3)
            }
            .frame(width: 40, height: 24)
        }
        .buttonStyle(.plain)
        .accessibilityElement()
        .accessibilityLabel("Toggle")
        .accessibilityValue(isOn ? "On" : "Off")
        .accessibilityAddTraits(.isButton)
    }
}

struct ChalkToastView: View {
    let toast: ChalkToast

    var body: some View {
        HStack(spacing: 9) {
            Image(systemName: toast.tone == .error ? "exclamationmark.circle" : toast.tone == .success ? "checkmark.circle" : "sparkles")
                .font(.system(size: 12, weight: .semibold))
                .foregroundStyle(toast.tone == .error ? ChalkTheme.coral : ChalkTheme.mint)
            Text(toast.text)
                .font(.chalkSans(12, weight: .medium))
                .foregroundStyle(ChalkTheme.inkSoft)
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
        .background(GlassBackground(material: .hudWindow, cornerRadius: 13, tint: ChalkTheme.bg.opacity(0.55)))
        .overlay(
            RoundedRectangle(cornerRadius: 13, style: .continuous)
                .strokeBorder(ChalkTheme.lineStrong, lineWidth: 1)
        )
        .shadow(color: .black.opacity(0.35), radius: 18, y: 8)
    }
}

// MARK: - Layouts

/// A wrapping layout used by topic and interest chips.
struct FlowLayout: Layout {
    var spacing: CGFloat = 7
    var lineSpacing: CGFloat = 7

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        let maxWidth = proposal.width ?? .greatestFiniteMagnitude
        var x: CGFloat = 0
        var y: CGFloat = 0
        var rowHeight: CGFloat = 0
        var widest: CGFloat = 0

        for subview in subviews {
            let size = subview.sizeThatFits(.unspecified)
            if x > 0 && x + size.width > maxWidth {
                widest = max(widest, x - spacing)
                x = 0
                y += rowHeight + lineSpacing
                rowHeight = 0
            }
            x += size.width + spacing
            rowHeight = max(rowHeight, size.height)
        }
        widest = max(widest, x > 0 ? x - spacing : 0)
        return CGSize(width: proposal.width ?? widest, height: y + rowHeight)
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        var x = bounds.minX
        var y = bounds.minY
        var rowHeight: CGFloat = 0

        for subview in subviews {
            let size = subview.sizeThatFits(.unspecified)
            if x > bounds.minX && x + size.width > bounds.maxX {
                x = bounds.minX
                y += rowHeight + lineSpacing
                rowHeight = 0
            }
            subview.place(
                at: CGPoint(x: x, y: y),
                proposal: ProposedViewSize(width: size.width, height: size.height)
            )
            x += size.width + spacing
            rowHeight = max(rowHeight, size.height)
        }
    }
}

/// Two top-aligned columns with proportional widths. Used by the Today hero/side pair.
struct WeightedColumns: Layout {
    var weights: [CGFloat]
    var spacing: CGFloat = 18

    private func widths(total: CGFloat, count: Int) -> [CGFloat] {
        let weights = (0..<count).map { index in
            index < self.weights.count ? max(0.01, self.weights[index]) : 1
        }
        let available = max(0, total - spacing * CGFloat(max(0, count - 1)))
        let sum = weights.reduce(0, +)
        return weights.map { available * $0 / sum }
    }

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        let count = subviews.count
        guard count > 0 else { return .zero }
        let naturalTotal = subviews.reduce(CGFloat.zero) { $0 + $1.sizeThatFits(.unspecified).width }
            + spacing * CGFloat(max(0, count - 1))
        let total = proposal.width ?? naturalTotal
        let columnWidths = widths(total: total, count: count)
        var height: CGFloat = 0
        for (index, subview) in subviews.enumerated() {
            let size = subview.sizeThatFits(ProposedViewSize(width: columnWidths[index], height: proposal.height))
            height = max(height, size.height)
        }
        return CGSize(width: total, height: height)
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        guard !subviews.isEmpty else { return }
        let columnWidths = widths(total: bounds.width, count: subviews.count)
        var x = bounds.minX
        for (index, subview) in subviews.enumerated() {
            subview.place(
                at: CGPoint(x: x, y: bounds.minY),
                proposal: ProposedViewSize(width: columnWidths[index], height: bounds.height)
            )
            x += columnWidths[index] + spacing
        }
    }
}

// MARK: - Toast model

struct ChalkToast: Identifiable, Equatable {
    enum Tone { case info, success, error }

    let id = UUID()
    let text: String
    let tone: Tone
}

// MARK: - Window drag helper

struct WindowDragArea: NSViewRepresentable {
    func makeNSView(context: Context) -> NSView {
        DragView()
    }

    func updateNSView(_ nsView: NSView, context: Context) {}

    private final class DragView: NSView {
        override var mouseDownCanMoveWindow: Bool { true }

        override func mouseDown(with event: NSEvent) {
            window?.performDrag(with: event)
        }
    }
}
