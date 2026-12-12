# kit-ui — API contract (owner: UIEngine, ticket T10)

SwiftUI-shaped declarative UI shared by the kit apps (ported from ember-rs `ember-ui`), rendered into retained Core Animation layer trees
inside AppKit views, with SwiftUI's layout algorithm, Core Text text, CA animations and real AppKit
controls. Everything is **main-thread only** (`!Send` types); services hop to main with
`kit_platform::main_thread::run_on_main` and then call `kit_ui::invalidate()` or `State::set`.

`use kit_ui::prelude::*;` brings every name below into scope.

Status legend: ✅ implemented + covered by the gallery/tests, 🟡 implemented, not pixel-verified yet.
(Status columns are updated as work lands; the signatures are the contract.)

---

## 1. Mental model

```rust
use kit_ui::prelude::*;

struct Model { on: State<bool> }

fn card(m: &Model) -> View {
    VStack::new(views![
        Text::new("Планёрка · Sprint review")
            .font(Font::custom("Geist-SemiBold", 23.0)).tracking(-0.46),
        HStack::new(views![
            Text::new("Живой контекст").font(Font::custom("Geist-Medium", 14.0)),
            Spacer::new(),
            toggle(m.on.binding()),
        ]).padding_edges(Edges::TOP, 18.0),
    ])
    .alignment(HAlign::Leading).spacing(0.0)
    .padding_edges(Edges::HORIZONTAL, 24.0)
    .frame(FrameSpec::fixed(420.0, 236.0).alignment(Alignment::TOP_LEADING))
    .background(RoundedRectangle::new(14.0).continuous().fill(Color::hex("#1C1C1F")))
    .shadow(Color::hex("#F97316").opacity(0.3), 22.0, 0.0, 8.0)
}
```

* A **`View`** is an immutable, cheaply clonable (`Rc`) description. The app rebuilds the whole
  description of a window from a root closure on every update; the engine lays it out with
  SwiftUI's algorithm and **reconciles** it against the retained layer/NSView tree (identity =
  structural position + explicit ids), animating differences.
* **Updates**: any `State::set` / `Binding::set` / `invalidate()` marks every host dirty; one
  coalesced re-render happens on the next run-loop turn (CFRunLoop observer, before waiting).
