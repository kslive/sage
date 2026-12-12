//! Offscreen snapshots (API.md §8): the SwiftUI `ImageRenderer` equivalent.
//!
//! Layer trees are rendered with `CARenderer` into a Metal texture — Core Animation's own render
//! core, the code the window server uses on screen — so CA shadows, continuous corner curves,
//! gradients (axial/radial/conic), `CIFilter` layer filters (blur), masks and Core Text drawing
//! all appear exactly as composited on screen. (`CALayer.renderInContext` drops filters and
//! `NSView.cacheDisplayInRect` drops CA shadows — research/ui-framework.md §2.4, §5.4.)
//! Validated against SwiftUI `ImageRenderer` with `kit-visual-diff selftest`.

use std::cell::{Cell, RefCell};
use std::ptr::NonNull;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::MainThreadMarker;
use objc2_app_kit::{NSAppearance, NSAppearanceNameAqua, NSAppearanceNameDarkAqua};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::{kCGColorSpaceSRGB, CGColorSpace};
use objc2_foundation::{NSDictionary, NSString};
use objc2_metal::{
    MTLCommandBuffer, MTLCommandQueue, MTLCreateSystemDefaultDevice, MTLDevice, MTLOrigin, MTLPixelFormat, MTLRegion, MTLSize, MTLStorageMode,
    MTLTexture, MTLTextureDescriptor, MTLTextureUsage,
};
use objc2_quartz_core::{kCARendererColorSpace, kCARendererMetalCommandQueue, CACurrentMediaTime, CALayer, CARenderer, CATransaction, CATransform3D};

use crate::color::ColorScheme;
use crate::geometry::Size;
use crate::gfx::RgbaImage;
use crate::view::IntoView;

/// Largest texture edge Metal guarantees on Apple silicon.
const MAX_PIXELS: f64 = 16384.0;

#[derive(Clone, Debug, PartialEq)]
pub struct SnapshotOptions {
    /// Size proposed to the root view; `None` renders at the view's ideal size.
    pub proposal: Option<Size>,
    /// Pixels per point (the SwiftUI references use 2).
    pub scale: f64,
    pub color_scheme: ColorScheme,
    /// `None`: model state (running animations are removed first, like `ImageRenderer`).
    /// `Some(t)`: presentation state `t` seconds after the snapshot commits the tree (animations
    /// added since the last commit start at that commit).
    pub time: Option<f64>,
}

impl Default for SnapshotOptions {
    fn default() -> SnapshotOptions {
        SnapshotOptions { proposal: None, scale: 2.0, color_scheme: ColorScheme::Dark, time: None }
    }
}

/// Lays out and renders `view` offscreen (no window, no activation). Main thread only.
/// The image is `ceil(size × scale)` pixels, premultiplied sRGB RGBA8; areas the view does not
/// paint stay transparent.
pub fn snapshot(view: impl IntoView, opts: &SnapshotOptions) -> Result<RgbaImage, String> {
    let view = view.into_view();
    with_appearance(opts.color_scheme, || {
        let (root, size) = crate::host::snapshot_tree(view, opts.proposal, opts.scale, opts.color_scheme)?;
        render(&root, size, opts.scale, opts.time)
    })
}

/// Renders a detached layer tree (no superlayer, not an `NSView` backing layer): the region
/// `size` (points) from the layer's top-left corner, at `scale`, with dynamic colours / symbols drawn
/// under `scheme`'s appearance. `time` as in [`SnapshotOptions::time`] (`None` strips animations
/// from the tree). Core Animation drops animations of a detached tree at the next commit, so for
/// `Some(t)` add them in the current, unflushed transaction. The layer's geometry is left untouched.
pub fn snapshot_layer(root: &CALayer, size: Size, scale: f64, scheme: ColorScheme, time: Option<f64>) -> Result<RgbaImage, String> {
    with_appearance(scheme, || render(root, size, scale, time))
}

