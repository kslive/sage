//! `Icons/SVGPath.swift` — minimal SVG path (`d`) parser → kit-ui path, scaled into a rect.
//! Supports M m L l H h V v C c S s Q q A a Z z (enough for the mockup icons). Arcs must be written
//! with SPACES between the flags (`a1.5 1.5 0 0 1 1.5 -1.5`), like Swift: the tokenizer would read
//! `011.5` as one number.

use kit_ui::prelude::*;
use kit_ui::shape::PathEl;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Token {
    Command(char),
    Number(f64),
}

/// A parsed path in viewBox coordinates (only move/line/quad/cubic/close).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct SvgPath {
    pub els: Vec<PathEl>,
}

impl SvgPath {
    /// `SVGPath.path(d, viewBox:)`.
    pub fn parse(d: &str) -> SvgPath {
        let tokens = tokenize(d);
        let mut p = Parser { out: Vec::new(), tokens, index: 0, current: Point::ZERO, last_control: None };
        p.run();
        SvgPath { els: p.out }
    }

    pub fn is_empty(&self) -> bool {
        self.els.is_empty()
    }

    /// Path scaled from `view_box` into `rect` (`SVGShape.path(in:)`: scale x/y, then translate).
    pub fn fitted(&self, view_box: Size, rect: Rect) -> PathData {
        let sx = rect.size.width / view_box.width;
        let sy = rect.size.height / view_box.height;
        let t = |q: &Point| Point::new(q.x * sx + rect.origin.x, q.y * sy + rect.origin.y);
        PathData {
            els: self
                .els
                .iter()
                .map(|e| match e {
                    PathEl::MoveTo(q) => PathEl::MoveTo(t(q)),
                    PathEl::LineTo(q) => PathEl::LineTo(t(q)),
                    PathEl::QuadTo(q, c) => PathEl::QuadTo(t(q), t(c)),
                    PathEl::CubicTo(q, a, b) => PathEl::CubicTo(t(q), t(a), t(b)),
                    other => other.clone(),
                })
                .collect(),
        }
    }

    /// `Path.boundingRect` — control-point-free bounds of the curve (cubic/quad extrema solved).
    pub fn bounding_rect(&self) -> Rect {
        let mut b = Bounds::default();
        let mut cur = Point::ZERO;
        for e in &self.els {
            match e {
                PathEl::MoveTo(q) | PathEl::LineTo(q) => {
                    b.add(*q);
                    cur = *q;
                }
                PathEl::QuadTo(q, c) => {
                    // Elevate to a cubic.
                    let c1 = Point::new(cur.x + 2.0 / 3.0 * (c.x - cur.x), cur.y + 2.0 / 3.0 * (c.y - cur.y));
                    let c2 = Point::new(q.x + 2.0 / 3.0 * (c.x - q.x), q.y + 2.0 / 3.0 * (c.y - q.y));
                    b.cubic(cur, c1, c2, *q);
                    cur = *q;
                }
                PathEl::CubicTo(q, c1, c2) => {
                    b.cubic(cur, *c1, *c2, *q);
                    cur = *q;
                }
                _ => {}
            }
        }
        b.rect()
    }
}

#[derive(Default)]
struct Bounds {
    min: Option<Point>,
    max: Point,
}

impl Bounds {
    fn add(&mut self, p: Point) {
        match self.min {
            None => {
                self.min = Some(p);
                self.max = p;
            }
            Some(m) => {
                self.min = Some(Point::new(m.x.min(p.x), m.y.min(p.y)));
                self.max = Point::new(self.max.x.max(p.x), self.max.y.max(p.y));
            }
        }
    }
    fn cubic(&mut self, p0: Point, p1: Point, p2: Point, p3: Point) {
        self.add(p0);
        self.add(p3);
        for (a, b, c, d) in [(p0.x, p1.x, p2.x, p3.x), (p0.y, p1.y, p2.y, p3.y)] {
            // Derivative coefficients of the cubic Bézier in one axis.
            let qa = -a + 3.0 * b - 3.0 * c + d;
            let qb = 2.0 * (a - 2.0 * b + c);
            let qc = b - a;
            let mut ts = Vec::new();
            if qa.abs() < 1e-12 {
                if qb.abs() > 1e-12 {
                    ts.push(-qc / qb);
                }
            } else {
                let disc = qb * qb - 4.0 * qa * qc;
                if disc >= 0.0 {
                    let s = disc.sqrt();
                    ts.push((-qb + s) / (2.0 * qa));
                    ts.push((-qb - s) / (2.0 * qa));
                }
            }
            for t in ts.into_iter().filter(|t| *t > 0.0 && *t < 1.0) {
                let mt = 1.0 - t;
                let at = |u0: f64, u1: f64, u2: f64, u3: f64| {
                    mt * mt * mt * u0 + 3.0 * mt * mt * t * u1 + 3.0 * mt * t * t * u2 + t * t * t * u3
                };
                self.add(Point::new(at(p0.x, p1.x, p2.x, p3.x), at(p0.y, p1.y, p2.y, p3.y)));
            }
        }
    }
    fn rect(&self) -> Rect {
        match self.min {
            None => Rect::new(0.0, 0.0, 0.0, 0.0),
            Some(m) => Rect::new(m.x, m.y, self.max.x - m.x, self.max.y - m.y),
        }
    }
}