* **Animations**: `with_animation(anim, || state.set(..))` (transaction) or
  `.animation(anim, value)` on a subtree (animates that subtree when `value`'s hash changes).

## 2. SwiftUI → kit-ui translation table

| SwiftUI | kit-ui |
|---|---|
| `VStack(alignment: .leading, spacing: 6) { a; b }` | `VStack::new(views![a, b]).alignment(HAlign::Leading).spacing(6.0)` |
| `HStack(alignment: .top / .firstTextBaseline, spacing: 8)` | `HStack::new(..).alignment(VAlign::Top / VAlign::FirstTextBaseline).spacing(8.0)` |
| `ZStack(alignment: .bottom) { … }` | `ZStack::new(..).alignment(Alignment::BOTTOM)` |
| `LazyVStack(alignment:spacing:)` | `LazyVStack::new(..).alignment(..).spacing(..)` (lazy layer materialisation inside `ScrollView`) |
| `Spacer()`, `Spacer(minLength: 0)` | `Spacer::new()`, `Spacer::min_length(0.0)` |
| `Divider()` | `Divider::new()` |
| `Group { … }`, `ForEach(items, id: \.id) { … }` | `Group::new(views![..])`, `ForEach::new(items, \|it\| id, \|it\| view)` (flattened into the parent stack, child identity = id) |
| `EmptyView()`, `if cond { v }` | `EmptyView::new()`, `cond.then(\|\| v)` / `Option<impl IntoView>` |
| `Color.clear`, `Color(hex:)`, `Color.white.opacity(.5)` | `Color::CLEAR`, `Color::hex("#F97316")`, `Color::WHITE.opacity(0.5)` (sRGB) |
| dynamic `NSColor(name:dynamicProvider:)` | `Color::dynamic(light, dark)` (resolved per host effective appearance) |
| `Color.primary` | `Color::PRIMARY` (= `NSColor.labelColor` per appearance) |
| `Text("…")`, `Text(a) + Text(b)` | `Text::new("…")`, `Text::new(a) + Text::new(b)` (spans) |
| `Text(AttributedString(markdown:, .inlineOnlyPreservingWhitespace))` | `Text::markdown_inline(s)` |
| `.font(.custom("Geist-Medium", fixedSize: 13))` | `.font(Font::custom("Geist-Medium", 13.0))` |
| `.font(.system(size: 12, weight: .semibold))` | `.font(Font::system(12.0, FontWeight::Semibold))` |
| `.foregroundStyle(c)` / `.foregroundColor(c)` | `.foreground(c)` (any `Paint`) |
| `Text(..).foregroundStyle(LinearGradient)` / CSS `background-clip: text` | `Text::foreground_gradient(LinearGradient)` (per span; CSS `slice`: a wrapped phrase continues the gradient on its next line; drawn once with the glyphs, no extra layers) |
| `.tracking(x)` / `.kerning(x)` | `.tracking(x)` / `.kerning(x)` |
| `.lineSpacing(x)` | `.line_spacing(x)` |
| `.lineLimit(n)` | `.line_limit(Some(n))` |
| `.multilineTextAlignment(.center)` | `.multiline_text_alignment(TextAlignment::Center)` |
| `.truncationMode(.middle)` | `.truncation_mode(TruncationMode::Middle)` |
| `.textCase(.uppercase)` | `.text_case(Some(TextCase::Uppercase))` |
| `.bold()`, `.italic()` | `.bold()`, `.italic()` |
| `.textSelection(.enabled)` | `.text_selection(true)` |
| `.environment(\.openURL, OpenURLAction { url in … ; return .handled })` | `.on_open_link(\|href: &str, mods: Modifiers\| …)` (click on a `Text` link span; nearest ancestor wins; none = links are plain text) |
| `.tint(c)` on `Text` links | `.link_color(c)` (default `NSColor.linkColor`; snapshots: systemBlue) |
| `.help(…)` per link (no SwiftUI API) | `.link_help(\|href\| Some(tooltip))` |
| `Rectangle()`, `RoundedRectangle(cornerRadius: r)`, `RoundedRectangle(cornerRadius: r, style: .circular)`, `Capsule()`, `Circle()`, `Ellipse()` | `Rectangle::new()`, `RoundedRectangle::new(r)` (continuous, SwiftUI's default), `RoundedRectangle::new(r).circular()`, `Capsule::new()` (continuous; `.circular()`), `Circle::new()`, `Ellipse::new()` |
| `Path { p in p.move(to:); p.addLine(to:); p.addQuadCurve(..); p.addArc(..); p.addRoundedRect(..); p.addEllipse(in:) }` | `Path::build(\|p\| { p.move_to(..); p.line_to(..); p.quad_to(..); p.add_arc(..); p.add_rounded_rect(..); p.add_ellipse(..); })` |
| `shape.fill(style)` | `shape.fill(paint)` |
| `shape.stroke(style, lineWidth:)` / `StrokeStyle(lineWidth:lineCap:lineJoin:dash:)` | `shape.stroke(paint, StrokeStyle::width(w))` / `StrokeStyle { line_width, line_cap, line_join, dash, dash_phase }` |
| `shape.strokeBorder(style, lineWidth:)` | `shape.stroke_border(paint, w)` (inset by w/2, stays inside the frame) |
| `shape.trim(from:to:)` | `shape.trim(from, to)` |
| `LinearGradient(colors:/stops:, startPoint:, endPoint:)` | `LinearGradient::new(Gradient::colors(..)/stops(..), UnitPoint::LEADING, UnitPoint::TRAILING)` |
| `RadialGradient(colors:, center:, startRadius:, endRadius:)` | `RadialGradient::new(gradient, UnitPoint::new(0.36, 0.30), 1.0, 64.0)` |
| `AngularGradient(stops:, center:, angle:)` | `AngularGradient::new(gradient, UnitPoint::CENTER, Angle::degrees(a))` |
| `Image(systemName: "waveform")` (+ `.font(.system(size:weight:))`) | `Image::system("waveform")` — SF Symbol via `NSImage(systemSymbolName:)`, size/weight from the font, tint from foreground |
| `Canvas { ctx, size in … }` | `Canvas::new(\|ctx: &mut GraphicsContext, size: Size\| …)` (`ctx.fill(&path, paint)`, `ctx.stroke(&path, paint, style)`, `ctx.transform(..)`) |
| `ScrollView { … }.scrollIndicators(.never)` | `ScrollView::vertical(content).shows_indicators(false)` (real `NSScrollView`, native elastic physics) |
| `ScrollViewReader { proxy in … proxy.scrollTo(id, anchor: .bottom) }` | `let proxy = scope.scroll_proxy();` `ScrollView::vertical(..).reader(&proxy)`; `proxy.scroll_to(id, Some(UnitPoint::BOTTOM))` (animated if inside `with_animation`) |
| `.onScrollGeometryChange(for:of:action:)` (macOS 15) | `ScrollView::vertical(..).on_scroll(\|g: ScrollGeometry\| …)` (`g.offset`, `g.content_size`, `g.visible_size`; changes only) |
| `.defaultScrollAnchor(.bottom)` | `ScrollView::vertical(..).default_anchor(UnitPoint::BOTTOM)` (a new scroll view starts at the end; lazy rows measured from the end; `.id` change = new scroll view) |
| `GeometryReader { geo in … }` | `GeometryReader::new(\|geo: &GeometryProxy\| …)` (`geo.size()`, `geo.frame_in(CoordinateSpace::Global/Named("split"))`) |
| `ViewThatFits(in: .vertical) { a; b }` | `ViewThatFits::new(Axes::VERTICAL, views![a, b])` |
| background `GeometryReader` + `PreferenceKey` + `.onPreferenceChange` | `.on_geometry_change(\|size\| …)` (reported after layout, on the next turn — same 1-pass lag as preferences) |
| `.coordinateSpace(name: "split")` | `.coordinate_space("split")` |
| `.padding()`, `.padding(8)`, `.padding(.horizontal, 24)`, `.padding(EdgeInsets)` | `.padding_default()`, `.padding(8.0)`, `.padding_edges(Edges::HORIZONTAL, 24.0)`, `.padding_insets(EdgeInsets)` |
| `.frame(width:height:alignment:)` | `.frame(FrameSpec::fixed(w, h))`, `.width(w)`, `.height(h)`, `FrameSpec::new().width(w).alignment(a)` |
| `.frame(minWidth:idealWidth:maxWidth:minHeight:…, alignment:)` | `.frame(FrameSpec::new().min_width(..).max_width(f64::INFINITY).alignment(..))`; shorthand `.max_width_infinity()` |
| `.frame(width: w, height: h, alignment: a).frame(minWidth:…maxHeight:, alignment: a)` | `.frame(FrameSpec::new().height(h).max_width(f64::INFINITY).alignment(a))` — a spec mixing fixed (`width`/`height`) and flexible (`min_*`/`ideal_*`/`max_*`) values is laid out as the fixed frame wrapped in the flexible one (both with `a`), per axis |
| `.fixedSize()`, `.fixedSize(horizontal: false, vertical: true)` | `.fixed_size()`, `.fixed_size_axes(false, true)` |
| `.layoutPriority(1)` | `.layout_priority(1.0)` |
| `.offset(x:y:)` | `.offset(x, y)` |
| `.position(x:y:)` | `.position(x, y)` |
| `.background(view, alignment:)`, `.background(Color)` | `.background(view)`, `.background_aligned(view, Alignment::TOP)` |
| `.overlay(view, alignment:)` / `.overlay(alignment:) { … }` | `.overlay(view)`, `.overlay_aligned(view, Alignment::BOTTOM)` |
| `.opacity(x)` | `.opacity(x)` |
| `.scaleEffect(s)`, `.scaleEffect(s, anchor:)` | `.scale_effect(s)`, `.scale_effect_anchor(sx, sy, anchor)` |
| `.rotationEffect(.degrees(a), anchor:)` | `.rotation_effect(Angle::degrees(a))`, `.rotation_effect_anchor(a, anchor)` |
| `.shadow(color:radius:x:y:)` | `.shadow(color, radius, x, y)` (radius maps 1:1 to `CALayer.shadowRadius`; on a non-composited container drawn per child like SwiftUI — children shadow onto the card, clips don't clip shadows; `.compositing_group()` shadows the composite) |
| `.blur(radius:)` | `.blur(r)` (`CIGaussianBlur` layer filter) |
| `.clipShape(shape)`, `.clipped()`, `.cornerRadius(r)` | `.clip_shape(shape)`, `.clipped()`, `.corner_radius(r)` |
| `.mask(view)` / `.mask { … }` | `.mask(view)` |
| `.compositingGroup()`, `.drawingGroup()` | `.compositing_group()`, `.drawing_group()` |
| `.zIndex(z)` | `.z_index(z)` |
| `.contentShape(shape)` | `.content_shape(shape)` |
| `.allowsHitTesting(false)` | `.allows_hit_testing(false)` |
| `.disabled(b)` / `@Environment(\.isEnabled)` | `.disabled(b)` / `Env::is_enabled()` inside `env_reader` |
| `.id(x)` | `.id(x)` (any `Hash`) |
| `.equatable()` | `.equatable(hash)` (skip re-layout of the subtree while `hash` is unchanged — optional optimisation) |
| `.transition(.opacity.combined(with: .scale(scale: 0.97)))` | `.transition(Transition::opacity().combined(Transition::scale(0.97)))` |
| `.transition(.move(edge: .bottom))`, `.offset(x:)`, `.scale(scale:anchor:)`, `.asymmetric(insertion:removal:)` | `Transition::move_edge(Edge::Bottom)`, `Transition::offset(x, 0.0)`, `Transition::scale_anchor(s, anchor)`, `Transition::asymmetric(ins, rem)` |
| `.contentTransition(.opacity)` | `.content_transition_opacity()` (text content changes under an animation cross-fade — also the default; a re-layout of the same text never does) |
| `.animation(.spring(response: .32, dampingFraction: .7), value: v)` | `.animation(Animation::spring(0.32, 0.7), &v)` |
| `withAnimation(.easeInOut(duration: .3)) { … }` | `with_animation(Animation::ease_in_out(0.3), \|\| { … })` |
| `.linear / .easeIn / .easeOut / .easeInOut(duration:)`, `.default` | `Animation::linear(d) / ease_in(d) / ease_out(d) / ease_in_out(d)`, `Animation::default()` |
| `.repeatForever(autoreverses:)`, `.delay(d)`, `.speed(s)` | `.repeat_forever(autoreverses)`, `.delay(d)`, `.speed(s)` |
| `.task { while true { sleep(p); withAnimation { phase += 1 } } }` (phase loop) | kit extension: `.repeat_forever_rest(autoreverses, rest)` + per-item `.delay(i·p)` — one CA group per property (pass + `rest` holding the start value), 0 % main thread |
| `.matchedGeometryEffect(id:in:)` | `.matched_geometry_effect(id, ns)` with `let ns = scope.namespace();` |
| `@State var x = 0` | `stateful(\|scope\| { let x = scope.state(\|\| 0); … })` → `State<T>` (identity = structural position) |
| `@Binding`, `$x`, `Binding(get:set:)`, `.constant(v)` | `Binding<T>`, `x.binding()`, `Binding::new(get, set)`, `Binding::constant(v)` |
| `@FocusState var f: Bool` + `.focused($f)` | `let f = scope.state(\|\| false);` `.focused(f.binding())` |
| `.onAppear {}` / `.onDisappear {}` | `.on_appear(f)` / `.on_disappear(f)` |
| `.onChange(of: v) { old, new in }` | `.on_change(&v, f)` (fires after the render in which `v`'s hash changed) |
| `.task(id: x) { … }` | `.task(&x, f)` (runs on appear and whenever `x` changes; spawn threads yourself) |
| `.onReceive(Timer.publish(every:))` | `Timer::repeating(interval, f)` (`NSTimer` on the main run loop; cancel on drop) |
| `Button(action:) { label }` | `Button::new(action, label)` |
| `.buttonStyle(.plain)` / custom `ButtonStyle` | `.button_style(ButtonStyle::Plain)` / `ButtonStyle::custom(\|label, pressed\| …)` |
| `.onTapGesture { }`, `.onTapGesture(count: 2) { }` | `.on_tap(f)`, `.on_tap_count(2, f)` |
| `.onHover { inside in }` | `.on_hover(f)` |
| `DragGesture(minimumDistance:coordinateSpace:).onChanged{}.onEnded{}` | `.gesture(DragGesture::new().coordinate_space(..).on_changed(f).on_ended(g))` (`DragValue { location, start_location, translation }`) |
| `.contextMenu { Button(..) }` | `.context_menu(\|\| vec![MenuItem::action("Rename", f), MenuItem::destructive("Delete", g)])` (`NSMenu`) |
| `.help("…")` | `.help("…")` (AppKit tooltip) |
| `NSCursor.pointingHand.push()` / `NSCursor.pop()` | `Cursor::PointingHand.push()` / `Cursor::pop()`; `Cursor::ResizeLeftRight`, `ResizeUpDown`, `Arrow`, `IBeam` |
| `.keyboardShortcut("r", modifiers: .command)` | `.keyboard_shortcut(KeyEquivalent::Char('r'), Modifiers::COMMAND)` |
| `.keyboardShortcut(.cancelAction / .defaultAction)` | `.keyboard_shortcut_cancel()` / `.keyboard_shortcut_default()` |
| `.onKeyPress(.escape) { … }` | `.on_key_press(Key::Escape, \|\| KeyPressResult::Handled)` (focused text field) |
| `NSEvent.addLocalMonitorForEvents(matching: .keyDown)` | `KeyMonitor::local_key_down(\|ev: &KeyEvent\| -> bool /* consumed */)` (removed on drop) |
| `TextField("ph", text: $t).textFieldStyle(.plain)` | `TextField::new("ph", t.binding())` (styled `NSTextField`, Geist font/colour from env, vertical centring, placeholder in env font + `placeholderTextColor`) |
| `TextField("", text: $t, axis: .vertical).textFieldStyle(.plain).lineLimit(1...4).onSubmit { }` | `ComposerField::plain(t.binding()).line_limit(1..=4).on_submit(f)` / `ComposerField::new(Binding<ComposerValue>)` with token pills (§7 "Chat composer") |
| `SecureField("ph", text: $t)` | `SecureField::new("ph", t.binding())` (`NSSecureTextField`) |
| `.onSubmit { }` | `.on_submit(f)` |
| `Picker(label, selection:) { … }.pickerStyle(.menu)` | `Picker::menu(selection_binding, vec![(value, "Label")])` (`NSPopUpButton`) |
| `Menu { Button.. } label: { … }.menuStyle(.borderlessButton).menuIndicator(.hidden)` | `Menu::new(MenuLabel::text("…").symbol("globe").font(f).color(c), \|\| items).menu_style(MenuStyle::BorderlessButton).menu_indicator(false)` (SwiftUI keeps only text + SF Symbol of the label, see §7a) |
| `.popover(isPresented: $open, arrowEdge: .bottom) { … }` | `.popover(open.binding(), Edge::Bottom, \|\| content)` (`NSPopover`, content hosted by kit-ui) |
| `ProgressView().controlSize(.small)` | `ProgressView::spinner().control_size(ControlSize::Small)` (`NSProgressIndicator`) |
| `NSViewRepresentable` | `NativeView::new(key, make, update)` |
| `WKWebView` editor host (`SummaryWebEditor.swift`) | `WebViewController` + `WebViewHost::new(&controller)` (§7) |
| `NSOpenPanel().runModal()` | `open_panel(&OpenPanelOptions::folder(prompt)) -> Option<Vec<PathBuf>>` |
| `.preferredColorScheme(.dark)` / `@Environment(\.colorScheme)` | `app::set_appearance(Some(ColorScheme::Dark))`, `window.set_appearance(..)` / `env_reader(\|env\| env.color_scheme())` |
| `.ignoresSafeArea()` | `.ignores_safe_area()` (hosts have no safe-area insets except a titled window's titlebar; `fullSizeContentView` windows already lay out under it) |
| `.accessibilityHidden(true)`, `.accessibilityLabel(..)` | `.accessibility_hidden(true)`, `.accessibility_label(..)` (bridged to NSAccessibility, §6 Hosts) |
| `Window(title, id: "main")` + `.windowStyle(.hiddenTitleBar)` | `MainWindow::new(&WindowConfig::main_hidden_titlebar(title, size, min), &host.ns_view())` (§7) |
| `NSPanel` overlay (`LiveOverlay.swift`) | `OverlayPanel::new(&host.ns_view())` + `.follow_host(&host)` (§7) |
| `MenuBarExtra { … } label: { Image(systemName:) }` | `StatusItem::new()` + `.set_symbol("waveform")` + `.set_menu(\|\| vec![MenuItem..])` |
| `MenuBarExtra { … }.menuBarExtraStyle(.window)` | `StatusItem::new()` + `.set_symbol(..)` + `.set_panel(host, size) -> StatusPanel` (§7 App hooks) |
| `.onOpenURL { url in … }` / `application(_:open:)` | `AppCallbacks { open_urls: Some(Box::new(\|urls: Vec<String>\| …)), .. }` (§7 App hooks) |
| `WKURLSchemeHandler` + `setURLSchemeHandler(_:forURLScheme:)` | `WebViewConfig { scheme_handlers: vec![("sageimg".into(), Rc::new(\|url, responder\| …))], .. }` (§7 App hooks) |
| `ImageRenderer(content:)` | `snapshot(view, SnapshotOptions { .. }) -> RgbaImage` (§8) |

Anything not in the table was not used by Ember 1.7.1, the app the engine was first ported for (inventory: `native/App` + `native/Modules`, see
`PORTING_NOTES.md` §Inventory).

## 3. Value types (`geometry`, `color`, `font`)

```rust
pub struct Point { pub x: f64, pub y: f64 }        // y grows downward (SwiftUI/flipped space)
pub struct Size { pub width: f64, pub height: f64 }
pub struct Rect { pub origin: Point, pub size: Size } // min_x/max_x/mid_x… helpers
pub struct EdgeInsets { pub top: f64, pub leading: f64, pub bottom: f64, pub trailing: f64 }
pub enum Edge { Top, Leading, Bottom, Trailing }
pub struct Edges(u8); // TOP LEADING BOTTOM TRAILING HORIZONTAL VERTICAL ALL, `|`
pub enum Axis { Horizontal, Vertical }  pub struct Axes(u8); // HORIZONTAL VERTICAL BOTH
pub enum HAlign { Leading, Center, Trailing }                       // HorizontalAlignment
pub enum VAlign { Top, Center, Bottom, FirstTextBaseline, LastTextBaseline } // VerticalAlignment
pub struct Alignment { pub h: HAlign, pub v: VAlign } // TOP_LEADING TOP TOP_TRAILING LEADING CENTER TRAILING BOTTOM_LEADING BOTTOM BOTTOM_TRAILING
pub struct UnitPoint { pub x: f64, pub y: f64 }      // ZERO CENTER LEADING TRAILING TOP BOTTOM TOP_LEADING …, UnitPoint::new(x, y)
pub struct Angle;  Angle::degrees(d) / Angle::radians(r)
pub enum ColorScheme { Light, Dark }

pub struct Color;  // sRGB components or appearance-dependent
Color::srgb(r, g, b, a)  Color::hex("#RRGGBB" | "#RRGGBBAA")  Color::rgb8(0xF9, 0x73, 0x16)  Color::white(w, a)
Color::dynamic(light: Color, dark: Color)  Color::CLEAR  Color::WHITE  Color::BLACK  Color::PRIMARY
color.opacity(f)  color.resolve(ColorScheme) -> [f64; 4]

pub struct Gradient { pub stops: Vec<GradientStop> }  Gradient::colors(vec![..])  Gradient::stops(vec![(color, loc)])
pub struct LinearGradient / RadialGradient / AngularGradient   // see table
pub enum Paint { Color(Color), Linear(..), Radial(..), Angular(..), Foreground }  // `impl From<Color/..> for Paint`

pub struct Font;  Font::custom(postscript_name, size)  Font::system(size, FontWeight)  Font::system_mono(size, FontWeight)
font.weight(FontWeight)  font.bold()  font.italic()  font.monospaced_digit()   // .monospacedDigit(): tabular figures
pub enum FontWeight { UltraLight, Thin, Light, Regular, Medium, Semibold, Bold, Heavy, Black }
pub fn register_fonts(dir: &Path, files: &[&str]) -> Result<(), String> // CTFontManagerRegisterFontsForURL(.process) for dir/<file>
    // files WITH extension ("GeneralSans-Medium.otf"); idempotent per path. kit bundles no fonts: the app
    // registers its own at startup (Sage: General Sans + Cabinet Grotesk; Ember: Geist).
pub fn bundle_resources_dir() -> Option<PathBuf>   // Contents/Resources when running from an .app, else None
```

## 4. Views

All constructors return a builder that implements `IntoView`; every modifier (§5) is available on
anything `IntoView` and returns `View`. `views![a, b, …]` builds `Vec<View>` from heterogeneous items
(each `.into_view()`; `Option` → empty when `None`).

```rust
VStack::new(children)  .alignment(HAlign)  .spacing(f64)          // spacing omitted = SwiftUI default (calibrated)
HStack::new(children)  .alignment(VAlign)  .spacing(f64)
ZStack::new(children)  .alignment(Alignment)
LazyVStack::new(children) .alignment(HAlign) .spacing(f64)         // takes the full proposed width
Spacer::new() / Spacer::min_length(f64)
Divider::new()
Group::new(children)     ForEach::new(iter, |item| id_hash, |item| view)
ForEach::lazy(Rc<[T]>, |&item| id, |&item| view)   // rows built on demand: in a LazyVStack only those near the visible window (long lists)
EmptyView::new()         Color (as a view fills the proposal)
Text::new(s) / Text::verbatim(s) / Text::markdown_inline(s) / Text::spans(vec![TextSpan..])
    + text-local modifiers: .font .foreground .foreground_gradient .tracking .kerning .bold .italic .underline .strikethrough .baseline_offset
Rectangle / RoundedRectangle(r) [.continuous()] / Capsule / Circle / Ellipse / Path   (Shape)
    shape.fill(paint) .stroke(paint, StrokeStyle) .stroke_border(paint, w) .trim(a, b) .inset(by)  -> View
    a bare shape used as a view is filled with the foreground paint
Image::system(name) / Image::ns_image(Retained<NSImage>) / Image::file(path)   .resizable() .aspect_fit()
Canvas::new(|ctx, size| …)
ScrollView::vertical(content) / ScrollView::horizontal(content)  .shows_indicators(bool) .reader(&ScrollProxy) .on_scroll(|ScrollGeometry| ..) .default_anchor(UnitPoint)
    // pub struct ScrollGeometry { pub offset: Point /* document visible origin, <0 / past end while bouncing */, pub content_size: Size, pub visible_size: Size }
    // on_scroll: called on main after a bounds change (user/wheel/elastic/ScrollProxy) and after a layout that changed the
    // content or viewport size; only when the geometry changed; coalesced per run-loop turn, no kit-ui borrow held; never re-renders by itself
GeometryReader::new(|geo| view)
ViewThatFits::new(Axes, children)
Button::new(action: impl Fn() + 'static, label: impl IntoView)
TextField::new(placeholder, Binding<String>) / SecureField::new(placeholder, Binding<String>)
ComposerField::new(Binding<ComposerValue>) / ComposerField::plain(Binding<String>)   // growing chat composer, §7 "Chat composer"
Picker::menu(Binding<T: PartialEq + Clone>, Vec<(T, String)>)
Menu::new(MenuLabel, || Vec<MenuItem>)  .menu_style(MenuStyle) .menu_indicator(bool) .fill() /* kit: takes the proposed size, invisible trigger over a custom face */
ProgressView::spinner()  .control_size(ControlSize)
NativeView::new(key, make: impl Fn() -> Retained<NSView>, update: impl Fn(&NSView))  .ideal_size(Size)
WebViewHost::new(&WebViewController)
env_reader(|env: &Env| view)      // @Environment reads: color_scheme(), is_enabled(), font()
stateful(|scope: &mut Scope| view)        // @State scope (runs at layout, identity = position); see §6
```

### Streaming, prepared labels and moving scroll panes

- `Text::markdown_streaming` renders an unfinished emphasis run. Switch to
  the regular inline parser for the final message. `fade_appended_text(seconds,
  caret)` keeps the existing text and optional trailing caret visible while a
  Core Animation mask reveals appended glyphs. Pass zero to disable the effect.
- `text::PreparedLine::prepare` takes a plain string, font, foreground,
  color scheme, width, backing scale and truncation mode. Prepare on the
  worker inside an autorelease pool. Send the resulting value to the main
  thread and call `into_view()` there. It has a fixed measured size, the
  original string for accessibility and no selection or links. Clones share
  the immutable surface, so caches should be bounded by visible content. Keep the
  source to rebuild with `Text` on a scale or appearance change or on `None`.
- `ScrollView::fit_content(limit)` caps the scroll axis at the content size
  and the supplied limit. `lazy_margin(points)` adjusts how far outside the
  viewport rows are prepared. The default margin remains one viewport.
- `ScrollView::document_motion(DocumentMotion)` moves the document within
  its clip, or the clipped viewport when `viewport` is true. `phase` identifies
  a state transition. Set `anchor` to the target leading edge in host coordinates.
  `enter_from` controls the initial translation and opacity. Change phase only
  when the pane transitions so ordinary layout changes apply immediately.
- `slide_x(phase, animation)` translates a group when the phase changes.
  `rotation_loop(period)` and `horizontal_loop(radius, period)` are continuous
  render-server effects started on mount. Omit them for Reduce Motion.
- `selection_background(id, view)` positions one background under a row at
  the bounds of its first matching descendant. `selection_overlay(id, view, mask)`
  clips a decorative overlay to the same bounds. A missing id leaves the selection empty.
  Supply a stable, unique `.id` on each item within the same render plane.
  For contrasting text on a sliding highlight, tint a mask of the row.
  The overlay is inert and excluded from accessibility.

## 5. Modifiers (trait `ViewExt`, blanket for `T: IntoView`)

Layout: `padding`, `padding_default`, `padding_edges`, `padding_insets`, `frame(FrameSpec)`, `width`,
`height`, `max_width_infinity`, `max_height_infinity`, `fixed_size`, `fixed_size_axes`,
`layout_priority`, `offset`, `position`, `background`, `background_aligned`, `overlay`,
`overlay_aligned`, `coordinate_space`, `ignores_safe_area`, `alignment_guide(HAlign|VAlign, f)`.

Text environment: `font`, `foreground`, `tracking`, `kerning`, `line_spacing`, `line_limit`,
`multiline_text_alignment`, `truncation_mode`, `text_case`, `bold`, `italic`, `text_selection`,
`content_transition_opacity`, `link_color(Color)`.

Text links (`Text::markdown_inline` `[t](href)` / `<url>` spans): `on_open_link(|href, modifiers| ..)`
— mouse-up over the same link span it went down on (no drag off it, click count 1) calls the
nearest ancestor handler with the event's modifiers (⌘-click → `Modifiers::COMMAND`); a press on a
link never starts a `.text_selection` drag nor presses an enclosing button/tap; the span shows the
pointing-hand cursor (balanced push/pop). `link_help(|href| Option<String>)`: AppKit tooltip per
link span, asked when shown. Without a handler links are plain text (selectable, no cursor). Probes:
`Host::frames_of_link(href)`, `Host::tooltip_at(p)`.

Rendering: `opacity`, `scale_effect`, `scale_effect_anchor`, `rotation_effect`, `rotation_effect_anchor`,
`shadow`, `blur`, `clip_shape`, `clipped`, `corner_radius`, `mask`, `compositing_group`,
`drawing_group`, `z_index`, `hidden`.

Identity/animation: `id`, `equatable`, `transition`, `animation`, `matched_geometry_effect`.
Use `Transition::opacity().insertion_only()` on keyed alternatives that share a
baseline. The outgoing layer detaches on the replacement commit, so its label
cannot show through the new one. `opacity_from(0.65)` starts at 65% of the
target opacity. An identity removal still holds the old layer.

Interaction: `on_tap`, `on_tap_count`, `on_hover`, `gesture(DragGesture)`, `context_menu`, `help`,
`content_shape`, `allows_hit_testing`, `disabled`, `button_style`, `keyboard_shortcut`,
`keyboard_shortcut_cancel`, `keyboard_shortcut_default`, `focused`, `on_submit`, `on_key_press`,
`popover`, `cursor(Cursor)` (cursor while hovered, balanced push/pop), `accessibility_hidden`,
`accessibility_label` (see Hosts → Accessibility), `drag_source`, `on_drop`, `on_drop_hover` (see
Drag and drop below).

#### Drag and drop (`kit_ui::dnd`, SwiftUI `.onDrag` / `.onDrop(of:isTargeted:perform:)`)
```rust
.drag_source(|| DragPayload)                          // left drag ≥ 4 pt → AppKit dragging session from the host view
.on_drop(&[DropType], |info: DropInfo| -> bool)        // innermost enabled accepting target under the pointer wins
.on_drop_hover(|targeted: bool| ..)                    // true while a drop at the pointer would land in an `.on_drop` of this hit chain
pub enum DropType { FileUrl /* public.file-url */, Object /* dnd::OBJECT_TYPE = "dev.kit.ui.object" */, Text /* public.utf8-plain-text */ }
pub struct DragItem { pub file: Option<PathBuf>, pub object: Option<String>, pub text: Option<String> }  // one NSPasteboardItem each
DragItem::file(p) / ::object(s) / ::text(s)  .with_file(p) .with_object(s) .with_text(s)
pub struct DragPayload { pub items: Vec<DragItem> }   DragPayload::new(items) / ::single(item)  .files() .objects() .texts() .is_empty()
pub struct DropInfo { pub location: Point /* target-local, top-left */, pub payload: DragPayload }
```
Source: once the pointer moved 4 pt the host view calls `beginDraggingSessionWithItems:event:source:`
with one pasteboard item per `DragItem` (`object` = app objects such as vault-relative paths under
the kit-private type; other apps ignore it) and a `cacheDisplayInRect:` snapshot of the view as the
drag image; below 4 pt it stays a click (taps/buttons inside the source fire), an inner `DragGesture`
wins. Operations: copy outside the app (Finder copies a dragged file, never moves it), copy/link/
generic inside. Target: each host view (and each `ScrollView` document) registers
`registerForDraggedTypes:` for the union of its `.on_drop` types (re-registered only when it changes)
and hit-tests the drop location like a click (through native subviews to the enclosing target); the
answer is `NSDragOperation.copy` or none; `.on_drop_hover(false)` runs before `perform` (SwiftUI
order, §7a). AppKit sends drags to the deepest registered view: a native text view under the
pointer (it registers text/file types itself) takes the drop unless it unregisters.

Lifecycle: `on_appear`, `on_disappear`, `on_change`, `task`, `on_geometry_change`, `apply(|v| v)` (custom
`ViewModifier` equivalent), `environment(|env| …)` (e.g. force `color_scheme`).

```rust
pub struct FrameSpec { width, height, min_width, ideal_width, max_width, min_height, ideal_height, max_height: Option<f64>, alignment: Alignment }
FrameSpec::fixed(w, h)  FrameSpec::new().width(w).height(h).min_width(..).max_width(..).alignment(..)   // mixed fixed+flexible = fixed frame inside flexible frame
pub struct StrokeStyle { pub line_width: f64, pub line_cap: LineCap, pub line_join: LineJoin, pub miter_limit: f64, pub dash: Vec<f64>, pub dash_phase: f64 }
pub struct Animation;   // linear/ease_in/ease_out/ease_in_out(d), spring(response, damping_fraction),
                        // interpolating_spring(stiffness, damping), default(), .repeat_forever(bool), .repeat_count(n, bool),
                        // .repeat_forever_rest(bool, rest) /*kit extension: CA group, period pass + rest*/, .delay(d), .speed(s)
pub struct Transition;  // identity, opacity, scale(s), scale_anchor(s, anchor), move_edge(edge), offset(x, y), asymmetric, combined
pub fn with_animation<R>(a: Animation, f: impl FnOnce() -> R) -> R
pub fn without_animation<R>(f: impl FnOnce() -> R) -> R
```

Animation mapping (verbatim CA): `ease_in_out` = `kCAMediaTimingFunctionEaseInEaseOut` (0.42,0,0.58,1),
`ease_in` (0.42,0,1,1), `ease_out` (0,0,0.58,1), `linear`; `spring(r, ζ)` → `CASpringAnimation`
`mass 1, stiffness (2π/r)², damping 4πζ/r, duration = settlingDuration`, retargeted from the
presentation layer; `default()` = SwiftUI macOS 14 `.default` = `spring(0.55, 1.0)`.
Animatable properties: frame (position+bounds), opacity, background/fill/stroke colours, gradient
colours/locations, corner radius, border, shadow (opacity/radius/offset/colour), transform
(scale/rotation/offset), shape paths (same element count), blur radius, text colour (cross-fade).

## 6. State, scopes, scheduling

```rust
pub struct State<T>;      // Rc<RefCell<T>>; set/update invalidate all hosts
State::new(v)  s.get() (T: Clone)  s.with(|v| ..)  s.set(v)  s.update(|v| ..)  s.binding()
pub struct Binding<T>;    Binding::new(get, set)  Binding::constant(v)  b.get()  b.set(v)  b.map(..)
pub fn invalidate();      // schedule a coalesced re-render of every host on the next run-loop turn
pub fn render_now();      // synchronous flush (tests / snapshots)

pub fn stateful<V: IntoView>(build: impl Fn(&mut Scope) -> V + 'static) -> View;
impl Scope {
    fn state<T: 'static>(&mut self, init: impl FnOnce() -> T) -> State<T>;   // hook order within the scope
    fn namespace(&mut self) -> Namespace;                                    // @Namespace
    fn scroll_proxy(&mut self) -> ScrollProxy;                               // ScrollViewReader
    fn retained<T: 'static>(&mut self, init: impl FnOnce() -> T) -> Rc<T>;   // owned objects (timers, monitors)
    fn id(&self) -> u64;
}
State::set_if_changed(v)   // SwiftUI skips equal writes; use for values written from on_geometry_change
pub fn with_animation<R>(a: Animation, f: impl FnOnce() -> R) -> R;  pub fn without_animation(..);  pub fn current_animation() -> Option<Animation>;
```
The `stateful` closure runs during layout, when the view's identity (structural position + `.id` +
`ForEach` ids) is known; its state lives as long as that identity is rendered (SwiftUI `@State`
lifetime). `on_appear`/`on_disappear`/`on_change`/`task`/`on_geometry_change` callbacks run right
after the render that triggered them (they may mutate state → next coalesced render). A scope's
state whose identity is gone (e.g. written from that view's own `on_disappear`) keeps the value but
renders nothing — one state change costs one render pass (`tests/render_count.rs`).

### Hosts
```rust
pub struct Host;                                  // a root view in an NSView (window/panel/popover content)
Host::new(root: impl Fn() -> View + 'static)      // main thread; re-renders on every invalidate()
h.ns_view() -> Retained<NSView>                   // install as contentView (appkit::MainWindow/OverlayPanel take it)
h.set_color_scheme(Option<ColorScheme>)           // .preferredColorScheme; None = window effective appearance
h.on_ideal_size(|size, animation| ..)             // root ideal size changes (overlay panel sizing)
h.set_movable_by_background(bool)                 // drags on non-interactive content move the window
h.frame_of_id(id) -> Option<Rect>   h.ideal_size()   h.render_now()   h.close()
h.frame_of_text("Settings") -> Option<Rect>   h.frames_of_text(s) -> Vec<Rect>   h.button_frames() -> Vec<Rect>   // UI-test probes (paint order)
h.frames_of_link(href) -> Vec<Rect> /* link span line fragments */   h.tooltip_at(p) -> Option<String> /* .help / .link_help */   // UI-test probes
h.truncated_texts() -> Vec<(String /* full text */, Rect)>   // Texts whose last layout was cut (ellipsis: width / line_limit / height, lines dropped) — "no truncation at the minimum window" checks
h.texts() -> Vec<(String, Rect)>   h.root_frame() -> Option<Rect>   h.hit_target_at(p) -> Option<String>   h.context_menu_at(p) -> Option<Retained<NSMenu>>   // dev live-QA probes ("native:<class>"/"button"/"tap"/None; the context menu is built, never shown)
// probes: host view coordinates; scroll documents at their current scroll offset; hit_target_at resolves into scroll documents
```
The host view does hit testing (topmost content; gestures from the hit leaf's ancestors), hover
(`.on_hover`, `.cursor`, balanced push/pop), drags (`DragGesture` min distance 10), button press
state, `.context_menu` (right/ctrl click), `.help` tooltips, `.keyboard_shortcut` (local key monitor
while the host window is key), `.popover` (`NSPopover` with its own `Host`), text selection +
⌘C for `.text_selection(true)`, and appearance changes (re-render).

Accessibility (`accessibility.rs`, SwiftUI `NSHostingView` parity, measured — PORTING_NOTES.md
"Accessibility"): the host view's `accessibilityChildren` are `NSAccessibilityElement`s for the
layer-drawn content interleaved with the native subviews (which speak for themselves; a
`ScrollView`'s document host repeats this inside its `AXScrollArea`). `Text` → `AXStaticText`
(value = displayed string), `Button` → one `AXButton` (label = its texts joined with ", ", else its
images' labels; `AXPress` runs the click action; disabled → `AXEnabled` NO), `Image` → `AXImage`
(NSImage/SF Symbol accessibility description); shapes, colours, canvases and stacks are not elements;
`.opacity(0)`/`.hidden()`/`.accessibility_hidden(true)` remove a subtree; `.accessibility_label`
overrides the label (a `Text`'s value; outermost wins; on a container it labels every element);
`.help` → `AXHelp`. Order = SwiftUI's geometric sort; frames in screen coordinates, computed on
query. Elements are built when a client first asks, then refreshed every render keeping their
identity per node key (VoiceOver focus survives updates) with `LayoutChanged` / `ValueChanged` /
`TitleChanged` / `UIElementDestroyed` notifications. `.accessibilityElement(children:)` is not
ported (Ember's Swift does not use it).

Re-entrancy: AppKit calls back into the host at any time — `hitTest:` from the cursor update in a
`CATransaction` commit's display-cycle flush, from view mounting, first-responder changes. Hit
testing reads a snapshot of the last completed reconcile (tree + culled rows), never the
reconciler; a render's transaction is committed only after every host borrow is released; no
`RefCell` borrow is held across an AppKit call or a user callback (actions, gestures, hover,
shortcuts, lifecycle, timers). Callbacks may set state, animate and call `render_now()`.
Scheduling never drops a request: `invalidate()` always queues one flush (common run-loop modes,
the run loop woken — live resize, menu/mouse tracking included); a flush may nest (a host render
spinning a nested run loop), and a host asked to render while it is already rendering renders
again right after. Size changes (`setFrameSize:`, live resize) lay out and commit synchronously.
Hover exits of vanished views and lifecycle callbacks run after the render.

Panics: every AppKit entry point (`define_class!` methods, blocks, timers, key monitors, the render
flush, per-host renders, after-render callbacks) runs its Rust body through
`kit_ui::guard::contain(site, f) -> Option<R>`: a panic is logged and the entry point returns its
fallback instead of unwinding into Objective-C (abort). `guard::is_containing()` tells an app panic
hook to log and return; `guard::contained_panics()` counts them (tests).

Timers: `Timer::once(delay, f)`, `Timer::repeating(interval, f)` → handle (invalidated on drop).

UI tests (`kit_ui::testing`): `TestWindow::new(&host, size)` hosts a `Host` in an offscreen,
never-shown borderless window (activation policy `Prohibited`); `w.click(point)`,
`w.click_with(point, Modifiers)`, `w.click_text("Settings")`, `w.mouse(NSEventType, point)`,
`w.key(Key|KeyEquivalent|char, Modifiers) -> bool`, `w.type_text(&str) -> bool` delegate to its
[`testing::events::Driver`] (`w.driver()` for the rest). `w.set_key_for_test(bool)` makes
`isKeyWindow` answer `true`/`false` and posts the key notifications without activating anything
(focus tests). `w.pump(seconds)` runs the main run loop. Needs the main thread (`harness = false`).

Input driver (`kit_ui::testing::events`) — for ANY offscreen window (a `TestWindow` or an app window
parked with `testing::park`); never activates, never makes anything key, never uses
`NSApp.sendEvent:` (drops mouse events of off-screen windows, would run main-menu key equivalents):
```rust
let d = Driver::new(&ns_window);            // points: window content view, origin top-left (= Host probes)
d.click(p)  d.click_with(p, Modifiers::COMMAND)  d.double_click(p)  d.move_to(p) /* hover */
d.mouse(NSEventType::LeftMouseDown|LeftMouseDragged|LeftMouseUp|MouseMoved, p, Modifiers)
d.drag(from, to, steps)  d.drag_with(from, to, steps, Modifiers)          // DragGesture, .drag_source → .on_drop
d.scroll(p, dx, dy) -> bool       // trackpad gesture to the NSScrollView under p; +dy reveals content further down
d.key(Key::Return | 'k' | KeyEquivalent, Modifiers) -> bool   // US-QWERTY codes; 'R'/'?' imply ⇧
d.key_raw(chars, chars_ignoring_modifiers, key_code, Modifiers) -> bool  // other layouts: ("к", "к", 15, ⌘)
d.type_text("hello") -> bool      // insertText: into the first responder (field editor / NSTextView), IME-free
d.focus_text_field_at(p) -> bool  d.resign_focus() -> bool  d.first_responder_class()  d.hit_class_at(p)
d.drop_payload(p, &DragPayload) -> bool       // external drag (Finder-like, no source) + drop at p
d.drag_payload_to(p, &payload)  d.release_drag() -> bool  d.cancel_drag()   // hover steps of an external drag
d.last_drag() -> Option<DragReport { payload, image_size, destination, dropped }>
```
Mouse: `hitTest:` in the content view, the hit view's `mouseDown:`; drags and the up go to the view
that took the down. Only kit-ui host views are clicked — right clicks, ⌃-clicks and native controls
(menus, text fields: tracking loops, the input-source indicator) panic; a drag on window background
never starts a real window move. Keys: kit-ui local key monitors first (`KeyMonitor` keeps a
kit-side registry next to its AppKit monitor; the driver calls only the registry, real events only
AppKit's — no double firing) in AppKit's order (registration order, the first swallowing monitor
stops the rest — keymonitor-probe), so `.keyboard_shortcut` and `KeyMonitor::local_key_down` work;
then the first `keyDown:` implementation in the first responder chain below the window (the field
editor: Return → `on_submit`, Esc/↑/↓/Tab → `on_key_press`). Never the main menu, never
`NSWindow.keyDown:` (beeps); ⌘/⌃ keys only reach the monitors (a text view beeps on unknown
commands). Avoid keys AppKit itself answers with a beep (e.g. Delete in an empty field). Focus uses
`makeFirstResponder:` (no click). During every dispatch the window stands in for the key window:
`events::key_window()` (use it instead of `NSApp.keyWindow` in key monitors), `.keyboard_shortcut`,
`first_responder_is_text()`. A `.drag_source` drag under the driver runs a synthesized session: a
unique pasteboard, a `KitUITestDraggingInfo` stand-in, `draggingEntered:/Updated:/Exited:` →
`prepareForDragOperation:` → `performDragOperation:` → `concludeDragOperation:`/`draggingEnded:` on
the registered destination under the pointer (AppKit's rule: the hit view or its nearest
registered ancestor). Test: `tests/interaction.rs`.

Current event: `kit_ui::events::current_modifiers() -> Modifiers` — the modifier keys of the mouse
event a host view is dispatching right now (taps, buttons, gestures; set around `mouseDown:`/
`mouseDragged:`/`mouseUp:`) or of the driver's synthesized event, else `NSApp.currentEvent`'s
(Swift `NSApp.currentEvent?.modifierFlags`, Sage sidebar ⌘/⇧ multi-select).

QA window parking (`kit_ui::testing::park`, ported from ember-app `qa_park`): `park(&NSWindow)`
parks one window BEFORE any ordering — frame at `PARK_ORIGIN` (−30000, −30000), window-server
alpha 0, click-through, never key or main, never constrained back onto a display (installs
`NSWindow` method overrides once via `install()`, a pointer compare for every other window);
`unpark(&w)` orders it out and restores frame, alpha and mouse handling. Screen guard:
`ws_window(num) -> Option<WsWindow { onscreen, alpha, bounds }>` + `WsWindow::on_a_display()`
(`displays()` lists online display bounds) — after ordering a parked window in, unpark and fail if
the window server shows it on a display. Used by an app's QA runner for steps that need a visible
window (NSPopover); test: `tests/offscreen_park.rs`.

Focus: `.focused = true` moves first responder only inside the key window (never pulls focus from
another app); a pending request applies when the window becomes key (hosts re-render on
`NSWindowDidBecomeKeyNotification`). Resigning works in any window.

Render timing: `kit_ui::host::record_render_stats(true)` + `take_render_stats()` →
`RenderStats { build, layout, reconcile, commit, finish, accessibility, total, animated }` per host
render; `KIT_UI_TRACE_RENDER=1` prints one line per render to stderr, `KIT_UI_DUMP=1` dumps the
layout tree of each offscreen snapshot. Benchmarks live in the apps (ember-rs: `ember-app --example render_bench`,
sage-rs: `sage-app --example palette_bench`); kit's own `cargo run --release -p kit-ui --example list-bench` times a
palette-shaped results landing (20 lazy rows: SF Symbol + two text lines + chip button) and counts its renders.

## 7. Native hosts and AppKit services (`native`, `appkit`)

Implementation and exact signatures: `src/appkit/**` (owner UINative) — see §7a. Integration trait
for any AppKit view in the tree: `native::NativeSpec { kind, make, update, size_that_fits, unmount }`
+ `NativeView::new(Rc<dyn NativeSpec>)`; `NativeCx` carries env/enabled/`.focused`/`.on_submit`/
`.on_key_press`. `ClosureNative` = closure-based `NSViewRepresentable`.

```rust
// kit_ui::appkit::app
pub fn run(on_launch: impl FnOnce() + 'static, callbacks: AppCallbacks) -> !;
pub struct AppCallbacks { pub should_terminate: Option<Box<dyn Fn() -> TerminateReply>>, pub will_terminate: Option<Box<dyn Fn()>>,
                          pub should_handle_reopen: Option<Box<dyn Fn(bool) -> bool>>, pub did_become_active, pub did_resign_active,
                          pub open_urls: Option<Box<dyn Fn(Vec<String>)>> }  // Default; open_urls: see App hooks below
pub struct AppDelegate;  AppDelegate::new(on_launch, callbacks) -> Retained<AppDelegate>   // what run() installs (tests call its methods)
pub enum TerminateReply { Now, Cancel, Later }    // Later → reply_to_terminate(bool)
pub fn set_activation_policy(ActivationPolicy::{Regular, Accessory, Prohibited});
pub fn activate();  pub fn terminate();  pub fn reply_to_terminate(bool);
pub fn set_appearance(Option<ColorScheme>);   pub fn ns_appearance(Option<ColorScheme>) -> Option<Retained<NSAppearance>>;
pub fn system_color_scheme() -> ColorScheme;  pub fn scheme_of(&NSAppearance) -> ColorScheme;
pub fn set_main_menu(Vec<MenuItem>);           // top-level items = submenus; "Window"/"Help"/"Services" registered with NSApp
pub fn default_main_menu(app_name, window_title, show_main: impl Fn()) -> Vec<MenuItem>;   // the menu SwiftUI generates (§7a)
pub fn popup_menu_at(items: &[MenuItem], view: &NSView, at: NSPoint);
// menus: crate::native::{MenuItem, build_menu} (MenuItem::action/destructive/separator/submenu/standard(title, "sel:") .key .enabled .checked)

// kit_ui::appkit::window
WindowConfig { title, identifier: Option<String>, content_size: NSSize, min_content_size: NSSize, title_hidden, titlebar_transparent,
               full_size_content, autosave_name: Option<String>, background: Option<Retained<NSColor>>, released_when_closed }
WindowConfig::main_hidden_titlebar(title, NSSize(920, 600), NSSize(920, 600))   // id + autosave "main"
MainWindow::new(&cfg, content: &NSView)      // content = Host::ns_view(), autoresized, fills the full-size content area
w.show(activate_app: bool)  w.order_back()  w.order_out()  w.close()  w.is_visible()  w.on_close(f)  w.on_resize(f(NSSize))
w.set_appearance(Option<ColorScheme>)  w.content_size()  w.titlebar_inset()  w.ns_window()
autosave_defaults_key("main") == "NSWindow Frame main"

// kit_ui::appkit::overlay  (LiveOverlay.swift OverlayPanel 1:1)
OverlayPanel::new(content: &NSView)          // 120×40, borderless|nonactivatingPanel, floating, becomesKeyOnlyIfNeeded, !hidesOnDeactivate,
                                             // movableByWindowBackground, .statusBar, [canJoinAllSpaces, fullScreenAuxiliary, stationary,
                                             // ignoresCycle], clear/non-opaque, shadow, sharingType none, utilityWindow, never key/main,
                                             // canHide = false (⌘H-hidden app: no unhide/activation on show)
p.set_pin(Option<NSPoint>) p.pin()          // top-right anchor; setFrame:display: re-pins SIZE changes synchronously + clamps 8 pt inside
p.on_move(f(top_right))  p.repin()  p.follow_host(&Host)  p.set_content_size(NSSize)
p.fade_in()  p.fade_out(done)  p.order_front_regardless()  p.order_out()  p.frame()  p.set_frame_origin(..)  p.set_appearance(..)  p.ns_panel()
pinned_origin(pin, size)  clamp_to_visible(rect, vis)  clamped(rect, pin)  default_pin()  bloom_corner(corner, vis) -> (trailing, top)
animated_size(from, to, &Animation, t) -> (NSSize, done)

// kit_ui::appkit::status_item
StatusItem::new()  .set_symbol(name, accessibility)  .set_menu(|| Vec<MenuItem>)  .remove_from_menu_bar() /* persists nothing, unlike isVisible */  .rebuild_now()  .ns_status_item()
.set_panel(host: Host, size: Size) -> StatusPanel  .panel() -> Option<StatusPanel>    // MenuBarExtra(.window), see App hooks below

// kit_ui::appkit::popover  (used by `.popover(..)` in host.rs)
present_popover(anchor: &NSView, rect: Rect /* anchor coords */, edge: Edge, content: Retained<NSView>, size: Size, on_close: Rc<dyn Fn()>)
    -> PopoverHandle { close(), set_content_size(Size), is_shown(), ns_popover() }   // .transient, animates

// kit_ui::appkit::webview
WebViewConfig { message_handlers: vec!["sage"], draws_background: false, inspectable: false, scheme_handlers: vec![] }   // Default (the Sage editor bridge)
WebViewController::new(cfg, on_message: impl Fn(&str /*handler*/, serde_json::Value) + 'static)
c.load_file_url(index: &Path, read_access: &Path)  c.load_url(url: &str)  c.evaluate_js(js, Option<Box<dyn FnOnce(Result<serde_json::Value, String>)>>)
c.evaluate_prepared(&PreparedJs, completion)   // PreparedJs::new(js) on any thread (Send): multi-MB pushes skip the UTF-8 → NSString copy on main
c.on_did_finish(f)  c.focus() -> bool /* only when key */  c.ns_view() -> &WKWebView      js_string(s)  // == Swift jsString (JSON, `/` → `\/`)
WebViewHost::new(&controller) -> View

// kit_ui::appkit::open_panel
OpenPanelOptions { can_choose_files, can_choose_directories, allows_multiple_selection, can_create_directories,
                   allowed_extensions: Vec<String>, prompt, message, directory }   ::folder(prompt) ::markdown_file()
open_panel(&opts) -> Option<Vec<PathBuf>>   configured_panel(&opts) -> Retained<NSOpenPanel>

// in-tree controls (NativeSpec), re-exported in the prelude
TextField::new(placeholder, Binding<String>)  SecureField::new(placeholder, Binding<String>)   // .plain style
ComposerField::new(Binding<ComposerValue>)  ComposerField::plain(Binding<String>)   // vertical TextField + token pills (below)
Picker::menu(Binding<T: Clone + PartialEq>, Vec<(T, String)>)
Menu::new(MenuLabel, || Vec<MenuItem>) .menu_style(MenuStyle::BorderlessButton) .menu_indicator(bool) .fill() ; MenuLabel::text(t).symbol(sf).font(f).color(c)
ProgressView::spinner()        // size from .control_size(..)

// crate::events (UIEngine): Cursor push/pop/set, KeyMonitor::local_key_down (removed on drop), KeyEvent, first_responder_is_text()
```

### 7a. Ground truth for the AppKit layer (SwiftUI probes on macOS 26, `ember-rs-lab/UINative/*probe`)

- Main window (SwiftUI `Window` + `.hiddenTitleBar` + `.contentMinSize`): `AppKitWindow`, styleMask 32783
  (titled|closable|miniaturizable|resizable|fullSizeContentView), titleVisibility hidden, transparent titlebar, identifier and
  frame autosave `main` (`NSWindow Frame main`), tabbingMode disallowed, collectionBehavior primary|fullScreenNone,
  restorable, `isReleasedWhenClosed = false`, contentMinSize 920×632 (600 + 32 pt titlebar safe area), default frame 920×632.
- Default main menu (`default_main_menu(app_name, window_title, show_main)`): <App> (About, Services, Hide ⌘H, Hide Others ⌥⌘H,
  Show All, Quit ⌘Q) · Edit (Undo ⌘Z, Redo ⇧⌘Z, Cut, Copy, Paste, Delete, Select All; AppKit appends AutoFill/Dictation/Emoji) ·
  View (empty; AppKit adds full-screen) · Window (Minimize ⌘M, Zoom, —, <window title> [SwiftUI's own item: stays while the
  window is closed and reopens it], —, Bring All to Front; the window itself has `isExcludedFromWindowsMenu = true`) ·
  Help (<App> Help ⌘?). No File menu. (Probed with Ember's `Window("Ember")`.)
- `.plain` TextField/SecureField: NSTextField / NSSecureTextField, bezeled = bordered = drawsBackground = false, focusRingType
  none, scrollable non-wrapping clipping cell. Host = one line tall (Geist 14 → 18, GeistMono 13 → 17, SF 14 → 17), width of
  the proposal — infinite included, so in a stack the field is fully flexible and takes what its siblings leave (SwiftUI;
  measured in the editor visual diff); unspecified (`nil`) proposal → the placeholder's width. The field sits at x −2,
  width +4. Centring inside `.frame(height:)` is ordinary layout.
- `.menu` Picker: NSPopUpButton pullsDown = false, bordered push bezel, regular, system 13; width =
  ceil½(widest title + 47.5), height 24 (AppKit's own intrinsic is 0.5–1 pt wider).
- `.borderlessButton` Menu: NSPopUpButton pullsDown = true, bordered = false, items built lazily; the label is reduced to an
  attributed title (label font + colour) and an `Image(systemName:)` — custom label layout (padding, frames, overlays,
  Canvas icons such as EmberIcon, hover) is NOT rendered (LanguageChip renders as plain "Русский" text, 57×17). Button at
  x −5, width +5 inside its host; indicator centred unless `.menuIndicator(.hidden)`. `Font.custom(_:size:)` labels are
  rounded to whole points (12.5 → 13); EmberType uses `fixedSize:` which keeps 12.5.
- `ProgressView().controlSize(.small)`: spinning NSProgressIndicator, 16×16.
- Vertical `TextField(…, axis: .vertical).textFieldStyle(.plain).lineLimit(lo...hi)` (`sage-rs-lab/KitExtract/composer-probe`:
  probe.swift…probe6.swift + results*.txt, offscreen `NSHostingView`, fake key window): `AppKitTextField` (wrapping, non-scrolling
  cell, maxLines 0) at x −2, width +4, same as the single-line field; editing = `_SystemTextFieldFieldEditor` (inset 0, line
  fragment padding 2, TextKit 2 for `.body`, TextKit 1 for custom fonts). Height = the wrapping cell's content height (TextKit 1
  without font leading, rounded up; a trailing newline is a line), at least `L(lo)`; more than `hi` lines → `L(hi)`, with
  `L(n) = round(dlh + (n−1)·(dlh + leading))`, `dlh` = `NSLayoutManager.defaultLineHeight(for:)`. Measured: `.body` (=
  `.SFNS-Regular` 13 text-style font, leading 0.69 — not `systemFont(13)`) 16/32/48/64, cap(4) 66, cap(8) 133; SF 14 17/line;
  Geist 14 18/line, cap(8) 144; General Sans 14 (leading 1.4) min 18, 17/line, cap(4) 76, cap(8) 154. Heights are equal focused
  and unfocused; over the limit the editor scrolls to keep the caret line's bottom on the field's bottom, unfocused shows the top.
  Keys (`results.txt`, `results5.txt`): ↩ AND ⇧↩ → `onSubmit`, no newline; ⌥↩ / ⇧⌥↩ → "\n"; ⌃↩ → U+2028; ⌘↩ → nothing; Esc →
  nothing (keeps focus); ⇥ inserts nothing (key-view loop). Marked text (IME) IS written into the binding by SwiftUI (`"ni"` while composing). Caret: field
  editor `insertionPointColor` = accent. Visual check (`results-visual.txt`, `kit-visual-diff::compare`, default tolerance,
  both sides `cacheDisplay` of a dark offscreen window): placeholder / 1 line / 3 lines / wrap / over-limit in SF 13, General
  Sans 14, Geist 14 → 15/15 pass, ≤ 0.013 % pixels. (SwiftUI's `cacheDisplay` draws the cell and its `NSTextFieldSimpleLabel`,
  i.e. text alpha `1 − (1 − a)²`; the comparison renders kit with that alpha.)
- Drag and drop (`sage-rs-lab/KitExtract/dnd-probe/results.txt`, offscreen `NSHostingView`, fake `NSDraggingInfo` over a
  unique pasteboard): `.onDrop(of:isTargeted:perform:)` mounts a `_PlatformDraggingDestinationView` the size of the target
  (registered for `public.data` + `public.item`; `hitTest:` never returns it); `draggingEntered:` → `.copy` and
  `isTargeted = true` at once; order at the drop: `isTargeted = false`, then `perform(providers, location)` with the location
  in the target's own top-left coordinates ((10, 10) for a drop 10 pt inside its corner). kit-ui registers the host view
  instead (same routing for kit content: one registered view per host/scroll document, hit-tested to the target) and keeps
  SwiftUI's answer and order. `.onDrag`/`.draggable` sources could not be driven offscreen (no session with direct or
  `sendEvent:` mouse events, faked key window, faked `pressedMouseButtons` — probe.swift; NSTableView row drags neither,
  `table_threshold.swift`), so the 4 pt source threshold is [INFERENCE] (AppKit list-control hysteresis), not measured.
- Local key monitors (`sage-rs-lab/KitExtract/keymonitor-probe/results.txt`): called in registration order; a monitor
  returning nil stops the rest (A, B added → A then B; A swallowing → only A).
- Offscreen windows (tests/interaction.rs): phased (trackpad gesture) `scrollWheel:` events assert in
  `-[_NSScrollingConcurrentVBLMonitor resume]` for a window on no display → `Driver::scroll` sends non-phased continuous
  pixel events. Making a text field first responder creates TextInputUI's input-source window `TUINSWindow` (500×500 at
  0,0), never ordered in (not visible, unknown to the window server) — the interaction test guards that.
- `MenuBarExtra(.window)` (`sage-rs-lab/KitExtract/menubarextra-probe/results.txt`; runtime introspection + `dyld_info
  -disassemble` of SwiftUI, no status item shown): window class `SwiftUI.MenuBarExtraWindow<Content>` (`NSPanel`); styleMask
  0x8080 (borderless | nonactivatingPanel | fullSizeContentView), clear + non-opaque, `hasShadow`, level 101 (`.popUpMenu`),
  `hidesOnDeactivate = false`, collectionBehavior `.canJoinAllApplications`, tabbing disallowed, not released when closed.
  Overrides (measured on an instance): `canBecomeKey` YES, `canBecomeMain` NO, `_hasActiveAppearance`/`_hasActiveControls`
  YES, `shadowOptions` 0x12 (NSPanel: 2), `_cornerMask` 33×33 circular rounded rect, cap insets 16, stretch → corner radius
  16 (macOS 26 design; 6 with `UIDesignRequiresCompatibility` / before 26, from code). Background (code): Liquid Glass
  `_Glass.menu` in the radius-r rounded rect (else `.thin` material). Placement `windowOrigin(for:)`: left edge on the status
  button window's left edge unless `screen.frame.maxX < item.minX + width` → right edges aligned; top 2 pt below the item;
  re-applied on every `setFrame:display:`. Behaviour: button target/action = `toggleWindow:`; show = `setButtonHighlighted(true)`
  + `makeKeyAndOrderFront` + global (left|right mouse down) and local (left mouse down) monitors that hide for clicks outside
  the panel and the item; hide = un-highlight + `orderOut`. No explicit animation (AppKit's default for that window type).
  Content: `VStack(alignment: .leading)`, `idealWidth` 298, window sized to the content's ideal size.

### App hooks: deep links, menu-bar panel, custom URL schemes (`appkit::{app, status_panel, webview}`)

```rust
// Deep links — application:openURLs: on kit's delegate (spec 05 §5.7)
AppCallbacks { open_urls: Some(Box::new(|urls: Vec<String> /* absoluteString, AppKit order */| …)), ..Default::default() }
// URLs that arrive before on_launch returned (cold start via a link) are queued and delivered in ONE call right after it
// (also after a contained on_launch panic). Parsing `sage://open?path=&root=` is the app's job (SageApp.swift:97-135).

// Menu-bar panel — MenuBarExtra(.window) (spec 05 §5.4), §7a for the measured SwiftUI window
let panel = status_item.set_panel(host, Size::new(280.0, 200.0));   // replaces the menu; button toggles the panel
StatusPanel::new(host, size, anchor: impl Fn() -> Option<PanelAnchor>)  // standalone/testable: no NSStatusItem needed
pub struct PanelAnchor { pub rect: NSRect /* status button window frame */, pub screen: NSRect /* its screen.frame */, pub window_number: isize }
p.open()  p.close()  p.toggle()  p.is_open()  p.on_open(f)  p.on_close(f)        // close/open idempotent; callbacks after the change
p.handle_mouse_down(window_number)   // the local monitor's decision (tests): closes unless the panel's or the item's window
p.anchored_frame() -> Option<NSRect>  p.frame()  p.corner_radius()  p.host()  p.ns_panel()
panel_origin(item_rect, size, screen) -> NSPoint   uses_glass_design() -> bool   status_panel_corner_radius() -> f64
STATUS_PANEL_GAP = 2  STATUS_PANEL_SHADOW_OPTIONS = 0x12  STATUS_PANEL_RADIUS_GLASS = 16  STATUS_PANEL_RADIUS_CLASSIC = 6

// Custom URL schemes — WKURLSchemeHandler (spec 05 §5.1, ARCHITECTURE §6.12 sageimg://local/<percent-abs-path>)
pub type SchemeHandlerFn = Rc<dyn Fn(&str /* absolute URL */, SchemeResponder)>;
WebViewConfig { scheme_handlers: vec![("sageimg".into(), Rc::new(|url, r| …))], ..Default::default() }
pub struct SchemeResponder;   // Send — answer now or from a worker; WebKit calls hop to main
r.respond(self, mime: &str, bytes: Vec<u8>)   // HTTP 200 + Content-Type/Content-Length, data, finish (bytes not copied; fetch sees the headers)
r.fail(self, code: i64)                         // didFailWithError(NSError(domain: scheme, code)) — 1.1.0's 404: <img> error, fetch rejects
r.is_cancelled(&self) -> bool                   // WebKit stopped the task (navigation, fetch abort, view gone): skip the work
SCHEME_ERROR_UNANSWERED = -999                  // a responder dropped unanswered fails its task (a panicking handler too)
```
Status panel: `StatusPanel::new` builds `KitUIStatusPanel` with the SwiftUI configuration and overrides of §7a; content =
rounded clip (radius r) over `NSGlassEffectView` (macOS 26 design) or an `.menu` `NSVisualEffectView`, then the host view. The
window follows the host's ideal size (`Host::on_ideal_size` is taken; `size` is the initial size) and stays hung from the item
(`setFrame:display:` re-anchors). Open = render, size, place, highlight the item (`setButtonHighlighted:`), `makeKeyAndOrderFront`
(non-activating panel: the app is not activated), install closers. Closes on: a second click on the item (`toggle`), clicks
outside panel+item in this app (local monitor) or other apps (global mouse monitor — no Accessibility permission involved), Esc
(`cancelOperation:` reaching the window), `NSApplicationDidResignActive`, another window becoming key. A parked panel
(`testing::park`) never becomes key. Measured (tests/app_hooks.rs, parked, debug build, 30 opens): open median 1.5–2.3 ms,
max 1.8–2.9 ms (budget 8 ms).

Scheme handlers: one `KitUISchemeHandler` per scheme; schemes WebKit handles itself (`http`, `file`, …) or listed twice panic
(WebKit would raise). Started tasks are tracked on the main thread; an answer for a stopped task is dropped, so WebKit is never
called after `webView:stopURLSchemeTask:`. `<img src="sageimg://…">` works from a `loadFileURL` page; `fetch` needs a page from
the same scheme (`load_url`) — WebKit treats other origins as cross-origin. Reading files, the MIME table, the 256 KB off-main
threshold and the vault-path check are the app's (SageEditor).

### Chat composer (`appkit::composer`)

```rust
pub struct Token { pub id: String, pub label: String, pub kind: String }      // Token::new(id, label, kind); kind opaque to kit
pub struct ComposerValue { pub text: String, pub tokens: Vec<(Range<usize>, Token)> }  // Clone + Eq + Hash + Default
    // text = plain text with every token's label inline; ranges = UTF-8 byte range of the label in `text`, sorted, disjoint
    ComposerValue::plain(s)  v.push_text(s)  v.push_token(t)  v.is_empty()
ComposerField::new(Binding<ComposerValue>) / ComposerField::plain(Binding<String>)   // IntoView
    .placeholder(&str)            // field font, NSColor.placeholderTextColor unless .placeholder_color(Color)
    .placeholder_color(Color)  .caret_color(Color)   // caret default NSColor.controlAccentColor (SwiftUI field editor)
    .line_limit(1..=8)            // default 1...8: grows, then scrolls internally
    .return_key(ReturnKey::SwiftUI /* default: ↩ ⇧↩ submit, ⌥↩ newline */ | ReturnKey::ShiftNewline /* ↩ submit, ⇧↩ ⌥↩ newline */)
    .on_key(|&KeyEvent| -> KeyPressResult)   // every keyDown first (not while IME text is marked); Handled swallows it
    .on_escape(f)                 // Esc never does anything else (no completion menu, keeps focus)
    .token_style(|&Token| -> TokenStyle)   .controller(&ComposerController)
    .query_style(Option<QueryStyle>)   // the trigger word typed at the caret ("@pla"): text colour + rounded fill, display only
    // plus ViewExt: .on_submit(f) .focused(Binding<bool>) .disabled(b) .font(f) .foreground(c) .on_key_press(Key, f)
pub struct TokenStyle { pub fill: Color, pub text: Color, pub font: Option<Font> /* None = field font − 1 pt */, pub corner_radius: f64,
                        pub padding_h: f64, pub height: Option<f64> /* clamped to ascent + descent */, pub leading_icon: Option<String> /* SF Symbol */,
                        pub icon_color: Option<Color> }   // Default: black 6 % / white 10 % fill, primary text, radius 6, padding 6
pub struct QueryStyle { pub trigger: char, pub text: Color, pub fill: Color, pub corner_radius: f64, pub padding_h: f64 /* fill overhang */ }
    // layout-manager temporary attribute + fill in drawViewBackgroundInRect: (value, undo, metrics untouched); off while a
    // selection is non-empty or IME text is marked; follows edits, caret moves, style and scheme changes
pub struct ComposerController;   // Clone + Default; create once (scope.retained(ComposerController::new)), pass with .controller(&c)
c.insert_token(Token) -> bool                 // at the selection, one undoable edit, binding updated
c.replace_before_caret(chars, Token) -> bool  // typed "@que" (chars = Rust chars incl. the trigger) → pill
c.insert_text(&str) -> bool   c.text_before_caret() -> Option<String>   c.query_before_caret('@' | '/') -> Option<String>
c.caret_rect() -> Option<Rect>                // outermost kit-ui host view coordinates (flipped), whole-point line box: popover anchor
c.query_rect('@') -> Option<Rect>             // the trigger word before the caret, same coordinates (anchor at the `@`)
c.is_composing() -> bool  /* hasMarkedText */  c.is_focused() -> bool  c.text_view() -> Option<Retained<NSTextView>>
c.styled_query() -> Option<Range<usize>>      // UTF-16 range `.query_style` currently styles
c.copy_selection_to(&NSPasteboard)  c.paste_from(&NSPasteboard)   // what ⌘C/⌘X/⌘V do with the general pasteboard
composer::composer_height(&value, font: Option<&Font>, width, lines, style) -> f64   // layout's height (tests, prediction)
composer::query_at_end(text, trigger) -> Option<&str>   // "hi @pla" → "pla"; trigger at start / after whitespace or a pill
```
`KitUIComposerHost` (flipped) → borderless `NSScrollView` at x −2, width +4 (no scrollers, no elasticity) →
`KitUIComposerTextView`: TextKit 1 `NSTextView`, plain text, inset 0, line fragment padding 2, `usesFontLeading = false` (the
SwiftUI cell's line pitch), own `NSUndoManager`, no drag types (drops reach the host's `.on_drop`), substitutions/corrections
from `NSSpellChecker`'s system settings, link/data detection and text completion off. Layout height follows §7a's rule
(`composer_height`, memoized per value/font/width/styles; the unfocused field shows the top, the focused one keeps the caret
visible). A keystroke writes the binding synchronously; the re-render that resizes the field runs in the same run-loop turn,
before Core Animation commits, so growth never lags a frame. Fonts: env `.font`, else SwiftUI's default `.body` text-style
font (leading 0.69 — the cap differs from `Font::body()`). Tokens are `NSTextAttachment`s with a `KitUIComposerTokenCell`
(draws fill + optional SF Symbol + label, centred on the line; never taller than ascent + descent, so lines keep their height):
one U+FFFC each, so arrows, selection and ⌫ treat a pill as one unit. ⌘C writes the labels as plain text plus
`com.kit-ui.composer-value` (JSON value) — pasting inside a composer restores pills, elsewhere it is text. Deliberate
differences from SwiftUI: no binding writes while IME text is marked (`hasMarkedText`), an external value change (send →
clear, ↑ → edit last) puts the caret at the end and resets the field's undo history; the focused editor keeps the cell's line
pitch for fonts with leading (SwiftUI's field editor lays out General Sans 14 at 18.4 pt/line inside 17 pt/line heights and
scrolls a few points). `.focused` follows `TextField` (only in the key window; AppKit focus changes reach the binding).
Measured (tests/composer.rs `height_change_timing`, 60-row host + composer, 40 iterations, release): newline → re-render with
the height change median 0.31 ms, p90 0.52 ms, max 0.99 ms (budget 2 ms); keystroke + re-render median 0.16 ms, p90 0.32 ms.

## 8. Offscreen snapshots

`testing::capture_presentation_series(host, scale, times)` samples a single
committed layer tree at specified offsets. Encode images after capture.
The result describes presentation geometry and opacity over time. Measure
host render cost separately. `testing::events::Driver::prepare_scroll` can
construct an event without delivering it when timing the first scroll.
`testing::animated_layers` reports every attached finite animation.
`testing::running_animated_layers` skips elapsed single-pass animations
marked for automatic removal even when a parked window hasn't committed again.

```rust
pub struct SnapshotOptions { pub proposal: Option<Size> /* None = ideal size */, pub scale: f64 /* 2 */,
                             pub color_scheme: ColorScheme, pub time: Option<f64> /* presentation time for running animations */ }
pub fn snapshot(view: impl IntoView, opts: &SnapshotOptions) -> Result<RgbaImage, String>;   // SnapshotOptions: Default (None, 2, Dark, None)
pub fn snapshot_layer(root: &CALayer, size: Size, scale: f64, scheme: ColorScheme, time: Option<f64>) -> Result<RgbaImage, String>;
// detached layer trees only; animations must be added in the current, unflushed transaction
// (CA drops them from detached trees at the next commit). Owner of snapshot.rs: UIVerify.
pub fn capture_live(root: &CALayer, size: Size, scale: f64) -> Result<RgbaImage, String>;
// window-attached trees (a Host's backing layer): CARenderer frame at the current media time = presentation
// state of running animations incl. CATransition cross-fades, filters, shadows; the tree is moved under the
// renderer and back in consecutive transactions (animations survive). Main thread; current drawing appearance.
kit_ui::testing::capture_presentation(&Host, scale) -> Result<RgbaImage, String>  // animation strips: capture_live of the
// host view's layer under the view's effective appearance. Drawing layers implement `initWithLayer:`, so presentation
// copies (`presentationLayer`, `renderInContext:` of a live tree) draw their text/canvas content too.
pub struct RgbaImage { pub width: u32, pub height: u32, pub data: Vec<u8> /* premultiplied RGBA8, sRGB */ }
img.write_png(path)  RgbaImage::read_png(path)  img.unpremultiplied()
```
Rendering uses `CARenderer` into a Metal texture, i.e. the full Core Animation composition model
(filters, masks, shadows, gradients) — the same pipeline that draws on screen. Native AppKit views in
the tree are rasterised offscreen (`NativeSpec::make/update` + `displayRectIgnoringOpacity:inContext:`
under the snapshot appearance); scroll views render their document at offset 0, clipped. Before
drawing, layout is settled over several passes (onAppear / onChange / task / on_geometry_change
callbacks run between passes), like `ImageRenderer`. Tooling: `kit-visual-diff --help`,
`kit-visual-diff selftest --out <dir>`.

## 9. Layout semantics (calibrated against SwiftUI, see PORTING_NOTES.md)

Proposal → size → place, exactly like SwiftUI: stacks reserve the minimum of every `Spacer`, then
distribute the rest by `layout_priority` groups and, inside a group, by ascending flexibility
(max − min size), each child offered `remaining / remaining_count` of the non-spacer children;
spacers take what is left. Default spacing follows SwiftUI's per-edge `ViewSpacing` (horizontal 8;
vertical Text→Text 0, Text→other 0.69·s+0.7, other→Text 0.395·s+0.7, other→other 8, symbol images
2/3). `Text` measures with Core Text: line height round(ascent)+round(descent), first baseline
round(ascent), width rounded up to the pixel grid and clamped to the width proposal, wrapped lines
include trailing spaces, TextKit "push-out" for short orphans in two-line paragraphs, height
proposals truncate the last visible line with "…". Views are pixel-aligned at the display scale.
