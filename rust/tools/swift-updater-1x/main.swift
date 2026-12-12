// swift-updater-1x — CLI around the REAL Sage 1.x updater code (WORK.md W19, specs/03 §1).
//
// `build.sh` compiles this file together with the untouched `UpdateModels.swift` / `CoreKit.swift` / OTA part of
// `Services.swift` of a 1.x release tag (module `CoreKit`) and that tag's `UpdateService.swift` with exactly two
// build-time substitutions inside the private `arm(stagedAppPath:relaunch:)` helper:
//   "/Applications/\(CoreKit.appName).app"  →  Rehearsal1x.applicationsDir + "/\(CoreKit.appName).app"
//   "/usr/bin/open \"\(dst)\""              →  "\"\(Rehearsal1x.opener)\" \"\(dst)\""
// Everything else (feed decode, version pick, checksum rule, sidecar fallback, download, verify, ditto staging,
// quarantine strip, swap script, pending-on-quit) runs as shipped to 1.x users.
//
// Redirections done here, without touching the 1.x code:
//   * feed: `URLSession.shared` requests to api.github.com are answered from `--feed <json>` by `FeedProtocol`;
//     every other non-loopback request through the shared session is refused (no real network);
//   * staging (`~/Library/Application Support/Sage/PendingUpdate`): `CFFIXED_USER_HOME` must point at a temp home;
//   * zip/sidecar downloads: the feed's `browser_download_url`s must be loopback (checked before downloading);
//   * pending keys: an in-memory `UserDefaults` subclass (nothing reaches cfprefsd).
//
// Commands (JSON on stdout):
//   decode   --feed <json> --current <ver> [--channel stable|beta]   UpdateLogic.decodeGitHubReleases + pickUpdate
//   sha      --file <text>                                            UpdateLogic.sha256(fromNotes:)
//   compare  <a> <b>                                                  UpdateLogic.compareVersions
//   rehearse --feed <json> --current <ver> --mode quit|restart       full UpdaterViewModel-equivalent flow
//            env: SAGE_1X_APPLICATIONS, SAGE_1X_OPENER, CFFIXED_USER_HOME (all inside a temp `*.noindex` dir)
// `rehearse` exit codes: 0 armed (swap helper waits for this pid), 10 no update offered, 11 checksumMismatch,
// 12 noAppInArchive, 13 installFailed, 14 badResponse, 15 decode error, 16 download incomplete, 17 other error,
// 18 picked a non-loopback (recorded GitHub) release — not downloaded, 70 unsafe environment (refused before any I/O).

import CoreKit
import Foundation

// MARK: - output helpers

func emit(_ object: [String: Any]) {
    let data = (try? JSONSerialization.data(withJSONObject: object, options: [.sortedKeys])) ?? Data("{}".utf8)
    FileHandle.standardOutput.write(data)
    FileHandle.standardOutput.write(Data("\n".utf8))
}

func die(_ message: String, code: Int32 = 70) -> Never {
    FileHandle.standardError.write(Data("swift-updater-1x: \(message)\n".utf8))
    exit(code)
}

func releaseJSON(_ r: UpdateRelease?) -> Any {
    guard let r else { return NSNull() }
    return [
        "version": r.version,
        "sha256": r.sha256 ?? NSNull(),
        "sha256AssetURL": r.sha256AssetURL?.absoluteString ?? NSNull(),
        "downloadURL": r.downloadURL.absoluteString,
        "sizeBytes": r.sizeBytes,
        "isPrerelease": r.isPrerelease,
        "publishedAt": r.publishedAt.map { ISO8601DateFormatter().string(from: $0) } ?? NSNull(),
    ] as [String: Any]
}

// MARK: - argument parsing

var argv = Array(CommandLine.arguments.dropFirst())
guard let command = argv.first else { die("usage: swift-updater-1x decode|sha|compare|rehearse …", code: 2) }
argv.removeFirst()

