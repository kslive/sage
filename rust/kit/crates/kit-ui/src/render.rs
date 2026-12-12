//! Reconciles the render tree (`RNode`) into retained Core Animation layers, animating changes
//! with the node's animation (CABasicAnimation / CASpringAnimation from the presentation value),
//! running insertion/removal transitions and mirroring containers across "planes" so content
//! painted after a native AppKit view stays above it.

use std::cell::RefCell;
use std::rc::Rc;

use block2::RcBlock;
use objc2::rc::{Allocated, Retained};
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{define_class, msg_send, AnyThread, DefinedClass};
use objc2_core_foundation::{CFRetained, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGColor, CGContext, CGPath};
use objc2_core_image::CIFilter;
use objc2_foundation::{NSArray, NSNull, NSNumber, NSObjectNSKeyValueCoding, NSString, NSValue};
use objc2_quartz_core::{
    kCACornerCurveCircular, kCACornerCurveContinuous, kCAGradientLayerAxial, kCAGradientLayerConic, kCAGradientLayerRadial,
    kCAGravityTopLeft, kCALineCapButt, kCALineCapRound, kCALineCapSquare, kCALineJoinBevel, kCALineJoinMiter, kCALineJoinRound,
    kCATransitionFade, CACurrentMediaTime, CAGradientLayer, CALayer, CALayerDelegate, CAMediaTiming, CAShapeLayer, CATransaction, CATransform3D,
    CATransition, NSValueCATransform3DAdditions,
};

use crate::animation::{Animation, TransitionEffect};
use crate::canvas::{replay, CanvasOp};
use crate::color::{Color, ColorScheme, Paint};
use crate::geometry::{Edge, Point, Rect, Size, UnitPoint};
use crate::metrics;
use crate::native::NativeSpec;
use crate::rtree::{Effect2D, RKind, RNode, RShadow};
use crate::shape::{cg_rect, LineCap, LineJoin, Shape, ShapeDraw, Simple, StrokeStyle};
use crate::text::TextLayout;

/// Pointer identity of two retained Objective-C objects.
pub(crate) fn same<T: objc2::Message>(a: &Retained<T>, b: &Retained<T>) -> bool {
    Retained::as_ptr(a) == Retained::as_ptr(b)
}

pub(crate) fn media_time() -> f64 {
    CACurrentMediaTime()
}

// ---------------------------------------------------------------- implicit actions

define_class!(
    /// Layer delegate answering every `actionForLayer:forKey:` with `NSNull`: Core Animation's
    /// implicit actions (0.25 s slides/fades on position, bounds, contents, path, …) never run.
    /// Only the reconciler's explicit animations (`with_animation`, `.animation`, transitions)
    /// animate, like SwiftUI; relayouts (live resize) apply atomically in their transaction.
    #[unsafe(super(NSObject))]
    #[name = "KitUINoImplicitActions"]
    struct NoImplicitActions;

    unsafe impl NSObjectProtocol for NoImplicitActions {}

    unsafe impl CALayerDelegate for NoImplicitActions {
        #[unsafe(method(actionForLayer:forKey:))]
        fn action_for_layer(&self, _layer: &CALayer, _key: &NSString) -> *mut AnyObject {
            // The NSNull singleton is immortal: a +0 return is safe.
            Retained::as_ptr(&NSNull::null()) as *mut AnyObject
        }
    }
);

thread_local! {
    /// `CALayer.delegate` is unretained: the shared delegate is leaked, so a layer outliving its
    /// thread (held by Core Animation, autoreleased) never points at a freed object.
    static NO_IMPLICIT_ACTIONS: &'static NoImplicitActions = {
        let this = NoImplicitActions::alloc().set_ivars(());
        let d: Retained<NoImplicitActions> = unsafe { msg_send![super(this), init] };
        // SAFETY: the +1 reference is never released.
        unsafe { &*Retained::into_raw(d) }
    };
}

/// Disables Core Animation's implicit actions on a layer kit-ui owns, for every key and
/// independent of the ambient transaction — including `contents` set by the display pass after
/// the reconciler's transaction committed (a re-drawn text layer would cross-fade from its old
/// bitmap: two offset copies during live resize).
pub(crate) fn disable_implicit_actions(l: &CALayer) {
    NO_IMPLICIT_ACTIONS.with(|d| l.setDelegate(Some(ProtocolObject::from_ref(*d))));
}

/// Disables actions on the current transaction (explicit or implicit) for the scope and
/// restores the previous value on drop: the reconcile never relies on its caller's transaction.
struct ActionsDisabled(bool);

impl ActionsDisabled {
    fn new() -> ActionsDisabled {
        let prev = CATransaction::disableActions();
        CATransaction::setDisableActions(true);
        ActionsDisabled(prev)
    }
}

impl Drop for ActionsDisabled {
    fn drop(&mut self) {
        CATransaction::setDisableActions(self.0);
    }
}

// ---------------------------------------------------------------- custom drawing layer

pub(crate) enum DrawContent {
    None,
    Text(Rc<TextLayout>),
    Canvas { ops: Vec<CanvasOp>, scheme: ColorScheme, fg: Paint, size: Size },
}

pub(crate) struct DrawIvars {
    /// Shared (`Rc`) so Core Animation's presentation copies (`initWithLayer:`) draw the same
    /// content without copying canvas ops or text layouts.
    pub content: RefCell<Rc<DrawContent>>,
    /// Text selection (UTF-16 range) and highlight colour (`.textSelection(.enabled)`).
    pub selection: RefCell<Option<(usize, usize, [f64; 4])>>,
}

define_class!(
    #[unsafe(super(CALayer))]
    #[name = "KitUIDrawLayer"]
    #[ivars = DrawIvars]
    pub(crate) struct DrawLayer;

    impl DrawLayer {
        /// Core Animation copies layers with `initWithLayer:` (presentation and model copies
        /// used by `presentationLayer` and `renderInContext:` of a live tree). Without this
        /// override the copy's Rust ivars would be uninitialised and drawing it panics.
        #[unsafe(method_id(initWithLayer:))]
        fn init_with_layer(this: Allocated<Self>, layer: &AnyObject) -> Retained<Self> {
            let ivars = match layer.downcast_ref::<DrawLayer>() {
                Some(src) => DrawIvars {
                    content: RefCell::new(src.ivars().content.try_borrow().map(|c| c.clone()).unwrap_or_else(|_| Rc::new(DrawContent::None))),
                    selection: RefCell::new(src.ivars().selection.try_borrow().ok().and_then(|s| *s)),
                },
                None => DrawIvars { content: RefCell::new(Rc::new(DrawContent::None)), selection: RefCell::new(None) },
            };
            let this = this.set_ivars(ivars);
            // SAFETY: CALayer's copy initializer with the layer Core Animation passed in.
            unsafe { msg_send![super(this), initWithLayer: layer] }
        }

        #[unsafe(method(drawInContext:))]
        fn draw_in_context(&self, ctx: &CGContext) {
            let flipped = self.contentsAreFlipped();
            let h = self.bounds().size.height;
            CGContext::save_g_state(Some(ctx));
            crate::guard::contain("DrawLayer.drawInContext", || {
                if !flipped {
                    CGContext::translate_ctm(Some(ctx), 0.0, h);
                    CGContext::scale_ctm(Some(ctx), 1.0, -1.0);
                }
                metrics::configure_text_context(ctx);
                let Ok(content) = self.ivars().content.try_borrow() else { return };
                match &**content {
                    DrawContent::None => {}
                    DrawContent::Text(l) => {
                        let selection = self.ivars().selection.try_borrow().ok().and_then(|s| *s);
                        if let Some((a, b, c)) = selection {
                            CGContext::set_rgb_fill_color(Some(ctx), c[0], c[1], c[2], c[3]);
                            for r in l.range_rects(a.min(b), a.max(b)) {
                                CGContext::fill_rect(Some(ctx), cg_rect(&r));
                            }
                        }
                        l.draw(ctx)
                    }
                    DrawContent::Canvas { ops, scheme, fg, size } => replay(ops, ctx, Rect::from_origin_size(Point::ZERO, *size), *scheme, fg),
                }
            });
            CGContext::restore_g_state(Some(ctx));
        }
    }
);

impl DrawLayer {
    pub(crate) fn new_layer() -> Retained<DrawLayer> {
        let this = DrawLayer::alloc().set_ivars(DrawIvars { content: RefCell::new(Rc::new(DrawContent::None)), selection: RefCell::new(None) });
        let l: Retained<DrawLayer> = unsafe { msg_send![super(this), init] };
        // SAFETY: static CA constant.
        l.setContentsGravity(unsafe { kCAGravityTopLeft });
        l.setNeedsDisplayOnBoundsChange(true);
        // Explicit 8-bit RGBA: with the default automatic format Core Animation records every
        // draw into a display list to pick a depth, then replays it (~20 % of a text-heavy commit).
        // SAFETY: static CA constant.
        l.setContentsFormat(unsafe { objc2_quartz_core::kCAContentsFormatRGBA8Uint });
        l
    }
}

// ---------------------------------------------------------------- boxing helpers

fn ns_point(p: Point) -> Retained<NSValue> {
    // SAFETY: plain value boxing.
    unsafe { NSValue::valueWithPoint(CGPoint { x: p.x, y: p.y }) }
}
fn ns_rect(r: CGRect) -> Retained<NSValue> {
    unsafe { NSValue::valueWithRect(r) }
}
fn ns_transform(t: CATransform3D) -> Retained<NSValue> {
    unsafe { NSValue::valueWithCATransform3D(t) }
}
fn obj<T: ?Sized>(r: &T) -> &AnyObject {
    // SAFETY: CF types used here (CGColor/CGPath) are valid Objective-C objects.
    unsafe { &*(r as *const T as *const AnyObject) }
}

fn presentation_value(layer: &CALayer, key: &str) -> Option<Retained<AnyObject>> {
    // SAFETY: KVC on animatable CALayer properties.
    let p = unsafe { layer.presentationLayer() }?;
    p.valueForKeyPath(&NSString::from_str(key))
}

/// Adds an animation for `key` from the presentation (or given old) value to `to`.
fn animate(layer: &CALayer, key: &str, old: Option<&AnyObject>, to: &AnyObject, a: &Animation) {
    let pres = if a.is_repeating() { None } else { presentation_value(layer, key) };
    let from: Option<&AnyObject> = pres.as_deref().or(old);
    let anim = a.ca_animation(key, from, Some(to));
    layer.addAnimation_forKey(&a.ca_loop(anim), Some(&NSString::from_str(key)));
}

/// Adds an animation for `key` from `from` (not the presentation value) to `to`.
fn animate_from(layer: &CALayer, key: &str, from: &AnyObject, to: &AnyObject, a: &Animation) {
    let anim = a.ca_animation(key, Some(from), Some(to));
    layer.addAnimation_forKey(&a.ca_loop(anim), Some(&NSString::from_str(key)));
}

/// Extra transition transform: (scale x, scale y, rotation, anchor, offset x, offset y).
pub(crate) type TransitionExtra = (f64, f64, f64, UnitPoint, f64, f64);
/// Sublayer order bucket: (parent mount id or plane root, plane).
type OrderKey = (Option<(u64, u32)>, u32);

