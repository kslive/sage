//! Animation scenarios of sage-design. Paired 1:1 with `rust/tools/swiftui-ref-sage-anim/Sources/Scenarios.swift`
//! (names, sizes, ROIs, step times, fixtures); every scenario renders in the dark green palette.
//!
//! Triggered transitions: the four `SageMotion` curves, the `SageSegmented` thumb, the `SageToggle`
//! knob, toast in/out. Repeat-forever loops (`period`): GlowRing, shimmer, spinner, AIGlowBorder,
//! AskSagePill border, TypingDots — the structural check also proves the loops are Core Animation
//! animations installed once (not per-frame main-thread updates).

use kit_ui::prelude::*;
use kit_visual_diff::anim::{Scenario, Step};
use sage_design::prelude::*;

fn dark() -> ThemePalette {
    ThemePalette::dark(AccentPreset::GREEN)
}

/// Scenario over the whole `w`×`h` view; `build` runs with the dark green palette installed.
fn sc(name: &'static str, w: f64, h: f64, duration: f64, steps: Vec<(f64, Step)>, expect: Vec<Animation>, build: impl Fn() -> View + 'static) -> Scenario {
    Scenario::new(name, w, h, None, duration, steps, expect, move || {
        set_palette(dark());
        build()
    })
}

fn periodic(mut s: Scenario, period: f64) -> Scenario {
    s.period = Some(period);
    s
}

/// A 20×20 accent box sliding 200 pt under `curve` (`withAnimation(SageMotion.x) { on = true }`).
fn curve(name: &'static str, what: &'static str, anim: Animation) -> Scenario {
    let on = State::new(false);
    let o = on.clone();
    let mut s = sc(
        name,
        260.0,
        40.0,
        if anim.spring_params().is_some() { 0.9 } else { 0.5 },
        vec![(0.0, Step::run(what, move || with_animation(anim, || o.set(true))))],
        vec![anim],
        move || {
            Rectangle::new().fill(dark().ac).frame(FrameSpec::fixed(20.0, 20.0)).offset(if on.get() { 200.0 } else { 0.0 }, 0.0).padding(10.0)
        },
    );
    s.track = Some(Point::new(225.0, 20.0));
    s
}

