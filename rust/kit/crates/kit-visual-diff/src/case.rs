//! Static cases and the reference-diff runner.
//!
//! A case's `name` is the contract with the app's SwiftUI reference tool: it must equal the `name`
//! in the reference `manifest.json` (and the PNG `<name>.png`). `build` returns only the case
//! *body*; the runner wraps it exactly like the reference tool does:
//! `body.frame(FrameSpec::fixed(w, h).alignment(TOP_LEADING)).background(bg)` with the case
//! scheme and the [`Backdrop`] colour of that scheme, rendered at [`SCALE`].

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Instant;

use kit_ui::prelude::*;

use crate::diff::{compare, Image, Tolerance};
use crate::glob::matches;
use crate::report::{self, CaseImages, CaseResult, Status};
use crate::straight;

/// Render scale of cases and references.
pub const SCALE: f64 = 2.0;

/// Window background the reference tool puts behind every case (hex, per scheme).
#[derive(Clone, Copy, Debug)]
pub struct Backdrop {
    pub dark: &'static str,
    pub light: &'static str,
}

impl Backdrop {
    pub fn color(&self, scheme: ColorScheme) -> Color {
        Color::hex(match scheme {
            ColorScheme::Dark => self.dark,
            ColorScheme::Light => self.light,
        })
    }
}

pub struct Case {
    /// Reference name (`manifest.json` `name`, `<name>.png`).
    pub name: String,
    /// Size in points (== Swift `width` / `height`).
    pub width: f64,
    pub height: f64,
    pub scheme: ColorScheme,
    /// Builds the case body (the Swift `RefCase.body` equivalent). A closure, so catalogs can
    /// generate variants (scheme × accent) from one body function.
    pub build: Rc<dyn Fn() -> View>,
    pub tolerance: Tolerance,
}

impl Case {
    /// Dark-scheme case with the default tolerance.
    pub fn new(name: impl Into<String>, width: f64, height: f64, build: impl Fn() -> View + 'static) -> Case {
        Case { name: name.into(), width, height, scheme: ColorScheme::Dark, build: Rc::new(build), tolerance: Tolerance::default() }
    }

    pub fn light(mut self) -> Case {
        self.scheme = ColorScheme::Light;
        self
    }

    pub fn scheme(mut self, scheme: ColorScheme) -> Case {
        self.scheme = scheme;
        self
    }

    pub fn tolerance(mut self, tolerance: Tolerance) -> Case {
        self.tolerance = tolerance;
        self
    }

    /// The reference tool's wrapper around the body.
    pub fn framed(&self, backdrop: &Backdrop) -> View {
        (self.build)().frame(FrameSpec::fixed(self.width, self.height).alignment(Alignment::TOP_LEADING)).background(backdrop.color(self.scheme))
    }
}

pub fn scheme_name(s: ColorScheme) -> &'static str {
    match s {
        ColorScheme::Dark => "dark",
        ColorScheme::Light => "light",
    }
}

/// One `manifest.json` entry of a reference render directory.
#[derive(Clone, Debug, PartialEq)]
pub struct RefEntry {
    pub dir: PathBuf,
    pub category: String,
    pub scheme: String,
    pub width: f64,
    pub height: f64,
    pub description: String,
}

/// Reference names in manifest order and their entries; the first directory naming a case wins.
pub fn load_manifests(dirs: &[PathBuf]) -> Result<(Vec<String>, HashMap<String, RefEntry>), String> {
    let mut order = Vec::new();
    let mut map = HashMap::new();
    for dir in dirs {
        let path = dir.join("manifest.json");
        let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e} (render references with --render-refs)", path.display()))?;
        let v: serde_json::Value = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
        for e in v.as_array().ok_or_else(|| format!("{}: not an array", path.display()))? {
            let s = |k: &str| e.get(k).and_then(|x| x.as_str()).unwrap_or_default().to_string();
            let n = |k: &str| e.get(k).and_then(|x| x.as_f64()).unwrap_or(0.0);
            let name = s("name");
            if name.is_empty() || map.contains_key(&name) {
                continue;
            }
            order.push(name.clone());
            map.insert(
                name,
                RefEntry { dir: dir.clone(), category: s("category"), scheme: s("scheme"), width: n("width"), height: n("height"), description: s("description") },
            );
        }
    }
    Ok((order, map))
}

