//! Animation scenario description: the Rust side of an app's SwiftUI animation capture tool
//! (`swiftui-ref-anim`). Names, sizes, ROIs, step times and fixtures are the contract; `expect`
//! lists the animations the Swift code implies for the trigger (the structural check accepts
//! nothing else).

use std::rc::Rc;

use kit_ui::prelude::*;

/// One scheduled input of a scenario.
pub enum Step {
    Click(Point),
    Down(Point),
    Up(Point),
    Hover(Point),
    Exit,
    /// A described state change (`"withAnimation(.spring) i = 2"`).
    Run(&'static str, Rc<dyn Fn()>),
}

impl Step {
    pub fn run(what: &'static str, f: impl Fn() + 'static) -> Step {
        Step::Run(what, Rc::new(f))
    }

    pub fn label(&self) -> String {
        match self {
            Step::Click(p) => format!("click {},{}", p.x as i64, p.y as i64),
            Step::Down(p) => format!("down {},{}", p.x as i64, p.y as i64),
            Step::Up(p) => format!("up {},{}", p.x as i64, p.y as i64),
            Step::Hover(p) => format!("hover {},{}", p.x as i64, p.y as i64),
            Step::Exit => "exit".into(),
            Step::Run(w, _) => (*w).into(),
        }
    }
}

pub struct Scenario {
    pub name: &'static str,
    pub width: f64,
    pub height: f64,
    /// Captured region (points, top-left origin).
    pub roi: Rect,
    pub duration: f64,
    pub steps: Vec<(f64, Step)>,
    pub build: Rc<dyn Fn() -> View>,
    /// Animations the SwiftUI code applies to this trigger (structural check).
    pub expect: Vec<Animation>,
    /// A point (view coordinates) inside the moving element at the end but not at the start: its extents
    /// along that row are tracked per frame.
    pub track: Option<Point>,
    /// The end state equals the start (hover in/out, press/release, pulses): compare the change signal.
    pub round_trip: bool,
    /// Repeat-forever animation of this period (s): captured at an arbitrary phase on each side, so
    /// the comparison searches a phase shift up to ± period / 2.
    pub period: Option<f64>,
    pub note: &'static str,
    /// The screen changes on purpose (why): a mismatch is a deliberate change, not a failure.
    pub redesign: Option<&'static str>,
}

impl Scenario {
    /// A scenario over the whole `w`×`h` view unless `roi` narrows it; no tracking, not a round
    /// trip, not periodic, no note.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        name: &'static str,
        w: f64,
        h: f64,
        roi: Option<Rect>,
        duration: f64,
        steps: Vec<(f64, Step)>,
        expect: Vec<Animation>,
        build: impl Fn() -> View + 'static,
    ) -> Scenario {
        Scenario {
            name,
            width: w,
            height: h,
            roi: roi.unwrap_or(Rect::new(0.0, 0.0, w, h)),
            duration,
            steps,
            build: Rc::new(build),
            expect,
            track: None,
            round_trip: false,
            period: None,
            note: "",
            redesign: None,
        }
    }

    /// Same rule as the Swift capturer: Retina for small regions.
    pub fn scale(&self) -> f64 {
        if self.roi.width() * self.roi.height() > 150_000.0 { 1.0 } else { 2.0 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_scale() {
        let s = Scenario::new("s", 800.0, 600.0, None, 1.0, vec![(0.0, Step::Exit)], vec![], || EmptyView::new().into_view());
        assert_eq!((s.roi.width(), s.roi.height()), (800.0, 600.0));
        assert_eq!(s.scale(), 1.0, "large ROI captured at 1x");
        let small = Scenario::new("t", 800.0, 600.0, Some(Rect::new(0.0, 0.0, 300.0, 200.0)), 1.0, vec![], vec![], || EmptyView::new().into_view());
        assert_eq!(small.scale(), 2.0);
        assert_eq!(Step::Click(Point::new(3.7, 4.2)).label(), "click 3,4");
        assert_eq!(Step::run("go", || {}).label(), "go");
    }
}
