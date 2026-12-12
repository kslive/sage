// Forced-state replicas: the ORIGINAL DesignSystem bodies (Sage 1.1.0) with their private @State replaced
// by a constant, because ImageRenderer renders a single frame without events or animation ticks.
// Everything not listed here is rendered from the original components directly (CasesDesign.swift).
import CoreKit
import DesignSystem
import SwiftUI

/// SageButton.swift body, `hovering` constant.
struct ButtonForced: View {
    let title: String
    var kind: SageButtonKind = .primary
    var icon: String?
    var hovering = true
    @Environment(\.palette) private var palette

    var body: some View {
        HStack(spacing: Spacing.xs) {
            if let icon { Image(systemName: icon) }
            Text(title)
        }
        .sageType(.uiMedium)
        .foregroundStyle(foreground)
        .padding(.vertical, 9)
        .padding(.horizontal, 16)
        .background(background)
        .overlay(RoundedRectangle(cornerRadius: Radius.md, style: .continuous).strokeBorder(border, lineWidth: 1))
        .clipShape(RoundedRectangle(cornerRadius: Radius.md, style: .continuous))
    }

    private var foreground: Color {
        switch kind {
        case .primary: palette.onAccent
        case .secondary: palette.tx
        case .ghost: palette.tx2
        }
    }

    private var background: Color {
        switch kind {
        case .primary: palette.ac.opacity(hovering ? 0.92 : 1)
        case .secondary: hovering ? palette.bgh : .clear
        case .ghost: hovering ? palette.bgh : .clear
        }
    }

    private var border: Color {
        switch kind {
        case .primary: .clear
        case .secondary: palette.bd
        case .ghost: .clear
        }
    }
}

/// AskSagePill body, `hovering` and the TimelineView angle constant.
struct AskPillForced: View {
    let title: String
    var shortcut: String? = "⌘J"
    let angle: Double
    var hovering = false
    @Environment(\.palette) private var palette

    var body: some View {
        HStack(spacing: 7) {
            SparkMark(size: 14, color: palette.ac)
            Text(title).sageType(.uiMedium).foregroundStyle(palette.tx)
                .fixedSize(horizontal: true, vertical: false)
            if let shortcut {
                Text(shortcut)
                    .font(.system(size: 10, design: .monospaced))
                    .foregroundStyle(palette.tx3)
                    .padding(.horizontal, 4)
                    .overlay(RoundedRectangle(cornerRadius: 3).strokeBorder(palette.bd, lineWidth: 1))
            }
        }
        .padding(.vertical, 8)
        .padding(.horizontal, 14)
        .background(palette.bg2)
        .overlay {
            RoundedRectangle(cornerRadius: Radius.md, style: .continuous)
                .strokeBorder(
                    AngularGradient(
                        gradient: Gradient(colors: [palette.bd2, palette.ac.opacity(hovering ? 0.95 : 0.6), palette.bd2, palette.bd2]),
                        center: .center, angle: .degrees(angle)
                    ),
                    lineWidth: 1.2
                )
        }
        .clipShape(RoundedRectangle(cornerRadius: Radius.md, style: .continuous))
    }
}

/// Motion.swift ShimmerModifier, `phase` constant.
struct ShimmerForced: ViewModifier {
    let phase: CGFloat
    let palette: ThemePalette

    func body(content: Content) -> some View {
        content
            .overlay(
                GeometryReader { geo in
                    let width = geo.size.width
                    LinearGradient(colors: [.clear, palette.tx.opacity(0.06), .clear], startPoint: .leading, endPoint: .trailing)
                        .frame(width: width * 0.6)
                        .offset(x: phase * width * 1.6)
                }
            )
            .clipped()
    }
}

/// SageSpinner, `spin` replaced by a fixed rotation.
struct SpinnerForced: View {
    var size: CGFloat = 16
    var color: Color?
    let rotation: Double
    @Environment(\.palette) private var palette

    var body: some View {
        Circle()
            .trim(from: 0, to: 0.4)
            .stroke(color ?? palette.ac, style: StrokeStyle(lineWidth: 2.4, lineCap: .round))
            .frame(width: size, height: size)
            .rotationEffect(.degrees(rotation))
    }
}

