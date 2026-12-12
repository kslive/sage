//! Engine-level animation scenarios (plain kit-ui views, no app components): the Rust side of
//! the SwiftUI `Primitives.swift` scenarios of the reference animation tool (ported from ember-rs
//! `ember-visual-diff/src/anim/scenarios.rs`; the SwiftUI twin lives with the app's
//! `swiftui-ref-anim` tool). Apps append them to their own scenario list.

use kit_ui::prelude::*;

use super::{Scenario, Step};

/// `prim_matched`, `prim_text`, `prim_conditional`.
pub fn primitives() -> Vec<Scenario> {
    let mut v = Vec::new();
    // matchedGeometryEffect indicator behind differently sized labels.
    let sel = State::new(0usize);
    let s2 = sel.clone();
    let mut m = Scenario::new(
        "prim_matched",
        300.0,
        60.0,
        None,
        0.8,
        vec![(0.0, Step::run("withAnimation(spring 0.35/0.85) i = 2", move || with_animation(Animation::spring(0.35, 0.85), || s2.set(2))))],
        vec![Animation::spring(0.35, 0.85)],
        move || {
            let sel = sel.clone();
            stateful(move |scope| {
                let ns = scope.namespace();
                let cur = sel.get();
                let items: Vec<View> = (0..3usize)
                    .map(|i| {
                        let ind = if cur == i {
                            RoundedRectangle::new(8.0).fill(Color::white(0.3, 1.0)).matched_geometry_effect("ind", ns)
                        } else {
                            EmptyView::new().into_view()
                        };
                        Text::new(["A", "Bbbbbbbb", "Cccc"][i])
                            .font(Font::system(14.0, FontWeight::Regular))
                            .foreground(Color::WHITE)
                            .padding_edges(Edges::HORIZONTAL, 15.0)
                            .height(34.0)
                            .background(ind)
                    })
                    .collect();
                HStack::new(items).spacing(2.0).padding(4.0).background(Color::white(0.12, 1.0))
            })
        },
    );
    m.track = Some(Point::new(150.0, 36.0));
    v.push(m);
    // Text colour + string change under one explicit animation.
    let on = State::new(false);
    let o2 = on.clone();
    let mut text = Scenario::new(
        "prim_text",
        160.0,
        80.0,
        None,
        0.7,
        vec![(0.0, Step::run("withAnimation(linear 0.6) on", move || with_animation(Animation::linear(0.6), || o2.set(true))))],
        vec![Animation::linear(0.6)],
        move || {
            let on = on.get();
            VStack::new(views![
                Text::new("Общие").font(Font::system(20.0, FontWeight::Medium)).foreground(if on { Color::white(0.45, 1.0) } else { Color::WHITE }),
                Text::new(if on { "12:35" } else { "12:34" }).font(Font::system(20.0, FontWeight::Medium)).foreground(Color::WHITE),
            ])
            .spacing(6.0)
            .alignment(HAlign::Leading)
            .padding(10.0)
        },
    );
    text.note = "Rust animates both text changes with CATransitions (the colour change too), which the offscreen \
                 CARenderer capture does not advance: its frames jump to the end state. Verified structurally \
                 (CATransition, linear 0.6) and on screen by live QA.";
    v.push(text);
    // `.animation(_:value:)` outside an if/else + sizes and stroke width under `.animation`.
    let c = State::new(false);
    let c2 = c.clone();
    v.push(Scenario::new(
        "prim_conditional",
        300.0,
        60.0,
        None,
        0.45,
        vec![(0.0, Step::run("on = true (implicit .animation)", move || c2.set(true)))],
        vec![Animation::ease_in_out(0.3)],
        move || {
            let on = c.get();
            let orange = Color::srgb(1.0, 0.5, 0.0, 1.0);
            let gray = Color::white(0.5, 1.0);
            let boxed = if on {
                RoundedRectangle::new(6.0)
                    .fill(orange)
                    .frame(FrameSpec::fixed(60.0, 40.0))
                    .transition(Transition::opacity().combined(Transition::scale(0.5)))
            } else {
                EmptyView::new().into_view()
            };
            let active = if on { 1 } else { 0 };
            let mut row = vec![boxed.frame(FrameSpec::fixed(60.0, 40.0)).animation(Animation::ease_in_out(0.3), on)];
            for i in 0..3 {
                row.push(
                    Capsule::new()
                        .fill(if i == active { orange } else { gray })
                        .frame(FrameSpec::fixed(if i == active { 30.0 } else { 8.0 }, 8.0))
                        .animation(Animation::ease_in_out(0.3), on),
                );
            }
            row.push(Circle::new().stroke_border(Color::WHITE, if on { 4.0 } else { 0.0 }).frame(FrameSpec::fixed(30.0, 30.0)).animation(Animation::ease_in_out(0.3), on));
            HStack::new(row).spacing(20.0).padding(10.0)
        },
    ));
    v
}

#[cfg(test)]
mod tests {
    #[test]
    fn primitive_scenarios_are_named_and_expect_animations() {
        let v = super::primitives();
        let names: Vec<&str> = v.iter().map(|s| s.name).collect();
        assert_eq!(names, ["prim_matched", "prim_text", "prim_conditional"]);
        assert!(v.iter().all(|s| !s.expect.is_empty() && !s.steps.is_empty()));
    }
}