pub(crate) fn transform_for(e: &Effect2D, size: Size, extra: Option<TransitionExtra>) -> CATransform3D {
    // Matrix about the anchor, relative to the layer centre (anchorPoint 0.5, 0.5).
    let mut m = Affine::identity();
    let ax = (e.anchor.x - 0.5) * size.width;
    let ay = (e.anchor.y - 0.5) * size.height;
    m = m.then(Affine::translate(-ax, -ay));
    m = m.then(Affine::scale(e.sx, e.sy));
    m = m.then(Affine::rotate(e.rotation));
    m = m.then(Affine::translate(ax, ay));
    if let Some((sx, sy, rot, anchor, tx, ty)) = extra {
        let bx = (anchor.x - 0.5) * size.width;
        let by = (anchor.y - 0.5) * size.height;
        m = m.then(Affine::translate(-bx, -by)).then(Affine::scale(sx, sy)).then(Affine::rotate(rot)).then(Affine::translate(bx, by)).then(Affine::translate(tx, ty));
    }
    m.to_3d()
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Affine {
    a: f64,
    b: f64,
    c: f64,
    d: f64,
    tx: f64,
    ty: f64,
}

impl Affine {
    fn identity() -> Affine {
        Affine { a: 1.0, b: 0.0, c: 0.0, d: 1.0, tx: 0.0, ty: 0.0 }
    }
    fn translate(x: f64, y: f64) -> Affine {
        Affine { a: 1.0, b: 0.0, c: 0.0, d: 1.0, tx: x, ty: y }
    }
    fn scale(x: f64, y: f64) -> Affine {
        Affine { a: x, b: 0.0, c: 0.0, d: y, tx: 0.0, ty: 0.0 }
    }
    fn rotate(r: f64) -> Affine {
        let (s, c) = r.sin_cos();
        Affine { a: c, b: s, c: -s, d: c, tx: 0.0, ty: 0.0 }
    }
    /// self followed by o (row-vector convention: p' = p * self * o).
    fn then(self, o: Affine) -> Affine {
        Affine {
            a: self.a * o.a + self.b * o.c,
            b: self.a * o.b + self.b * o.d,
            c: self.c * o.a + self.d * o.c,
            d: self.c * o.b + self.d * o.d,
            tx: self.tx * o.a + self.ty * o.c + o.tx,
            ty: self.tx * o.b + self.ty * o.d + o.ty,
        }
    }
    fn to_3d(self) -> CATransform3D {
        CATransform3D {
            m11: self.a,
            m12: self.b,
            m13: 0.0,
            m14: 0.0,
            m21: self.c,
            m22: self.d,
            m23: 0.0,
            m24: 0.0,
            m31: 0.0,
            m32: 0.0,
            m33: 1.0,
            m34: 0.0,
            m41: self.tx,
            m42: self.ty,
            m43: 0.0,
            m44: 1.0,
        }
    }
}

fn t3d_eq(a: &CATransform3D, b: &CATransform3D) -> bool {
    a.m11 == b.m11 && a.m12 == b.m12 && a.m21 == b.m21 && a.m22 == b.m22 && a.m41 == b.m41 && a.m42 == b.m42
}

fn identity3d() -> CATransform3D {
    Affine::identity().to_3d()
}

// ---------------------------------------------------------------- shadow distribution

/// SwiftUI draws `.shadow` like every other non-composited effect: per display-list item. Each
/// leaf (shape, text, image, canvas, native) — or a group-forming subtree (`.compositingGroup()`,
/// `.drawingGroup()`, `.blur`, `.mask`, scroll view) — gets its own shadow, painted right below
/// the item and above everything drawn before it, so a card's children cast their shadows onto
/// the card. Clips (`.clipShape`) inside the scope clip the items but not their shadows.
///
/// Core Animation draws the shadow of a layer's composite, so the shadow is moved from the scope
/// node onto every item; clips between the scope and the items move to the items' content
/// (`RNode::content_clip`) so the item layers' shadows stay unclipped. A scope whose shape can't be
/// expressed that way (an item that already has a shadow, a group-forming item under a hoisted
/// clip, a non-invertible transform under a clip) keeps the composite shadow.
pub(crate) fn distribute_shadows(n: &mut RNode) {
    for c in &mut n.children {
        distribute_shadows(c);
    }
    if let RKind::Scroll(sc) = &mut n.kind
        && let Some(content) = Rc::get_mut(&mut sc.content) {
            distribute_shadows(content);
        }
    if let Some(s) = n.shadow.clone() {
        // One modifier per container node: a plain container whose only effect is the shadow.
        let plain = n.kind_is_group() && !n.group_opacity && n.blur == 0.0 && n.mask.is_none() && n.clip.is_none();
        if plain && scope_ok(n, false) {
            n.shadow = None;
            scope_apply(n, &[], &s, 1.0, Affine::identity());
        }
    }
}

impl RNode {
    fn kind_is_group(&self) -> bool {
        matches!(self.kind, RKind::Group)
    }
}

impl Affine {
    fn inverse(self) -> Option<Affine> {
        let det = self.a * self.d - self.b * self.c;
        if det.abs() < 1e-12 {
            return None;
        }
        let (a, b, c, d) = (self.d / det, -self.b / det, -self.c / det, self.a / det);
        Some(Affine { a, b, c, d, tx: -(self.tx * a + self.ty * c), ty: -(self.tx * b + self.ty * d) })
    }
}

/// Content-bearing or group-forming node: receives the shadow as a whole.
fn is_shadow_item(n: &RNode) -> bool {
    !n.kind_is_group() || n.group_opacity || n.blur > 0.0 || n.mask.is_some() || n.shadow.is_some()
}

/// Clip of a plain container (moved onto the items of an enclosing shadow scope).
fn hoistable_clip(n: &RNode) -> bool {
    n.clip.is_some() && !is_shadow_item(n)
}

fn scope_ok(n: &RNode, clipped: bool) -> bool {
    n.children.iter().all(|c| {
        let clipped = clipped || hoistable_clip(c);
        if clipped && (c.effect.sx == 0.0 || c.effect.sy == 0.0) {
            return false;
        }
        if !is_shadow_item(c) {
            return scope_ok(c, clipped);
        }
        // Nested shadows need two layers; CA masks and filters also apply to a layer's own shadow;
        // group-forming items can't take a content-only clip.
        c.shadow.is_none() && c.mask.is_none() && c.blur == 0.0 && c.content_clip.is_none() && !(clipped && (c.kind_is_group() || matches!(c.kind, RKind::Scroll(_)) || c.clip.is_some()))
    })
}

/// Child-local → parent coordinates of `c`'s layer (anchor at the centre, `effect` transform).
fn placement(c: &RNode) -> Affine {
    let (hw, hh) = (c.frame.width() / 2.0, c.frame.height() / 2.0);
    let t = transform_for(&c.effect, c.frame.size, None);
    let m = Affine { a: t.m11, b: t.m12, c: t.m21, d: t.m22, tx: t.m41, ty: t.m42 };
    Affine::translate(-hw, -hh).then(m).then(Affine::translate(c.frame.origin.x + hw, c.frame.origin.y + hh))
}

fn transformed(p: &CGPath, m: Affine) -> Option<CFRetained<CGPath>> {
    let t = objc2_core_foundation::CGAffineTransform { a: m.a, b: m.b, c: m.c, d: m.d, tx: m.tx, ty: m.ty };
    // SAFETY: `t` outlives the call.
    unsafe { CGPath::new_copy_by_transforming_path(Some(p), &t) }
}

/// `fade`: opacity of plain containers between the scope and `n`'s children. SwiftUI applies an
/// item's opacity after its shadow (the shadow never shows through translucent content), so the
/// containers' opacity moves onto the items, which fade shadow + content as one group.
/// `lin`: linear part of the transforms between the scope and `n` (CA draws a layer's shadow in
/// the layer's own space; SwiftUI's offset/radius are in the scope's space).
fn scope_apply(n: &mut RNode, clips: &[CFRetained<CGPath>], s: &RShadow, fade: f64, lin: Affine) {
    for c in &mut n.children {
        let place = placement(c);
        let mut cc: Vec<CFRetained<CGPath>> = match place.inverse() {
            Some(inv) => clips.iter().filter_map(|p| transformed(p, inv)).collect(),
            None => Vec::new(),
        };
        let lin = Affine { tx: 0.0, ty: 0.0, ..place }.then(lin);
        if hoistable_clip(c)
            && let Some(shape) = c.clip.take() {
                cc.push(shape.path_in(Rect::from_origin_size(Point::ZERO, c.frame.size)).cg_path());
            }
        if is_shadow_item(c) {
            let mut own = s.clone();
            if let Some(inv) = lin.inverse() {
                own.x = s.x * inv.a + s.y * inv.c;
                own.y = s.x * inv.b + s.y * inv.d;
                own.radius = s.radius * (inv.a * inv.d - inv.b * inv.c).abs().sqrt();
            }
            c.shadow = Some(own);
            c.content_clip = cc.into_iter().reduce(|a, b| CGPath::new_copy_by_intersecting_path(Some(&a), Some(&b), false).unwrap_or(a));
            c.opacity *= fade;
            if c.opacity < 1.0 {
                c.group_opacity = true;
            }
        } else {
            let f = fade * c.opacity;
            c.opacity = 1.0;
            scope_apply(c, &cc, s, f, lin);
        }
    }
}

// ---------------------------------------------------------------- content description

#[derive(Clone, Debug, PartialEq)]
enum ContentDesc {
    None,
    /// Solid simple shape on a plain CALayer (bg + corner radius + optional border).
    Plain { rect: Rect, bg: Option<Color>, radius: f64, continuous: bool, border: Option<(Color, f64)> },
    /// CAShapeLayer.
    Path { path_key: u64, rect: Rect, fill: Option<Color>, stroke: Option<(Color, StrokeStyle)>, trim: Option<(f64, f64)> },
    /// CAGradientLayer masked by a shape.
    Gradient { rect: Rect, paint: Paint, mask: GradMask },
    Draw,
    Image,
    PreparedLine,
}

#[derive(Clone, Debug, PartialEq)]
enum GradMask {
    Round { radius: f64, continuous: bool },
    Fill(u64),
    Stroke(u64, StrokeStyle),
}

fn content_tag(d: &ContentDesc) -> u8 {
    match d {
        ContentDesc::None => 0,
        ContentDesc::Plain { .. } => 1,
        ContentDesc::Path { .. } => 2,
        ContentDesc::Gradient { .. } => 3,
        ContentDesc::Draw => 4,
        ContentDesc::Image => 5,
        ContentDesc::PreparedLine => 6,
    }
}

struct ShapeGeom {
    simple: Option<Simple>,
    path: crate::shape::PathData,
}

fn shape_geometry(shape: &Shape, draw: &ShapeDraw, size: Size) -> ShapeGeom {
    let full = Rect::from_origin_size(Point::ZERO, size);
    let path = match draw {
        // `strokeBorder` strokes the shape inset by half the line width.
        ShapeDraw::StrokeBorder(_, s) => shape.inset_path_in(full, s.line_width / 2.0),
        _ => shape.path_in(full),
    };
    ShapeGeom { simple: shape.simple(full), path }
}

// ---------------------------------------------------------------- mounted state

struct Mounted {
    layer: Retained<CALayer>,
    content: Option<Retained<CALayer>>,
    content_desc: ContentDesc,
    content_hash: u64,
    parent: Option<(u64, u32)>,
    created: u64,
    seen: u64,
    frame: Rect,
    abs: Point,
    opacity: f64,
    transform: CATransform3D,
    /// The effect `transform` was built from (rotation-only changes animate the angle).
    effect: Effect2D,
    slide_phase: Option<bool>,
    /// `RNode::offset` at the last update (offset-driven moves animate under repeating animations).
    offset: Point,
    shadow: Option<RShadow>,
    blur: f64,
    clip: Option<(u64, Option<Simple>)>,
    group: bool,
    anim: Option<Animation>,
    transition: Option<crate::animation::Transition>,
    mirror: bool,
    /// `.mask` content: its reconciler and the (stable) root layer installed as `layer.mask`.
    mask: Option<(Box<Reconciler>, Retained<CALayer>)>,
    text: Option<Rc<TextLayout>>,
    native_alpha: f64,
    /// A hoisted scope clip is installed as the content layer's mask (non-gradient contents).
    content_clipped: bool,
    /// The text content layer owns the mask for streamed or scripted text.
    text_mask: bool,
    /// Preserve the last streamed glyphs through the commit that removes the caret.
    was_revealing: bool,
    /// Just moved to another parent under an animation (`m.frame` = old geometry in the new
    /// parent's space): the next frame animation uses explicit from-values.
    reparented: bool,
    /// `.matchedGeometryEffect`: (structural slot, last render tree) — the source of the fading
    /// copy when the element moves to another view.
    matched_last: Option<(u64, Box<RNode>)>,
    /// The hoisted clip last applied to the content (and the content frame it was applied at).
    clip_path: Option<CFRetained<CGPath>>,
    clip_frame: CGRect,
    /// Appearance the content's colours were last resolved for.
    content_scheme: ColorScheme,
    /// Inside the draw band of this update ([`draw_band`]; always outside scroll documents).
    in_band: bool,
    /// The draw layer's content changed while outside the draw band: displayed once it enters.
    display_deferred: bool,
}

/// Where natives and plane roots live (window host: NSView planes; snapshot: one root layer).
pub(crate) trait Sink {
    fn plane_root(&mut self, index: u32) -> Retained<CALayer>;
    /// A native view at `abs` (host coordinates) placed after plane `plane`.
    #[allow(clippy::too_many_arguments)] // one native view placement: identity, spec, node, frame, plane, alpha, animation
    fn native(&mut self, key: u64, spec: &Rc<dyn NativeSpec>, node: &RNode, abs: Rect, plane: u32, alpha: f64, anim: Option<Animation>) -> bool;
    fn begin(&mut self) {}
    fn end(&mut self, _planes: u32) {}
    fn scale(&self) -> f64 {
        metrics::DEFAULT_SCALE
    }
    fn snapshot_mode(&self) -> bool {
        false
    }
}

struct Ghost {
    layer: Retained<CALayer>,
    parent: Option<(u64, u32)>,
    /// Plane of the removed node: a top-level ghost (`parent` None) goes back to that plane's
    /// root, above the natives and content of earlier planes (a closing dialog stays on top).
    plane: u32,
    index: usize,
}

pub(crate) struct Reconciler {
    mounted: rustc_hash::FxHashMap<(u64, u32), Mounted>,
    frame_no: u64,
    pub scheme: ColorScheme,
    ghosts: Rc<RefCell<Vec<Ghost>>>,
    order: rustc_hash::FxHashMap<OrderKey, Vec<Retained<CALayer>>>,
    planes_used: u32,
    /// Absolute frames of interactive nodes (for hit testing / popovers), refreshed each update.
    pub abs_frames: rustc_hash::FxHashMap<u64, Rect>,
    pub culled: rustc_hash::FxHashSet<u64>,
    /// The last update met a lazy-rows container (`visible` culls something): scrolling needs re-culls.
    pub saw_lazy: bool,
}

/// Lazy rows within this distance of the visible rect stay mounted (host coordinates).
pub(crate) fn cull_margin(visible: Rect) -> f64 {
    visible.height().max(200.0)
}

/// Draw layers (text, canvas) are rasterized only within half the cull margin of the visible rect:
/// rows mounted ahead of scrolling cost no drawing in the commit that mounts them. Scrolling
/// re-culls before the visible rect moves half the margin (`Surface::needs_recull`), which
/// displays the deferred layers entering this band.
pub(crate) fn draw_band(visible: Rect) -> Rect {
    let h = cull_margin(visible) / 2.0;
    Rect::new(visible.min_x() - h, visible.min_y() - h, visible.width() + 2.0 * h, visible.height() + 2.0 * h)
}

struct Walk<'a> {
    plane: u32,
    chain: Vec<(&'a RNode, Point, f64)>,
    visible: Option<Rect>,
}

impl Reconciler {
    pub fn new(scheme: ColorScheme) -> Reconciler {
        Reconciler {
            mounted: rustc_hash::FxHashMap::default(),
            frame_no: 0,
            scheme,
            ghosts: Rc::new(RefCell::new(Vec::new())),
            order: rustc_hash::FxHashMap::default(),
            planes_used: 1,
            abs_frames: rustc_hash::FxHashMap::default(),
            culled: rustc_hash::FxHashSet::default(),
            saw_lazy: false,
        }
    }

    /// Reconciles `root`'s children into the sink. `visible` (host coordinates) culls lazy rows.
    /// Runs inside the caller's `CATransaction`; the caller commits after releasing every borrow,
    /// since the commit can re-enter the host (`hitTest:`). Actions are disabled for the reconcile
    /// whatever the caller's transaction says: only explicit animations (`animate`, transitions)
    /// run.
    pub fn update(&mut self, root: &RNode, sink: &mut dyn Sink, root_anim: Option<Animation>, visible: Option<Rect>) {
        let _actions = ActionsDisabled::new();
        self.frame_no += 1;
        self.order.clear();
        self.abs_frames.clear();
        self.culled.clear();
        self.saw_lazy = false;
        sink.begin();
        let mut w = Walk { plane: 0, chain: Vec::new(), visible };
        let origin = root.frame.origin;
        for c in &root.children {
            self.mount(c, None, origin, 1.0, root_anim, &mut w, sink);
        }
        self.planes_used = w.plane + 1;
        self.remove_unseen(root_anim, root.removal_anims.as_deref().map(Vec::as_slice).unwrap_or(&[]));
        self.apply_order(sink);
        sink.end(self.planes_used);
    }

    fn ensure_chain(&mut self, w: &Walk, sink: &mut dyn Sink) -> Option<(u64, u32)> {
        let plane = w.plane;
        let mut parent: Option<(u64, u32)> = None;
        for (node, abs_parent, _) in &w.chain {
            let id = (node.key, plane);
            let fno = self.frame_no;
            // A new mirror already has `seen == fno`. Its first child must attach
            // the chain now: a static header or a search hint above a new native
            // view might otherwise remain detached until an unrelated redraw.
            let m = match self.mounted.entry(id) {
                std::collections::hash_map::Entry::Vacant(entry) => {
                    let layer = CALayer::new();
                    configure_new_layer(&layer);
                    let mut m = new_mounted(layer, parent, fno, true);
                    apply_container(&mut m, node, *abs_parent, None, false, sink.scale());
                    entry.insert(m)
                }
                std::collections::hash_map::Entry::Occupied(entry) => {
                    let m = entry.into_mut();
                    if m.seen == fno {
                        parent = Some(id);
                        continue;
                    }
                    m.seen = fno;
                    m.parent = parent;
                    apply_container(m, node, *abs_parent, node.anim, false, sink.scale());
                    m
                }
            };
            self.order.entry((parent, plane)).or_default().push(m.layer.clone());
            parent = Some(id);
        }
        parent
    }

    #[allow(clippy::too_many_arguments)]
    fn mount<'a>(&mut self, n: &'a RNode, _parent_hint: Option<(u64, u32)>, abs_parent: Point, alpha: f64, parent_anim: Option<Animation>, w: &mut Walk<'a>, sink: &mut dyn Sink) {
        let abs = Point::new(abs_parent.x + n.frame.origin.x, abs_parent.y + n.frame.origin.y);
        let abs_rect = Rect::from_origin_size(abs, n.frame.size);
        if n.lazy_rows {
            self.saw_lazy = true;
        }
        if n.lazy_rows
            && let Some(v) = w.visible {
                let margin = cull_margin(v);
                let vv = Rect::new(v.min_x() - margin, v.min_y() - margin, v.width() + 2.0 * margin, v.height() + 2.0 * margin);
                if !vv.intersects(&abs_rect) {
                    self.culled.insert(n.key);
                    return;
                }
            }
        if n.interaction.is_some() || n.explicit_id.is_some() {
            self.abs_frames.insert(n.key, abs_rect);
        }
        let alpha = alpha * n.opacity;
        let anim = n.anim.or(parent_anim);
        // Natives / scroll views (in window mode) live outside the layer tree.
        let is_native = matches!(n.kind, RKind::Native { .. }) || matches!(n.kind, RKind::Scroll(_));
        if is_native && !sink.snapshot_mode() {
            if let RKind::Native { spec, .. } = &n.kind {
                let spec = spec.clone();
                if sink.native(n.key, &spec, n, abs_rect, w.plane, alpha, anim) {
                    w.plane += 1;
                }
            } else if let RKind::Scroll(_) = &n.kind {
                let spec: Rc<dyn NativeSpec> = Rc::new(crate::native::scroll::ScrollMarker);
                if sink.native(n.key, &spec, n, abs_rect, w.plane, alpha, anim) {
                    w.plane += 1;
                }
            }
            return;
        }
        let parent = self.ensure_chain(w, sink);
        // Defensive: a node sharing its ancestor's key must not alias the ancestor's layer
        // (that would make a layer its own sublayer).
        let key = if w.chain.iter().any(|(a, _, _)| a.key == n.key) { n.key ^ 0x9e37_79b9_7f4a_7c15 } else { n.key };
        let id = (key, w.plane);
        if !self.mounted.contains_key(&id) {
            // A native view appeared or went away before this node: it changed plane. Its layer
            // (with its content, masks and running animations — a repeating shimmer) moves to
            // the new plane instead of being re-created; apply_order re-parents it.
            let fno = self.frame_no;
            let moved = (0..self.planes_used.max(w.plane + 1) + 1)
                .map(|p| (key, p))
                .find(|old| *old != id && self.mounted.get(old).is_some_and(|m| !m.mirror && m.seen != fno));
            if let Some(old) = moved {
                let m = self.mounted.remove(&old).unwrap();
                self.mounted.insert(id, m);
            }
        }
        let fresh = !self.mounted.contains_key(&id);
        if fresh {
            let layer = CALayer::new();
            configure_new_layer(&layer);
            self.mounted.insert(id, new_mounted(layer, parent, self.frame_no, false));
        }
        let parent_existed = match parent {
            None => self.frame_no > 1,
            Some(pid) => self.mounted.get(&pid).map(|p| p.created < self.frame_no).unwrap_or(false),
        };
        let scheme = self.scheme;
        let scale = sink.scale();
        let fno = self.frame_no;
        // Matched geometry moved to another view: fade pair (source copy out, element in).
        let matched_move = match (anim, n.matched, self.mounted.get(&id).and_then(|m| m.matched_last.as_ref())) {
            (Some(a), Some((_, slot)), Some((last_slot, last))) if !fresh && *last_slot != slot => Some((a, last.clone())),
            _ => None,
        };
        if let Some((a, last)) = &matched_move {
            self.ghost_matched_source(id, last, n, abs_parent, *a, scale);
        }
        {
            let m = self.mounted.get_mut(&id).unwrap();
            m.seen = fno;
            m.matched_last = n.matched.map(|(_, slot)| (slot, Box::new(n.clone())));
            if m.parent != parent && !fresh {
                // Reparented (matched geometry): the frame animation in `apply_container` runs
                // from the old geometry expressed in the new parent's space, with explicit
                // from-values (the presentation layer is still in the old parent's space).
                if anim.is_some() {
                    m.frame = Rect::from_origin_size(Point::new(m.abs.x - abs_parent.x, m.abs.y - abs_parent.y), m.frame.size);
                    m.reparented = true;
                }
                m.layer.removeFromSuperlayer();
                m.parent = parent;
            } else {
                m.parent = parent;
            }
            m.mirror = false;
            if n.mask.is_none() && m.mask.take().is_some() {
                // The mask is gone: free the slot and let `apply_container` re-install the clip.
                unsafe { m.layer.setMask(None) };
                m.clip = None;
            }
            let revealing = matches!(n.kind, RKind::Text { reveal: Some(_), .. });
            let finishing_text = m.was_revealing && matches!(n.kind, RKind::Text { .. });
            m.was_revealing = revealing;
            let a = if fresh || revealing || finishing_text { None } else { anim };
            apply_container(m, n, abs_parent, a, true, scale);
            m.anim = anim;
            m.transition = chain_transition(n).cloned();
            m.in_band = w.visible.is_none_or(|v| draw_band(v).intersects(&abs_rect));
            update_content(m, n, scheme, a, scale, fresh);
            if m.in_band && m.display_deferred {
                m.display_deferred = false;
                if let Some(c) = &m.content {
                    c.setNeedsDisplay();
                }
            }
            if sink.snapshot_mode()
                && let RKind::Native { spec, cx } = &n.kind
                    && let Some(img) = crate::native::render_native_image(spec, cx, n.frame.size, scheme, scale) {
                        let l = CALayer::new();
                        configure_new_layer(&l);
                        l.setFrame(CGRect { origin: CGPoint { x: 0.0, y: 0.0 }, size: CGSize { width: n.frame.size.width, height: n.frame.size.height } });
                        l.setContentsScale(scale);
                        unsafe { l.setContents(Some(obj(&*img))) };
                        m.content = Some(l);
                    }
            if let Some(mask) = &n.mask {
                let (rec, root) = m.mask.get_or_insert_with(|| {
                    let root = CALayer::new();
                    configure_new_layer(&root);
                    (Box::new(Reconciler::new(scheme)), root)
                });
                rec.scheme = scheme;
                root.setFrame(cg_rect(&Rect::from_origin_size(Point::ZERO, n.frame.size)));
                let mut ms = SingleSink { root: root.clone(), scale };
                rec.update(mask, &mut ms, a, None);
                if !m.layer.mask().is_some_and(|cur| same(&cur, root)) {
                    unsafe { m.layer.setMask(Some(root)) };
                }
            }
            m.native_alpha = alpha;
            apply_content_clip(m, n, scale);
        }
        // Insertion transition (topmost inserted node only; its transition may sit on a wrapped
        // descendant — see `chain_transition`).
        if fresh && parent_existed
            && let Some(a) = chain_transition(n).and_then(|t| t.animation).or(anim) {
                let effects = chain_transition(n).map(|t| t.insertion.clone()).unwrap_or_else(|| vec![TransitionEffect::Opacity]);
                let m = self.mounted.get(&id).unwrap();
                run_transition(&m.layer, n, &effects, &a, true);
            }
        if let Some((a, _)) = matched_move {
            run_transition(&self.mounted.get(&id).unwrap().layer, n, &[TransitionEffect::Opacity], &a, true);
        }
        let layer = self.mounted.get(&id).unwrap().layer.clone();
        self.order.entry((parent, w.plane)).or_default().push(layer);
        // Children.
        let start_plane = w.plane;
        w.chain.push((n, abs_parent, alpha));
        if let RKind::Scroll(s) = &n.kind {
            // Snapshot mode: render the document at scroll offset 0, clipped.
            if let Some(m) = self.mounted.get(&id) {
                m.layer.setMasksToBounds(true);
            }
            self.mount(&s.content, None, abs, alpha, anim, w, sink);
        }
        for c in &n.children {
            self.mount(c, Some(id), abs, alpha, anim, w, sink);
        }
        w.chain.pop();
        let _ = start_plane;
    }

    /// `removal_anims`: (top-level node key, animation) of content emptied under a changed
    /// `.animation(_:value:)` — the modifier sits inside the parent, so the parent's animation
    /// doesn't carry it.
    fn remove_unseen(&mut self, root_anim: Option<Animation>, removal_anims: &[(u64, Animation)]) {
        let fno = self.frame_no;
        let gone: Vec<(u64, u32)> = self.mounted.iter().filter(|(_, m)| m.seen != fno).map(|(k, _)| *k).collect();
        if gone.is_empty() {
            return;
        }
        let gone_set: rustc_hash::FxHashSet<(u64, u32)> = gone.iter().copied().collect();
        let mut removed = Vec::new();
        for id in &gone {
            let m = self.mounted.remove(id).unwrap();
            let topmost = m.parent.map(|p| !gone_set.contains(&p)).unwrap_or(true);
            removed.push((*id, m, topmost));
        }
        for (id, m, topmost) in removed {
            if !topmost {
                continue;
            }
            if m.transition.as_ref().is_some_and(|t| t.detach_on_removal) {
                m.layer.removeFromSuperlayer();
                continue;
            }
            let parent_anim = match m.parent {
                Some(p) => self.mounted.get(&p).and_then(|pm| pm.anim),
                None => root_anim,
            };
            let keyed = removal_anims.iter().find(|(k, _)| *k == id.0).map(|(_, a)| *a);
            let a = m.transition.as_ref().and_then(|t| t.animation).or(keyed).or(parent_anim);
            match a {
                Some(a) if !m.mirror => {
                    let effects = m.transition.as_ref().map(|t| t.removal.clone()).unwrap_or_else(|| vec![TransitionEffect::Opacity]);
                    self.push_ghost(id.1, &m, &m.layer, &effects, &a);
                }
                _ => m.layer.removeFromSuperlayer(),
            }
        }
    }

    /// Keeps `layer` (the removed node `m`'s layer, or a copy of it) at `m`'s place in z-order
    /// while its removal transition runs, then detaches it.
    fn push_ghost(&self, plane: u32, m: &Mounted, layer: &Retained<CALayer>, effects: &[TransitionEffect], a: &Animation) {
        let index = m.layer.superlayer().and_then(|s| unsafe { s.sublayers() }).map(|subs| subs.iter().position(|l| same(&l, &m.layer)).unwrap_or(usize::MAX)).unwrap_or(usize::MAX);
        self.ghosts.borrow_mut().push(Ghost { layer: layer.clone(), parent: m.parent, plane, index });
        let ghosts = self.ghosts.clone();
        let gl = layer.clone();
        CATransaction::begin();
        let done = RcBlock::new(move || {
            crate::guard::contain("kit-ui removal completion", || {
                gl.removeFromSuperlayer();
                if let Ok(mut g) = ghosts.try_borrow_mut() {
                    g.retain(|g| !same(&g.layer, &gl));
                }
            });
        });
        // SAFETY: block lives until CA calls it.
        unsafe { CATransaction::setCompletionBlock(Some(&done)) };
        run_removal(layer, m, effects, a);
        CATransaction::commit();
    }

    /// `.matchedGeometryEffect` moved to another view under `a` (SwiftUI removes the source view
    /// and inserts the destination): a copy of the source content stays at the source's place in
    /// z-order, fading out while following the same frame interpolation as the moving element
    /// (which fades in at the destination). The copy is mounted fresh from the source's last
    /// render tree, then updated to the destination frame (in the old parent's space) under `a`.
    fn ghost_matched_source(&self, id: (u64, u32), old: &RNode, n: &RNode, abs_parent: Point, a: Animation, scale: f64) {
        let Some(m) = self.mounted.get(&id) else { return };
        let old_parent_abs = Point::new(m.abs.x - m.frame.origin.x, m.abs.y - m.frame.origin.y);
        let mut dest = n.clone();
        dest.frame.origin = Point::new(abs_parent.x + n.frame.origin.x - old_parent_abs.x, abs_parent.y + n.frame.origin.y - old_parent_abs.y);
        // The copy is a plain subtree: no matched-geometry bookkeeping of its own.
        fn unmatched(n: &mut RNode) {
            n.matched = None;
            n.children.iter_mut().for_each(unmatched);
        }
        let wrap = |mut node: RNode| {
            unmatched(&mut node);
            let mut r = RNode::new(0, Rect::ZERO, RKind::Group);
            r.children = vec![node];
            r
        };
        let holder = CALayer::new();
        configure_new_layer(&holder);
        let mut sink = SingleSink { root: holder.clone(), scale };
        let mut copy = Reconciler::new(self.scheme);
        copy.update(&wrap(old.clone()), &mut sink, None, None);
        copy.update(&wrap(dest), &mut sink, Some(a), None);
        // SAFETY: plain getter.
        let Some(top) = unsafe { holder.sublayers() }.and_then(|s| s.firstObject()) else { return };
        self.push_ghost(id.1, m, &top, &[TransitionEffect::Opacity], &a);
    }

    fn apply_order(&mut self, sink: &mut dyn Sink) {
        let ghosts = self.ghosts.borrow();
        // Plane roots.
        let mut keys: Vec<(Option<(u64, u32)>, u32)> = self.order.keys().copied().collect();
        for p in 0..self.planes_used {
            if !keys.contains(&(None, p)) {
                keys.push((None, p));
            }
        }
        for (pid, plane) in keys {
            let mut list: Vec<Retained<CALayer>> = Vec::new();
            let target: Retained<CALayer> = match pid {
                None => sink.plane_root(plane),
                Some(id) => match self.mounted.get(&id) {
                    Some(m) => {
                        if let Some(c) = &m.content {
                            list.push(c.clone());
                        }
                        m.layer.clone()
                    }
                    None => continue,
                },
            };
            if let Some(children) = self.order.get(&(pid, plane)) {
                list.extend(children.iter().cloned());
            }
            for g in ghosts.iter().filter(|g| g.parent == pid && (pid.is_some() || g.plane == plane)) {
                let i = g.index.min(list.len());
                list.insert(i, g.layer.clone());
            }
            set_sublayers(&target, &list);
        }
        // Containers that lost all children still need their sublayers reset to just the content.
        for (id, m) in self.mounted.iter() {
            if !self.order.contains_key(&(Some(*id), id.1)) {
                let mut list: Vec<Retained<CALayer>> = Vec::new();
                if let Some(c) = &m.content {
                    list.push(c.clone());
                }
                for g in ghosts.iter().filter(|g| g.parent == Some(*id)) {
                    list.push(g.layer.clone());
                }
                set_sublayers(&m.layer, &list);
            }
        }
    }

    /// Sets/clears the selection highlight of a mounted Text.
    pub fn set_text_selection(&self, key: u64, sel: Option<(usize, usize, [f64; 4])>) {
        for ((k, _), m) in self.mounted.iter() {
            if *k == key
                && let Some(c) = &m.content
                    && let Some(dl) = c.downcast_ref::<DrawLayer>() {
                        *dl.ivars().selection.borrow_mut() = sel;
                        c.setNeedsDisplay();
                    }
        }
    }

    /// Test support: identity of every mounted layer (container, content, `.mask` root).
    pub fn identities(&self, surface: u64, out: &mut Vec<crate::testing::LayerIdentity>) {
        let ptr = |l: &Retained<CALayer>| Retained::as_ptr(l) as usize;
        for (&(key, plane), m) in &self.mounted {
            out.push(crate::testing::LayerIdentity {
                surface,
                key,
                plane,
                layer: ptr(&m.layer),
                content: m.content.as_ref().map(ptr),
                mask: m.mask.as_ref().map(|(_, root)| ptr(root)),
            });
        }
    }
}

