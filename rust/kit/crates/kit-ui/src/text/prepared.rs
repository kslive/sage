//! Fixed, non-selectable labels, prepared on the thread that produces a result set.
//! Only the final bitmap and metrics cross the channel. The main thread keeps a
//! real text node (for accessibility and testing) and installs the layer contents.

use std::hash::{Hash, Hasher};
use std::rc::Rc;

use objc2_core_foundation::CFRetained;
use objc2_core_graphics::CGContext;
use objc2_io_surface::IOSurfaceRef;

use super::{Text, TextAlignment, TextLayout, TextStyle, TruncationMode, layout_text, reported_size};
use crate::color::{Color, ColorScheme};
use crate::font::Font;
use crate::geometry::{Proposal, Size};
use crate::view::{IntoView, Node, View};

#[derive(Clone)]
struct Bitmap(CFRetained<IOSurfaceRef>);

// SAFETY: a private IOSurface is written once. The write lock and CGContext
// have been released before the surface is moved, with no remaining mutable
// access. No AppKit object or Core Text layout is shared between threads.
unsafe impl Send for Bitmap {}

/// A static plain-text line for a known width, scale and appearance. Use
/// `Text` instead for selectable/linked text or for flexible layout. Prepare a
/// new line or fall back to `Text` if the backing scale or appearance changes.
/// Clones share the immutable backing surface.
#[derive(Clone)]
pub struct PreparedLine {
    bitmap: Bitmap,
    size: Size,
    baseline: f64,
    point_size: f64,
    scheme: ColorScheme,
    label: String,
    hash: u64,
    truncated: bool,
}

impl PreparedLine {
    /// Rasterize at most `width` points on a background worker. The result
    /// reports the actual width on the pixel grid, just like a one-line Text.
    pub fn prepare(
        text: &str,
        font: Font,
        color: Color,
        scheme: ColorScheme,
        width: f64,
        scale: f64,
        truncation: TruncationMode,
    ) -> Option<Self> {
        if text.is_empty() || !(width > 0.0 && scale > 0.0 && width.is_finite() && scale.is_finite()) {
            return None;
        }
        let point_size = font.size;
        let style = TextStyle {
            font,
            color,
            scheme,
            truncation,
            line_limit: Some(1),
            alignment: TextAlignment::Leading,
            link_color: color,
            tracking: None,
            kerning: None,
            line_spacing: 0.0,
            text_case: None,
            bold: false,
            italic: false,
        };
        let proposal = Proposal::new(Some((width * scale).floor() / scale), None);
        let layout = layout_text(&Text::new(text).spans, &style, proposal);
        // No Host runs layout passes on this worker. Bound the shaping cache
        // here too, so completed queries don't accumulate Core Text objects.
        if objc2::MainThreadMarker::new().is_none() {
            super::end_layout_pass();
        }
        let size = reported_size(&layout, proposal, scale);
        let (w, h) = ((size.width * scale).ceil() as usize, (size.height * scale).ceil() as usize);
        if w == 0 || h == 0 || w > 16384 || h > 1024 || w.saturating_mul(h) > 4_194_304 {
            return None;
        }
        let surface = crate::gfx::draw_surface(w, h, |ctx| {
            CGContext::translate_ctm(Some(ctx), 0.0, h as f64);
            CGContext::scale_ctm(Some(ctx), scale, -scale);
            crate::metrics::configure_text_context(ctx);
            layout.draw(ctx);
        })?;
        let mut hash = rustc_hash::FxHasher::default();
        (layout.content, proposal.bits(), scale.to_bits()).hash(&mut hash);
        Some(Self {
            bitmap: Bitmap(surface),
            size,
            point_size,
            scheme,
            baseline: layout.first_baseline,
            label: layout.string.clone(),
            hash: hash.finish(),
            truncated: layout.truncated,
        })
    }

    pub fn measured_size(&self) -> Size {
        self.size
    }
}

impl IntoView for PreparedLine {
    fn into_view(self) -> View {
        let layout = TextLayout {
            bitmap: Some(self.bitmap.0),
            size: self.size,
            lines: vec![],
            first_baseline: self.baseline,
            last_baseline: self.baseline,
            decorations: vec![],
            synthetic_italic: false,
            scheme: self.scheme,
            string: self.label,
            content: self.hash,
            links: vec![],
            truncated: self.truncated,
            gradients: vec![],
            attachments: vec![],
        };
        View::new(Node::PreparedLine(Rc::new(layout), self.point_size))
    }
}