/// GlowRing, `on` constant.
struct GlowRingForced: View {
    var size: CGFloat = 15
    var sparkSize: CGFloat = 9
    var corner: CGFloat?
    let on: Bool
    @Environment(\.palette) private var palette

    var body: some View {
        let corner = corner ?? size / 2
        ZStack {
            RoundedRectangle(cornerRadius: corner, style: .continuous)
                .stroke(palette.ac, lineWidth: 1.5)
                .frame(width: size, height: size)
                .scaleEffect(on ? 1.6 : 1.0)
                .opacity(on ? 0 : 0.55)
            RoundedRectangle(cornerRadius: corner, style: .continuous)
                .fill(palette.acs)
                .frame(width: size, height: size)
            SparkMark(size: sparkSize, color: palette.ac)
        }
    }
}

/// TypingDots, `phase` constant.
struct TypingDotsForced: View {
    var color: Color?
    let phase: Int
    @Environment(\.palette) private var palette

    var body: some View {
        HStack(spacing: 5) {
            ForEach(0 ..< 3, id: \.self) { i in
                Circle()
                    .fill(color ?? palette.tx3)
                    .frame(width: 6, height: 6)
                    .opacity(phase == i ? 1 : 0.25)
                    .offset(y: phase == i ? -3 : 0)
            }
        }
    }
}

/// AIGlowBorder, `rotation` constant.
struct AIGlowForced: ViewModifier {
    let active: Bool
    let cornerRadius: CGFloat
    let rotation: Double
    @Environment(\.palette) private var palette

    private var shape: RoundedRectangle { RoundedRectangle(cornerRadius: cornerRadius, style: .continuous) }

    private var sweep: AngularGradient {
        let c = palette.ac
        let glint: Color = palette.isDark ? Color(white: 1, opacity: 0.95) : c.opacity(0.45)
        return AngularGradient(
            gradient: Gradient(stops: [
                .init(color: c, location: 0.0),
                .init(color: c.opacity(0.6), location: 0.22),
                .init(color: glint, location: 0.5),
                .init(color: c.opacity(0.6), location: 0.78),
                .init(color: c, location: 1.0),
            ]),
            center: .center, angle: .degrees(rotation))
    }

    func body(content: Content) -> some View {
        content
            .overlay {
                ZStack {
                    if active {
                        shape.stroke(sweep, lineWidth: 3.5).blur(radius: 7).opacity(0.65)
                        shape.stroke(sweep, lineWidth: 2).blur(radius: 2)
                        shape.strokeBorder(sweep, lineWidth: 1.1)
                    } else {
                        shape.strokeBorder(palette.ac.opacity(0.5), lineWidth: 1)
                    }
                }
            }
    }
}

/// OnboardingBackground, `animate` constant.
struct OnboardingBackgroundForced: View {
    let animate: Bool
    @Environment(\.palette) private var palette

    var body: some View {
        GeometryReader { geo in
            ZStack {
                palette.bg
                RadialGradient(
                    gradient: Gradient(stops: [.init(color: palette.obTop, location: 0), .init(color: palette.bg, location: 0.55)]),
                    center: UnitPoint(x: 0.5, y: -0.1), startRadius: 0,
                    endRadius: max(geo.size.width, geo.size.height) * 1.1
                )
                Circle()
                    .fill(RadialGradient(gradient: Gradient(colors: [palette.acs, .clear]), center: .center, startRadius: 0, endRadius: 280))
                    .frame(width: 560, height: 560)
                    .blur(radius: 30)
                    .offset(
                        x: animate ? geo.size.width * 0.12 : -geo.size.width * 0.10,
                        y: animate ? -geo.size.height * 0.06 : geo.size.height * 0.12
                    )
                    .scaleEffect(animate ? 1.12 : 0.9)
            }
            .ignoresSafeArea()
        }
        .ignoresSafeArea()
    }
}

/// DesignSystem.swift HoverHighlight, `hovering` = true.
struct HoverHighlightForced: ViewModifier {
    let color: Color
    var radius: CGFloat = Radius.sm
    func body(content: Content) -> some View {
        content.background(RoundedRectangle(cornerRadius: radius, style: .continuous).fill(color))
    }
}
