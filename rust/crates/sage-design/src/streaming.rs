//! `Components/StreamingText.swift` — smooth "typing" reveal of a streamed AI answer with a blinking
//! caret; calls `on_complete` once when the stream ended and everything is revealed (the parent then
//! swaps in formatted markdown).
//!
//! Same algorithm as 1.1.0 (60 Hz tick, step `max(2, remaining / 10)` characters, caret `▍` on for 32
//! frames / off for 32 while active, no jump to the end when the stream stops). Cost control: the tick
//! timer exists only while there is something to do (revealing, caret while active, pending
//! completion) and is dropped afterwards — 1.1.0 kept a 60 Hz `Timer.publish` per view forever.
//! Characters are Unicode scalars (Swift counts grapheme clusters; differs only inside multi-scalar
//! emoji during the reveal).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use kit_ui::prelude::*;

/// Reveal/caret tick (`Timer.publish(every: 1/60)`).
pub const STREAMING_TICK: f64 = 1.0 / 60.0;
/// Caret half-period in ticks.
pub const CARET_FRAMES: u32 = 32;

/// One tick of the reveal: new `shown` for `count` characters.
pub fn reveal_step(shown: usize, count: usize) -> usize {
    if shown >= count {
        return count;
    }
    let step = ((count - shown) / 10).max(2);
    (shown + step).min(count)
}

/// Visible string: the first `shown` characters + the caret on even 32-frame blocks while active.
pub fn streaming_visible(text: &str, shown: usize, frame: u32, active: bool) -> String {
    let mut s: String = text.chars().take(shown).collect();
    if active && (frame / CARET_FRAMES).is_multiple_of(2) {
        s.push('▍');
    }
    s
}

struct Live {
    count: Cell<usize>,
    active: Cell<bool>,
    on_complete: RefCell<Rc<dyn Fn()>>,
    timer: RefCell<Option<Timer>>,
}

/// `StreamingText(text, active:, font:, color:, onComplete:)`.
pub fn streaming_text(text: impl Into<String>, active: bool, font: Font, color: Color, on_complete: impl Fn() + 'static) -> View {
    let text: String = text.into();
    let on_complete: Rc<dyn Fn()> = Rc::new(on_complete);
    stateful(move |scope| {
        let count = text.chars().count();
        // `onAppear { if !active { shown = text.count } }`.
        let shown = scope.state(|| if active { 0 } else { count });
        let frame = scope.state(|| 0_u32);
        let done = scope.state(|| false);
        let live = scope.retained(|| Live {
            count: Cell::new(count),
            active: Cell::new(active),
            on_complete: RefCell::new(on_complete.clone()),
            timer: RefCell::new(None),
        });
        live.count.set(count);
        live.active.set(active);
        *live.on_complete.borrow_mut() = on_complete.clone();
        let needs_tick = active || shown.get() < count || !done.get();
        if needs_tick && live.timer.borrow().is_none() {
            let (l, sh, fr, dn) = (Rc::downgrade(&live), shown.clone(), frame.clone(), done.clone());
            let t = Timer::repeating(STREAMING_TICK, move || {
                let Some(l) = l.upgrade() else { return };
                let (count, active) = (l.count.get(), l.active.get());
                // `onChange(of: text)`: a shorter text clamps the reveal.
                let s = sh.get().min(count);
                if !(active || s < count || !dn.get()) {
                    // Nothing left to do: stop ticking (dropping invalidates the NSTimer).
                    let _ = l.timer.borrow_mut().take();
                    return;
                }
                if active {
                    fr.update(|f| *f = f.wrapping_add(1));
                }
                if s < count {
                    sh.set(reveal_step(s, count));
                } else if s != sh.get() {
                    sh.set(s);
                }
                if !active && sh.get() >= count && !dn.get() {
                    dn.set(true);
                    let f = l.on_complete.borrow().clone();
                    f();
                }
            });
            *live.timer.borrow_mut() = Some(t);
        }
        Text::verbatim(streaming_visible(&text, shown.get().min(count), frame.get(), active))
            .font(font.clone())
            .foreground(color)
            .animation(None, shown.get())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reveal_steps_like_swift() {
        assert_eq!(reveal_step(0, 100), 10);
        assert_eq!(reveal_step(95, 100), 97);
        assert_eq!(reveal_step(99, 100), 100);
        assert_eq!(reveal_step(120, 100), 100);
        let (mut s, mut ticks) = (0, 0);
        while s < 1000 {
            s = reveal_step(s, 1000);
            ticks += 1;
        }
        assert!(ticks < 60, "1000 chars reveal in < 1 s at 60 Hz ({ticks} ticks)");
    }

    #[test]
    fn caret_blinks_every_32_frames_while_active() {
        assert_eq!(streaming_visible("Привет", 3, 0, true), "При▍");
        assert_eq!(streaming_visible("Привет", 3, 32, true), "При");
        assert_eq!(streaming_visible("Привет", 3, 64, true), "При▍");
        assert_eq!(streaming_visible("Привет", 6, 0, false), "Привет");
    }
}
