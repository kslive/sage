# kit-platform — API

macOS services shared by all kit crates and apps (ported from ember-platform, Ember 2.0). No workspace
dependencies, no cargo features: the app installs its identity at startup (`identity::install`).
All functions are safe wrappers; anything blocking says so. Swift sources cited in doc comments.

## identity (installed once at startup; replaces Ember's compile-time flavor)
```rust
pub struct AppIdentity { bundle_id, app_name, executable, dir_name, log_subsystem,
    defaults_suite_env /*e.g. "SAGE_DEFAULTS_SUITE"*/, protected_domains: &'static [&'static str],
    temp_prefix /*"$TMPDIR/<prefix>-dl-<UUID>"*/, is_dev: bool }   // all &'static str
pub fn install(id: &'static AppIdentity);   // first statement of main; same id again = no-op, another id panics
pub fn get() -> &'static AppIdentity;       // panics when not installed
pub fn try_get() -> Option<&'static AppIdentity>;
pub fn install_for_tests() -> &'static AppIdentity; // installs TEST_IDENTITY unless one is installed; idempotent
pub const TEST_IDENTITY: AppIdentity;       // dev.kslive.kit.tests, dir "Kit Tests", suite env KIT_DEFAULTS_SUITE, prefix "kit"
```
App-specific values used by a single crate (secret salt, updater repo/keys, model roots, URL scheme, login-item
policy) are NOT here: the app passes them to that crate's config.

## paths (NSFileManager; root = identity().dir_name)
`app_support()` (created on access), `caches()`, `models_root()` (= app_support/models), `pending_update_dir()`,
`documents()`, `app_support_base()`, `caches_base()`, `dir_size(&Path) -> u64`.
Any identity, read-only, never created: `app_support_of(&AppIdentity)`, `caches_of(&AppIdentity)`.

## main_thread
```rust
pub fn run_on_main(f: impl FnOnce() + Send + 'static);                 // DispatchQueue.main.async
pub fn run_on_main_after(d: Duration, f: impl FnOnce() + Send + 'static); // asyncAfter
pub fn run_on_main_sync<R: Send>(f: impl FnOnce() -> R + Send) -> R;   // direct call if already on main
pub fn is_main_thread() -> bool;
```

## prefs (UserDefaults, exact CF types; missing ≠ false)
Free functions on the identity's domain: `contains, remove, bool/set_bool, string/set_string, f64/set_f64,
i64/set_i64, date/set_date (SystemTime ↔ CFDate), data/set_data, strings/set_strings`.
- `bool(k)` = Swift `object(forKey:) as? Bool` (NSNumber 0/1 → Some, strings → None).
- `string(k)` = `string(forKey:)` (a stored number comes back as its string).
- `f64/i64` = None if absent, else `double(forKey:)` / `integer(forKey:)`.
- `date(k)` = `object(forKey:) as? Date`.
- Writes: Bool→CFBoolean, String→CFString, f64→CFNumber(double), i64→CFNumber(SInt64), Date→CFDate.
Domain: `standardUserDefaults` when running inside the identity's bundle, else suite `<bundle_id>`.
Env `<identity.defaults_suite_env>=<scratch suite>` redirects it (tests, live QA). Writes to any of
`identity.protected_domains` panic (`prefs::is_protected(domain)`), and the env var may not name one.
**Tests**: `prefs::Defaults::suite("dev.kslive.kit.<crate>-tests")` or `identity::install_for_tests()`.
```rust
pub struct Defaults; impl Defaults { pub fn suite(name) -> Option<Defaults>; pub fn domain(&self) -> &str;
  /* same getters/setters as methods */ pub fn synchronize(&self) -> bool;
  pub fn copy_value_from(&self, src: &Defaults, key) -> bool; }