fn with_appearance<R>(scheme: ColorScheme, f: impl FnOnce() -> Result<R, String>) -> Result<R, String> {
    if MainThreadMarker::new().is_none() {
        return Err("snapshot must run on the main thread".into());
    }
    // SAFETY: static AppKit appearance names.
    let name = unsafe {
        match scheme {
            ColorScheme::Dark => NSAppearanceNameDarkAqua,
            ColorScheme::Light => NSAppearanceNameAqua,
        }
    };
    let appearance = NSAppearance::appearanceNamed(name).ok_or("NSAppearance unavailable")?;
    let f = Cell::new(Some(f));
    let out = RefCell::new(None);
    let block = RcBlock::new(|| {
        if let Some(f) = f.take() {
            *out.borrow_mut() = Some(f());
        }
    });
    appearance.performAsCurrentDrawingAppearance(&block);
    drop(block);
    out.into_inner().unwrap_or_else(|| Err("appearance block did not run".into()))
}

struct Gpu {
    device: Retained<ProtocolObject<dyn MTLDevice>>,
    queue: Retained<ProtocolObject<dyn MTLCommandQueue>>,
}

thread_local! {
    static GPU: RefCell<Option<std::rc::Rc<Gpu>>> = const { RefCell::new(None) };
}

fn gpu() -> Result<std::rc::Rc<Gpu>, String> {
    GPU.with(|g| {
        if let Some(gpu) = &*g.borrow() {
            return Ok(gpu.clone());
        }
        let device = MTLCreateSystemDefaultDevice().ok_or("no Metal device")?;
        let queue = device.newCommandQueue().ok_or("MTLCommandQueue creation failed")?;
        let gpu = std::rc::Rc::new(Gpu { device, queue });
        *g.borrow_mut() = Some(gpu.clone());
        Ok(gpu)
    })
}

fn cg_rect(x: f64, y: f64, w: f64, h: f64) -> CGRect {
    CGRect { origin: CGPoint { x, y }, size: CGSize { width: w, height: h } }
}

/// Live capture of a window-attached tree (a `Host`'s backing layer): renders the region `size`
/// (points) from the layer's top-left corner at `scale` with `CARenderer`, at the current media time
/// — the presentation state including running animations and render-server-only effects
/// (`CATransition` cross-fades, filters, shadows) that `renderInContext:` of the presentation tree
/// drops. The tree is moved under the renderer's container and back to its superlayer in consecutive
/// transactions (never detached at a commit, so its animations survive). Main thread only; the
/// current drawing appearance applies to dynamic colours drawn during the capture.
pub fn capture_live(root: &CALayer, size: Size, scale: f64) -> Result<RgbaImage, String> {
    capture_live_series(root, size, scale, &[0.0]).map(|mut frames| frames.remove(0))
}

/// Sample one committed layer tree at increasing offsets from its first
/// presentation. No new layout or PNG encoding between frames. The renderer
/// evaluates the actual CA animations, including clipping across native planes.
pub(crate) fn capture_live_series(root: &CALayer, size: Size, scale: f64, times: &[f64]) -> Result<Vec<RgbaImage>, String> {
    if MainThreadMarker::new().is_none() {
        return Err("capture_live must run on the main thread".into());
    }
    if !times.iter().all(|t| t.is_finite() && *t >= 0.0) || times.windows(2).any(|p| p[0] > p[1]) {
        return Err("capture offsets must be non-negative and in increasing order".into());
    }
    let sup = root.superlayer().ok_or("capture_live needs an attached layer (no superlayer)")?;
    // SAFETY: main-thread read of the sublayer array.
    let index = unsafe { sup.sublayers() }.and_then(|subs| subs.iter().position(|l| std::ptr::eq(&*l, root))).unwrap_or(0) as u32;
    let (wp, hp) = pixel_size(size, scale)?;
    let frame = Frame::new(wp, hp)?;
    let container = container_for(root, size, scale);
    CATransaction::begin();
    CATransaction::setDisableActions(true);
    container.addSublayer(root);
    display_tree(root);
    frame.renderer.setLayer(Some(&container));
    frame.renderer.setBounds(frame.target);
    CATransaction::commit();
    CATransaction::flush();
    let start = CACurrentMediaTime();
    let rendered: Result<Vec<_>, _> = times.iter().map(|t| frame.render(start + t)).collect();
    CATransaction::begin();
    CATransaction::setDisableActions(true);
    sup.insertSublayer_atIndex(root, index);
    frame.renderer.setLayer(None);
    CATransaction::commit();
    // Texture row 0 is the top of an unflipped root (AppKit's backing layer of a flipped host
    // view) and the bottom of a geometry-flipped one.
    let flipped = root.isGeometryFlipped();
    Ok(rendered?.into_iter().map(|mut data| {
        if flipped {
            flip_rows(&mut data, wp, hp);
        }
        RgbaImage { width: wp as u32, height: hp as u32, data }
    }).collect())
}

