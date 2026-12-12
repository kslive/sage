//! Chat sessions: data model (`Part`, `Attachment`, `Message`, `Session`) and the per-session store.

mod import;
mod model;
mod store;

pub use model::*;
pub use store::{ImportReport, INDEX_FILE, SessionHit, SessionStore, StoreError, StoreEvent};

#[test]
fn legacy_tool_markup_is_removed_from_display_and_history_only() {
    let raw = "Уточню.<｜｜DSML｜｜ calls><｜｜DSML｜｜ invoke name=\"list\">abc</｜｜DSML｜｜ invoke></｜｜DSML｜｜ calls> Нашёл.";
    let mut old = Message::assistant();
    old.text = raw.to_owned();
    old.parts.push(Part::Text{markdown:old.text.clone()});
    for _ in 0..2 {
        import::clean_legacy_answer(&mut old);
        assert_eq!(old.text,"Уточню. Нашёл.");
        assert!(matches!(&old.parts[0],Part::Text{markdown} if markdown==&old.text));
    }
    let mut user = Message::user(raw,vec![]);
    import::clean_legacy_answer(&mut user);
    assert_eq!(user.text,raw);
}