pub fn standard() -> &'static Defaults;
pub fn persistent_domain_keys(domain: &str) -> Vec<String>;   // read-only listing
pub fn is_protected(domain: &str) -> bool;
```

## http (NSURLSession; blocking — never on the main thread, debug-asserted)
```rust
#[derive(Default)] pub enum Redirects { Follow /*default*/, RelativeOnly /*swift-transformers*/, None }
#[derive(Default)] pub struct Request { pub url: String, pub method: String /*"" = GET*/,
    pub headers: Vec<(String,String)>, pub body: Option<Vec<u8>>, pub timeout: Option<Duration>,
    pub redirect: Redirects, pub ephemeral: bool /*URLSessionConfiguration.ephemeral; timeout also
    sets timeoutIntervalForRequest+Resource (DeepSeekClient)*/ }
impl Request { pub fn get(url) -> Self }
pub struct Response { pub status: u16, pub headers: Vec<(String,String)>, pub body: Vec<u8>, pub url: String /*final*/ }
impl Response { pub fn header(&self, name) -> Option<&str> /*case-insensitive*/; pub fn is_success(&self) -> bool }
pub enum HttpError { Status(u16), Cancelled, Network { code: i64 /*NSURLError*/, message: String }, Io(String), Url(String) }
#[derive(Clone, Default)] pub struct CancelToken; impl CancelToken { new, cancel, is_cancelled }

pub fn send(req: Request) -> Result<Response, HttpError>;            // any status is Ok (URLSession.data(for:))
pub fn send_cancellable(req: Request, cancel: &CancelToken) -> Result<Response, HttpError>;
pub fn download(url, headers: &[(String,String)], progress: &(dyn Fn(u64, Option<u64>) + Sync),
                cancel: &CancelToken) -> Result<PathBuf, HttpError>; // non-2xx → Err(Status); 206 ok
pub fn download_any_status(..same..) -> Result<(PathBuf, u16), HttpError>;
pub fn download_append(url, headers, dest: &Path, timeout: Option<Duration>, progress, cancel)
    -> Result<u16, HttpError>;   // resumable: appends chunks to dest; non-2xx → Err before writing