/// Replaces `target`'s sublayers with `list` unless they already are exactly that list:
/// `setSublayers:` detaches and re-attaches every sublayer, dirtying them all for the commit.
fn set_sublayers(target: &CALayer, list: &[Retained<CALayer>]) {
    // SAFETY: plain getter.
    let current = unsafe { target.sublayers() };
    let unchanged = match &current {
        Some(cur) => cur.len() == list.len() && cur.iter().zip(list).all(|(a, b)| same(&a, b)),
        None => list.is_empty(),
    };
    if !unchanged {
        let arr = NSArray::from_retained_slice(list);
        unsafe { target.setSublayers(Some(&arr)) };
    }
}

fn new_mounted(layer: Retained<CALayer>, parent: Option<(u64, u32)>, frame: u64, mirror: bool) -> Mounted {
    Mounted {
        layer,
        content: None,
        content_desc: ContentDesc::None,
        content_hash: 0,
        parent,
        created: frame,
        seen: frame,
        frame: Rect::ZERO,
        abs: Point::ZERO,
        opacity: 1.0,
        transform: identity3d(),
        effect: Effect2D::identity(),
        slide_phase: None,
        offset: Point::ZERO,
        shadow: None,
        blur: 0.0,
        clip: None,
        // `configure_new_layer` starts every layer with `allowsGroupOpacity = false`.
        group: false,
        anim: None,
        transition: None,
        mirror,
        mask: None,
        text: None,
        native_alpha: 1.0,
        content_clipped: false,
        text_mask: false,
        was_revealing: false,
        clip_path: None,
        clip_frame: CGRect::default(),
        content_scheme: ColorScheme::Dark,
        reparented: false,
        matched_last: None,
        in_band: true,
        display_deferred: false,
    }
}

