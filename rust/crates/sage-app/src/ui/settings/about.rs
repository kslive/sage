//! О программе (`SettingsView.swift:636-656`): AppMark 88, «Sage», tagline, «Версия X · macOS Y ·
//! Apple Silicon», three chips. 1.1.0 printed a literal «macOS · Apple Silicon»; 2.0 shows the real
//! macOS version and chip (mockup `about`).

use kit_ui::prelude::*;
use sage_core::localization::Key;
use sage_design::prelude::*;

use super::Ctx;
use super::chrome::{BODY_LH, ChromeExt, css_lh, css_lh_font, display_font, ui_font};
use super::glyphs::{Glyph, glyph};

pub(crate) fn about_tab(cx: &Ctx) -> Vec<View> {
    let p = palette();
    let version = format!(
        "{} {} · macOS {} · {}",
        cx.t(Key::SettingsVersion),
        sage_core::APP_VERSION,
        macos_version(),
        if kit_platform::hw::is_apple_silicon() { "Apple Silicon" } else { "Intel" }
    );
    let chips = HStack::new(views![
        chip(Glyph::Lock, cx.t(Key::SettingsChipLocal)),
        chip(Glyph::Bolt, cx.t(Key::SettingsChipSilicon)),
        chip(Glyph::Markdown, cx.t(Key::SettingsChipMarkdown)),
    ])
    .spacing(8.0);
    vec![
        VStack::new(views![
            app_mark(88.0),
            css_lh_font(Text::new("Sage").font(display_font(25.0)).tracking(-0.5).foreground(p.tx).fixed_size(), &display_font(25.0), 1.2)
                .padding_edges(Edges::TOP, 16.0),
            css_lh(Text::new(cx.t(Key::BrandTagline)).font(ui_font(13.5, FontWeight::Regular)).foreground(p.tx2).fixed_size(), 13.5, FontWeight::Regular, BODY_LH)
                .padding_edges(Edges::TOP, 2.0),
            css_lh(Text::new(version).font(ui_font(12.0, FontWeight::Regular)).foreground(p.tx3).fixed_size(), 12.0, FontWeight::Regular, BODY_LH)
                .padding_insets(EdgeInsets { top: 10.0, leading: 0.0, bottom: 16.0, trailing: 0.0 }),
            chips,
        ])
        .alignment(HAlign::Center)
        .spacing(0.0)
        .padding_insets(EdgeInsets { top: 44.0, leading: 0.0, bottom: 8.0, trailing: 0.0 })
        .frame(FrameSpec::new().max_width(f64::INFINITY))
        .max_width_infinity_leading(),
    ]
}

/// `.chip`: 26 pt capsule (`bg1`, `bd` border), 13-pt accent glyph + 12-pt `tx2` text.
fn chip(g: Glyph, text: &str) -> View {
    let p = palette();
    HStack::new(views![glyph(g, 13.0, 1.4, p.ac), Text::new(text).font(ui_font(12.0, FontWeight::Regular)).foreground(p.tx2).fixed_size()])
        .spacing(6.0)
        .padding_edges(Edges::HORIZONTAL, 11.0)
        .height(26.0)
        .background(Capsule::new().fill(p.bg1))
        .overlay(Capsule::new().stroke_border(p.bd, 1.0))
}

/// «26.5» (`ProcessInfo.operatingSystemVersion` major.minor) from `SystemVersion.plist`. Read once;
/// [`super::prewarm`] reads it on a worker when Settings opens, so the About tab never touches the disk.
static MACOS_VERSION: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
    let plist = std::fs::read_to_string("/System/Library/CoreServices/SystemVersion.plist").unwrap_or_default();
    let full = plist
        .split("<key>ProductVersion</key>")
        .nth(1)
        .and_then(|rest| rest.split("<string>").nth(1))
        .and_then(|rest| rest.split("</string>").next())
        .unwrap_or("")
        .trim()
        .to_owned();
    full.split('.').take(2).collect::<Vec<_>>().join(".")
});

fn macos_version() -> &'static str {
    &MACOS_VERSION
}

/// Reads the macOS version (worker side of [`super::prewarm`]).
pub(crate) fn read_macos_version() {
    std::sync::LazyLock::force(&MACOS_VERSION);
}
