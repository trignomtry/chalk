import SwiftUI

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

/// The icon for a main section: an SF Symbol, or the Bits chalk piece for Bits.
struct SectionIcon: View {
    let section: AppSection
    var size: CGFloat = 17
    var active = false

    var body: some View {
        if section == .apps {
            BitsGlyph(size: size + 3, bold: active)
        } else {
            Image(systemName: section.symbol)
                .font(.system(size: size, weight: active ? .semibold : .regular))
        }
    }
}