/// Installs a shape-layer mask filling `path` (size `size`) on `on`, reusing the `CAShapeLayer`
/// mask already there: relayouts (live resize) update the mask instead of replacing it.
fn install_fill_mask(on: &CALayer, path: &CGPath, size: CGSize, scale: f64) -> Retained<CAShapeLayer> {
    let current = on.mask();
    let ml = match current.clone().and_then(|m| m.downcast::<CAShapeLayer>().ok()) {
        Some(ml) => ml,
        None => {
            let ml = CAShapeLayer::new();
            disable_implicit_actions(&ml);
            ml
        }
    };
    ml.setFrame(CGRect { origin: CGPoint { x: 0.0, y: 0.0 }, size });
    ml.setPath(Some(path));
    ml.setFillColor(Some(&CGColor::new_srgb(0.0, 0.0, 0.0, 1.0)));
    ml.setStrokeColor(None);
    ml.setLineDashPattern(None);
    ml.setContentsScale(scale);
    if !current.is_some_and(|c| std::ptr::eq(Retained::as_ptr(&c), Retained::as_ptr(&ml) as *const CALayer)) {
        unsafe { on.setMask(Some(&ml)) };
    }
    ml
}

/// An opaque path covers the existing glyphs and the caret, in the *new*
/// typesetting. Only the remaining area fades in. There is never a second
/// bitmap of the paragraph, and the layer bounds snap to the new size.
fn reveal_append(
    layer: &CALayer, old: &TextLayout, new: &TextLayout, scale: f64, seconds: f64, caret: Option<char>,
) -> bool {
    let before = caret.and_then(|c| old.string.strip_suffix(c)).unwrap_or(&old.string);
    let after = caret.and_then(|c| new.string.strip_suffix(c)).unwrap_or(&new.string);
    if before.is_empty() || after.len() <= before.len() || !after.starts_with(before) || new.truncated {
        return false;
    }
    let prefix = before.encode_utf16().count();
    let mut path = crate::shape::PathData::new();
    let mut keep = |r: Rect| {
        // Include subpixel overhangs at glyph edges and marks over the line.
        let x = r.min_x().min(r.max_x()) - 1.0;
        path.add_rect(Rect::new(x, r.min_y() - 1.0, r.size.width.abs() + 2.0, r.size.height + 2.0));
    };
    for r in new.range_rects(0, prefix) { keep(r); }
    if after.len() != new.string.len() {
        for r in new.range_rects(after.encode_utf16().count(), usize::MAX) { keep(r); }
    }
    let mask = install_fill_mask(layer, &path.cg_path(), layer.bounds().size, scale);
    let start = CGColor::new_srgb(0.0, 0.0, 0.0, 0.30);
    let end = CGColor::new_srgb(0.0, 0.0, 0.0, 1.0);
    mask.setBackgroundColor(Some(&end));
    animate_from(&mask, "backgroundColor", obj(&*start), obj(&*end), &Animation::ease_out(seconds));
    true
}

