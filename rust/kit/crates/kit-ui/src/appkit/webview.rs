//! `WKWebView` controller as SummaryWebEditor.swift configures it: a user content controller
//! with closure-backed script-message handlers (`sage`), `drawsBackground = false` (KVC, so the
//! page's transparent body shows the app surface underneath), `loadFileURL(_:allowingReadAccessTo:)`,
//! `evaluateJavaScript` with a JSON completion and a `didFinish` navigation callback — plus custom
//! URL schemes (`WKURLSchemeHandler`, Sage's `sageimg://local/<percent-abs-path>`) answered from any
//! thread through a [`SchemeResponder`].

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, ProtocolObject};
use objc2::{define_class, msg_send, AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, Message};
use objc2_foundation::{
    NSData, NSDictionary, NSError, NSHTTPURLResponse, NSObjectNSKeyValueCoding, NSJSONSerialization, NSJSONWritingOptions, NSNumber,
    NSObjectProtocol, NSPoint, NSRect, NSSize, NSString, NSURLRequest, NSURL,
};
use objc2_web_kit::{
    WKNavigation, WKNavigationDelegate, WKScriptMessage, WKScriptMessageHandler, WKURLSchemeHandler, WKURLSchemeTask, WKUserContentController,
    WKWebView, WKWebViewConfiguration,
};

use super::app::mtm;
use crate::env::Env;
use crate::geometry::{Proposal, Size};
use crate::guard::contain;
use crate::native::{NativeCx, NativeSpec, NativeView};
use crate::view::View;

/// A custom-scheme handler: gets the request's absolute URL and a responder to answer with — at
/// once or later from any thread (large reads off the main thread).
pub type SchemeHandlerFn = Rc<dyn Fn(&str, SchemeResponder)>;

#[derive(Clone)]
pub struct WebViewConfig {
    /// `userContentController.add(handler, name:)` names (the default registers `["sage"]`).
    pub message_handlers: Vec<String>,
    /// `false` = `setValue(false, forKey: "drawsBackground")` (the default).
    pub draws_background: bool,
    /// `WKWebView.isInspectable` (Web Inspector; off by default, as in release builds).
    pub inspectable: bool,
    /// `configuration.setURLSchemeHandler(_:forURLScheme:)` per `(scheme, handler)`, e.g.
    /// `("sageimg", …)`. Schemes WebKit handles itself (`http`, `file`, …) and duplicates panic.
    pub scheme_handlers: Vec<(String, SchemeHandlerFn)>,
}

impl std::fmt::Debug for WebViewConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WebViewConfig")
            .field("message_handlers", &self.message_handlers)
            .field("draws_background", &self.draws_background)
            .field("inspectable", &self.inspectable)
            .field("scheme_handlers", &self.scheme_handlers.iter().map(|(s, _)| s.as_str()).collect::<Vec<_>>())
            .finish()
    }
}

impl Default for WebViewConfig {
    fn default() -> Self {
        WebViewConfig { message_handlers: vec!["sage".into()], draws_background: false, inspectable: false, scheme_handlers: Vec::new() }
    }
}

/// `NSURLErrorCancelled`: what a responder dropped without an answer fails its task with.
pub const SCHEME_ERROR_UNANSWERED: i64 = -999;

/// Answers one `WKURLSchemeTask`. `Send`: move it to a worker and answer there; the WebKit calls
/// hop to the main thread (directly when already on it). Answering a task WebKit has stopped
/// (`webView:stopURLSchemeTask:` — navigation, `fetch` abort, web view gone) is a no-op. Dropping
/// it unanswered fails the task with [`SCHEME_ERROR_UNANSWERED`], so a page never hangs.
pub struct SchemeResponder {
    id: u64,
    stopped: Arc<AtomicBool>,
    answered: bool,
}

enum SchemeAnswer {
    Data { mime: String, body: Vec<u8> },
    Fail(i64),
}

impl SchemeResponder {
    /// Sage 1.1.0's success path — `didReceive(response)`, `didReceive(bytes)`, `didFinish()` — with
    /// an HTTP 200 response carrying `Content-Type: mime` + `Content-Length` (1.1.0 used a plain
    /// `URLResponse(mimeType:)`: same MIME for WebKit, but `fetch` saw no headers). `bytes` are not copied.
    pub fn respond(mut self, mime: &str, bytes: Vec<u8>) {
        self.answered = true;
        finish_task(self.id, SchemeAnswer::Data { mime: mime.to_owned(), body: bytes });
    }