struct Parser {
    out: Vec<PathEl>,
    tokens: Vec<Token>,
    index: usize,
    current: Point,
    last_control: Option<Point>,
}

impl Parser {
    fn next_number(&mut self) -> Option<f64> {
        match self.tokens.get(self.index) {
            Some(Token::Number(v)) => {
                self.index += 1;
                Some(*v)
            }
            _ => None,
        }
    }

    fn numbers<const N: usize>(&mut self) -> Option<[f64; N]> {
        let mut a = [0.0; N];
        for v in &mut a {
            *v = self.next_number()?;
        }
        Some(a)
    }

    fn pt(&self, relative: bool, x: f64, y: f64) -> Point {
        if relative { Point::new(self.current.x + x, self.current.y + y) } else { Point::new(x, y) }
    }

    fn run(&mut self) {
        let mut command = ' ';
        let mut sub_start = Point::ZERO;
        while self.index < self.tokens.len() {
            if let Token::Command(c) = self.tokens[self.index] {
                command = c;
                self.index += 1;
                if c == 'Z' || c == 'z' {
                    self.out.push(PathEl::Close);
                    self.current = sub_start;
                    continue;
                }
            }
            let rel = command.is_lowercase();
            match command.to_ascii_lowercase() {
                'm' => {
                    let Some([x, y]) = self.numbers::<2>() else {
                        self.index += 1;
                        continue;
                    };
                    self.current = self.pt(rel, x, y);
                    self.out.push(PathEl::MoveTo(self.current));
                    sub_start = self.current;
                    command = if rel { 'l' } else { 'L' };
                    self.last_control = None;
                }
                'l' => {
                    let Some([x, y]) = self.numbers::<2>() else {
                        self.index += 1;
                        continue;
                    };
                    self.current = self.pt(rel, x, y);
                    self.out.push(PathEl::LineTo(self.current));
                    self.last_control = None;
                }
                'h' => {
                    let Some([x]) = self.numbers::<1>() else {
                        self.index += 1;
                        continue;
                    };
                    self.current = Point::new(if rel { self.current.x + x } else { x }, self.current.y);
                    self.out.push(PathEl::LineTo(self.current));
                    self.last_control = None;
                }
                'v' => {
                    let Some([y]) = self.numbers::<1>() else {
                        self.index += 1;
                        continue;
                    };
                    self.current = Point::new(self.current.x, if rel { self.current.y + y } else { y });
                    self.out.push(PathEl::LineTo(self.current));
                    self.last_control = None;
                }
                'c' => {
                    let Some([x1, y1, x2, y2, x, y]) = self.numbers::<6>() else {
                        self.index += 1;
                        continue;
                    };
                    let c1 = self.pt(rel, x1, y1);
                    let c2 = self.pt(rel, x2, y2);
                    let end = self.pt(rel, x, y);
                    self.out.push(PathEl::CubicTo(end, c1, c2));
                    self.last_control = Some(c2);
                    self.current = end;
                }
                's' => {
                    let Some([x2, y2, x, y]) = self.numbers::<4>() else {
                        self.index += 1;
                        continue;
                    };
                    let c2 = self.pt(rel, x2, y2);
                    let end = self.pt(rel, x, y);
                    let cur = self.current;
                    let c1 = self.last_control.map_or(cur, |l| Point::new(2.0 * cur.x - l.x, 2.0 * cur.y - l.y));
                    self.out.push(PathEl::CubicTo(end, c1, c2));
                    self.last_control = Some(c2);
                    self.current = end;
                }
                'q' => {
                    let Some([x1, y1, x, y]) = self.numbers::<4>() else {
                        self.index += 1;
                        continue;
                    };
                    let c = self.pt(rel, x1, y1);
                    let end = self.pt(rel, x, y);
                    self.out.push(PathEl::QuadTo(end, c));
                    self.last_control = Some(c);
                    self.current = end;
                }
                'a' => {
                    let Some([rx, ry, _rot, large, sweep, x, y]) = self.numbers::<7>() else {
                        self.index += 1;
                        continue;
                    };
                    let end = self.pt(rel, x, y);
                    self.arc(end, rx, ry, large != 0.0, sweep != 0.0);
                }
                _ => self.index += 1,
            }
        }
    }