pub fn scenarios() -> Vec<Scenario> {
    let mut v = vec![
        curve("ds_curve_pop", "withAnimation(SageMotion.pop) on", SageMotion::pop()),
        curve("ds_curve_fade", "withAnimation(SageMotion.fade) on", SageMotion::fade()),
        curve("ds_curve_quick", "withAnimation(SageMotion.quick) on", SageMotion::quick()),
        curve("ds_curve_smooth", "withAnimation(SageMotion.smooth) on", SageMotion::smooth()),
    ];

    // SageSegmented: thumb slides 0 → 2 (matchedGeometryEffect "segThumb", smooth).
    let sel = State::new(0_usize);
    let s2 = sel.clone();
    let mut seg = sc(
        "ds_segmented_thumb",
        300.0,
        56.0,
        0.45,
        vec![(0.0, Step::run("withAnimation(SageMotion.smooth) selection = 2", move || with_animation(SageMotion::smooth(), || s2.set(2))))],
        vec![SageMotion::smooth()],
        move || {
            sage_segmented(
                vec![SegmentItem::new(0, "На Mac"), SegmentItem::new(1, "DeepSeek"), SegmentItem::new(2, "GLM")],
                sel.binding(),
                false,
            )
            .padding(12.0)
        },
    );
    seg.note = "A single highlight moves under all three labels. Colour interpolates through each glyph mask, \
                while SF weight follows the selected state. The accent variant is covered by engine_ui.";
    v.push(seg);

    // SageToggle: knob slides, fill cross-fades (smooth).
    let on = State::new(false);
    let o2 = on.clone();
    v.push(sc(
        "ds_toggle_knob",
        60.0,
        40.0,
        0.45,
        vec![(0.0, Step::run("withAnimation(SageMotion.smooth) isOn = true", move || with_animation(SageMotion::smooth(), || o2.set(true))))],
        vec![SageMotion::smooth()],
        move || sage_toggle(on.binding()).padding(9.0),
    ));

    // ToastHost: in (.move(trailing) + .opacity, pop) and out.
    let toast = Toast::new(1, "✓", "Заметка создана", ToastKind::Success);
    let current: State<Option<Toast>> = State::new(None);
    let (c2, t2) = (current.clone(), toast.clone());
    v.push(sc(
        "ds_toast_in",
        420.0,
        140.0,
        0.9,
        vec![(0.0, Step::run("center.show(toast)", move || c2.set(Some(t2.clone()))))],
        vec![SageMotion::pop()],
        move || toast_host(current.get().as_ref(), None),
    ));
    let current: State<Option<Toast>> = State::new(Some(toast));
    let c3 = current.clone();
    v.push(sc(
        "ds_toast_out",
        420.0,
        140.0,
        0.9,
        vec![(0.0, Step::run("center.dismiss()", move || c3.set(None)))],
        vec![SageMotion::pop()],
        move || toast_host(current.get().as_ref(), None),
    ));

    // Repeat-forever loops (render-server CA animations).
    v.push(periodic(
        sc("ds_loop_glow_ring", 60.0, 60.0, 2.2, vec![], vec![Animation::ease_in_out(GLOW_RING_HALF_PERIOD).repeat_forever(true)], || {
            glow_ring(15.0, 9.0, None).padding(20.0)
        }),
        2.0 * GLOW_RING_HALF_PERIOD,
    ));
    v.push(periodic(
        sc("ds_loop_shimmer", 290.0, 40.0, 1.8, vec![], vec![Animation::linear(SHIMMER_PERIOD).repeat_forever(false)], || {
            skeleton_bar(Some(260.0), 11.0, true).padding(12.0)
        }),
        SHIMMER_PERIOD,
    ));
    v.push(periodic(
        sc("ds_loop_spinner", 50.0, 50.0, 1.2, vec![], vec![Animation::linear(SPINNER_PERIOD).repeat_forever(false)], || {
            sage_spinner(24.0, None).padding(13.0)
        }),
        SPINNER_PERIOD,
    ));
    v.push(periodic(
        sc("ds_loop_ai_glow", 220.0, 130.0, 3.4, vec![], vec![Animation::linear(AI_GLOW_PERIOD).repeat_forever(false)], || {
            ai_glow_border(RoundedRectangle::new(11.0).fill(dark().bg2).frame(FrameSpec::fixed(170.0, 80.0)), true, 11.0).padding(25.0)
        }),
        AI_GLOW_PERIOD,
    ));
    let mut pill = periodic(
        sc("ds_loop_ask_pill", 200.0, 56.0, 4.8, vec![], vec![Animation::linear(ASK_PILL_PERIOD).repeat_forever(false)], || {
            ask_sage_pill("Спросить Sage", Some("⌘J"), || {}).padding(12.0)
        }),
        ASK_PILL_PERIOD,
    );
    pill.redesign = Some("1.1.0 redraws the sweep in a 24 fps TimelineView (main thread); 2.0 rotates it with one CA loop (smooth, 0 % main)");
    v.push(pill);
    let mut dots = periodic(
        sc(
            "ds_loop_typing_dots",
            70.0,
            32.0,
            1.3,
            vec![],
            vec![
                Animation::ease_in_out(TYPING_DOTS_STEP).repeat_forever_rest(true, TYPING_DOTS_STEP),
                Animation::ease_in_out(TYPING_DOTS_STEP).repeat_forever_visit(TYPING_DOTS_STEP),
            ],
            || typing_dots(None).padding(12.0),
        ),
        3.0 * TYPING_DOTS_STEP,
    );
    dots.redesign = Some(
        "1.1.0 steps the phase every 300 ms from a main-actor .task loop; 2.0 runs the same steady-state timeline as one CA group per dot (0 % main); dot 0 rises during the first 0.3 s instead of starting lit",
    );
    v.push(dots);
    v
}