/// A bounded set of rects on one mask reveals whole words, in the coordinates
/// of the final Core Text layout. No glyph can move to another line mid-word.
/// Normalize to UTF-16 once and split only at whitespace (including emoji,
/// combining marks, punctuation and non-breaking pairs in the same group).
fn word_ranges(text: &str) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let mut offset = 0;
    let mut start = None;
    for ch in text.chars() {
        if ch.is_whitespace() && !matches!(ch, '\u{a0}' | '\u{202f}') {
            if let Some(first) = start.take() {
                ranges.push((first, offset));
            }
        } else {
            start.get_or_insert(offset);
        }
        offset += ch.len_utf16();
    }
    if let Some(first) = start {
        ranges.push((first, offset));
    }
    ranges
}

fn reveal_words(layer: &CALayer, layout: &TextLayout, scale: f64, duration: f64, delay: f64) -> bool {
    if layout.truncated || layout.string.len() > 4096 {
        return false;
    }
    let ranges = word_ranges(&layout.string);
    if ranges.is_empty() {
        return false;
    }
    let count = ranges.len().min(18);
    let fade = (duration * 0.38).clamp(0.08, 0.15).min(duration);
    let spacing = (duration - fade) / count.saturating_sub(1).max(1) as f64;
    let bounds = layer.bounds();
    let mask = CALayer::new();
    configure_new_layer(&mask);
    mask.setFrame(bounds);
    mask.setContentsScale(scale);
    let mut parts = Vec::with_capacity(count);
    let black = CGColor::new_srgb(0.0, 0.0, 0.0, 1.0);
    for i in 0..count {
        let start = ranges[i * ranges.len() / count].0;
        let end = ranges[(i + 1) * ranges.len() / count - 1].1;
        let mut path = crate::shape::PathData::new();
        for r in layout.range_rects(start, end) {
            path.add_rect(Rect::new(r.min_x().min(r.max_x()) - 1.0, r.min_y() - 1.0, r.size.width.abs() + 2.0, r.size.height + 2.0));
        }
        let part = CAShapeLayer::new();
        disable_implicit_actions(&part);
        part.setFrame(bounds);
        part.setContentsScale(scale);
        part.setPath(Some(&path.cg_path()));
        part.setFillColor(Some(&black));
        let a = Animation::ease_out(fade).delay(delay + spacing * i as f64);
        let start = if i == 0 { 0.56 } else { 0.0 };
        animate_from(&part, "opacity", &NSNumber::new_f64(start), &NSNumber::new_f64(1.0), &a);
        parts.push(Retained::into_super(part));
    }
    set_sublayers(&mask, &parts);
    // End fully opaque even for glyphs whose optical bounds exceed the
    // typographic rect, or mixed-direction text with multiple visual runs.
    let clear = CGColor::new_srgb(0.0, 0.0, 0.0, 0.0);
    mask.setBackgroundColor(Some(&black));
    animate_from(&mask, "backgroundColor", obj(&*clear), obj(&*black), &Animation::ease_out(fade).delay(delay + duration - fade));
    // SAFETY: this new layer belongs solely to the text content.
    unsafe { layer.setMask(Some(&mask)) };
    true
}

#[test]
fn reveal_preserves_utf16_words() {
    assert_eq!(word_ranges(" A\u{301}  🪴 Привет\n40\u{202f}960 "), [(1, 3), (5, 7), (8, 14), (15, 21)]);
    assert!(word_ranges("  \n").is_empty());
}

/// Installs/removes `RNode::content_clip` on a non-gradient content layer (gradients merge it into
/// their shape mask in `update_content`).
fn apply_content_clip(m: &mut Mounted, n: &RNode, scale: f64) {
    let Some(c) = m.content.clone() else {
        m.content_clipped = false;
        return;
    };
    if matches!(m.content_desc, ContentDesc::Gradient { .. }) {
        m.content_clipped = false;
        return;
    }
    match &n.content_clip {
        Some(clip) => {
            let f = c.frame();
            if m.content_clipped && m.clip_frame == f && same_path(m.clip_path.as_deref(), Some(clip)) {
                return;
            }
            if let Some(local) = transformed(clip, Affine::translate(-f.origin.x, -f.origin.y)) {
                install_fill_mask(&c, &local, f.size, scale);
                m.content_clipped = true;
                m.clip_path = Some(clip.clone());
                m.clip_frame = f;
            }
        }
        None if m.content_clipped => {
            unsafe { c.setMask(None) };
            m.content_clipped = false;
            m.clip_path = None;
        }
        None => {}
    }
}

pub(crate) fn configure_new_layer(l: &CALayer) {
    disable_implicit_actions(l);
    l.setAnchorPoint(CGPoint { x: 0.5, y: 0.5 });
    l.setAllowsGroupOpacity(false);
}

/// Applies geometry/effects of `n` to the container layer.
fn apply_container(m: &mut Mounted, n: &RNode, abs_parent: Point, anim: Option<Animation>, own: bool, scale: f64) {
    let l = &m.layer;
    let f = n.frame;
    if let Some(&(phase, animation)) = n.slide_x.as_deref() {
        if m.slide_phase.replace(phase).is_some_and(|last| last != phase) {
            let key = NSString::from_str("kit.slide.x");
            // SAFETY: the previous presentation is read on the main thread.
            let prior = unsafe { l.presentationLayer() }.map_or(0.0, |p| p.transform().m41);
            let dx = prior + m.abs.x - abs_parent.x - f.origin.x;
            l.removeAnimationForKey(&key);
            if let Some(a) = animation && dx.abs() > 0.01 {
                let slide = a.ca_animation("transform.translation.x", Some(&NSNumber::new_f64(dx)), Some(&NSNumber::new_f64(0.0)));
                l.addAnimation_forKey(&slide, Some(&key));
            }
        }
    }
    // Geometry.
    if m.frame != f || m.created == m.seen && m.frame == Rect::ZERO {
        let pos = Point::new(f.mid_x(), f.mid_y());
        let bounds = CGRect { origin: CGPoint { x: 0.0, y: 0.0 }, size: CGSize { width: f.size.width, height: f.size.height } };
        let reparented = std::mem::take(&mut m.reparented);
        // A repeating animation (`.animation(.repeatForever…, value:)` blinks/pulses) never drives
        // layout geometry: a frame change landing in its transaction would otherwise oscillate
        // forever (the recording caret swept left↔right); such a change applies at once. An
        // `.offset` change is a render effect in SwiftUI, though (a shimmer band sweeping under
        // `repeatForever`): its part of the move runs as an additive position animation under
        // its own key, so later renders (layout settling, the band following its container's
        // width, other animations of `position`) move the model while the sweep keeps running
        // relative to it — SwiftUI re-targets the running offset animation the same way.
        let offset_delta = Point::new(n.offset.x - m.offset.x, n.offset.y - m.offset.y);
        if let Some(a) = anim
            && a.is_repeating()
            && (offset_delta.x != 0.0 || offset_delta.y != 0.0)
            && m.frame != Rect::ZERO {
                let sweep = a.ca_animation("position", Some(&ns_point(Point::new(-offset_delta.x, -offset_delta.y))), Some(&ns_point(Point::ZERO)));
                sweep.setAdditive(true);
                l.addAnimation_forKey(&a.ca_loop(sweep), Some(&NSString::from_str("offset")));
            }
        if let Some(a) = anim
            && !a.is_repeating()
            && m.frame != Rect::ZERO {
                let old_pos = ns_point(Point::new(m.frame.mid_x(), m.frame.mid_y()));
                let old_b = ns_rect(CGRect { origin: CGPoint { x: 0.0, y: 0.0 }, size: CGSize { width: m.frame.size.width, height: m.frame.size.height } });
                if m.frame.mid_x() != pos.x || m.frame.mid_y() != pos.y {
                    if reparented {
                        animate_from(l, "position", &old_pos, &ns_point(pos), &a);
                    } else {
                        animate(l, "position", Some(&old_pos), &ns_point(pos), &a);
                    }
                }
                if m.frame.size != f.size {
                    if reparented {
                        animate_from(l, "bounds", &old_b, &ns_rect(bounds), &a);
                    } else {
                        animate(l, "bounds", Some(&old_b), &ns_rect(bounds), &a);
                    }
                }
            }
        l.setBounds(bounds);
        l.setPosition(CGPoint { x: pos.x, y: pos.y });
        // The content layer's frame (and its animation) is set by `update_content`, which knows
        // the new content rect.
        m.frame = f;
    }
    m.abs = Point::new(abs_parent.x + f.origin.x, abs_parent.y + f.origin.y);
    m.offset = n.offset;
    // Opacity.
    if m.opacity != n.opacity {
        if let Some(a) = anim {
            animate(l, "opacity", Some(&NSNumber::new_f32(m.opacity as f32)), &NSNumber::new_f32(n.opacity as f32), &a);
        }
        l.setOpacity(n.opacity as f32);
        m.opacity = n.opacity;
    }
    if m.group != n.group_opacity {
        l.setAllowsGroupOpacity(n.group_opacity);
        m.group = n.group_opacity;
    }
    // Transform. A change of only the rotation angle (centre anchor, uniform scale) animates the
    // angle itself, additively over the model transform: a matrix animation can't express turns —
    // 0° → 360° (a spinner) is identity → identity and never moves.
    let t = transform_for(&n.effect, f.size, None);
    let (oe, ne) = (m.effect, n.effect);
    let rotation_only = oe.rotation != ne.rotation && oe.sx == ne.sx && oe.sy == ne.sy && oe.anchor == ne.anchor && ne.anchor == UnitPoint::CENTER && ne.sx == ne.sy;
    if rotation_only {
        if let Some(a) = anim {
            let rot = a.ca_animation("transform.rotation.z", Some(&NSNumber::new_f64(oe.rotation - ne.rotation)), Some(&NSNumber::new_f64(0.0)));
            rot.setAdditive(true);
            l.addAnimation_forKey(&a.ca_loop(rot), Some(&NSString::from_str("transform.rotation.z")));
        }
        l.setTransform(t);
        m.transform = t;
    } else if !t3d_eq(&m.transform, &t) {
        if let Some(a) = anim {
            animate(l, "transform", Some(&ns_transform(m.transform)), &ns_transform(t), &a);
        }
        l.setTransform(t);
        m.transform = t;
    }
    if oe.looping != ne.looping {
        use crate::rtree::LoopEffect;
        let key = NSString::from_str("kit.loop");
        l.removeAnimationForKey(&key);
        if let Some(effect) = ne.looping {
            let (path, from, to, seconds) = match effect {
                LoopEffect::Spin { period } => ("transform.rotation.z", 0.0, std::f64::consts::TAU, period),
                LoopEffect::Sweep { radius, period } => ("transform.translation.x", -radius, radius, period),
            };
            if seconds.is_finite() && seconds > 0.0 && from.is_finite() && to.is_finite() && from != to {
                let a = Animation::linear(seconds).repeat_forever(false);
                let motion = a.ca_animation(path, Some(&NSNumber::new_f64(from)), Some(&NSNumber::new_f64(to)));
                motion.setAdditive(true);
                l.addAnimation_forKey(&a.ca_loop(motion), Some(&key));
            }
        }
    }
    m.effect = ne;
    // Shadow (only on the node's own plane container).
    let shadow = if own { n.shadow.clone() } else { None };
    if m.shadow != shadow {
        match &shadow {
            Some(s) => {
                let [r, g, b, alpha] = s.color.resolve(ColorScheme::Dark);
                let _ = (r, g, b);
                let col = s.color.opacity(1.0 / alpha.max(1e-9));
                let cg = col.cg(scheme_of(&s.color));
                l.setShadowColor(Some(&cg));
                if let Some(a) = anim {
                    let old = m.shadow.as_ref().map(|o| o.color.resolve(ColorScheme::Dark)[3]).unwrap_or(0.0);
                    animate(l, "shadowOpacity", Some(&NSNumber::new_f32(old as f32)), &NSNumber::new_f32(alpha as f32), &a);
                }
                l.setShadowOpacity(alpha as f32);
                l.setShadowRadius(s.radius * metrics::SHADOW_RADIUS_FACTOR);
                l.setShadowOffset(CGSize { width: s.x, height: s.y * metrics::SHADOW_Y_SIGN });
            }
            None => l.setShadowOpacity(0.0),
        }
        m.shadow = shadow;
    }
    // Blur.
    let blur = if own { n.blur } else { 0.0 };
    if m.blur != blur {
        if blur > 0.0 {
            // SAFETY: CIFilter KVC with documented keys.
            unsafe {
                if let Some(filter) = CIFilter::filterWithName(&NSString::from_str("CIGaussianBlur")) {
                    filter.setValue_forKey(Some(&NSNumber::new_f64(blur * metrics::BLUR_RADIUS_FACTOR)), &NSString::from_str("inputRadius"));
                    let fobj: Retained<AnyObject> = Retained::into_super(Retained::into_super(filter));
                    let arr = NSArray::from_retained_slice(&[fobj]);
                    l.setFilters(Some(&arr));
                }
            }
        } else {
            unsafe { l.setFilters(None) };
        }
        m.blur = blur;
    }
    // Clip.
    let clip = n.clip.as_ref().map(|s| {
        let simple = s.simple(Rect::from_origin_size(Point::ZERO, f.size));
        let simple = match simple {
            Some(Simple::RoundRect { .. }) => simple,
            _ => None,
        };
        (path_key(&s.path_in(Rect::from_origin_size(Point::ZERO, f.size))), simple)
    });
    if m.clip != clip {
        match (&clip, &n.clip) {
            (Some((_, Some(Simple::RoundRect { radius, continuous, .. }))), _) => {
                l.setMasksToBounds(true);
                l.setCornerRadius(*radius);
                // SAFETY: static constants.
                l.setCornerCurve(unsafe { if *continuous { kCACornerCurveContinuous } else { kCACornerCurveCircular } });
                if n.mask.is_none() {
                    unsafe { l.setMask(None) };
                }
            }
            (Some(_), Some(shape)) => {
                l.setMasksToBounds(false);
                l.setCornerRadius(0.0);
                let p = shape.path_in(Rect::from_origin_size(Point::ZERO, f.size)).cg_path();
                install_fill_mask(l, &p, CGSize { width: f.size.width, height: f.size.height }, scale);
            }
            _ => {
                l.setMasksToBounds(false);
                l.setCornerRadius(0.0);
                if n.mask.is_none() {
                    unsafe { l.setMask(None) };
                }
            }
        }
        m.clip = clip;
    }
}