    /// `addArc` — endpoint → centre parameterisation (rotation ignored, like Swift), split into
    /// ≤ 90° cubic segments.
    fn arc(&mut self, end: Point, rx_in: f64, ry_in: f64, large: bool, sweep: bool) {
        let start = self.current;
        let (mut rx, mut ry) = (rx_in.abs(), ry_in.abs());
        if rx == 0.0 || ry == 0.0 {
            self.out.push(PathEl::LineTo(end));
            self.current = end;
            return;
        }
        let x1p = (start.x - end.x) / 2.0;
        let y1p = (start.y - end.y) / 2.0;
        let lambda = x1p * x1p / (rx * rx) + y1p * y1p / (ry * ry);
        if lambda > 1.0 {
            let s = lambda.sqrt();
            rx *= s;
            ry *= s;
        }
        let sign = if large != sweep { 1.0 } else { -1.0 };
        let num = (rx * rx * ry * ry - rx * rx * y1p * y1p - ry * ry * x1p * x1p).max(0.0);
        let den = rx * rx * y1p * y1p + ry * ry * x1p * x1p;
        let co = if den == 0.0 { 0.0 } else { sign * (num / den).sqrt() };
        let cxp = co * rx * y1p / ry;
        let cyp = co * -ry * x1p / rx;
        let cx = cxp + (start.x + end.x) / 2.0;
        let cy = cyp + (start.y + end.y) / 2.0;
        let theta1 = ((y1p - cyp) / ry).atan2((x1p - cxp) / rx);
        let mut d_theta = ((-y1p - cyp) / ry).atan2((-x1p - cxp) / rx) - theta1;
        if !sweep && d_theta > 0.0 {
            d_theta -= 2.0 * std::f64::consts::PI;
        }
        if sweep && d_theta < 0.0 {
            d_theta += 2.0 * std::f64::consts::PI;
        }
        let segments = ((d_theta.abs() / (std::f64::consts::PI / 2.0)).ceil() as usize).max(1);
        let delta = d_theta / segments as f64;
        let t = 4.0 / 3.0 * (delta / 4.0).tan();
        let mut a = theta1;
        for _ in 0..segments {
            let (sin_a, cos_a) = a.sin_cos();
            let (sin_b, cos_b) = (a + delta).sin_cos();
            let p0 = Point::new(cx + rx * cos_a, cy + ry * sin_a);
            let p3 = Point::new(cx + rx * cos_b, cy + ry * sin_b);
            let c1 = Point::new(p0.x - t * rx * sin_a, p0.y + t * ry * cos_a);
            let c2 = Point::new(p3.x + t * rx * sin_b, p3.y - t * ry * cos_b);
            self.out.push(PathEl::CubicTo(p3, c1, c2));
            a += delta;
        }
        self.current = end;
        self.last_control = None;
    }
}

fn tokenize(d: &str) -> Vec<Token> {
    let chars: Vec<char> = d.chars().collect();
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_alphabetic() {
            tokens.push(Token::Command(c));
            i += 1;
        } else if matches!(c, ',' | ' ' | '\n' | '\t' | '\r') {
            i += 1;
        } else {
            let mut num = String::new();
            if c == '+' || c == '-' {
                num.push(c);
                i += 1;
            }
            let mut seen_dot = false;
            while i < chars.len() {
                let ch = chars[i];
                if ch.is_ascii_digit() {
                    num.push(ch);
                    i += 1;
                } else if ch == '.' {
                    if seen_dot {
                        break;
                    }
                    seen_dot = true;
                    num.push(ch);
                    i += 1;
                } else if ch == 'e' || ch == 'E' {
                    num.push(ch);
                    i += 1;
                    if i < chars.len() && (chars[i] == '+' || chars[i] == '-') {
                        num.push(chars[i]);
                        i += 1;
                    }
                } else {
                    break;
                }
            }
            match num.parse::<f64>() {
                Ok(v) => tokens.push(Token::Number(v)),
                // Swift skips an unparsable run; guarantee progress on a lone stray character.
                Err(_) if num.is_empty() => i += 1,
                Err(_) => {}
            }
        }
    }
    tokens
}