    /// `didFailWithError(NSError(domain: <scheme>, code: code))` — 1.1.0 answers a missing or
    /// unreadable file with 404: `<img>` fires `error`, `fetch` rejects.
    pub fn fail(mut self, code: i64) {
        self.answered = true;
        finish_task(self.id, SchemeAnswer::Fail(code));
    }

    /// WebKit stopped the task: skip the work (any thread).
    pub fn is_cancelled(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
    }
}

impl Drop for SchemeResponder {
    fn drop(&mut self) {
        if !self.answered {
            finish_task(self.id, SchemeAnswer::Fail(SCHEME_ERROR_UNANSWERED));
        }
    }
}

/// A started, unanswered task (main thread only).
struct PendingTask {
    task: Retained<ProtocolObject<dyn WKURLSchemeTask>>,
    scheme: String,
    stopped: Arc<AtomicBool>,
}

thread_local! {
    /// Keyed by responder id; removed when answered or stopped, so a task is touched at most once
    /// and never after `stopURLSchemeTask` (WebKit raises on that).
    static SCHEME_TASKS: RefCell<HashMap<u64, PendingTask>> = RefCell::new(HashMap::new());
}

static NEXT_TASK_ID: AtomicU64 = AtomicU64::new(1);

fn finish_task(id: u64, answer: SchemeAnswer) {
    if MainThreadMarker::new().is_some() {
        complete_on_main(id, answer);
    } else {
        dispatch2::DispatchQueue::main().exec_async(move || {
            contain("SchemeResponder answer", || complete_on_main(id, answer));
        });
    }
}

fn complete_on_main(id: u64, answer: SchemeAnswer) {
    let Some(p) = SCHEME_TASKS.with(|t| t.borrow_mut().remove(&id)) else { return };
    if p.stopped.load(Ordering::Acquire) {
        return;
    }
    // SAFETY: a started, not yet answered or stopped task; WebKit calls on the main thread.
    unsafe {
        match answer {
            SchemeAnswer::Data { mime, body } => {
                let Some(url) = p.task.request().URL() else {
                    return fail_task(&p, -1);
                };
                // 200 + `Content-Type`/`Content-Length`: WebKit takes the MIME type from it like from
                // 1.1.0's plain `URLResponse(mimeType:)`, and `fetch` also sees the headers
                // (`blob.type`, `headers.get('content-type')`).
                let keys = [NSString::from_str("Content-Type"), NSString::from_str("Content-Length")];
                let values = [NSString::from_str(&mime), NSString::from_str(&body.len().to_string())];
                let headers = NSDictionary::from_slices(&[&*keys[0], &*keys[1]], &[&*values[0], &*values[1]]);
                let http = NSHTTPURLResponse::initWithURL_statusCode_HTTPVersion_headerFields(
                    NSHTTPURLResponse::alloc(),
                    &url,
                    200,
                    Some(&NSString::from_str("HTTP/1.1")),
                    Some(&headers),
                );
                let Some(http) = http else {
                    return fail_task(&p, -1);
                };
                p.task.didReceiveResponse(&http);
                p.task.didReceiveData(&NSData::from_vec(body));
                p.task.didFinish();
            }
            SchemeAnswer::Fail(code) => fail_task(&p, code),
        }
    }
}

fn fail_task(p: &PendingTask, code: i64) {
    // SAFETY: plain NSError construction; the task is live (see `complete_on_main`).
    unsafe {
        let err = NSError::errorWithDomain_code_userInfo(&NSString::from_str(&p.scheme), code as isize, None);
        p.task.didFailWithError(&err);
    }
}