pub fn stream_lines(req: Request, cancel: &CancelToken) -> Result<LineStream, HttpError>;
pub struct LineStream { pub status: u16, pub headers: Vec<(String,String)> }  // + header(name)
impl Iterator for LineStream { type Item = Result<String, HttpError>; }       // AsyncLineSequence rules
```
Downloads: `URLSessionDownloadTask`, progress = `(totalBytesWritten, totalBytesExpectedToWrite>0)` per
chunk on the calling thread, redirects followed, file moved to `$TMPDIR/<identity.temp_prefix>-dl-<UUID>` (caller owns it).
Line splitting: LF, CR, CRLF, VT, FF, NEL, LS, PS; empty lines skipped; trailing partial line yielded.
Each call uses its own session (default config = shared URL cache of the bundle id) and invalidates it.

## hw
`platform_uuid() -> Option<String>` (IOPlatformUUID exactly as SecretStore.swift; `None` on failure — the caller
substitutes its literal fallback, Ember "ember-no-ioreg", Sage "sage-no-ioreg"), `physical_memory() -> u64`, `thermal_state() -> ThermalState { Nominal, Fair, Serious, Critical }`,
`is_apple_silicon()` (machine, `hw.optional.arm64`; true under Rosetta too), `with_apple_silicon(bool, f)` (per-thread override for tests).

## memory
`footprint() -> u64` (own `phys_footprint`, what Activity Monitor shows; under macOS 26 xzone malloc freed heap stays in it
until memory pressure — `malloc_zone_pressure_relief` releases nothing — so it is the heap's high-water mark).

## log (os_log; subsystem = identity::get().log_subsystem, `log::UNINSTALLED_SUBSYSTEM` before install)
`Logger::new(category)`; `.notice/.info/.debug/.warning/.error/.fault(&str)` (public), `.error_private`,
`.log(Level, msg, public)`. Categories in 1.7.1: pipeline, live, audio, mic, calldetect, launch.

## keychain (legacy migration only)
`generic_password(service, account) -> Result<Option<Vec<u8>>, i32 /*OSStatus*/>`,
`delete_generic_password(service, account) -> i32`, `add_generic_password(service, account, data) -> i32` (tests).

## notify (UNUserNotificationCenter; no-ops when the process has no bundle id)
`request_authorization(done: Fn(bool)+Send+Sync)` ([.alert,.sound]), `authorization_status(done: Fn(AuthStatus))`
(`AuthStatus { NotDetermined, Denied, Authorized, Provisional, Ephemeral }`), `post(title, body)` (default sound,
id = new UUID, immediate), `install_foreground_presentation()` (delegate: willPresent → [.banner,.sound,.list]).
Callbacks run on arbitrary threads.

## login_item (LaunchAtLogin.swift)
`is_enabled()`, `needs_approval()`, `set_enabled(on) -> bool /*actual state*/`, `open_system_settings()`.

## workspace
`open_url(&str) -> bool`, `open_file(&Path) -> bool`, `reveal(&[PathBuf])` (activateFileViewerSelecting),
`url_for_application(bundle_id)`, `url_for_application_to_open(url)`, `open_application(&Path)`,
`bundle_id_for_pid(i32) -> Option<String>`, `main_bundle_id()`, `main_bundle_path()`,
`main_bundle_info_string(key)` (e.g. CFBundleShortVersionString),
`url_with_query(scheme, host, &[(k, v)]) -> Option<String>` (URLComponents encoding; obsidian://, sage://).

## pasteboard
`set_string(&str) -> bool` (clearContents + setString .string), `string() -> Option<String>`.

## fswatch (Templates folder / export-folder watcher semantics)
```rust
pub struct DirWatcher;  // drop = stop + close fd
impl DirWatcher {
  pub fn new(dir: &Path, debounce: Duration, handler: impl Fn() + Send + 'static) -> Option<Self>; // handler on watcher thread
  pub fn on_main(dir: &Path, debounce: Duration, handler: impl Fn() + 'static, mtm: MainThreadMarker) -> Option<Self>;
}
```
kqueue EVFILT_VNODE NOTE_WRITE on the directory (entries added/removed/renamed, incl. atomic replace);
each event re-arms the debounce (Swift uses 0.3 s); `None` if the dir can't be opened.

## fsevents (recursive tree watcher; Sage vault, VaultWatcher.swift:15-33)
```rust
pub struct Watcher;  // drop = stop + invalidate + drain queue (never drop inside its own handler)
impl Watcher { pub fn start(root: &Path, latency: Duration, handler: impl Fn(Vec<FsEvent>) + Send + 'static) -> io::Result<Watcher>; }
pub struct FsEvent { pub path: PathBuf, pub flags: FsFlags }
pub struct FsFlags { pub created, removed, renamed, modified /*content or inode meta*/, is_dir, must_scan_subdirs /*also dropped/root changed*/: bool }
```
FSEventStream with `UseCFTypes|FileEvents|IgnoreSelf|NoDefer`, since-now, on a private serial dispatch queue (Swift used
the main queue; hop yourself). Batches are coalesced within `latency` (Sage 0.5 s); events caused by this process are
dropped (child processes such as git are reported). Tests: create/rename/delete/nested on a temp dir, burst → one batch,
own writes ignored, drop disconnects the handler.

## format (Format.swift; NSDateFormatter output)
`timecode(f64)`, `duration(f64, lang_raw: "en"|"ru")` (anything else English), `clock(SystemTime, bcp47)`,
`date(SystemTime, pattern, bcp47)`, `date_current_locale(SystemTime, pattern)` (DateFormatter() w/o locale),
`DateGroup { Today, Yesterday, Day(SystemTime /*startOfDay*/) }` + `DateGroup::of(SystemTime)`.
