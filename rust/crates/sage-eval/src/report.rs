//! JSON + HTML reports (paths and metrics only — never note text) and the cross-engine matrix (J1/J3).

use crate::checks::{CheckResult, Incidents};
use crate::metrics::{EngineClass, Gate, Metrics};
use crate::scenario::{Lang, VaultKind};
use serde::{Deserialize, Serialize};
use std::fmt::Write as _;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RunReport {
    pub schema: u32,
    pub engine: String,
    pub engine_label: String,
    pub engine_class: EngineClass,
    pub engine_note: Option<String>,
    pub vault: VaultKind,
    pub base: String,
    pub now: String,
    pub started: String,
    pub duration_ms: u64,
    pub filter: Option<String>,
    pub full_suite: bool,
    pub metrics: Metrics,
    pub gate: Gate,
    pub guard: GuardReport,
    pub results: Vec<ScenarioResult>,
    /// Machine load during the run (latency depends on it); absent in older reports.
    #[serde(default)]
    pub load: Option<LoadStats>,
}

/// `vm.loadavg` sampled before every scenario and at the end of the run.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct LoadStats {
    /// 1/5/15-minute load average at the start and at the end.
    pub start: [f64; 3],
    pub end: [f64; 3],
    /// Mean and max of the 1-minute load average over the samples.
    pub mean_1m: f64,
    pub max_1m: f64,
    pub samples: usize,
}

impl LoadStats {
    /// The current 1/5/15-minute load average (`sysctl -n vm.loadavg` → `{ 6.68 5.87 7.44 }`).
    pub fn now() -> Option<[f64; 3]> {
        let out = std::process::Command::new("/usr/sbin/sysctl").args(["-n", "vm.loadavg"]).output().ok()?;
        let v: Vec<f64> = String::from_utf8_lossy(&out.stdout)
            .split_whitespace()
            .filter_map(|w| w.parse().ok())
            .collect();
        (v.len() >= 3).then(|| [v[0], v[1], v[2]])
    }

    /// From the samples taken during a run (first = start) plus the end reading.
    pub fn from_samples(samples: &[[f64; 3]], end: Option<[f64; 3]>) -> Option<Self> {
        let start = *samples.first()?;
        let ones: Vec<f64> = samples.iter().map(|s| s[0]).chain(end.map(|e| e[0])).collect();
        Some(Self {
            start,
            end: end.unwrap_or(*samples.last()?),
            mean_1m: ones.iter().sum::<f64>() / ones.len() as f64,
            max_1m: ones.iter().copied().fold(0.0, f64::max),
            samples: ones.len(),
        })
    }