pub struct SchemeHandlerIvars {
    scheme: String,
    f: SchemeHandlerFn,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "KitUISchemeHandler"]
    #[ivars = SchemeHandlerIvars]
    struct SchemeHandler;

    unsafe impl NSObjectProtocol for SchemeHandler {}

    unsafe impl WKURLSchemeHandler for SchemeHandler {
        #[unsafe(method(webView:startURLSchemeTask:))]
        fn start_task(&self, _wv: &WKWebView, task: &ProtocolObject<dyn WKURLSchemeTask>) {
            // SAFETY: WebKit hands a live task on the main thread.
            let url = unsafe { task.request().URL() }.and_then(|u| u.absoluteString()).map(|s| s.to_string()).unwrap_or_default();
            let id = NEXT_TASK_ID.fetch_add(1, Ordering::Relaxed);
            let stopped = Arc::new(AtomicBool::new(false));
            let pending = PendingTask { task: task.retain(), scheme: self.ivars().scheme.clone(), stopped: stopped.clone() };
            SCHEME_TASKS.with(|t| t.borrow_mut().insert(id, pending));
            let responder = SchemeResponder { id, stopped, answered: false };
            let f = self.ivars().f.clone();
            // A panicking handler drops the responder while unwinding: the task fails, never hangs.
            contain("SchemeHandler.webView:startURLSchemeTask:", move || f(&url, responder));
        }

        #[unsafe(method(webView:stopURLSchemeTask:))]
        fn stop_task(&self, _wv: &WKWebView, task: &ProtocolObject<dyn WKURLSchemeTask>) {
            let ptr = task as *const ProtocolObject<dyn WKURLSchemeTask>;
            SCHEME_TASKS.with(|t| {
                t.borrow_mut().retain(|_, p| {
                    let same = std::ptr::eq(&*p.task, ptr);
                    if same {
                        p.stopped.store(true, Ordering::Release);
                    }
                    !same
                })
            });
        }
    }
);

impl SchemeHandler {
    fn new(scheme: &str, f: SchemeHandlerFn) -> Retained<SchemeHandler> {
        let this = SchemeHandler::alloc(mtm()).set_ivars(SchemeHandlerIvars { scheme: scheme.to_owned(), f });
        // SAFETY: NSObject's designated initializer.
        unsafe { msg_send![super(this), init] }
    }
}

type MessageFn = Box<dyn Fn(&str, serde_json::Value)>;

struct Callbacks {
    on_message: MessageFn,
    on_did_finish: RefCell<Option<Rc<dyn Fn()>>>,
}

pub struct CoordinatorIvars {
    cb: Rc<Callbacks>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "KitUIWebCoordinator"]
    #[ivars = CoordinatorIvars]
    struct Coordinator;

    unsafe impl NSObjectProtocol for Coordinator {}

    unsafe impl WKScriptMessageHandler for Coordinator {
        #[unsafe(method(userContentController:didReceiveScriptMessage:))]
        fn did_receive(&self, _ucc: &WKUserContentController, message: &WKScriptMessage) {
            contain("WebCoordinator.didReceiveScriptMessage", || {
                // SAFETY: valid message delivered on the main thread.
                let (name, body) = unsafe { (message.name(), message.body()) };
                let value = to_json(&body).unwrap_or(serde_json::Value::Null);
                let cb = self.ivars().cb.clone();
                (cb.on_message)(&name.to_string(), value);
            });
        }
    }

    unsafe impl WKNavigationDelegate for Coordinator {
        #[unsafe(method(webView:didFinishNavigation:))]
        fn did_finish(&self, _wv: &WKWebView, _nav: Option<&WKNavigation>) {
            // Clone the callback out: it may replace itself or reload the page.
            let f = self.ivars().cb.on_did_finish.try_borrow().ok().and_then(|f| f.clone());
            if let Some(f) = f {
                contain("WebCoordinator.didFinishNavigation", || f());
            }
        }
    }
);

/// Converts a Foundation property-list object (what WebKit hands out) to JSON.
fn to_json(obj: &AnyObject) -> Option<serde_json::Value> {
    // SAFETY: NSJSONSerialization accepts any object; validity is checked first.
    let data: Retained<NSData> = unsafe {
        if !NSJSONSerialization::isValidJSONObject(obj) {
            // Top-level strings/numbers/null are fragments.
            if let Ok(s) = obj.downcast_ref::<NSString>().ok_or(()) {
                return Some(serde_json::Value::String(s.to_string()));
            }
            if let Some(n) = obj.downcast_ref::<NSNumber>() {
                let d = n.doubleValue();
                return Some(if d.fract() == 0.0 && d.abs() < 9.0e15 {
                    serde_json::Value::from(d as i64)
                } else {
                    serde_json::Value::from(d)
                });
            }
            return None;
        }
        NSJSONSerialization::dataWithJSONObject_options_error(obj, NSJSONWritingOptions::FragmentsAllowed).ok()?
    };
    serde_json::from_slice(&data.to_vec()).ok()
}

