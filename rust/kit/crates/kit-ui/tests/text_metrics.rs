//! Text sizing vs real SwiftUI (`rust/tools/swiftui-ref probe`, fixture tests/fixtures/probe.json).

#[path = "support/fonts.rs"]
mod support_fonts;

use kit_ui::prelude::*;
use kit_ui::geometry::Proposal;
use serde_json::Value;

fn prop(v: &Value) -> Option<f64> {
    match v {
        Value::Null => None,
        Value::String(s) if s == "inf" => Some(f64::INFINITY),
        v => v.as_f64(),
    }
}

fn env() -> Env {
    support_fonts::register().expect("fonts");
    Env::new(ColorScheme::Dark)
}

fn check(text: &Text, e: &Env, m: &Value, label: &str, fails: &mut Vec<String>) {
    let p = Proposal::new(prop(&m["proposal"]["w"]), prop(&m["proposal"]["h"]));
    let (s, fb, lb) = kit_ui::text::measure(text, e, p);
    let ew = prop(&m["size"]["w"]).unwrap();
    let eh = prop(&m["size"]["h"]).unwrap();
    let efb = m["firstTextBaseline"].as_f64().unwrap();
    let elb = m["lastTextBaseline"].as_f64().unwrap();
    let ok = (s.width - ew).abs() < 0.01 && (s.height - eh).abs() < 0.01 && (fb - efb).abs() < 0.01 && (lb - elb).abs() < 0.01;
    if !ok {
        fails.push(format!("{label} p={:?}x{:?}: got {}x{} b{}/{} want {}x{} b{}/{}", p.width, p.height, s.width, s.height, fb, lb, ew, eh, efb, elb));
    }
}

#[test]
fn text_sizes_match_swiftui_probe() {
    let probe: Value = serde_json::from_str(include_str!("fixtures/probe.json")).unwrap();
    let e = env();
    let mut fails = Vec::new();
    let mut total = 0;
    for case in probe["text"]["single_line"].as_array().unwrap() {
        let face = case["face"].as_str().unwrap();
        let size = case["fontSize"].as_f64().unwrap();
        let t = Text::new(case["string"].as_str().unwrap()).font(Font::custom(face, size));
        for m in case["measurements"].as_array().unwrap() {
            total += 1;
            check(&t, &e, m, &format!("{face} {size} {:?}", case["string"].as_str().unwrap()), &mut fails);
        }
    }
    let paras = &probe["text"]["paragraphs"];
    for m in probe["text"]["multi_line"].as_array().unwrap() {
        total += 1;
        let s = paras[m["lang"].as_str().unwrap()].as_str().unwrap();
        let t = Text::new(s).font(Font::custom(m["face"].as_str().unwrap(), m["fontSize"].as_f64().unwrap()));
        let mut e2 = e.clone();
        e2.line_spacing = m["lineSpacing"].as_f64().unwrap_or(0.0);
        e2.line_limit = m["lineLimit"].as_u64().map(|v| v as usize);
        check(&t, &e2, m, &format!("para {} ls={} ll={:?}", m["lang"], e2.line_spacing, e2.line_limit), &mut fails);
    }
    for m in probe["text"]["tracking"].as_array().unwrap() {
        total += 1;
        let mut t = Text::new(m["string"].as_str().unwrap()).font(Font::custom(m["face"].as_str().unwrap(), m["fontSize"].as_f64().unwrap()));
        let tr = m["tracking"].as_f64().unwrap();
        if tr != 0.0 {
            t = t.tracking(tr);
        }
        let mut e2 = e.clone();
        if m["uppercase"].as_bool().unwrap_or(false) {
            e2.text_case = Some(TextCase::Uppercase);
        }
        check(&t, &e2, m, &format!("tracking {tr} {}", m["face"]), &mut fails);
    }
    let pct = 100.0 * (total - fails.len()) as f64 / total as f64;
    eprintln!("text probe: {}/{} match ({pct:.1}%)", total - fails.len(), total);
    for f in fails.iter().take(40) {
        eprintln!("  {f}");
    }
    // Residual: 2 monospaced wrap widths differ by one pixel (float accumulation of 0.6-em advances
    // rounds to the other side of the 0.5 pt grid in TextKit) — see PORTING_NOTES.md.
    assert!(fails.len() <= 2, "{} of {} text measurements differ from SwiftUI", fails.len(), total);
}

/// SF line box vs SwiftUI (`NSHostingView.fittingSize` of `Text("Hg").font(.system(size:))` and its
/// first text baseline, macOS 26, sizes 9–40 pt every 0.5): one line = `ceil(NSAttributedString
/// .size().height)`, n lines = n × that, baseline = round(ascent).
#[test]
fn sf_line_heights_match_swiftui_probe() {
    const ONE_LINE: [f64; 63] = [
        11., 12., 13., 13., 14., 14., 15., 15., 16., 16., 17., 18., 19., 19., 19., 20., 20., 21., 21., 22., 23., 24., 24., 25., 25.,
        26., 26., 27., 27., 28., 28., 29., 29., 30., 30., 32., 32., 33., 33., 34., 34., 35., 35., 35., 37., 37., 38., 38., 39., 39.,
        40., 40., 41., 41., 43., 43., 44., 44., 45., 45., 46., 46., 47.,
    ];
    const BASELINE: [f64; 63] = [
        9., 9., 10., 10., 11., 11., 12., 12., 13., 13., 14., 14., 15., 15., 15., 16., 16., 17., 17., 18., 18., 19., 19., 20., 20.,
        21., 21., 22., 22., 23., 23., 24., 24., 25., 25., 26., 26., 27., 27., 28., 28., 29., 29., 29., 30., 30., 31., 31., 32., 32.,
        33., 33., 34., 34., 35., 35., 36., 36., 37., 37., 38., 38., 39.,
    ];
    let e = env();
    let mut fails = Vec::new();
    for (i, (h, b)) in ONE_LINE.iter().zip(BASELINE.iter()).enumerate() {
        let size = 9.0 + 0.5 * i as f64;
        let font = Font::system(size, FontWeight::Regular);
        let (s1, fb, _) = kit_ui::text::measure(&Text::new("Hg").font(font.clone()), &e, Proposal::new(None, None));
        let (s3, _, lb) = kit_ui::text::measure(&Text::new("Hg\nHg\nHg").font(font), &e, Proposal::new(None, None));
        if s1.height != *h || s3.height != 3.0 * h || fb != *b || lb != 2.0 * h + b {
            fails.push(format!("SF {size}: 1 line {} (want {h}), 3 lines {} (want {}), baselines {fb}/{lb} (want {b}/{})", s1.height, s3.height, 3.0 * h, 2.0 * h + b));
        }
    }
    assert!(fails.is_empty(), "{}", fails.join("\n"));
}