fn pixel_size(size: Size, scale: f64) -> Result<(usize, usize), String> {
    if !(scale > 0.0 && size.width > 0.0 && size.height > 0.0 && size.width.is_finite() && size.height.is_finite()) {
        return Err(format!("invalid snapshot size {}×{} @{scale}x", size.width, size.height));
    }
    let (wf, hf) = ((size.width * scale).ceil(), (size.height * scale).ceil());
    if wf > MAX_PIXELS || hf > MAX_PIXELS {
        return Err(format!("snapshot too large: {wf}×{hf} px"));
    }
    Ok((wf as usize, hf as usize))
}

/// The container maps points → pixels like a backing-scale window: its bounds origin is the root's
/// top-left corner, its transform scales by `scale` around (0, 0).
fn container_for(root: &CALayer, size: Size, scale: f64) -> Retained<CALayer> {
    let frame = root.frame();
    let container = CALayer::new();
    CATransaction::begin();
    CATransaction::setDisableActions(true);
    container.setAnchorPoint(CGPoint { x: 0.0, y: 0.0 });
    container.setPosition(CGPoint { x: 0.0, y: 0.0 });
    container.setBounds(cg_rect(frame.origin.x, frame.origin.y, size.width, size.height));
    container.setTransform(CATransform3D::new_scale(scale, scale, 1.0));
    CATransaction::commit();
    container
}

/// One `CARenderer` frame into a shared-storage Metal texture.
struct Frame {
    gpu: std::rc::Rc<Gpu>,
    tex: Retained<ProtocolObject<dyn MTLTexture>>,
    renderer: Retained<CARenderer>,
    target: CGRect,
    wp: usize,
    hp: usize,
}

impl Frame {
    fn new(wp: usize, hp: usize) -> Result<Frame, String> {
        let gpu = gpu()?;
        // SAFETY: plain 2D texture descriptor.
        let desc = unsafe { MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(MTLPixelFormat::RGBA8Unorm, wp, hp, false) };
        desc.setUsage(MTLTextureUsage::RenderTarget | MTLTextureUsage::ShaderRead);
        desc.setStorageMode(MTLStorageMode::Shared);
        let tex = gpu.device.newTextureWithDescriptor(&desc).ok_or("Metal texture allocation failed")?;
        let space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB })).ok_or("sRGB colour space")?;
        // SAFETY: CF/ObjC objects are valid `id`s (toll-free bridged).
        let keys: [&NSString; 2] = unsafe { [kCARendererColorSpace, kCARendererMetalCommandQueue] };
        let vals: [&AnyObject; 2] = unsafe { [&*(&*space as *const CGColorSpace as *const AnyObject), &*(Retained::as_ptr(&gpu.queue) as *const AnyObject)] };
        let opts = NSDictionary::<NSString, AnyObject>::from_slices(&keys, &vals);
        // SAFETY: the texture is a render target; options carry the documented key types.
        let renderer = unsafe { CARenderer::rendererWithMTLTexture_options(&tex, Some(&*(Retained::as_ptr(&opts) as *const NSDictionary))) };
        Ok(Frame { gpu, tex, renderer, target: cg_rect(0.0, 0.0, wp as f64, hp as f64), wp, hp })
    }

    /// Renders the renderer's layer at media time `t` and reads the texture back (rows as stored).
    fn render(&self, t: f64) -> Result<Vec<u8>, String> {
        // SAFETY: null timestamp is allowed.
        unsafe { self.renderer.beginFrameAtTime_timeStamp(t, std::ptr::null_mut()) };
        self.renderer.addUpdateRect(self.target);
        self.renderer.render();
        self.renderer.endFrame();
        // CARenderer encodes on our queue; an empty buffer committed after it completes after it.
        let cb = self.gpu.queue.commandBuffer().ok_or("MTLCommandBuffer creation failed")?;
        cb.commit();
        cb.waitUntilCompleted();
        let mut data = vec![0u8; self.wp * self.hp * 4];
        let region = MTLRegion { origin: MTLOrigin { x: 0, y: 0, z: 0 }, size: MTLSize { width: self.wp, height: self.hp, depth: 1 } };
        let ptr = NonNull::new(data.as_mut_ptr().cast()).ok_or("buffer")?;
        // SAFETY: `data` holds wp*hp RGBA8 texels; shared storage is CPU-readable after completion.
        unsafe { self.tex.getBytes_bytesPerRow_fromRegion_mipmapLevel(ptr, self.wp * 4, region, 0) };
        Ok(data)
    }
}

