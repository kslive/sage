//! Bitmap contexts, RGBA images and PNG I/O.

use std::path::Path;
use std::ptr::NonNull;

use objc2_core_foundation::CFRetained;
use objc2_core_graphics::{kCGColorSpaceSRGB, CGBitmapContextCreateImage, CGColorSpace, CGContext, CGImage};

unsafe extern "C" {
    fn CGBitmapContextCreate(data: *mut std::ffi::c_void, w: usize, h: usize, bpc: usize, bpr: usize, space: *const CGColorSpace, info: u32) -> *mut CGContext;
}

/// kCGImageAlphaPremultipliedLast | kCGBitmapByteOrder32Big → RGBA8 premultiplied.
const RGBA_PREMUL: u32 = 1 | (4 << 12);

/// Creates an sRGB RGBA8 premultiplied bitmap context of `w`×`h` pixels (zeroed).
pub(crate) fn bitmap_context(w: usize, h: usize) -> CFRetained<CGContext> {
    let space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB })).expect("sRGB");
    // SAFETY: CG allocates the buffer (data = null).
    let raw = unsafe { CGBitmapContextCreate(std::ptr::null_mut(), w.max(1), h.max(1), 8, w.max(1) * 4, &*space, RGBA_PREMUL) };
    unsafe { CFRetained::from_raw(NonNull::new(raw).expect("bitmap context")) }
}

/// Render once on a worker and hand the backing store straight to CALayer.
/// The context never outlives the lock and the returned surface is read-only
/// by convention. No window server connection or AppKit call is needed.
pub(crate) fn draw_surface(w: usize, h: usize, draw: impl FnOnce(&CGContext)) -> Option<CFRetained<objc2_io_surface::IOSurfaceRef>> {
    use objc2_core_foundation::{CFDictionary, CFNumber};
    use objc2_io_surface::{IOSurfaceRef, IOSurfaceLockOptions, kIOSurfaceWidth, kIOSurfaceHeight, kIOSurfaceBytesPerElement, kIOSurfacePixelFormat};
    struct WriteLock<'a>(&'a IOSurfaceRef);
    impl Drop for WriteLock<'_> {
        fn drop(&mut self) {
            // SAFETY: one matching unlock, including on unwind. The seed is optional.
            unsafe { self.0.unlock(IOSurfaceLockOptions::empty(), std::ptr::null_mut()) };
        }
    }

    let keys = unsafe { [kIOSurfaceWidth, kIOSurfaceHeight, kIOSurfaceBytesPerElement, kIOSurfacePixelFormat] };
    let values = [i32::try_from(w).ok()?, i32::try_from(h).ok()?, 4, i32::from_be_bytes(*b"BGRA")].map(CFNumber::new_i32);
    let properties = CFDictionary::from_slices(&keys, &values.each_ref().map(|n| &**n));
    // SAFETY: CFString → CFNumber dictionary with the four attributes above.
    let surface = unsafe { IOSurfaceRef::new(properties.as_opaque()) }?;
    let stride = surface.bytes_per_row();
    if w == 0 || h == 0 || stride < w.checked_mul(4)? || stride.checked_mul(h)? > surface.alloc_size() {
        return None;
    }
    let space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }))?;
    // SAFETY: exclusive write lock on a newly allocated, private surface.
    if unsafe { surface.lock(IOSurfaceLockOptions::empty(), std::ptr::null_mut()) } != 0 {
        return None;
    }
    {
        let _lock = WriteLock(&surface);
        let data = surface.base_address().as_ptr();
        const BGRA_PREMUL: u32 = 2 | (2 << 12); // premultiplied first, little-endian 32
        // SAFETY: the lock protects at least stride * h writable bytes. The
        // context is released before the lock guard. Clear the full stride.
        let ctx = unsafe {
            std::ptr::write_bytes(data.cast::<u8>(), 0, stride * h);
            CFRetained::from_raw(NonNull::new(CGBitmapContextCreate(data, w, h, 8, stride, &*space, BGRA_PREMUL))?)
        };
        draw(&ctx);
    }
    // Prime the IOSurface attachment cache here, while still on the worker.
    // Otherwise the first color-space lookup in Core Animation's commit
    // makes a synchronous IOKit round trip per label on the main thread.
    let _ = surface.value(unsafe { objc2_io_surface::kIOSurfaceColorSpace });
    Some(surface)
}