func option(_ name: String) -> String? {
    guard let i = argv.firstIndex(of: name), i + 1 < argv.count else { return nil }
    return argv[i + 1]
}

func requiredOption(_ name: String) -> String {
    guard let v = option(name) else { die("missing \(name)", code: 2) }
    return v
}

func channel() -> UpdateChannel {
    switch option("--channel") ?? "stable" {
    case "stable": return .stable
    case "beta": return .beta
    default: die("--channel must be stable or beta", code: 2)
    }
}

func readFile(_ path: String) -> Data {
    guard let d = FileManager.default.contents(atPath: path) else { die("cannot read \(path)", code: 2) }
    return d
}

// MARK: - safety: the rehearsal may only touch temp `*.noindex` trees

let realHome: String = {
    guard let pw = getpwuid(getuid()), let dir = pw.pointee.pw_dir else { die("no passwd home") }
    return resolved(String(cString: dir))
}()

/// `realpath(3)`: keeps `/private/…` (Foundation's `resolvingSymlinksInPath` strips it).
func resolved(_ path: String) -> String {
    guard let p = realpath(path, nil) else { return URL(fileURLWithPath: path).standardizedFileURL.path }
    defer { free(p) }
    return String(cString: p)
}

/// Allowed only below the system temp roots or the lab dir, and below a `*.noindex` component (Spotlight hygiene).
func isSafeTempPath(_ path: String) -> Bool {
    let r = resolved(path)
    let roots = ["/private/tmp/", "/private/var/folders/", realHome + "/sage-rs-lab/"]
    guard roots.contains(where: { r.hasPrefix($0) }) else { return false }
    return r.split(separator: "/").contains { $0.hasSuffix(".noindex") }
}

func requireSafeDir(_ key: String) -> String {
    guard let v = ProcessInfo.processInfo.environment[key], v.hasPrefix("/") else { die("\(key) must be an absolute path") }
    var isDir: ObjCBool = false
    guard FileManager.default.fileExists(atPath: v, isDirectory: &isDir), isDir.boolValue else { die("\(key) is not a directory: \(v)") }
    guard isSafeTempPath(v) else { die("\(key) must live in a temp *.noindex dir, got \(v)") }
    return resolved(v)
}

/// Read by the patched `UpdateService.arm` (see header). Validated eagerly by `rehearse` before any I/O.
enum Rehearsal1x {
    static let applicationsDir: String = requireSafeDir("SAGE_1X_APPLICATIONS")
    static let opener: String = {
        guard let v = ProcessInfo.processInfo.environment["SAGE_1X_OPENER"], v.hasPrefix("/") else {
            die("SAGE_1X_OPENER must be an absolute path")
        }
        guard FileManager.default.isExecutableFile(atPath: v), isSafeTempPath(v) else {
            die("SAGE_1X_OPENER must be an executable inside a temp *.noindex dir, got \(v)")
        }
        return resolved(v)
    }()
}

// MARK: - feed interception (URLSession.shared only — the 1.x feed and sidecar fetches use it)

final class FeedProtocol: URLProtocol {
    private static let lock = NSLock()
    private static var feedData = Data()
    private static var requests: [[String: Any]] = []

    static func install(feed: Data) {
        lock.withLock { feedData = feed }
        URLProtocol.registerClass(FeedProtocol.self)
    }

    static func takeRequests() -> [[String: Any]] {
        lock.withLock { requests }
    }