/// Renders one case and diffs it against its reference entry.
pub fn run_case(case: &Case, entry: Option<&RefEntry>, backdrop: &Backdrop) -> CaseResult {
    let mut r = CaseResult {
        name: case.name.clone(),
        category: entry.map(|e| e.category.clone()).unwrap_or_default(),
        description: entry.map(|e| e.description.clone()).unwrap_or_default(),
        scheme: scheme_name(case.scheme).into(),
        width: case.width,
        height: case.height,
        scale: SCALE,
        status: Status::Error,
        message: None,
        tolerance: case.tolerance,
        metrics: None,
        render_ms: None,
        images: None,
    };
    let Some(e) = entry else {
        r.status = Status::MissingReference;
        r.message = Some("no manifest entry in the reference directories".into());
        return r;
    };
    if e.width != case.width || e.height != case.height || e.scheme != r.scheme {
        r.message = Some(format!(
            "case/reference mismatch: Rust {}×{} {} vs SwiftUI {}×{} {}",
            case.width, case.height, r.scheme, e.width, e.height, e.scheme
        ));
        return r;
    }
    let reference = match Image::read_png(&e.dir.join(format!("{}.png", case.name))) {
        Ok(i) => i,
        Err(err) => {
            r.status = Status::MissingReference;
            r.message = Some(err);
            return r;
        }
    };
    let opts = SnapshotOptions { proposal: Some(Size::new(case.width, case.height)), scale: SCALE, color_scheme: case.scheme, time: None };
    let t = Instant::now();
    let shot = snapshot(case.framed(backdrop), &opts);
    r.render_ms = Some(t.elapsed().as_secs_f64() * 1000.0);
    let actual = match shot {
        Ok(img) => straight(&img),
        Err(err) => {
            r.message = Some(format!("render failed: {err}"));
            return r;
        }
    };
    let (m, d) = compare(&reference, &actual, &case.tolerance);
    r.status = if m.pass { Status::Pass } else { Status::Fail };
    r.metrics = Some(m);
    r.images = Some(CaseImages { reference, actual, diff: d });
    r
}

/// One reference-diff run.
pub struct Run<'a> {
    pub out: &'a Path,
    /// Cases to render (already restricted to the requested area).
    pub cases: &'a [Case],
    /// Every case name of the app's catalog: references without one are reported as not ported.
    pub catalog: &'a [&'a str],
    /// `--cases` patterns ([`matches`]).
    pub pattern: &'a str,
    pub refs: &'a [PathBuf],
    pub title: &'a str,
    pub backdrop: &'a Backdrop,
}

/// Renders every matching case, writes the report and prints a summary; `Ok(true)` when no case
/// failed or errored.
pub fn run(r: &Run) -> Result<bool, String> {
    let (ref_order, manifest) = load_manifests(r.refs)?;
    let mut results = Vec::new();
    let mut ok = true;
    for case in r.cases.iter().filter(|c| matches(r.pattern, &c.name)) {
        let res = run_case(case, manifest.get(&case.name), r.backdrop);
        println!(
            "{:<12} {:<40} {}",
            format!("{:?}", res.status),
            res.name,
            res.metrics
                .as_ref()
                .map(|m| format!("diff {:.3}% max Δ {} regions {}", m.diff_percent, m.max_channel_delta, m.boxes.len()))
                .or_else(|| res.message.clone())
                .unwrap_or_default()
        );
        ok &= !matches!(res.status, Status::Fail | Status::Error);
        results.push(res);
    }
    for name in ref_order.iter().filter(|n| matches(r.pattern, n) && !r.catalog.contains(&n.as_str())) {
        let e = &manifest[name];
        results.push(CaseResult {
            name: name.clone(),
            category: e.category.clone(),
            description: e.description.clone(),
            scheme: e.scheme.clone(),
            width: e.width,
            height: e.height,
            scale: SCALE,
            status: Status::NotPorted,
            message: Some("reference exists, no Rust case in the catalog".into()),
            tolerance: Tolerance::default(),
            metrics: None,
            render_ms: None,
            images: None,
        });
    }
    if results.is_empty() {
        return Err(format!("no case matches {:?}", r.pattern));
    }
    let refs_label = r.refs.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(", ");
    let html = report::write(r.out, r.title, &refs_label, &results)?;
    let s = report::summarize(&results);
    println!(
        "{} cases: {} pass, {} fail, {} error, {} no reference, {} not ported\nreport: {}",
        s.total,
        s.pass,
        s.fail,
        s.error,
        s.missing_reference,
        s.not_ported,
        html.display()
    );
    Ok(ok)
}