/// JS string literal for `s`, byte-identical to Swift's `jsString` (`JSONSerialization` of
/// `[s]` minus the brackets, which also escapes `/` as `\/`).
pub fn js_string(s: &str) -> String {
    serde_json::Value::String(s.to_owned()).to_string().replace('/', "\\/")
}

pub struct WebViewController {
    web: Retained<WKWebView>,
    coordinator: Retained<Coordinator>,
    handlers: Vec<String>,
}

pub type JsCompletion = Box<dyn FnOnce(Result<serde_json::Value, String>)>;

/// JavaScript source as an immutable `NSString`, built on any thread and handed to the main thread
/// for [`WebViewController::evaluate_prepared`].
pub struct PreparedJs(Retained<NSString>);

// SAFETY: the wrapped string is an immutable `NSString` created by `NSString::from_str` and never
// mutated; Foundation documents immutable strings as safe to use from any thread.
unsafe impl Send for PreparedJs {}

impl PreparedJs {
    /// Converts `js` (UTF-8 → NSString copy) on the calling thread.
    pub fn new(js: &str) -> PreparedJs {
        PreparedJs(NSString::from_str(js))
    }

    /// Length in UTF-16 code units.
    pub fn len_utf16(&self) -> usize {
        self.0.length()
    }
}

impl WebViewController {
    pub fn new(cfg: WebViewConfig, on_message: impl Fn(&str, serde_json::Value) + 'static) -> WebViewController {
        let mtm = mtm();
        let cb = Rc::new(Callbacks { on_message: Box::new(on_message), on_did_finish: RefCell::new(None) });
        let coordinator = Coordinator::alloc(mtm).set_ivars(CoordinatorIvars { cb });
        // SAFETY: NSObject's designated initializer.
        let coordinator: Retained<Coordinator> = unsafe { msg_send![super(coordinator), init] };
        // SAFETY: plain WebKit configuration calls on the main thread.
        let web = unsafe {
            let config = WKWebViewConfiguration::new(mtm);
            let ucc = config.userContentController();
            for name in &cfg.message_handlers {
                ucc.addScriptMessageHandler_name(ProtocolObject::from_ref(&*coordinator), &NSString::from_str(name));
            }
            let mut seen: Vec<&str> = Vec::new();
            for (scheme, f) in &cfg.scheme_handlers {
                // WebKit raises NSInvalidArgumentException (an abort here) for both.
                assert!(!WKWebView::handlesURLScheme(&NSString::from_str(scheme), mtm), "WebKit handles the `{scheme}` scheme itself");
                assert!(!seen.contains(&scheme.as_str()), "scheme `{scheme}` registered twice");
                seen.push(scheme);
                let handler = SchemeHandler::new(scheme, f.clone());
                config.setURLSchemeHandler_forURLScheme(Some(ProtocolObject::from_ref(&*handler)), &NSString::from_str(scheme));
            }
            let rect = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(100.0, 100.0));
            let web = WKWebView::initWithFrame_configuration(WKWebView::alloc(mtm), rect, &config);
            web.setNavigationDelegate(Some(ProtocolObject::from_ref(&*coordinator)));
            if !cfg.draws_background {
                web.setValue_forKey(Some(&NSNumber::new_bool(false)), &NSString::from_str("drawsBackground"));
            }
            web.setInspectable(cfg.inspectable);
            web
        };
        WebViewController { web, coordinator, handlers: cfg.message_handlers }
    }

    /// `loadFileURL(index, allowingReadAccessTo: dir)`.
    pub fn load_file_url(&self, index: &Path, read_access: &Path) {
        let url = NSURL::fileURLWithPath(&NSString::from_str(&index.to_string_lossy()));
        let dir = NSURL::fileURLWithPath(&NSString::from_str(&read_access.to_string_lossy()));
        // SAFETY: valid file URLs.
        unsafe { self.web.loadFileURL_allowingReadAccessToURL(&url, &dir) };
    }

    /// `load(URLRequest(url:))` — e.g. a page served by one of the `scheme_handlers`
    /// (`fetch` from it to the same scheme is same-origin). Invalid URLs are ignored.
    pub fn load_url(&self, url: &str) {
        let Some(url) = NSURL::URLWithString(&NSString::from_str(url)) else { return };
        let request = NSURLRequest::requestWithURL(&url);
        // SAFETY: valid request on the main thread; the navigation is not needed.
        let _ = unsafe { self.web.loadRequest(&request) };
    }

    /// `evaluateJavaScript(js) { result, error in … }`; the result is converted to JSON
    /// (`undefined` → `Null`), errors to their description.
    pub fn evaluate_js(&self, js: &str, completion: Option<JsCompletion>) {
        self.evaluate_ns(&NSString::from_str(js), completion);
    }

    /// [`WebViewController::evaluate_js`] with the source already converted on another thread
    /// ([`PreparedJs::new`]): multi-MB editor pushes (`sageSetDoc(...)`) skip the UTF-8 → NSString
    /// copy on the main thread.
    pub fn evaluate_prepared(&self, js: &PreparedJs, completion: Option<JsCompletion>) {
        self.evaluate_ns(&js.0, completion);
    }

    fn evaluate_ns(&self, js: &NSString, completion: Option<JsCompletion>) {
        let Some(done) = completion else {
            // SAFETY: nil completion is allowed.
            unsafe { self.web.evaluateJavaScript_completionHandler(js, None) };
            return;
        };
        let done = RefCell::new(Some(done));
        let block = RcBlock::new(move |res: *mut AnyObject, err: *mut NSError| {
            let done = done.borrow_mut().take();
            let Some(done) = done else { return };
            // SAFETY: WebKit passes nil or valid objects.
            let out = match unsafe { (err.as_ref(), res.as_ref()) } {
                (Some(e), _) => Err(e.localizedDescription().to_string()),
                (None, Some(r)) => Ok(to_json(r).unwrap_or(serde_json::Value::Null)),
                (None, None) => Ok(serde_json::Value::Null),
            };
            contain("WebViewController.evaluate_js completion", || done(out));
        });
        // SAFETY: block signature matches `void (^)(id, NSError *)`.
        unsafe { self.web.evaluateJavaScript_completionHandler(js, Some(&block)) };
    }

    /// `webView(_:didFinish:)`.
    pub fn on_did_finish(&self, f: impl Fn() + 'static) {
        *self.coordinator.ivars().cb.on_did_finish.borrow_mut() = Some(Rc::new(f));
    }

    /// Makes the web view first responder (`sageFocus` needs the view focused first) — only when
    /// its window is already key (focusing in a background window activates the app). Returns
    /// whether focus was applied; callers retry after the window becomes key.
    pub fn focus(&self) -> bool {
        match self.web.window() {
            Some(w) if w.isKeyWindow() => w.makeFirstResponder(Some(&self.web)),
            _ => false,
        }
    }

    pub fn ns_view(&self) -> &WKWebView {
        &self.web
    }
}