    override class func canInit(with request: URLRequest) -> Bool {
        guard let host = request.url?.host?.lowercased() else { return false }
        return host != "127.0.0.1" && host != "localhost"
    }

    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }

    override func startLoading() {
        let url = request.url!
        let isFeed = url.host?.lowercased() == "api.github.com" && url.path == "/repos/\(CoreKit.updatesRepo)/releases"
        Self.lock.withLock {
            Self.requests.append([
                "url": url.absoluteString,
                "accept": request.value(forHTTPHeaderField: "Accept") ?? NSNull(),
                "userAgent": request.value(forHTTPHeaderField: "User-Agent") ?? NSNull(),
                "served": isFeed,
            ])
        }
        guard isFeed else {
            client?.urlProtocol(self, didFailWithError: URLError(.notConnectedToInternet))
            return
        }
        let data = Self.lock.withLock { Self.feedData }
        let response = HTTPURLResponse(url: url, statusCode: 200, httpVersion: "HTTP/1.1",
                                       headerFields: ["Content-Type": "application/json; charset=utf-8"])!
        client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
        client?.urlProtocol(self, didLoad: data)
        client?.urlProtocolDidFinishLoading(self)
    }

    override func stopLoading() {}
}

/// Pending-update keys of the 1.x `SettingsStore` live here instead of cfprefsd.
final class MemoryDefaults: UserDefaults {
    private var store: [String: Any] = [:]
    init?(memorySuite: String) { super.init(suiteName: memorySuite) }
    override func object(forKey key: String) -> Any? { store[key] }
    override func string(forKey key: String) -> String? { store[key] as? String }
    override func set(_ value: Any?, forKey key: String) { store[key] = value }
    override func removeObject(forKey key: String) { store[key] = nil }
}

// MARK: - commands

func decodeCommand() {
    let data = readFile(requiredOption("--feed"))
    let current = requiredOption("--current")
    do {
        let releases = try UpdateLogic.decodeGitHubReleases(data)
        let picked = UpdateLogic.pickUpdate(from: releases, current: current, channel: channel())
        emit(["releases": releases.map { releaseJSON($0) }, "picked": releaseJSON(picked)])
    } catch {
        emit(["error": "decode: \(error)"])
        exit(15)
    }
}

func shaCommand() {
    let text = String(decoding: readFile(requiredOption("--file")), as: UTF8.self)
    emit(["sha256": UpdateLogic.sha256(fromNotes: text) ?? NSNull()])
}

func compareCommand() {
    guard argv.count == 2 else { die("usage: compare <a> <b>", code: 2) }
    print(UpdateLogic.compareVersions(argv[0], argv[1]))
}

func isLoopback(_ url: URL?) -> Bool {
    guard let url, url.scheme == "http" || url.scheme == "https" else { return false }
    return url.host == "127.0.0.1" || url.host == "localhost"
}

func exitCode(for error: Error) -> Int32 {
    switch error {
    case UpdateError.checksumMismatch: return 11
    case UpdateError.noAppInArchive: return 12
    case UpdateError.installFailed: return 13
    case UpdateError.badResponse: return 14
    case is DecodingError: return 15
    default: return 17
    }
}

