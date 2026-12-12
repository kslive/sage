# sage-design — API (owner: SageDesign, W13)

`use sage_design::prelude::*;` Everything is main-thread kit-ui views. Builders read the current palette
(`palette()`) when called — the Swift `@Environment(\.palette)`. The app installs it once per theme/appearance
change with `SageTheme::apply(&ThemeState, system_dark)` and forces the host scheme with
`SageTheme::preferred_color_scheme(&state)`; markdown link tint = `.environment(|e| e.link_color = palette().ac)` at the root
(Swift `.tint(palette.ac)` in `SageThemeContainer`). `*_body` fns = the same component at a pinned state (hover, loop phase).
Fonts: `SageFonts::register()` at launch (bundle `Contents/Resources/fonts`, dev `rust/resources/fonts`).

| SwiftUI (Sage 1.1.0 DesignSystem) | sage-design |
|---|---|
| `ThemePalette.dark/light(accent:)`, `palette.bg…onAccent`, `.key` | `ThemePalette::dark/light(AccentPreset)`, fields `bg bg1 bg2 bg3 bgh inp bd bd2 tx tx2 tx3 ac acs error ob_top menubar shadow shadow_radius shadow_y is_dark on_accent`, `.key()` |
| `@Environment(\.palette)` / `.sageTheme(theme)` | `palette()` / `SageTheme::apply`, `set_palette`, `with_palette` |
| `Color(hex:)` | `hex("#RGB" \| "#RRGGBB" \| "#RRGGBBAA")`, `rgb(0xRRGGBB)` |
| `Spacing.*`, `Radius.*`, `DesignSystem.windowSize` | `Spacing::{XS2..XL4}`, `Radius::{XS,SM,MD,LG,XL,PILL,ROUND}`, `WINDOW_SIZE` |
| `.sageElevation(p)`, `.sageElevationLow()`, `.hoverHighlight(c, radius:)` | `SageViewExt::{sage_elevation(&p), sage_elevation_low(), hover_highlight(c, r)}`, `hover_highlight_body` |
| `SageTextStyle`, `.sageType(.h1)`, `Font.sage(13, .medium)` | `SageTextStyle::*`, `.sage_type(SageTextStyle::H1)`, `sage_font(13.0, FontWeight::Medium)` |
| `SageFontFamily` (SF ×0.93 fallback) | `SageFontFamily::{font, is_available, FALLBACK_SCALE}` |
| `SageMotion.pop/fade/quick/smooth`, `.shimmer(p)` | `SageMotion::{pop(),fade(),quick(),smooth()}`, `shimmer(view, p)`, `shimmer_body` |
| `SVGPath.path(d, viewBox:)`, `SVGShape(d, viewBox:)` | `SvgPath::parse(d).fitted(vb, rect)`, `svg_shape(d, vb) -> Path` |
| `SageIcons.*`, `SparkLogo`, `SparkMark`, `GearIcon`, `AppMark` | `SageIcons::*`, `spark_logo(size, c)`, `spark_mark(size, c)`, `gear_icon`, `github_mark`, `app_mark(size)` |
| `SageGlyphIcon(.folderClosed, size:, color:)` | `glyph_icon(SageGlyph::FolderClosed, size, c)`; `SageGlyph::ALL` (1.1.0) + `SageGlyph::CHAT` (2.0 chat mockup glyphs) |
| `SageButton(t, kind:, icon:, fullWidth:)` | `SageButton::new(t, f).kind(..).icon(sf).full_width(b).forced_hover(..)` |
| `AskSagePill(t, shortcut:)` | `ask_sage_pill(t, Some("⌘J"), f)` (sweep = CA loop 4.5 s) |
| `SageToggle(isOn:)` | `sage_toggle(Binding<bool>)` |
| `SageSegmented(items, selection:, accentSelected:)` | `sage_segmented(Vec<SegmentItem<T>>, Binding<T>, accent)`; `SegmentItem::new(tag, label).monospaced(b).icon(\|fg\| view).disabled(b)` |
| `.sagePlaceholder(t, when:)` | `sage_placeholder(view, t, show)` |
| `SageBadge`, `StatusDot` | `sage_badge(t)`, `status_dot(size, Option<Color>)` |
| `CircularProgress`, `LinearProgress`, `SkeletonBar`, `SageSpinner` | `circular_progress(f, 118.0, 6.0, err)`, `linear_progress(f, 5.0)`, `skeleton_bar(Some(w), 11.0, animated)`, `sage_spinner(16.0, None)` |
| `GlowRing`, `TypingDots` | `glow_ring(15.0, 9.0, None)`, `typing_dots(None)` |
| `.aiGlowBorder(active:cornerRadius:)` | `ai_glow_border(view, active, r)` |
| `OnboardingBackground()` | `onboarding_background()` |
| `ResizeHandle(width:min:max:invert:)` | `resize_handle(Binding<f64>, min, max, invert)` |
| `StreamingText(t, active:, font:, color:, onComplete:)` | `streaming_text(t, active, font, color, f)` (timer only while needed) |
| `MarkdownBlocksView(blocks, onToggleCheck:)` | `markdown_blocks_view(&render_with_ids(md), Some(Rc<dyn Fn(usize)>))` |
| `ToastView(toast, onAction:)`, `ToastHost(center)` | `toast_view(&Toast, Option<Rc<dyn Fn()>>)`, `toast_host(Option<&Toast>, on_action)`; queue/2.8 s timer = shell (W14) |

Loops (GlowRing, shimmer, spinner, AIGlowBorder, AskSagePill, OnboardingBackground) are `repeat_forever` kit-ui
animations = CA animations installed once on appear (render server, no main-thread ticks). TypingDots steps from a
0.3 s main-run-loop timer like the 1.1.0 `.task` loop.

## Visual diff
- SwiftUI refs: `bash rust/tools/swiftui-ref-sage/build.sh` → `rust/target/swiftui-ref-sage/swiftui-ref-sage render <dir>`
  (original CoreKit + DesignSystem + ToastView, forced-state replicas in `Sources/Forced.swift`; `probe` prints ImageRenderer facts).
- Rust: `cargo run -p sage-visual-diff -- run --out <dir> [--cases 'ds_toggle*'] [--render-refs]` — every component ×
  dark/light × 5 accents (`<base>__<d|l>_<accent>`); screen slices add `screenCase(...)` files + an area.
- Animations: `bash rust/tools/swiftui-ref-sage-anim/build.sh && run.sh`, then
  `sage-visual-diff anim capture --out <rust>` / `anim report --rust <rust> --out <report>`.
