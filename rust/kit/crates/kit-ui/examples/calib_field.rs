//! Snapshot of a native TextField (engine check). Writes `$CALIB_FIELD_OUT`
//! (default `$TMPDIR/kit-ui-calib-field.png`).
#[path = "../tests/support/fonts.rs"]
mod support_fonts;

use kit_ui::prelude::*;
fn main() {
    support_fonts::register().unwrap();
    let s = State::new("zzz текст".to_string());
    let v = VStack::new(views![
        kit_ui::appkit::TextField::new("Поиск", s.binding()).font(Font::custom("Geist-Regular", 13.5)).foreground(Color::WHITE),
        kit_ui::appkit::TextField::new("Поиск по встречам", State::new(String::new()).binding()).font(Font::custom("Geist-Regular", 13.5)),
    ]).frame(FrameSpec::fixed(240.0, 80.0)).background(Color::hex("#161618"));
    let img = kit_ui::snapshot::snapshot(v, &kit_ui::snapshot::SnapshotOptions { proposal: None, scale: 2.0, color_scheme: ColorScheme::Dark, time: None }).unwrap();
    let out = std::env::var_os("CALIB_FIELD_OUT").map(std::path::PathBuf::from).unwrap_or_else(|| std::env::temp_dir().join("kit-ui-calib-field.png"));
    img.write_png(&out).unwrap();
    println!("{}", out.display());
}