func rehearseCommand() async {
    let feed = readFile(requiredOption("--feed"))
    let current = requiredOption("--current")
    let mode = requiredOption("--mode")
    guard mode == "quit" || mode == "restart" else { die("--mode must be quit or restart", code: 2) }

    // Refuse before any I/O unless every redirected location is a temp tree.
    _ = Rehearsal1x.applicationsDir
    _ = Rehearsal1x.opener
    guard let fixedHome = ProcessInfo.processInfo.environment["CFFIXED_USER_HOME"], isSafeTempPath(fixedHome) else {
        die("CFFIXED_USER_HOME must point at a temp *.noindex home")
    }
    let staging: URL
    do { staging = try UpdateService.stagingDir() } catch { die("stagingDir: \(error)") }
    // stagingDir() created `<home>/Library/Application Support` (create: true); `Sage/PendingUpdate` may not exist yet.
    let support = resolved(staging.deletingLastPathComponent().deletingLastPathComponent().path)
    guard support.hasPrefix(resolved(fixedHome) + "/"), !support.hasPrefix(realHome + "/Library/") else {
        die("1.x staging dir is not redirected: \(staging.path)")
    }
    emit(["event": "env", "applications": Rehearsal1x.applicationsDir, "opener": Rehearsal1x.opener,
          "staging": staging.path, "current": current, "mode": mode])

    FeedProtocol.install(feed: feed)
    let service = UpdateService()
    let defaults = MemoryDefaults(memorySuite: "sage-rs.swift-updater-1x.memory")!
    let fail: (String, Error) -> Never = { stage, error in
        emit(["event": "error", "stage": stage, "error": "\(error)", "requests": FeedProtocol.takeRequests()])
        exit(exitCode(for: error))
    }

    // UpdaterViewModel.check(silent: true) with auto-update on (1.x default) and channel hard-coded .stable.
    let release: UpdateRelease?
    do {
        release = try await service.checkForUpdate(repo: CoreKit.updatesRepo, current: current, channel: .stable)
    } catch { fail("check", error) }
    emit(["event": "check", "picked": releaseJSON(release)])
    guard let release else {
        emit(["event": "upToDate", "requests": FeedProtocol.takeRequests()])
        exit(10)
    }
    guard isLoopback(release.downloadURL), release.sha256AssetURL == nil || isLoopback(release.sha256AssetURL) else {
        // 1.x picked one of the recorded GitHub releases (e.g. 1.0.3 → 1.1.0 when the candidate is a prerelease).
        // The rehearsal never downloads from the real network.
        emit(["event": "foreignRelease", "requests": FeedProtocol.takeRequests()])
        exit(18)
    }

    // UpdaterViewModel.downloadAndInstall.
    var zip: URL?
    var progressEvents = 0
    var lastFraction = 0.0
    do {
        for try await event in service.downloadAndVerify(release) {
            switch event {
            case let .progress(p):
                progressEvents += 1
                lastFraction = p.fraction
            case let .finished(url):
                zip = url
            }
        }
    } catch { fail("download", error) }
    guard let zip else {
        emit(["event": "error", "stage": "download", "error": "downloadIncomplete"])
        exit(16)
    }
    emit(["event": "downloaded", "zip": zip.path, "progressEvents": progressEvents, "lastFraction": lastFraction])

    let staged: URL
    do { staged = try await service.stage(zipURL: zip) } catch { fail("stage", error) }
    // 1.x never deletes its `$TMPDIR/sage-update-<UUID>.zip`; the rehearsal does.
    if zip.lastPathComponent.hasPrefix("sage-update-") { try? FileManager.default.removeItem(at: zip) }
    defaults.set(release.version, forKey: "sage.update.pending.version")
    defaults.set(staged.path, forKey: "sage.update.pending.path")
    emit(["event": "staged", "app": staged.path, "requests": FeedProtocol.takeRequests()])

    if mode == "quit" {
        // applicationWillTerminate → UpdateService.applyPendingOnQuit() (relaunch: false).
        UpdateService.applyPendingOnQuit(defaults: defaults)
        guard defaults.string(forKey: "sage.update.pending.path") == nil,
              defaults.string(forKey: "sage.update.pending.version") == nil else {
            emit(["event": "error", "stage": "applyPendingOnQuit", "error": "pending keys not cleared (nothing armed)"])
            exit(17)
        }
    } else {
        // UpdaterViewModel.prepareUpdateForRestart(): clear pending, arm with relaunch, then terminate.
        defaults.removeObject(forKey: "sage.update.pending.version")
        defaults.removeObject(forKey: "sage.update.pending.path")
        service.applyOnQuit(stagedApp: staged, relaunch: true)
    }
    emit(["event": "armed", "pid": Int(getpid()), "destination": Rehearsal1x.applicationsDir + "/\(CoreKit.appName).app"])
    exit(0)
}

switch command {
case "decode": decodeCommand()
case "sha": shaCommand()
case "compare": compareCommand()
case "rehearse": await rehearseCommand()
default: die("unknown command \(command)", code: 2)
}
