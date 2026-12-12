//! `ScrollView` → `NSScrollView` (native elastic scrolling). The document is a nested kit-ui
//! surface managed by the host (`host::ScrollMount`).

use objc2::rc::Retained;
use objc2::{define_class, msg_send, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{NSEvent, NSResponder, NSScrollElasticity, NSScrollView, NSScrollerStyle, NSView};
use objc2_foundation::{NSPoint, NSRect, NSSize};

use crate::env::Env;
use crate::geometry::{Axis, Proposal, Size};
use crate::native::{NativeCx, NativeSpec};

/// Placeholder spec identifying scroll views in the native mount table.
pub(crate) struct ScrollMarker;

impl NativeSpec for ScrollMarker {
    fn kind(&self) -> &'static str {
        "kit.scroll"
    }
    fn make(&self, _cx: &NativeCx) -> Retained<NSView> {
        Retained::into_super(make_scroll_view(Axis::Vertical, true))
    }
    fn update(&self, _view: &NSView, _cx: &NativeCx) {}
    fn size_that_fits(&self, p: Proposal, _env: &Env) -> Size {
        p.replacing_unspecified(Size::new(10.0, 10.0))
    }
}

define_class!(
    /// Horizontal `ScrollView` (code block, wide table): vertical wheel / trackpad scrolling goes
    /// to the enclosing scroll view, like SwiftUI — a plain `NSScrollView` swallows it and stops
    /// the vertical transcript dead under the pointer. Along its axis it scrolls itself through
    /// `NSScrollView`'s own (responsive) path: the override only routes, so the class declares
    /// itself compatible with responsive scrolling.
    #[unsafe(super(NSScrollView, NSView, NSResponder))]
    #[thread_kind = MainThreadOnly]
    #[name = "KitUIHScrollView"]
    struct HScrollView;

    impl HScrollView {
        #[unsafe(method(isCompatibleWithResponsiveScrolling))]
        fn responsive() -> bool {
            true
        }

        #[unsafe(method(scrollWheel:))]
        fn scroll_wheel(&self, e: &NSEvent) {
            if e.scrollingDeltaY().abs() > e.scrollingDeltaX().abs()
                && let Some(next) = unsafe { self.nextResponder() }
            {
                next.scrollWheel(e);
            } else {
                let _: () = unsafe { msg_send![super(self), scrollWheel: e] };
            }
        }
    }
);

/// An `NSScrollView` configured like SwiftUI's `ScrollView` on macOS: transparent, overlay
/// scrollers (hidden when `shows_indicators == false`), elasticity only along the scroll axis;
/// horizontal ones pass vertical scrolling on ([`HScrollView`]).
pub(crate) fn make_scroll_view(axis: Axis, shows_indicators: bool) -> Retained<NSScrollView> {
    let mtm = MainThreadMarker::new().expect("main thread");
    let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(10.0, 10.0));
    let sv = match axis {
        Axis::Vertical => NSScrollView::initWithFrame(NSScrollView::alloc(mtm), frame),
        Axis::Horizontal => {
            let this = HScrollView::alloc(mtm).set_ivars(());
            let h: Retained<HScrollView> = unsafe { msg_send![super(this), initWithFrame: frame] };
            Retained::into_super(h)
        }
    };
    configure_scroll_view(&sv, axis, shows_indicators, true);
    sv
}

pub(crate) fn configure_scroll_view(sv: &NSScrollView, axis: Axis, shows_indicators: bool, bounce: bool) {
    sv.setDrawsBackground(false);
    sv.contentView().setDrawsBackground(false);
    sv.setWantsLayer(true);
    sv.setScrollerStyle(NSScrollerStyle::Overlay);
    sv.setAutohidesScrollers(true);
    let vertical = axis == Axis::Vertical;
    sv.setHasVerticalScroller(vertical && shows_indicators);
    sv.setHasHorizontalScroller(!vertical && shows_indicators);
    sv.setVerticalScrollElasticity(if bounce && vertical { NSScrollElasticity::Allowed } else { NSScrollElasticity::None });
    sv.setHorizontalScrollElasticity(if bounce && !vertical { NSScrollElasticity::Allowed } else { NSScrollElasticity::None });
    sv.contentView().setPostsBoundsChangedNotifications(true);
}