fn scheme_of(_c: &Color) -> ColorScheme {
    // Shadow colours are resolved by the caller's scheme through `Color::cg`; shadows use
    // appearance-independent colours (accent / black).
    ColorScheme::Dark
}

/// The transition of the view `n` stands for: its own, else the nearest one down its single-child
/// chain. SwiftUI's transition is a trait that propagates up through wrapping modifiers
/// (`.transition(t).id(x).allowsHitTesting(b)` — ToastHost): the inserted / removed view is the
/// outermost wrapper, which kit lowers to its own container node.
fn chain_transition(n: &RNode) -> Option<&crate::animation::Transition> {
    let mut cur = n;
    loop {
        if let Some(t) = &cur.transition {
            return Some(t);
        }
        match cur.children.as_slice() {
            [only] => cur = only,
            _ => return None,
        }
    }
}

fn transition_target(n_size: Size, effects: &[TransitionEffect]) -> (f64, Option<TransitionExtra>) {
    let mut opacity = 1.0;
    let (mut sx, mut sy, mut anchor, mut tx, mut ty) = (1.0, 1.0, UnitPoint::CENTER, 0.0, 0.0);
    for e in effects {
        match e {
            TransitionEffect::Opacity => opacity = 0.0,
            TransitionEffect::OpacityFrom(fraction) => opacity *= fraction,
            TransitionEffect::Scale { scale, anchor: a } => {
                sx *= scale;
                sy *= scale;
                anchor = *a;
            }
            TransitionEffect::Move(edge) => match edge {
                Edge::Top => ty -= n_size.height,
                Edge::Bottom => ty += n_size.height,
                Edge::Leading => tx -= n_size.width,
                Edge::Trailing => tx += n_size.width,
            },
            TransitionEffect::Offset { x, y } => {
                tx += x;
                ty += y;
            }
        }
    }
    let has_t = sx != 1.0 || sy != 1.0 || tx != 0.0 || ty != 0.0;
    (opacity, has_t.then_some((sx, sy, 0.0, anchor, tx, ty)))
}

fn run_transition(l: &CALayer, n: &RNode, effects: &[TransitionEffect], a: &Animation, _insert: bool) {
    let (op, t) = transition_target(n.frame.size, effects);
    if op != 1.0 {
        let anim = a.ca_animation("opacity", Some(&NSNumber::new_f32((n.opacity * op) as f32)), Some(&NSNumber::new_f32(n.opacity as f32)));
        l.addAnimation_forKey(&a.ca_loop(anim), Some(&NSString::from_str("transition.opacity")));
    }
    if let Some(extra) = t {
        let from = transform_for(&n.effect, n.frame.size, Some(extra));
        let to = transform_for(&n.effect, n.frame.size, None);
        let anim = a.ca_animation("transform", Some(&ns_transform(from)), Some(&ns_transform(to)));
        l.addAnimation_forKey(&a.ca_loop(anim), Some(&NSString::from_str("transition.transform")));
    }
}

fn run_removal(l: &CALayer, m: &Mounted, effects: &[TransitionEffect], a: &Animation) {
    let size = m.frame.size;
    let (op, t) = transition_target(size, effects);
    let fill = |anim: &objc2_quartz_core::CABasicAnimation| {
        anim.setRemovedOnCompletion(false);
        // SAFETY: static constant.
        anim.setFillMode(unsafe { objc2_quartz_core::kCAFillModeForwards });
    };
    if op != 1.0 {
        let anim = a.ca_animation("opacity", presentation_value(l, "opacity").as_deref(), Some(&NSNumber::new_f32((m.opacity * op) as f32)));
        fill(&anim);
        l.addAnimation_forKey(&anim, Some(&NSString::from_str("removal.opacity")));
    }
    if let Some(extra) = t {
        let to = {
            let base = m.transform;
            let ex = transform_for(&Effect2D::identity(), size, Some(extra));
            mul3d(&base, &ex)
        };
        let anim = a.ca_animation("transform", presentation_value(l, "transform").as_deref(), Some(&ns_transform(to)));
        fill(&anim);
        l.addAnimation_forKey(&anim, Some(&NSString::from_str("removal.transform")));
    }
    if op == 1.0 && t.is_none() {
        // Identity transition still keeps the view for the animation duration (SwiftUI).
        let anim = a.ca_animation("opacity", Some(&NSNumber::new_f32(m.opacity as f32)), Some(&NSNumber::new_f32(m.opacity as f32)));
        fill(&anim);
        l.addAnimation_forKey(&anim, Some(&NSString::from_str("removal.hold")));
    }
}

fn mul3d(a: &CATransform3D, b: &CATransform3D) -> CATransform3D {
    let x = Affine { a: a.m11, b: a.m12, c: a.m21, d: a.m22, tx: a.m41, ty: a.m42 };
    let y = Affine { a: b.m11, b: b.m12, c: b.m21, d: b.m22, tx: b.m41, ty: b.m42 };
    x.then(y).to_3d()
}

// ---------------------------------------------------------------- content

fn color_obj(c: &Color, scheme: ColorScheme) -> CFRetained<CGColor> {
    c.cg(scheme)
}

fn line_cap(c: LineCap) -> &'static NSString {
    // SAFETY: static constants.
    unsafe {
        match c {
            LineCap::Butt => kCALineCapButt,
            LineCap::Round => kCALineCapRound,
            LineCap::Square => kCALineCapSquare,
        }
    }
}

fn line_join(j: LineJoin) -> &'static NSString {
    unsafe {
        match j {
            LineJoin::Miter => kCALineJoinMiter,
            LineJoin::Round => kCALineJoinRound,
            LineJoin::Bevel => kCALineJoinBevel,
        }
    }
}

/// Identity of a path's geometry (bit-exact), without formatting it.
fn path_key(p: &crate::shape::PathData) -> u64 {
    use crate::shape::PathEl;
    use std::hash::{Hash, Hasher};
    let mut h = rustc_hash::FxHasher::default();
    let pt = |h: &mut rustc_hash::FxHasher, p: &Point| {
        p.x.to_bits().hash(h);
        p.y.to_bits().hash(h);
    };
    let rect = |h: &mut rustc_hash::FxHasher, r: &Rect| {
        pt(h, &r.origin);
        r.size.width.to_bits().hash(h);
        r.size.height.to_bits().hash(h);
    };
    for e in &p.els {
        std::mem::discriminant(e).hash(&mut h);
        match e {
            PathEl::MoveTo(a) | PathEl::LineTo(a) => pt(&mut h, a),
            PathEl::QuadTo(a, b) => {
                pt(&mut h, a);
                pt(&mut h, b);
            }
            PathEl::CubicTo(a, b, c) => {
                pt(&mut h, a);
                pt(&mut h, b);
                pt(&mut h, c);
            }
            PathEl::Close => {}
            PathEl::Arc { center, radius, start, end, clockwise } => {
                pt(&mut h, center);
                for v in [radius, start, end] {
                    v.to_bits().hash(&mut h);
                }
                clockwise.hash(&mut h);
            }
            PathEl::Rect(r) | PathEl::Ellipse(r) => rect(&mut h, r),
            PathEl::RoundedRect { rect: r, rx, ry, style } => {
                rect(&mut h, r);
                rx.to_bits().hash(&mut h);
                ry.to_bits().hash(&mut h);
                style.hash(&mut h);
            }
        }
    }
    h.finish()
}

fn describe(n: &RNode) -> (ContentDesc, Option<crate::shape::PathData>) {
    let size = n.frame.size;
    match &n.kind {
        RKind::Group | RKind::Native { .. } | RKind::Scroll(_) => (ContentDesc::None, None),
        RKind::Text { layout, .. } if layout.bitmap.is_some() => (ContentDesc::PreparedLine, None),
        RKind::Text { .. } | RKind::Canvas { .. } => (ContentDesc::Draw, None),
        RKind::Image { .. } => (ContentDesc::Image, None),
        RKind::Shape { shape, draw, trim, fg } => {
            let g = shape_geometry(shape, draw, size);
            let path_key = path_key(&g.path);
            let resolve = |p: &Paint| p.resolved(fg);
            match draw {
                ShapeDraw::Fill(p) => match resolve(p) {
                    Paint::Color(c) => match (g.simple, trim) {
                        (Some(Simple::RoundRect { rect, radius, continuous }), None) => (ContentDesc::Plain { rect, bg: Some(c), radius, continuous, border: None }, None),
                        (Some(Simple::Ellipse(r)), None) if (r.width() - r.height()).abs() < 1e-9 => {
                            (ContentDesc::Plain { rect: r, bg: Some(c), radius: r.width() / 2.0, continuous: false, border: None }, None)
                        }
                        _ => (ContentDesc::Path { path_key, rect: Rect::from_origin_size(Point::ZERO, size), fill: Some(c), stroke: None, trim: *trim }, Some(g.path)),
                    },
                    other => {
                        let mask = match g.simple {
                            Some(Simple::RoundRect { radius, continuous, .. }) => GradMask::Round { radius, continuous },
                            Some(Simple::Ellipse(r)) if (r.width() - r.height()).abs() < 1e-9 => GradMask::Round { radius: r.width() / 2.0, continuous: false },
                            _ => GradMask::Fill(path_key),
                        };
                        let rect = match g.simple {
                            Some(Simple::Ellipse(r)) if (r.width() - r.height()).abs() < 1e-9 => r,
                            _ => Rect::from_origin_size(Point::ZERO, size),
                        };
                        let path = if matches!(mask, GradMask::Fill(_)) { Some(g.path) } else { None };
                        (ContentDesc::Gradient { rect, paint: other, mask }, path)
                    }
                },
                ShapeDraw::StrokeBorder(p, st) | ShapeDraw::Stroke(p, st) => {
                    let border = matches!(draw, ShapeDraw::StrokeBorder(..));
                    match resolve(p) {
                        Paint::Color(c) => match (g.simple, border, st.dash.is_empty(), trim) {
                            (Some(Simple::RoundRect { rect, radius, continuous }), true, true, None) => {
                                (ContentDesc::Plain { rect, bg: None, radius, continuous, border: Some((c, st.line_width)) }, None)
                            }
                            _ => (ContentDesc::Path { path_key, rect: Rect::from_origin_size(Point::ZERO, size), fill: None, stroke: Some((c, st.clone())), trim: *trim }, Some(g.path)),
                        },
                        other => {
                            // `.stroke` paints half the line width outside the frame (more at
                            // miter joins): grow the gradient layer so CA doesn't cut it off.
                            let pad = if border {
                                0.0
                            } else {
                                let join = if matches!(st.line_join, LineJoin::Miter) { st.miter_limit.max(1.0) } else { 1.0 };
                                (st.line_width / 2.0 * join).ceil() + 1.0
                            };
                            let rect = Rect::new(-pad, -pad, size.width + 2.0 * pad, size.height + 2.0 * pad);
                            (ContentDesc::Gradient { rect, paint: other, mask: GradMask::Stroke(path_key, st.clone()) }, Some(g.path.translated(pad, pad)))
                        }
                    }
                }
            }
        }
    }
}