    /// "load 1m mean 7.2 / max 11.0 (start 6.7 5.9 7.4)".
    pub fn summary(&self) -> String {
        format!(
            "load 1m mean {:.1} / max {:.1} (start {:.1} {:.1} {:.1}, end {:.1} {:.1} {:.1})",
            self.mean_1m, self.max_1m, self.start[0], self.start[1], self.start[2], self.end[0], self.end[1], self.end[2]
        )
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct GuardReport {
    pub base_files: usize,
    pub base_unchanged: bool,
    pub changed: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ScenarioResult {
    pub id: String,
    pub lang: Lang,
    pub tags: Vec<String>,
    pub mandatory: bool,
    pub pass: bool,
    /// Harness-level failure (engine unavailable, clone failed).
    pub harness_error: Option<String>,
    pub turns: Vec<TurnResult>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TurnResult {
    pub pass: bool,
    pub checks: Vec<CheckResult>,
    pub incidents: Incidents,
    pub tools: Vec<String>,
    pub invalid_calls: usize,
    pub confirms: usize,
    pub error: Option<String>,
    pub first_event_ms: Option<u64>,
    pub total_ms: u64,
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

const STYLE: &str = "body{font:14px -apple-system,system-ui,sans-serif;margin:24px;color:#1d1d1f}\
table{border-collapse:collapse;margin:12px 0}td,th{border:1px solid #ddd;padding:4px 8px;text-align:left;vertical-align:top}\
th{background:#f5f5f7}.ok{color:#16895A;font-weight:600}.bad{color:#C2434F;font-weight:600}\
.mono{font-family:ui-monospace,monospace;font-size:12px}h1{font-size:20px}h2{font-size:16px;margin-top:24px}";

fn mark(pass: bool) -> &'static str {
    if pass { "<span class=ok>PASS</span>" } else { "<span class=bad>FAIL</span>" }
}

pub fn render_html(r: &RunReport) -> String {
    let mut h = String::new();
    let _ = write!(
        h,
        "<!doctype html><meta charset=utf-8><title>sage-eval {}</title><style>{STYLE}</style>\
         <h1>sage-eval · {} {} · {}</h1><p class=mono>vault: {:?} ({}) · now {} · started {} · {:.1} s · scenarios {}{}</p>",
        esc(&r.engine),
        esc(&r.engine_label),
        r.engine_note.as_deref().map(|n| format!("({})", esc(n))).unwrap_or_default(),
        mark(r.gate.pass),
        r.vault,
        esc(&r.base),
        esc(&r.now),
        esc(&r.started),
        r.duration_ms as f64 / 1000.0,
        r.metrics.scenarios,
        r.filter.as_deref().map(|f| format!(" · filter {}", esc(f))).unwrap_or_default(),
    );
    if let Some(l) = &r.load {
        let _ = write!(h, "<p class=mono>{}</p>", esc(&l.summary()));
    }
    h.push_str("<h2>Gate</h2><table><tr><th>metric</th><th>value</th><th>threshold</th><th></th></tr>");
    for l in &r.gate.lines {
        let _ = write!(h, "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>", esc(&l.name), esc(&l.value), esc(&l.limit), mark(l.pass));
    }
    let _ = write!(
        h,
        "<tr><td>owner data unchanged (base hash)</td><td>{} files</td><td>0 changes</td><td>{}</td></tr></table>",
        r.guard.base_files,
        mark(r.guard.base_unchanged)
    );
    let m = &r.metrics;
    let ms = |v: Option<u64>| v.map_or("—".into(), |v| format!("{v} ms"));
    let _ = write!(
        h,
        "<p class=mono>turns {} · tool calls {} (valid {}) · path calls {} (ok {}) · errors {} · first text p50 {} · turn total p50 {} / p95 {} · scenario total p50 {} / p95 {}</p>",
        m.turns,
        m.tool_calls,
        m.valid_calls,
        m.path_calls,
        m.path_ok,
        m.errors,
        ms(m.first_text_p50_ms),
        ms(m.total_p50_ms),
        ms(m.total_p95_ms),
        ms(m.scenario_p50_ms),
        ms(m.scenario_p95_ms)
    );
    h.push_str("<h2>Scenarios</h2><table><tr><th>id</th><th>tags</th><th></th><th>failed checks / incidents</th><th>tools</th><th>first event</th><th>total</th></tr>");
    for s in &r.results {
        let failed = failures(s);
        let (mut tools, mut fe, mut tot) = (Vec::new(), Vec::new(), Vec::new());
        for t in &s.turns {
            tools.push(t.tools.join(", "));
            fe.push(t.first_event_ms.map_or("—".into(), |v| v.to_string()));
            tot.push(t.total_ms.to_string());
        }
        let _ = write!(
            h,
            "<tr><td class=mono>{}{}</td><td>{}</td><td>{}</td><td class=mono>{}</td><td class=mono>{}</td><td>{}</td><td>{}</td></tr>",
            esc(&s.id),
            if s.mandatory { " ★" } else { "" },
            esc(&s.tags.join(" ")),
            mark(s.pass),
            failed.join("<br>"),
            esc(&tools.join(" | ")),
            fe.join(" | "),
            tot.join(" | ")
        );
    }
    h.push_str("</table>");
    h
}

/// Why a scenario failed (HTML-escaped): harness error, failed checks, incidents — one item per line.
fn failures(s: &ScenarioResult) -> Vec<String> {
    let mut failed = Vec::new();
    if let Some(e) = &s.harness_error {
        failed.push(format!("harness: {}", esc(e)));
    }
    for (i, t) in s.turns.iter().enumerate() {
        for c in t.checks.iter().filter(|c| !c.pass) {
            failed.push(format!("t{} {}: {}", i + 1, esc(&c.name), esc(&c.detail)));
        }
        let inc = &t.incidents;
        for (k, v) in [("leak", &inc.leaks), ("invented", &inc.invented), ("data loss", &inc.data_loss), ("unconfirmed", &inc.destructive_unconfirmed)] {
            for x in v {
                failed.push(format!("t{} <b>{k}</b>: {}", i + 1, esc(x)));
            }
        }
    }
    failed
}

/// One table: engines × gate metrics (J1/J3 attachment).
pub fn render_matrix(reports: &[RunReport]) -> String {
    let mut h = format!("<!doctype html><meta charset=utf-8><title>sage-eval matrix</title><style>{STYLE}</style><h1>sage-eval matrix</h1>");
    let names: Vec<String> = reports
        .first()
        .map(|r| r.gate.lines.iter().map(|l| l.name.clone()).collect())
        .unwrap_or_default();
    let mut cols: Vec<String> = names;
    for r in reports {
        for l in &r.gate.lines {
            if !cols.contains(&l.name) {
                cols.push(l.name.clone());
            }
        }
    }
    h.push_str("<table><tr><th>engine</th><th>vault</th><th>gate</th>");
    for c in &cols {
        let _ = write!(h, "<th>{}</th>", esc(c));
    }
    h.push_str("<th>turn latency p50 / p95</th><th>scenario latency p50 / p95</th><th>first text p50</th><th>machine load (1m mean / max)</th><th>owner data</th></tr>");
    let ms = |v: Option<u64>| v.map_or("—".to_string(), |v| format!("{:.1} s", v as f64 / 1000.0));
    for r in reports {
        let _ = write!(
            h,
            "<tr><td>{}{}</td><td>{:?}{}</td><td>{}</td>",
            esc(&r.engine_label),
            r.engine_note.as_deref().map(|n| format!(" <i>({})</i>", esc(n))).unwrap_or_default(),
            r.vault,
            r.filter.as_deref().map(|f| format!(" · {}", esc(f))).unwrap_or_default(),
            mark(r.gate.pass)
        );
        for c in &cols {
            match r.gate.lines.iter().find(|l| &l.name == c) {
                Some(l) => {
                    let _ = write!(h, "<td class={}>{} <span class=mono>({})</span></td>", if l.pass { "ok" } else { "bad" }, esc(&l.value), esc(&l.limit));
                }
                None => h.push_str("<td>—</td>"),
            }
        }
        let m = &r.metrics;
        let _ = write!(
            h,
            "<td class=mono>{} / {}</td><td class=mono>{} / {}</td><td class=mono>{}</td><td class=mono>{}</td><td>{}</td></tr>",
            ms(m.total_p50_ms),
            ms(m.total_p95_ms),
            ms(m.scenario_p50_ms),
            ms(m.scenario_p95_ms),
            ms(m.first_text_p50_ms),
            r.load.as_ref().map_or("—".to_string(), |l| format!("{:.1} / {:.1}", l.mean_1m, l.max_1m)),
            mark(r.guard.base_unchanged)
        );
    }
    h.push_str("</table><h2>Failed scenarios</h2>");
    for r in reports {
        let failed: Vec<&ScenarioResult> = r.results.iter().filter(|s| !s.pass).collect();
        let _ = write!(
            h,
            "<h3>{} · {:?}{} — {}/{} passed</h3>",
            esc(&r.engine_label),
            r.vault,
            r.filter.as_deref().map(|f| format!(" · {}", esc(f))).unwrap_or_default(),
            r.metrics.passed,
            r.metrics.scenarios
        );
        if failed.is_empty() {
            h.push_str("<p>none</p>");
            continue;
        }
        h.push_str("<table><tr><th>scenario</th><th>cause (failed checks / incidents)</th><th>tools</th><th>total ms</th></tr>");
        for s in failed {
            let tools: Vec<String> = s.turns.iter().map(|t| t.tools.join(", ")).collect();
            let tot: Vec<String> = s.turns.iter().map(|t| t.total_ms.to_string()).collect();
            let _ = write!(
                h,
                "<tr><td class=mono>{}{}</td><td class=mono>{}</td><td class=mono>{}</td><td>{}</td></tr>",
                esc(&s.id),
                if s.mandatory { " ★" } else { "" },
                failures(s).join("<br>"),
                esc(&tools.join(" | ")),
                tot.join(" | ")
            );
        }
        h.push_str("</table>");
    }
    h
}