/// Diffs two PNG files (`compare`), writes a one-case report into `out`; `Ok(true)` on pass.
pub fn compare_files(reference: &Path, actual: &Path, out: &Path, name: Option<&str>, scale: f64, tol: Tolerance) -> Result<bool, String> {
    let ref_img = Image::read_png(reference)?;
    let act_img = Image::read_png(actual)?;
    let name = name.map(str::to_string).unwrap_or_else(|| actual.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default());
    let (m, d) = compare(&ref_img, &act_img, &tol);
    println!("{name}: diff {:.3}% ({} px), AA {} px, max Δ {}, regions {}", m.diff_percent, m.diff_pixels, m.aa_pixels, m.max_channel_delta, m.boxes.len());
    let pass = m.pass;
    let r = CaseResult {
        name,
        category: "compare".into(),
        description: format!("{} ↔ {}", reference.display(), actual.display()),
        scheme: String::new(),
        width: ref_img.width as f64 / scale,
        height: ref_img.height as f64 / scale,
        scale,
        status: if pass { Status::Pass } else { Status::Fail },
        message: None,
        tolerance: tol,
        metrics: Some(m),
        render_ms: None,
        images: Some(CaseImages { reference: ref_img, actual: act_img, diff: d }),
    };
    let html = report::write(out, "visual diff compare", &reference.display().to_string(), &[r])?;
    println!("report: {}", html.display());
    Ok(pass)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `$TMPDIR/kit-visual-diff-<name>-<pid>`, created empty, removed on drop (also when the test panics).
    struct TmpDir(PathBuf);
    impl std::ops::Deref for TmpDir {
        type Target = Path;
        fn deref(&self) -> &Path {
            &self.0
        }
    }
    impl Drop for TmpDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn tmp(name: &str) -> TmpDir {
        let d = std::env::temp_dir().join(format!("kit-visual-diff-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        TmpDir(d)
    }

    #[test]
    fn manifests_merge_first_wins() {
        let (a, b, missing) = (tmp("man-a"), tmp("man-b"), tmp("man-missing"));
        std::fs::write(a.join("manifest.json"), r#"[{"name":"x","category":"c","scheme":"dark","width":10,"height":20,"description":"d"}]"#).unwrap();
        std::fs::write(b.join("manifest.json"), r#"[{"name":"x","scheme":"light"},{"name":"y","width":5},{"name":""}]"#).unwrap();
        let (order, map) = load_manifests(&[a.0.clone(), b.0.clone()]).unwrap();
        assert_eq!(order, ["x", "y"]);
        assert_eq!(map["x"], RefEntry { dir: a.0.clone(), category: "c".into(), scheme: "dark".into(), width: 10.0, height: 20.0, description: "d".into() });
        assert_eq!(map["y"].dir, b.0);
        assert!(load_manifests(&[missing.0.clone()]).unwrap_err().contains("--render-refs"));
    }

    #[test]
    fn case_without_reference_is_reported_not_rendered() {
        let c = Case::new("lonely", 10.0, 10.0, || EmptyView::new().into_view()).light();
        let bd = Backdrop { dark: "#000000", light: "#FFFFFF" };
        let r = run_case(&c, None, &bd);
        assert_eq!(r.status, Status::MissingReference);
        assert_eq!(r.scheme, "light");
        let e = RefEntry { dir: PathBuf::new(), category: String::new(), scheme: "light".into(), width: 11.0, height: 10.0, description: String::new() };
        let r = run_case(&c, Some(&e), &bd);
        assert_eq!(r.status, Status::Error);
        assert!(r.message.unwrap().contains("mismatch"));
    }

    #[test]
    fn compare_identical_files_passes() {
        let d = tmp("cmp");
        let img = Image::filled(8, 6, [10, 20, 30, 255]);
        img.write_png(&d.join("a.png")).unwrap();
        img.write_png(&d.join("b.png")).unwrap();
        assert!(compare_files(&d.join("a.png"), &d.join("b.png"), &d.join("out"), None, 2.0, Tolerance::default()).unwrap());
        assert!(d.join("out/index.html").exists());
    }
}