pub(crate) fn context_image(ctx: &CGContext) -> CFRetained<CGImage> {
    CGBitmapContextCreateImage(Some(ctx)).expect("image")
}

/// Premultiplied RGBA8 pixels in sRGB.
#[derive(Clone, Debug, PartialEq)]
pub struct RgbaImage {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

impl RgbaImage {
    pub fn new(width: u32, height: u32) -> RgbaImage {
        RgbaImage { width, height, data: vec![0; (width * height * 4) as usize] }
    }

    #[allow(dead_code)] // used by tooling that reads back bitmap contexts
    pub(crate) fn from_context(ctx: &CGContext) -> RgbaImage {
        let w = objc2_core_graphics::CGBitmapContextGetWidth(Some(ctx));
        let h = objc2_core_graphics::CGBitmapContextGetHeight(Some(ctx));
        let bpr = objc2_core_graphics::CGBitmapContextGetBytesPerRow(Some(ctx));
        let p = objc2_core_graphics::CGBitmapContextGetData(Some(ctx)) as *const u8;
        let mut data = Vec::with_capacity(w * h * 4);
        for y in 0..h {
            // SAFETY: CG owns a w*h*4 buffer with `bpr` stride.
            let row = unsafe { std::slice::from_raw_parts(p.add(y * bpr), w * 4) };
            data.extend_from_slice(row);
        }
        RgbaImage { width: w as u32, height: h as u32, data }
    }

    /// Straight (non-premultiplied) alpha copy.
    pub fn unpremultiplied(&self) -> RgbaImage {
        let mut out = self.clone();
        for px in out.data.as_chunks_mut::<4>().0 {
            let a = px[3] as u32;
            if a > 0 && a < 255 {
                for c in px.iter_mut().take(3) {
                    *c = ((*c as u32 * 255 + a / 2) / a).min(255) as u8;
                }
            }
        }
        out
    }

    /// Premultiplied copy of a straight-alpha image.
    pub fn premultiplied(&self) -> RgbaImage {
        let mut out = self.clone();
        for px in out.data.as_chunks_mut::<4>().0 {
            let a = px[3] as u32;
            for c in px.iter_mut().take(3) {
                *c = ((*c as u32 * a + 127) / 255) as u8;
            }
        }
        out
    }

    pub fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * self.width + x) * 4) as usize;
        [self.data[i], self.data[i + 1], self.data[i + 2], self.data[i + 3]]
    }

    /// Writes a straight-alpha sRGB PNG.
    pub fn write_png(&self, path: &Path) -> Result<(), String> {
        let f = std::fs::File::create(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let w = std::io::BufWriter::new(f);
        let mut enc = png::Encoder::new(w, self.width, self.height);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
        let mut wr = enc.write_header().map_err(|e| e.to_string())?;
        wr.write_image_data(&self.unpremultiplied().data).map_err(|e| e.to_string())
    }

    /// Reads a PNG into premultiplied RGBA8 (grey/RGB/palette expanded).
    pub fn read_png(path: &Path) -> Result<RgbaImage, String> {
        let f = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let mut dec = png::Decoder::new(std::io::BufReader::new(f));
        dec.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
        let mut reader = dec.read_info().map_err(|e| e.to_string())?;
        let mut buf = vec![0; reader.output_buffer_size().ok_or("png size")?];
        let info = reader.next_frame(&mut buf).map_err(|e| e.to_string())?;
        let (w, h) = (info.width, info.height);
        let mut data = Vec::with_capacity((w * h * 4) as usize);
        match info.color_type {
            png::ColorType::Rgba => data.extend_from_slice(&buf[..(w * h * 4) as usize]),
            png::ColorType::Rgb => buf[..(w * h * 3) as usize].as_chunks::<3>().0.iter().for_each(|p| data.extend_from_slice(&[p[0], p[1], p[2], 255])),
            png::ColorType::GrayscaleAlpha => buf[..(w * h * 2) as usize].as_chunks::<2>().0.iter().for_each(|p| data.extend_from_slice(&[p[0], p[0], p[0], p[1]])),
            png::ColorType::Grayscale => buf[..(w * h) as usize].iter().for_each(|g| data.extend_from_slice(&[*g, *g, *g, 255])),
            png::ColorType::Indexed => return Err("indexed png not expanded".into()),
        }
        Ok(RgbaImage { width: w, height: h, data }.premultiplied())
    }
}
