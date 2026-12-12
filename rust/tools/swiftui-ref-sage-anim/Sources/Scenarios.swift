// sage-design animation scenarios. Mirrored 1:1 by rust/tools/sage-visual-diff/src/anim.rs (names, sizes,
// ROIs, step times, fixtures). Everything renders the ORIGINAL DesignSystem components in the dark green palette.
import CoreKit
import DesignSystem
import SwiftUI

final class Flag: ObservableObject { @Published var on: Bool; init(_ v: Bool) { on = v } }
final class Sel: ObservableObject { @Published var i: Int; init(_ v: Int) { i = v } }

func sc(_ name: String, _ w: CGFloat, _ h: CGFloat, duration: Double, _ steps: [Step],
        view: @escaping @MainActor () -> AnyView) -> Scenario {
    Scenario(name: name, width: w, height: h, roi: CGRect(x: 0, y: 0, width: w, height: h), scheme: .dark,
             duration: duration, steps: steps, view: view)
}

/// 20×20 accent box sliding 200 pt.
struct CurveBox: View {
    @ObservedObject var m: Flag
    @Environment(\.palette) private var palette
    var body: some View {
        Rectangle().fill(palette.ac).frame(width: 20, height: 20).offset(x: m.on ? 200 : 0).padding(10)
    }
}

struct SegHost: View {
    @ObservedObject var m: Sel
    var body: some View {
        SageSegmented([SegmentItem(tag: 0, label: "На Mac"), SegmentItem(tag: 1, label: "DeepSeek"), SegmentItem(tag: 2, label: "GLM")],
                      selection: Binding(get: { m.i }, set: { m.i = $0 }))
            .padding(12)
    }
}

struct ToggleHost: View {
    @ObservedObject var m: Flag
    var body: some View {
        SageToggle(isOn: Binding(get: { m.on }, set: { m.on = $0 })).padding(9)
    }
}

@MainActor func curve(_ name: String, _ what: String, _ anim: Animation, spring: Bool) -> Scenario {
    let m = Flag(false)
    return sc(name, 260, 40, duration: spring ? 0.9 : 0.5, [Step(at: 0, kind: .run(what) { withAnimation(anim) { m.on = true } })]) {
        AnyView(CurveBox(m: m))
    }
}

@MainActor func allScenarios() -> [Scenario] {
    var v = [
        curve("ds_curve_pop", "withAnimation(SageMotion.pop) on", SageMotion.pop, spring: true),
        curve("ds_curve_fade", "withAnimation(SageMotion.fade) on", SageMotion.fade, spring: false),
        curve("ds_curve_quick", "withAnimation(SageMotion.quick) on", SageMotion.quick, spring: false),
        curve("ds_curve_smooth", "withAnimation(SageMotion.smooth) on", SageMotion.smooth, spring: false),
    ]
    let sel = Sel(0)
    v.append(sc("ds_segmented_thumb", 300, 56, duration: 0.45, [
        Step(at: 0, kind: .run("withAnimation(SageMotion.smooth) selection = 2") { withAnimation(SageMotion.smooth) { sel.i = 2 } }),
    ]) { AnyView(SegHost(m: sel)) })
    let tog = Flag(false)
    v.append(sc("ds_toggle_knob", 60, 40, duration: 0.45, [
        Step(at: 0, kind: .run("withAnimation(SageMotion.smooth) isOn = true") { withAnimation(SageMotion.smooth) { tog.on = true } }),
    ]) { AnyView(ToggleHost(m: tog)) })

    let toast = Toast(icon: "✓", text: "Заметка создана", kind: .success)
    let cin = ToastCenter()
    v.append(sc("ds_toast_in", 420, 140, duration: 0.9, [Step(at: 0, kind: .run("center.show(toast)") { cin.show(toast) })]) {
        AnyView(ToastHost(cin))
    })
    let cout = ToastCenter()
    v.append(sc("ds_toast_out", 420, 140, duration: 0.9, [Step(at: 0, kind: .run("center.dismiss()") { cout.dismiss() })]) {
        cout.show(toast)
        return AnyView(ToastHost(cout))
    })

    v.append(sc("ds_loop_glow_ring", 60, 60, duration: 2.2, []) { AnyView(GlowRing().padding(20)) })
    v.append(sc("ds_loop_shimmer", 290, 40, duration: 1.8, []) { AnyView(SkeletonBar(width: 260).padding(12)) })
    v.append(sc("ds_loop_spinner", 50, 50, duration: 1.2, []) { AnyView(SageSpinner(size: 24).padding(13)) })
    v.append(sc("ds_loop_ai_glow", 220, 130, duration: 3.4, []) {
        AnyView(AIGlowCard().padding(25))
    })
    v.append(sc("ds_loop_ask_pill", 200, 56, duration: 4.8, []) { AnyView(AskSagePill("Спросить Sage") {}.padding(12)) })
    v.append(sc("ds_loop_typing_dots", 70, 32, duration: 1.3, []) { AnyView(TypingDots().padding(12)) })
    return v
}

struct AIGlowCard: View {
    @Environment(\.palette) private var palette
    var body: some View {
        RoundedRectangle(cornerRadius: 11, style: .continuous).fill(palette.bg2).frame(width: 170, height: 80)
            .aiGlowBorder(active: true, cornerRadius: 11)
    }
}