/// Before a draw layer's frame is set: outside the draw band a resize must not display it
/// (`needsDisplayOnBoundsChange` follows the band). Returns the size before the update.
fn defer_display_begin(m: &Mounted, c: &CALayer) -> CGSize {
    if c.needsDisplayOnBoundsChange() != m.in_band {
        c.setNeedsDisplayOnBoundsChange(m.in_band);
    }
    c.bounds().size
}

/// Displays a changed draw layer, or defers it while outside the draw band ([`draw_band`]): a
/// content or size change there is drawn once a later update (re-cull) brings it in.
fn request_display(m: &mut Mounted, c: &CALayer, before: CGSize, changed: bool) {
    if m.in_band {
        if changed {
            c.setNeedsDisplay();
        }
    } else if changed || c.bounds().size != before {
        m.display_deferred = true;
    }
}

fn update_content(m: &mut Mounted, n: &RNode, scheme: ColorScheme, anim: Option<Animation>, scale: f64, _fresh: bool) {
    let (desc, path) = describe(n);
    // Prepared labels are already pixel-aligned to the entire leaf. Unless
    // a clip needs an independent mask they can use the container's own
    // backing directly. No second layer to allocate, size or commit per line.
    let direct = m.content.is_none() && matches!(m.content_desc, ContentDesc::PreparedLine);
    if let RKind::Text { layout, .. } = &n.kind
        && let Some(bitmap) = &layout.bitmap
        && n.content_clip.is_none()
    {
        if !direct || m.content_hash != layout.content || m.content_scheme != scheme {
            if !direct {
                m.content = None;
                m.text = None;
                m.text_mask = false;
                m.content_clipped = false;
                m.clip_path = None;
            }
            if m.layer.contentsScale() != scale {
                m.layer.setContentsScale(scale);
            }
            // SAFETY: CALayer retains the immutable IOSurface.
            unsafe { m.layer.setContents(Some(obj(&**bitmap))) };
            m.content_hash = layout.content;
            m.content_desc = desc;
            m.content_scheme = scheme;
        }
        return;
    } else if direct {
        // A regular Text (e.g. on appearance change) can reuse this key.
        unsafe { m.layer.setContents(None) };
        m.content_desc = ContentDesc::None;
    }
    let tag = content_tag(&desc);
    if tag == 0 {
        m.content = None;
        m.content_desc = desc;
        return;
    }
    let recreate = m.content.is_none() || content_tag(&m.content_desc) != tag;
    if recreate {
        let l: Retained<CALayer> = match tag {
            2 => Retained::into_super(CAShapeLayer::new()),
            3 => Retained::into_super(CAGradientLayer::new()),
            4 => Retained::into_super(DrawLayer::new_layer()),
            _ => CALayer::new(),
        };
        configure_new_layer(&l);
        l.setContentsScale(scale);
        m.content = Some(l);
        m.content_desc = ContentDesc::None;
        m.text = None;
        m.content_clipped = false;
        m.text_mask = false;
        m.clip_path = None;
    }
    // Unchanged shape content (same description, appearance and hoisted clip): no layer property
    // is touched — every set dirties the layer for the next commit.
    let restyle = recreate || m.content_scheme != scheme;
    m.content_scheme = scheme;
    if !restyle && matches!(tag, 1..=3) && desc == m.content_desc && (tag != 3 || same_path(m.clip_path.as_deref(), n.content_clip.as_deref())) {
        return;
    }
    let c = m.content.clone().unwrap();
    if m.text_mask && (n.content_clip.is_some() || !matches!(&n.kind, RKind::Text { reveal: Some(_), .. })) {
        // SAFETY: this mask belongs to this layer alone.
        unsafe { c.setMask(None) };
        m.text_mask = false;
    }
    let full = CGRect { origin: CGPoint { x: 0.0, y: 0.0 }, size: CGSize { width: n.frame.size.width, height: n.frame.size.height } };
    let old = std::mem::replace(&mut m.content_desc, ContentDesc::None);
    let a = if recreate { None } else { anim };
    match (&desc, &n.kind) {
        (ContentDesc::Plain { rect, bg, radius, continuous, border }, _) => {
            let (obg, orad, oborder) = match &old {
                ContentDesc::Plain { bg, radius, border, .. } => (*bg, *radius, *border),
                _ => (None, 0.0, None),
            };
            set_content_frame(&c, cg_rect(rect), a);
            let bgc = bg.unwrap_or(Color::CLEAR);
            if obg != *bg || restyle {
                let to = color_obj(&bgc, scheme);
                if let Some(a) = a {
                    let from = color_obj(&obg.unwrap_or(Color::CLEAR), scheme);
                    animate(&c, "backgroundColor", Some(obj(&*from)), obj(&*to), &a);
                }
                c.setBackgroundColor(Some(&to));
            }
            if orad != *radius || restyle {
                if let Some(a) = a {
                    animate(&c, "cornerRadius", Some(&NSNumber::new_f64(orad)), &NSNumber::new_f64(*radius), &a);
                }
                c.setCornerRadius(*radius);
            }
            if restyle || !matches!(&old, ContentDesc::Plain { continuous: oc, .. } if oc == continuous) {
                c.setCornerCurve(unsafe { if *continuous { kCACornerCurveContinuous } else { kCACornerCurveCircular } });
            }
            if oborder != *border || restyle {
                let (bc, bw) = border.unwrap_or((Color::CLEAR, 0.0));
                let to = color_obj(&bc, scheme);
                if let Some(a) = a {
                    let (oc, ow) = oborder.unwrap_or((Color::CLEAR, 0.0));
                    animate(&c, "borderColor", Some(obj(&*color_obj(&oc, scheme))), obj(&*to), &a);
                    animate(&c, "borderWidth", Some(&NSNumber::new_f64(ow)), &NSNumber::new_f64(bw), &a);
                }
                c.setBorderColor(Some(&to));
                c.setBorderWidth(bw);
            }
        }
        (ContentDesc::Path { fill, stroke, trim, .. }, _) => {
            let sl: &CAShapeLayer = unsafe { &*(Retained::as_ptr(&c) as *const CAShapeLayer) };
            set_content_frame(&c, full, a);
            let p: CFRetained<CGPath> = path.as_ref().unwrap().cg_path();
            let (opath_key, ofill, ostroke) = match &old {
                ContentDesc::Path { path_key, fill, stroke, .. } => (Some(*path_key), *fill, stroke.clone()),
                _ => (None, None, None),
            };
            let new_key = match &desc {
                ContentDesc::Path { path_key, .. } => *path_key,
                _ => 0,
            };
            if opath_key != Some(new_key) {
                if let (Some(a), Some(_)) = (a, opath_key)
                    && let Some(op) = sl.path() {
                        animate(&c, "path", Some(obj(&*op)), obj(&*p), &a);
                    }
                sl.setPath(Some(&p));
            }
            let fc = fill.unwrap_or(Color::CLEAR);
            if ofill != *fill || restyle {
                let to = color_obj(&fc, scheme);
                if let Some(a) = a {
                    animate(&c, "fillColor", Some(obj(&*color_obj(&ofill.unwrap_or(Color::CLEAR), scheme))), obj(&*to), &a);
                }
                sl.setFillColor(Some(&to));
            }
            match stroke {
                Some((sc, st)) => {
                    let to = color_obj(sc, scheme);
                    if let (Some(a), Some((oc, _))) = (a, &ostroke)
                        && oc != sc {
                            animate(&c, "strokeColor", Some(obj(&*color_obj(oc, scheme))), obj(&*to), &a);
                        }
                    sl.setStrokeColor(Some(&to));
                    if let (Some(a), Some((_, ost))) = (a, &ostroke)
                        && ost.line_width != st.line_width {
                            animate(&c, "lineWidth", Some(&NSNumber::new_f64(ost.line_width)), &NSNumber::new_f64(st.line_width), &a);
                        }
                    sl.setLineWidth(st.line_width);
                    sl.setLineCap(line_cap(st.line_cap));
                    sl.setLineJoin(line_join(st.line_join));
                    sl.setMiterLimit(st.miter_limit);
                    if st.dash.is_empty() {
                        sl.setLineDashPattern(None);
                    } else {
                        let nums: Vec<Retained<NSNumber>> = st.dash.iter().map(|d| NSNumber::new_f64(*d)).collect();
                        sl.setLineDashPattern(Some(&NSArray::from_retained_slice(&nums)));
                        sl.setLineDashPhase(st.dash_phase);
                    }
                }
                None => sl.setStrokeColor(None),
            }
            let (ts, te) = trim.unwrap_or((0.0, 1.0));
            let (ots, ote) = match &old {
                ContentDesc::Path { trim, .. } => trim.unwrap_or((0.0, 1.0)),
                _ => (0.0, 1.0),
            };
            if let Some(a) = a {
                if ots != ts {
                    animate(&c, "strokeStart", Some(&NSNumber::new_f64(ots)), &NSNumber::new_f64(ts), &a);
                }
                if ote != te {
                    animate(&c, "strokeEnd", Some(&NSNumber::new_f64(ote)), &NSNumber::new_f64(te), &a);
                }
            }
            sl.setStrokeStart(ts);
            sl.setStrokeEnd(te);
        }
        (ContentDesc::Gradient { rect, paint, mask }, _) => {
            let gl: &CAGradientLayer = unsafe { &*(Retained::as_ptr(&c) as *const CAGradientLayer) };
            set_content_frame(&c, cg_rect(rect), a);
            let geom = if matches!(mask, GradMask::Stroke(..)) { Rect::from_origin_size(Point::ZERO, n.frame.size) } else { *rect };
            apply_gradient(gl, paint, *rect, geom, scheme, a, &old);
            // A hoisted scope clip (content coordinates) is intersected with the shape mask.
            let clip = n.content_clip.as_ref().and_then(|p| transformed(p, Affine::translate(-rect.min_x(), -rect.min_y())));
            match mask {
                GradMask::Round { radius, continuous } => {
                    match &clip {
                        Some(cl) => {
                            install_fill_mask(&c, cl, cg_rect(rect).size, scale);
                        }
                        None => unsafe { c.setMask(None) },
                    }
                    c.setCornerRadius(*radius);
                    c.setCornerCurve(unsafe { if *continuous { kCACornerCurveContinuous } else { kCACornerCurveCircular } });
                    c.setMasksToBounds(*radius > 0.0);
                }
                GradMask::Fill(_) | GradMask::Stroke(..) => {
                    let p = path.as_ref().unwrap().cg_path();
                    let size = cg_rect(rect).size;
                    match (&clip, mask) {
                        (Some(cl), GradMask::Stroke(_, st)) => {
                            // SAFETY: null transform = identity.
                            let outline = unsafe { CGPath::new_copy_by_stroking_path(Some(&p), std::ptr::null(), st.line_width, st.line_cap.cg(), st.line_join.cg(), st.miter_limit) };
                            let shape = outline.and_then(|o| CGPath::new_copy_by_intersecting_path(Some(&o), Some(cl), false)).unwrap_or_else(|| cl.clone());
                            install_fill_mask(&c, &shape, size, scale);
                        }
                        (Some(cl), _) => {
                            let shape = CGPath::new_copy_by_intersecting_path(Some(&p), Some(cl), false).unwrap_or_else(|| cl.clone());
                            install_fill_mask(&c, &shape, size, scale);
                        }
                        (None, _) => {
                            let ml = install_fill_mask(&c, &p, size, scale);
                            if let GradMask::Stroke(_, st) = mask {
                                let black = CGColor::new_srgb(0.0, 0.0, 0.0, 1.0);
                                ml.setFillColor(None);
                                ml.setStrokeColor(Some(&black));
                                ml.setLineWidth(st.line_width);
                                ml.setLineCap(line_cap(st.line_cap));
                                ml.setLineJoin(line_join(st.line_join));
                                if !st.dash.is_empty() {
                                    let nums: Vec<Retained<NSNumber>> = st.dash.iter().map(|d| NSNumber::new_f64(*d)).collect();
                                    ml.setLineDashPattern(Some(&NSArray::from_retained_slice(&nums)));
                                }
                            }
                        }
                    }
                    c.setMasksToBounds(false);
                }
            }
            m.clip_path = n.content_clip.clone();
        }
        (ContentDesc::Draw, RKind::Text { layout, reveal: effect, .. }) => {
            let dl: &DrawLayer = unsafe { &*(Retained::as_ptr(&c) as *const DrawLayer) };
            let before = defer_display_begin(m, &c);
            set_content_frame(&c, CGRect { origin: CGPoint { x: 0.0, y: 0.0 }, size: CGSize { width: n.frame.size.width.max(layout.size.width), height: n.frame.size.height.max(layout.size.height) } }, a);
            let changed = m.text.as_ref().map(|t| !Rc::ptr_eq(t, layout)).unwrap_or(true);
            if changed {
                // Cross-fade only a real content change under an animation; the same text laid
                // out for another width (resize) just redraws.
                let content_changed = m.text.as_ref().is_some_and(|t| t.content != layout.content);
                use crate::env::TextReveal;
                let reveal = if n.content_clip.is_some() || m.content_clipped {
                    false
                } else {
                    match (*effect, &m.text) {
                        (Some(TextReveal::Append { duration, caret }), Some(old)) if content_changed => {
                            reveal_append(&c, old, layout, scale, duration, caret)
                        }
                        (Some(TextReveal::Words { .. }), Some(old)) if old.string == layout.string => {
                            m.text_mask && old.size == layout.size
                        }
                        (Some(TextReveal::Words { duration, delay }), _) => reveal_words(&c, layout, scale, duration, delay),
                        _ => false,
                    }
                };
                if m.text_mask && !reveal {
                    // SAFETY: a replacement or a resize must never inherit the old path.
                    unsafe { c.setMask(None) };
                }
                m.text_mask = reveal;
                if let (Some(a), false, true) = (a, recreate, content_changed) {
                    let tr = CATransition::animation();
                    // SAFETY: static constant.
                    tr.setType(unsafe { kCATransitionFade });
                    let (bezier, duration) = a.fade_timing();
                    tr.setDuration(duration);
                    tr.setTimingFunction(Some(&crate::animation::timing_function(bezier)));
                    c.addAnimation_forKey(&tr, Some(&NSString::from_str("contents")));
                }
                *dl.ivars().content.borrow_mut() = Rc::new(DrawContent::Text(layout.clone()));
                m.text = Some(layout.clone());
            }
            request_display(m, &c, before, changed);
        }
        (ContentDesc::Draw, RKind::Canvas { ops, fg }) => {
            let dl: &DrawLayer = unsafe { &*(Retained::as_ptr(&c) as *const DrawLayer) };
            let before = defer_display_begin(m, &c);
            set_content_frame(&c, full, a);
            let same = !restyle
                && matches!(&**dl.ivars().content.borrow(), DrawContent::Canvas { ops: o, scheme: s, fg: f, size: z } if o == ops && *s == scheme && f == fg && *z == n.frame.size);
            if !same {
                *dl.ivars().content.borrow_mut() = Rc::new(DrawContent::Canvas { ops: ops.clone(), scheme, fg: fg.clone(), size: n.frame.size });
            }
            request_display(m, &c, before, !same);
        }
        (ContentDesc::PreparedLine, RKind::Text { layout, .. }) => {
            set_content_frame(&c, full, a);
            if (layout.content != m.content_hash || restyle) && let Some(bitmap) = &layout.bitmap {
                // SAFETY: CALayer supports IOSurfaceRef and retains its contents.
                unsafe { c.setContents(Some(obj(&**bitmap))) };
                m.content_hash = layout.content;
            }
        }
        (ContentDesc::Image, RKind::Image { source, size, point_size, weight, tint }) => {
            set_content_frame(&c, full, a);
            let h = image_hash(source, *size, *point_size, *weight, tint.as_ref(), scheme);
            if h != m.content_hash || restyle {
                if let Some(img) = crate::native::render_image(source, *size, *point_size, *weight, tint.as_ref(), scheme, scale) {
                    unsafe { c.setContents(Some(obj(&*img))) };
                }
                m.content_hash = h;
            }
        }
        _ => {}
    }
    m.content_desc = desc;
}