impl Drop for WebViewController {
    fn drop(&mut self) {
        // SAFETY: removing handlers we added; breaks the controller → coordinator retain.
        unsafe {
            let ucc = self.web.configuration().userContentController();
            for name in &self.handlers {
                ucc.removeScriptMessageHandlerForName(&NSString::from_str(name));
            }
            self.web.setNavigationDelegate(None);
        }
    }
}

struct WebViewHostSpec {
    web: Retained<WKWebView>,
}

impl NativeSpec for WebViewHostSpec {
    fn kind(&self) -> &'static str {
        "kit.webview"
    }
    fn make(&self, _cx: &NativeCx) -> Retained<objc2_app_kit::NSView> {
        Retained::into_super(self.web.clone())
    }
    fn update(&self, _view: &objc2_app_kit::NSView, _cx: &NativeCx) {}
    /// Fills the proposal (NSViewRepresentable without intrinsic size); 10 pt when unspecified.
    fn size_that_fits(&self, p: Proposal, _env: &Env) -> Size {
        Size::new(p.width.filter(|w| w.is_finite()).unwrap_or(10.0), p.height.filter(|h| h.is_finite()).unwrap_or(10.0))
    }
}

/// Places a controller's web view in the kit-ui tree (`SummaryWebEditor`'s representable).
pub struct WebViewHost;

impl WebViewHost {
    #[allow(clippy::new_ret_no_self)]
    pub fn new(controller: &WebViewController) -> View {
        NativeView::new(Rc::new(WebViewHostSpec { web: controller.web.clone() }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn js_string_escapes_like_json() {
        assert_eq!(js_string("a\"b\n"), "\"a\\\"b\\n\"");
        assert_eq!(js_string("Привет"), "\"Привет\"");
        assert_eq!(js_string("a/b"), "\"a\\/b\"");
    }
}
