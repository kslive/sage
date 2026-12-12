//! Sage design system on kit-ui (specs/05 §4, specs/01 §12): tokens/palette/accents, General Sans +
//! Cabinet Grotesk (SF ×0.93 fallback), SageIcons + SVG path parser, SageGlyph line icons, the
//! DesignSystem components and `SageMotion`. Screen agents: `API.md` in this crate (SwiftUI →
//! sage-design table).
//!
//! Every view builder reads the current palette ([`tokens::palette`]) when it is called, like the
//! Swift components read `@Environment(\.palette)`; the app installs it with [`tokens::SageTheme`].
//! `*_body` functions are the same components at a pinned state (hover, loop phase) for previews and
//! the visual diff.

pub mod button;
pub mod controls;
pub mod effects;
pub mod icons;
pub mod markdown;
pub mod motion;
pub mod progress;
pub mod streaming;
pub mod svg;
pub mod toast;
pub mod tokens;
pub mod typography;

pub use sage_core::theme::{AccentPreset, AppTheme, ThemeState};

/// `use sage_design::prelude::*;` — every token, modifier and component.
pub mod prelude {
    pub use crate::button::{ASK_PILL_PERIOD, SageButton, SageButtonKind, ask_sage_pill, ask_sage_pill_body, sage_button_label};
    pub use crate::controls::{
        SegmentItem, TOGGLE_SIZE, sage_badge, sage_placeholder, sage_segmented, sage_segmented_body, sage_toggle, sage_toggle_body,
        status_dot,
    };
    pub use crate::effects::{
        AI_GLOW_PERIOD, AI_GLOW_TOGGLE, ONBOARDING_BLOB_HALF_PERIOD, RESIZE_HANDLE_WIDTH, ai_glow_border, ai_glow_overlay,
        onboarding_background, onboarding_background_body, resize_handle, resize_width,
    };
    pub use crate::icons::{SageGlyph, SageIcons, app_mark, brand_green, gear_icon, github_mark, glyph_icon, spark_logo, spark_mark};
    pub use crate::markdown::{heading_font, markdown_block, markdown_blocks_view};
    pub use crate::motion::{SHIMMER_PERIOD, SageMotion, shimmer, shimmer_body};
    pub use crate::progress::{
        GLOW_RING_HALF_PERIOD, SPINNER_PERIOD, TYPING_DOTS_STEP, circular_progress, glow_ring, glow_ring_body, linear_progress,
        sage_spinner, sage_spinner_body, skeleton_bar, skeleton_bar_at, typing_dots, typing_dots_body,
    };
    pub use crate::streaming::streaming_text;
    pub use crate::svg::{SvgPath, svg_shape};
    pub use crate::toast::{TOAST_DURATION, TOAST_MAX_WIDTH, Toast, ToastKind, toast_host, toast_view, toast_view_with};
    pub use crate::tokens::{
        Radius, SageTheme, SageViewExt, Spacing, ThemePalette, WINDOW_SIZE, hex, hover_highlight_body, palette, rgb, set_palette,
        with_palette,
    };
    pub use crate::typography::{SageFontFamily, SageFonts, SageTextStyle, SageTypeExt, sage_font};
    pub use sage_core::theme::{AccentPreset, AppTheme, ThemeState};
}
