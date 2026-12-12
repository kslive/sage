# sage-design — porting notes

Source: `Projects/DesignSystem` (Sage 1.1.0) + `AppShellFeature/Sources/ToastView.swift`. Tests ported: ThemePaletteTests (9),
SVGPathTests (3) + new (hex, palette table, theme resolution, typography fallback, tokenizer/garbage, reveal/caret, resize clamp).

## Deliberate differences
- `SageSegmented` keeps a single highlight underneath all labels. In accent mode
  it clips an inert foreground row to the moving thumb, so skipped labels
  keep their contrast as the edge crosses them. Both rows use the same
  font metrics. `engine_ui` checks both themes, including a reversal.
- Palette is a thread-local installed by `SageTheme::apply` instead of a SwiftUI environment value (same per-render semantics).
- `AskSagePill` border: 1.1.0 redraws the angle in a 24 fps `TimelineView`; here one linear 4.5 s CA loop (smooth, 0 % main).
- `StreamingText`: same 60 Hz reveal/caret, but the timer exists only while revealing/blinking/pending completion (1.1.0
  kept a `Timer.publish` per view forever). Counts Unicode scalars (Swift: grapheme clusters).
- `AIGlowBorder` runs the rotation only while active (1.1.0 kept spinning invisibly after deactivation).
- SVG tokenizer skips a stray non-numeric character (Swift loops forever on e.g. `#`).

## Engine findings (kit changes made here)
- kit-ui `metrics::line_height`: SwiftUI ignores the font's own leading (General Sans 13 → 16/32/48 pt, Cabinet Grotesk 25 →
  29/58/87); kit added `round(leading)` → every General Sans/Cabinet text was 1 pt taller per line. Fixed (Geist/SF unaffected).
- kit-ui `Font::monospaced_digit()` (tabular figures) for `CircularProgress`/numbered lists.
- kit-visual-diff `Case { name: String, build: Rc<dyn Fn() -> View> }` so catalogs generate scheme × accent variants.

## Open engine gaps (measured, not fixed yet)
- SF (system / monospaced) line height: SwiftUI = `ceil(NSAttributedString(string:, [.font: f]).size().height)` (probe 9…40 pt
  matches at every size, e.g. 10.5 → 13, 14.5 → 18, 26 → 30, 34.7 → 41); kit uses round(asc)+round(desc) (10.5 → 12). Breaks
  1–2 pt in `ds_markdown` (code header), `ds_toast` (mono subtitle), `ds_badge_dot` (SF 10.5 badge).
- Coloured shadow of small shapes (`StatusDot` r 4): SwiftUI ≈ the CA blur of a shape dilated ~0.75 pt (same σ); kit draws it
  1 pt tighter (profile fit, disc 10 pt: SwiftUI R 21.5 px σ 7.5 px vs kit R 20 px σ 7.5 px).
- StatusDot glow: SwiftUI draws a shape shadow as the edge profile 0.5·erfc(d/(r√2)) scaled by min(1, R/r) (probe: discs 3–30 pt × radius 2/4/8), a CALayer shadow is the true 2-D Gaussian (~40 % dimmer around a 9-pt dot) → `status_dot` draws the glow as a radial gradient with that profile.
- TypingDots is a CA loop (`repeat_forever_rest` / `repeat_forever_visit`, kit extension), 0.003 % main thread; model state = 1.1.0 phase 0; first 0.3 s differ (dot 0 rises instead of starting lit).