/// `SVGShape(pathData, viewBox:)` — a shape view of an SVG path fitted to its frame. Parsed paths are
/// memoized per `d` (glyphs are rebuilt with every row/view build; parsing is the costly part).
pub fn svg_shape(d: &str, view_box: Size) -> Path {
    thread_local! {
        static PARSED: std::cell::RefCell<std::collections::HashMap<String, std::rc::Rc<SvgPath>>> =
            std::cell::RefCell::new(std::collections::HashMap::new());
    }
    let parsed = PARSED.with(|m| {
        if let Some(p) = m.borrow().get(d) {
            return p.clone();
        }
        let p = std::rc::Rc::new(SvgPath::parse(d));
        let mut m = m.borrow_mut();
        // Bounded: glyph sets are small; a stream of one-off paths must not grow it forever.
        if m.len() >= 256 {
            m.clear();
        }
        m.insert(d.to_owned(), p.clone());
        p
    });
    Path::custom(move |rect| parsed.fitted(view_box, rect))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::icons::SageGlyph;

    fn close(a: f64, b: f64, acc: f64) -> bool {
        (a - b).abs() <= acc
    }

    // SVGPathTests.swift (3)
    #[test]
    fn test_arc_draws_circle_bounds() {
        let b = SvgPath::parse("M2 8a6 6 0 1 0 12 0a6 6 0 1 0 -12 0").bounding_rect();
        assert!(close(b.min_x(), 2.0, 0.6) && close(b.min_y(), 2.0, 0.6), "{b:?}");
        assert!(close(b.max_x(), 14.0, 0.6) && close(b.max_y(), 14.0, 0.6), "{b:?}");
    }

    #[test]
    fn test_glyph_paths_non_empty() {
        for g in SageGlyph::ALL.into_iter().chain(SageGlyph::CHAT) {
            let p = SvgPath::parse(g.path());
            assert!(!p.is_empty(), "empty path for {g:?}");
            assert!(p.bounding_rect().size.width > 1.0, "degenerate width for {g:?}");
        }
    }

    #[test]
    fn test_rounded_rect_arc_closes_near_start() {
        let p = SvgPath::parse(SageGlyph::Panel.path());
        assert!(close(p.bounding_rect().size.width, 15.0, 1.0));
    }

    #[test]
    fn tokenizer_handles_glued_numbers_and_exponents() {
        assert_eq!(
            tokenize("M.5-1.5e1,2"),
            vec![Token::Command('M'), Token::Number(0.5), Token::Number(-15.0), Token::Number(2.0)]
        );
        // Implicit lineto after moveto, relative chain, close returns to the subpath start.
        let p = SvgPath::parse("m1 1 2 0 0 2z l1 1");
        assert_eq!(
            p.els,
            vec![
                PathEl::MoveTo(Point::new(1.0, 1.0)),
                PathEl::LineTo(Point::new(3.0, 1.0)),
                PathEl::LineTo(Point::new(3.0, 3.0)),
                PathEl::Close,
                PathEl::LineTo(Point::new(2.0, 2.0)),
            ]
        );
    }

    #[test]
    fn fitted_scales_and_translates() {
        let p = SvgPath::parse("M0 0L24 24").fitted(Size::new(24.0, 24.0), Rect::new(10.0, 20.0, 12.0, 6.0));
        assert_eq!(p.els, vec![PathEl::MoveTo(Point::new(10.0, 20.0)), PathEl::LineTo(Point::new(22.0, 26.0))]);
    }

    #[test]
    fn garbage_never_panics() {
        for s in ["", "Z", "M", "a1 1", "Q1", "C1 2 3", "M1e", "M--1 2", "x y z ,,, ", "M0 0 A0 5 0 0 1 3 3"] {
            let _ = SvgPath::parse(s).bounding_rect();
        }
    }
}