fn flip_rows(data: &mut [u8], wp: usize, hp: usize) {
    let row = wp * 4;
    for y in 0..hp / 2 {
        let (a, b) = data.split_at_mut((hp - 1 - y) * row);
        a[y * row..(y + 1) * row].swap_with_slice(&mut b[..row]);
    }
}

fn render(root: &CALayer, size: Size, scale: f64, time: Option<f64>) -> Result<RgbaImage, String> {
    if root.superlayer().is_some() {
        return Err("snapshot_layer needs a detached layer (it has a superlayer)".into());
    }
    let (wp, hp) = pixel_size(size, scale)?;
    let frame = Frame::new(wp, hp)?;
    // The tree joins the renderer's context before anything is committed: a detached layer loses
    // its pending animations at the next commit, so this order keeps them for `time: Some(_)`.
    let container = container_for(root, size, scale);
    CATransaction::begin();
    CATransaction::setDisableActions(true);
    container.addSublayer(root);
    prepare(root, time.is_none());
    frame.renderer.setLayer(Some(&container));
    frame.renderer.setBounds(frame.target);
    CATransaction::commit();
    CATransaction::flush();
    let rendered = frame.render(CACurrentMediaTime() + time.unwrap_or(0.0));
    frame.renderer.setLayer(None);
    CATransaction::begin();
    CATransaction::setDisableActions(true);
    root.removeFromSuperlayer();
    CATransaction::commit();
    let mut data = rendered?;
    // CA renders y-up; texture row 0 is the top of the Metal texture → bottom of the image.
    flip_rows(&mut data, wp, hp);
    Ok(RgbaImage { width: wp as u32, height: hp as u32, data })
}

/// Runs pending `drawInContext:` for the whole tree (masks included) without touching layout or
/// animations (AppKit owns the layout of a window-attached tree).
fn display_tree(layer: &CALayer) {
    layer.displayIfNeeded();
    if let Some(m) = layer.mask() {
        display_tree(&m);
    }
    // SAFETY: reading the sublayer array on the main thread.
    if let Some(subs) = unsafe { layer.sublayers() } {
        for s in subs.iter() {
            display_tree(&s);
        }
    }
}

/// Runs pending layout and `drawInContext:` for the whole tree (masks included), optionally
/// removing animations so the model state is rendered.
fn prepare(layer: &CALayer, strip_animations: bool) {
    layer.layoutIfNeeded();
    layer.displayIfNeeded();
    if strip_animations {
        layer.removeAllAnimations();
    }
    if let Some(m) = layer.mask() {
        prepare(&m, strip_animations);
    }
    // SAFETY: reading the sublayer array on the main thread.
    if let Some(subs) = unsafe { layer.sublayers() } {
        for s in subs.iter() {
            prepare(&s, strip_animations);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `cargo test` runs tests off the main thread; rendering itself is covered on the main thread by
    /// `kit-visual-diff selftest` (scene fidelity + presentation time).
    #[test]
    fn refuses_to_run_off_the_main_thread() {
        let err = std::thread::spawn(|| snapshot_layer(&CALayer::new(), Size::new(1.0, 1.0), 1.0, ColorScheme::Dark, None).unwrap_err()).join().unwrap();
        assert!(err.contains("main thread"), "{err}");
    }
}
