//! kit-visual-diff: renders kit-ui views offscreen and compares them with SwiftUI reference
//! renders (perceptual + per-pixel diff, self-contained HTML report), plus the frame-by-frame
//! animation-fidelity harness. Ported from ember-rs `ember-visual-diff`.
//!
//! The library is app-neutral: each app owns its case catalog ([`Case`] lists per area), its
//! animation scenarios ([`anim::Scenario`]), its SwiftUI reference tool and a tiny binary that
//! hands them to [`cli::main`]:
//!
//! ```text
//! <app>-visual-diff [run] --out <dir> [--area <a>] [--cases <glob>[,<glob>…]] [--refs <dir>]… [--render-refs] [--title <t>] [--no-fail]
//! <app>-visual-diff list [--area <a>] [--cases <glob>]
//! <app>-visual-diff compare <reference.png> <actual.png> --out <dir> [--name <n>] [--scale 2] [--threshold 0.1] [--max-diff-percent 0.5]
//! <app>-visual-diff selftest --out <dir>
//! <app>-visual-diff anim capture --out <dir> [--cases …] | anim report [--swift <dir>] --rust <dir> --out <dir> [--cases …]
//! ```

pub mod anim;
pub mod case;
pub mod cli;
pub mod diff;
pub mod glob;
pub mod report;
pub mod selftest;

pub use case::{Backdrop, Case};
pub use diff::{compare, Image, Tolerance};
pub use glob::matches;

use kit_ui::prelude::RgbaImage;

/// `kit_ui::RgbaImage` (premultiplied) → straight-alpha diff image.
pub fn straight(img: &RgbaImage) -> Image {
    let s = img.unpremultiplied();
    Image::new(s.width, s.height, s.data)
}