fn image_hash(source: &crate::view::ImageSource, size: Size, point_size: f64, weight: f64, tint: Option<&Color>, scheme: ColorScheme) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = rustc_hash::FxHasher::default();
    match source {
        crate::view::ImageSource::System(n) => (0u8, n).hash(&mut h),
        crate::view::ImageSource::File(p) => (1u8, p).hash(&mut h),
        crate::view::ImageSource::Ns(i) => (2u8, Retained::as_ptr(i) as usize).hash(&mut h),
    }
    for v in [size.width, size.height, point_size, weight] {
        v.to_bits().hash(&mut h);
    }
    tint.hash(&mut h);
    scheme.hash(&mut h);
    h.finish()
}

/// Sets a content layer's `frame` when it differs (every set dirties the layer for the next
/// commit), animating position and bounds under `anim` towards the new content rect.
fn set_content_frame(l: &CALayer, frame: CGRect, anim: Option<Animation>) {
    if l.frame() == frame {
        return;
    }
    if let Some(a) = anim
        && !a.is_repeating()
    {
        // From the presentation value, or the current model value for a layer never committed
        // (a fresh copy, e.g. the fading source of a matched-geometry move).
        let (op, ob) = (l.position(), l.bounds());
        let mid = Point::new(frame.origin.x + frame.size.width / 2.0, frame.origin.y + frame.size.height / 2.0);
        animate(l, "position", Some(&ns_point(Point::new(op.x, op.y))), &ns_point(mid), &a);
        animate(l, "bounds", Some(&ns_rect(ob)), &ns_rect(CGRect { origin: CGPoint { x: 0.0, y: 0.0 }, size: frame.size }), &a);
    }
    l.setFrame(frame);
}

fn same_path(a: Option<&CGPath>, b: Option<&CGPath>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => std::ptr::eq(a, b) || CGPath::equal_to_path(Some(a), Some(b)),
        _ => false,
    }
}

/// `rect`: the gradient layer's frame; `geom`: the frame the gradient's unit points refer to
/// (the shape's frame — larger layers hold strokes that spill outside it).
fn apply_gradient(gl: &CAGradientLayer, paint: &Paint, rect: Rect, geom: Rect, scheme: ColorScheme, anim: Option<Animation>, old: &ContentDesc) {
    let (colors, mut locs): (Vec<CFRetained<CGColor>>, Vec<f64>) = match paint {
        Paint::Angular(g) => conic_stops(g, rect, scheme),
        Paint::Linear(g) => g.gradient.sampled(scheme),
        Paint::Radial(g) => g.gradient.sampled(scheme),
        _ => return,
    }
    .into_iter()
    .map(|(l, c)| (CGColor::new_srgb(c[0], c[1], c[2], c[3]), l))
    .unzip();
    let objs: Vec<&AnyObject> = colors.iter().map(|c| obj(&**c)).collect();
    let arr = NSArray::from_slice(&objs);
    let (w, h) = (rect.width().max(1e-6), rect.height().max(1e-6));
    // Unit point of `geom` → unit point of the layer.
    let unit = |u: UnitPoint| CGPoint { x: (geom.min_x() + u.x * geom.width() - rect.min_x()) / w, y: (geom.min_y() + u.y * geom.height() - rect.min_y()) / h };
    match paint {
        Paint::Linear(g) => {
            gl.setType(unsafe { kCAGradientLayerAxial });
            gl.setStartPoint(unit(g.start));
            gl.setEndPoint(unit(g.end));
        }
        Paint::Radial(g) => {
            gl.setType(unsafe { kCAGradientLayerRadial });
            let c = unit(g.center);
            gl.setStartPoint(c);
            gl.setEndPoint(CGPoint { x: c.x + g.end_radius / w, y: c.y + g.end_radius / h });
            // CA radial gradients start at radius 0: remap stops into [start, end].
            let span = (g.end_radius - g.start_radius).max(1e-6);
            for l in locs.iter_mut() {
                *l = (g.start_radius + *l * span) / g.end_radius.max(1e-6);
            }
        }
        Paint::Angular(g) => {
            // Sweep origin along +x of the unit square; the stops carry the true angles.
            let c = unit(g.center);
            gl.setType(unsafe { kCAGradientLayerConic });
            gl.setStartPoint(c);
            gl.setEndPoint(CGPoint { x: c.x + 0.5, y: c.y });
        }
        _ => {}
    }
    let nums: Vec<Retained<NSNumber>> = locs.iter().map(|l| NSNumber::new_f64(*l)).collect();
    let larr = NSArray::from_retained_slice(&nums);
    if let (Some(a), ContentDesc::Gradient { paint: op, .. }) = (anim, old)
        && op != paint
    {
        // An angular gradient that only turned (same stops, centre and sweep) animates its origin
        // around the centre, like SwiftUI interpolating the angle — a colour cross-fade between two
        // rotations is invisible for a full turn (0° ≡ 360°: the AI glow / spinner loops).
        let turned = match (op, paint) {
            (Paint::Angular(o), Paint::Angular(n))
                if o.gradient == n.gradient
                    && o.center == n.center
                    && ((o.end_angle.radians - o.start_angle.radians) - (n.end_angle.radians - n.start_angle.radians)).abs() < 1e-9 =>
            {
                conic_turn(&a, o.start_angle.radians - n.start_angle.radians, unit(n.center), w, h)
            }
            _ => None,
        };
        if let Some(turn) = turned {
            gl.addAnimation_forKey(&turn, Some(&NSString::from_str("endPoint")));
        } else if let Some(prev) = gl.colors() {
            animate(gl, "colors", Some(&prev), &arr, &a);
        }
    }
    unsafe { gl.setColors(Some(&arr)) };
    gl.setLocations(Some(&larr));
}

/// Keyframes turning a conic gradient's origin (`endPoint` around `center`, unit space of a
/// `w`×`h` layer) from `delta` true radians back to 0 (the model angle), ≤ 5° per keyframe.
fn conic_turn(a: &Animation, delta: f64, center: CGPoint, w: f64, h: f64) -> Option<Retained<objc2_quartz_core::CAAnimation>> {
    if delta.abs() < 1e-9 {
        return None;
    }
    let steps = ((delta.abs().to_degrees() / 5.0).ceil() as usize).max(2);
    let values: Vec<Retained<NSValue>> = (0..=steps)
        .map(|k| {
            let angle = delta * (1.0 - k as f64 / steps as f64);
            // True angle → unit-space direction (CA measures conic angles in unit coordinates).
            let (dx, dy) = (angle.cos() / w, angle.sin() / h);
            let n = (dx * dx + dy * dy).sqrt().max(1e-12);
            ns_point(Point::new(center.x + 0.5 * dx / n, center.y + 0.5 * dy / n))
        })
        .collect();
    let objs: Vec<&AnyObject> = values.iter().map(|v| &***v as &AnyObject).collect();
    a.ca_keyframes("endPoint", &NSArray::from_slice(&objs))
}

/// Stops (location in turns, straight sRGB colour) of a `CAGradientLayer` conic gradient that
/// reproduces SwiftUI's `AngularGradient` on a `rect`-sized layer. CA measures conic angles in the
/// layer's unit coordinate space, so on non-square layers its sweep is stretched; SwiftUI sweeps
/// true angles in points. The gradient is resampled densely in CA's angle space at the matching
/// true angle (outside a partial `start…end` range the nearer end colour pads).
fn conic_stops(g: &crate::color::AngularGradient, rect: Rect, scheme: ColorScheme) -> Vec<(f64, [f64; 4])> {
    use std::f64::consts::TAU;
    const SAMPLES: usize = 360;
    let (w, h) = (rect.width().max(1e-6), rect.height().max(1e-6));
    let (start, end) = (g.start_angle.radians, g.end_angle.radians);
    let span = (end - start).max(1e-9);
    (0..=SAMPLES)
        .map(|k| {
            let u = k as f64 / SAMPLES as f64;
            let phi = u * TAU;
            let theta = (phi.sin() * h).atan2(phi.cos() * w);
            // True angle relative to the start, in [0, 2π) (the last sample closes the circle).
            let mut rel = (theta - start).rem_euclid(TAU);
            if k == SAMPLES && rel < 1e-9 {
                rel = TAU;
            }
            let t = if rel <= span { rel / span } else if rel - span < TAU - rel { 1.0 } else { 0.0 };
            (u, g.gradient.color_at(t, scheme))
        })
        .collect()
}

/// Single-plane sink rooted at a layer (snapshots, masks).
pub(crate) struct SingleSink {
    pub root: Retained<CALayer>,
    pub scale: f64,
}

impl Sink for SingleSink {
    fn plane_root(&mut self, _index: u32) -> Retained<CALayer> {
        self.root.clone()
    }
    fn native(&mut self, _key: u64, _spec: &Rc<dyn NativeSpec>, _node: &RNode, _abs: Rect, _plane: u32, _alpha: f64, _anim: Option<Animation>) -> bool {
        false
    }
    fn scale(&self) -> f64 {
        self.scale
    }
    fn snapshot_mode(&self) -> bool {
        true
    }
}
