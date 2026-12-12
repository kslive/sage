#!/usr/bin/env python3
"""Sage OTA release tooling (WORK.md W19; specs/03 §1, §5, §9; ARCHITECTURE.md §9).

* the 1.x update rules, re-implemented from Sage 1.1.0 `UpdateModels.swift` (decode, compare, pick, checksum),
  cross-checked against the compiled Swift (`tools/swift-updater-1x`);
* the 2.x rules (kit-updater = Ember 2.0 updater: sidecar first, labelled/bounded hash, missing → error);
* `release-check`  (scripts/release-check.sh): every rule a 2.0 release must satisfy so that 1.0.0–1.1.0 clients
  install it — above all the 1.x checksum trap: 1.x verifies the zip against the FIRST `[a-fA-F0-9]{64}` run
  anywhere in the release body;
* `rehearse` (scripts/rehearse-ota.sh): the real 1.x updater (both shipped variants) installs a candidate zip
  from a mock feed into a temp «Applications» dir;
* `self-test`: rule cross-checks, release-check negative cases and rehearsal scenarios on a synthetic bundle.

Stdlib only (Command Line Tools python3). Everything it writes lives in temp `*.noindex` dirs and is deleted.
"""

from __future__ import annotations

import argparse
import datetime as dt
import functools
import hashlib
import http.server
import json
import os
import plistlib
import pwd
import re
import shutil
import subprocess
import sys
import tempfile
import threading
import time
import unicodedata
import urllib.parse
import zipfile
from dataclasses import dataclass, field
from pathlib import Path

RUST = Path(__file__).resolve().parents[1]
TOOL_DIR = RUST / "tools" / "swift-updater-1x"
RELEASES_FIXTURE = RUST / "tests" / "fixtures" / "releases" / "kslive-sage-releases.json"
UPDATES_REPO = "kslive/sage"
BUNDLE_ID = "com.sage.app"
APP_NAME = "Sage"
MAX_MIN_OS = (15, 0)
URL_SCHEME = "sage"
DEV_URL_SCHEME = "sage-rs"
REQUIRED_ARCHS = {"arm64", "x86_64"}
# Distinct updater code shipped to 1.x users (tools/swift-updater-1x/sources.lock): v1.0.0–v1.0.3 are identical.
UPDATER_VARIANTS = {"1.0.x": ("v1.0.3", ["1.0.0", "1.0.1", "1.0.2", "1.0.3"]), "1.1.0": ("v1.1.0", ["1.1.0"])}
LSREGISTER = "/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister"
HARNESS_EXIT = {0: "armed", 10: "upToDate", 11: "checksumMismatch", 12: "noAppInArchive", 13: "installFailed",
                14: "badResponse", 15: "decodeError", 16: "downloadIncomplete", 17: "otherError",
                18: "pickedRecordedRelease", 70: "unsafeEnvironment"}


def min_build() -> int:
    """`[workspace.metadata.sage] min-build` of rust/Cargo.toml (= Sage 1.1.0's CFBundleVersion)."""
    m = re.search(r"^min-build\s*=\s*(\d+)", (RUST / "Cargo.toml").read_text(), re.M)
    if not m:
        raise SystemExit("ota_rules: rust/Cargo.toml has no [workspace.metadata.sage] min-build")
    return int(m.group(1))


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


# ───────────────────────────── 1.x rules (UpdateModels.swift @ v1.0.0…v1.1.0) ─────────────────────────────

SHA_1X = re.compile(r"[a-fA-F0-9]{64}")
HEX_RUN = re.compile(r"[a-fA-F0-9]{64,}")


def sha256_from_notes_1x(notes: str) -> str | None:
    """`UpdateLogic.sha256(fromNotes:)`: first 64-hex run ANYWHERE (no boundaries, no label), lowercased."""
    m = SHA_1X.search(notes)
    return m.group(0).lower() if m else None


def _swift_split(s: str, sep: str, max_splits: int = sys.maxsize) -> list[str]:
    """`Collection.split(separator:maxSplits:omittingEmptySubsequences: true)`: empty pieces neither kept nor counted."""
    result: list[str] = []
    start = i = 0
    n = len(s)
    if max_splits == 0 or n == 0:
        return [s] if n else []
    while i != n:
        if s[i] == sep:
            appended = start != i
            if appended:
                result.append(s[start:i])
            i += 1
            start = i
            if appended and len(result) == max_splits:
                break
            continue
        i += 1
    if start != n:
        result.append(s[start:])
    return result


def _swift_trim_whitespaces(s: str) -> str:
    """`trimmingCharacters(in: .whitespaces)`: Unicode Zs + tab, both ends."""
    def ws(c: str) -> bool:
        return c == "\t" or unicodedata.category(c) == "Zs"
    a, b = 0, len(s)
    while a < b and ws(s[a]):
        a += 1
    while b > a and ws(s[b - 1]):
        b -= 1
    return s[a:b]


def _swift_int_or_zero(part: str) -> int:
    """`Int(part.filter(\\.isNumber)) ?? 0`: non-ASCII numerals and Int64 overflow give 0."""
    digits = "".join(c for c in part if c.isnumeric())
    if digits and all("0" <= c <= "9" for c in digits):
        v = int(digits)
        return v if v <= 2**63 - 1 else 0
    return 0


def _version_core_1x(s: str) -> list[int]:
    trimmed = _swift_trim_whitespaces(s)
    no_v = trimmed[1:] if trimmed[:1] in ("v", "V") else trimmed
    pieces = _swift_split(no_v, "-", 1)
    base = pieces[0] if pieces else no_v
    return [_swift_int_or_zero(p) for p in _swift_split(base, ".")]


def compare_versions_1x(a: str, b: str) -> int:
    x, y = _version_core_1x(a), _version_core_1x(b)
    for i in range(max(len(x), len(y))):
        l = x[i] if i < len(x) else 0
        r = y[i] if i < len(y) else 0
        if l != r:
            return -1 if l < r else 1
    return 0


def _parse_iso8601_internet(s: str | None) -> str | None:
    """ISO8601DateFormatter() default options: `yyyy-MM-ddTHH:mm:ssZ|±hh:mm`, no fractional seconds."""
    if s is None:
        return None
    if not re.fullmatch(r"\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(Z|[+-]\d{2}:?\d{2})", s):
        return None
    try:
        return dt.datetime.fromisoformat(s.replace("Z", "+00:00")).astimezone(dt.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
    except ValueError:
        return None


def _require(cond: bool, msg: str) -> None:
    if not cond:
        raise ValueError(msg)


def _gh_release_shape(r: object, i: int) -> None:
    """JSONDecoder strictness of `GHRelease`/`GHAsset`: any bad element fails the WHOLE decode."""
    _require(isinstance(r, dict), f"[{i}] not an object")
    assert isinstance(r, dict)
    _require(isinstance(r.get("tag_name"), str), f"[{i}].tag_name")
    _require(isinstance(r.get("prerelease"), bool), f"[{i}].prerelease")
    _require(r.get("body") is None or isinstance(r.get("body"), str), f"[{i}].body")
    _require(r.get("published_at") is None or isinstance(r.get("published_at"), str), f"[{i}].published_at")
    _require(isinstance(r.get("assets"), list), f"[{i}].assets")
    for j, a in enumerate(r["assets"]):
        _require(isinstance(a, dict), f"[{i}].assets[{j}]")
        _require(isinstance(a.get("name"), str), f"[{i}].assets[{j}].name")
        _require(isinstance(a.get("browser_download_url"), str), f"[{i}].assets[{j}].browser_download_url")
        size = a.get("size")
        _require(isinstance(size, int) and not isinstance(size, bool) and -(2**63) <= size < 2**63,
                 f"[{i}].assets[{j}].size")


def decode_github_releases_1x(data: bytes) -> list[dict]:
    """`UpdateLogic.decodeGitHubReleases`: first `.zip` asset (else dropped), first `.sha256`, one leading v/V cut,
    checksum = first 64-hex run of the body; releases WITHOUT any checksum are kept (installed unverified)."""
    raw = json.loads(data)
    _require(isinstance(raw, list), "top level is not an array")
    out = []
    for i, r in enumerate(raw):
        _gh_release_shape(r, i)
    for r in raw:
        zip_asset = next((a for a in r["assets"] if a["name"].lower().endswith(".zip")), None)
        if zip_asset is None or not zip_asset["browser_download_url"]:
            continue
        sha_asset = next((a for a in r["assets"] if a["name"].lower().endswith(".sha256")), None)
        tag = r["tag_name"]
        body = r.get("body") or ""
        out.append({
            "version": tag[1:] if tag[:1] in ("v", "V") else tag,
            "sha256": sha256_from_notes_1x(body),
            "sha256AssetURL": (sha_asset["browser_download_url"] or None) if sha_asset else None,
            "downloadURL": zip_asset["browser_download_url"],
            "sizeBytes": zip_asset["size"],
            "isPrerelease": r["prerelease"],
            "publishedAt": _parse_iso8601_internet(r.get("published_at")),
            "notes": body,
        })
    return out


def pick_update_1x(releases: list[dict], current: str, channel: str = "stable") -> dict | None:
    """`UpdateLogic.pickUpdate`: channel filter → strictly newer → `max(by:)` (first of equal maxima).
    1.x clients always pass `.stable` (UpdaterViewModel.swift:89)."""
    best = None
    for r in releases:
        if channel != "beta" and r["isPrerelease"]:
            continue
        if compare_versions_1x(r["version"], current) <= 0:
            continue
        if best is None or compare_versions_1x(best["version"], r["version"]) < 0:
            best = r
    return best


# ───────────────────────────── 2.x rules (kit-updater = ember-updater logic.rs) ─────────────────────────────

SHA_LABELLED_2X = re.compile(r"sha-?256[^a-fA-F0-9\n]{0,8}([a-fA-F0-9]{64})(?![a-fA-F0-9])", re.I)
SHA_BARE_2X = re.compile(r"(?<![a-fA-F0-9])[a-fA-F0-9]{64}(?![a-fA-F0-9])")


def sha256_from_notes_2x(notes: str) -> str | None:
    m = SHA_LABELLED_2X.search(notes)
    if m:
        return m.group(1).lower()
    m = SHA_BARE_2X.search(notes)
    return m.group(0).lower() if m else None


def expected_sha_2x(body: str, sidecar_text: str | None) -> str | None:
    """2.x hash priority: the `.sha256` sidecar wins, the body is the fallback; none → MissingChecksum."""
    if sidecar_text is not None:
        s = sha256_from_notes_2x(sidecar_text)
        if s:
            return s
    return sha256_from_notes_2x(body)


# ───────────────────────────── report ─────────────────────────────

@dataclass
class Report:
    quiet: bool = False
    items: list[tuple[str, str, str]] = field(default_factory=list)

    def add(self, status: str, rule: str, detail: str) -> None:
        self.items.append((status, rule, detail))
        if not self.quiet:
            print(f"{status:<4} {rule} — {detail}", flush=True)

    def ok(self, rule: str, detail: str) -> None:
        self.add("PASS", rule, detail)

    def fail(self, rule: str, detail: str) -> None:
        self.add("FAIL", rule, detail)

    def warn(self, rule: str, detail: str) -> None:
        self.add("WARN", rule, detail)

    def info(self, rule: str, detail: str) -> None:
        self.add("INFO", rule, detail)

    def check(self, cond: bool, rule: str, good: str, bad: str) -> bool:
        (self.ok if cond else self.fail)(rule, good if cond else bad)
        return cond

    @property
    def failed_rules(self) -> set[str]:
        return {r for s, r, _ in self.items if s == "FAIL"}

    def summary(self) -> str:
        counts = {s: sum(1 for x in self.items if x[0] == s) for s in ("PASS", "FAIL", "WARN", "INFO")}
        return " · ".join(f"{k} {v}" for k, v in counts.items())

    def to_json(self) -> list[dict]:
        return [{"status": s, "rule": r, "detail": d} for s, r, d in self.items]


def run(argv: list, **kw) -> subprocess.CompletedProcess:
    return subprocess.run([str(a) for a in argv], capture_output=True, text=True, **kw)


def temp_root(prefix: str) -> Path:
    """System temp dir, `*.noindex` (Spotlight/LaunchServices hygiene, lessons rule 4)."""
    return Path(tempfile.mkdtemp(prefix=prefix, suffix=".noindex")).resolve()


# ───────────────────────────── compiled 1.x Swift (tools/swift-updater-1x) ─────────────────────────────

def swift_tool(ref: str) -> Path:
    """Build (once per source hash) the harness for a 1.x tag; cached in the system temp dir."""
    key = hashlib.sha256()
    for name in ("main.swift", "build.sh", "sources.lock"):
        key.update((TOOL_DIR / name).read_bytes())
    key.update(ref.encode())
    out = Path(tempfile.gettempdir()).resolve() / "sage-rs-swift-updater-1x.noindex" / f"{ref}-{key.hexdigest()[:16]}"
    binary = out / "swift-updater-1x"
    if not binary.exists():
        p = run([TOOL_DIR / "build.sh", "--ref", ref, "--out", out])
        if p.returncode != 0 or not binary.exists():
            raise RuntimeError(f"swift-updater-1x build for {ref} failed:\n{p.stderr[-4000:]}")
    return binary


def swift_decode(binary: Path, feed: Path, current: str, channel: str = "stable") -> dict:
    p = run([binary, "decode", "--feed", feed, "--current", current, "--channel", channel])
    if p.returncode not in (0, 15):
        raise RuntimeError(f"swift decode failed ({p.returncode}): {p.stderr}")
    return json.loads(p.stdout)


def swift_sha(binary: Path, text_file: Path) -> str | None:
    p = run([binary, "sha", "--file", text_file])
    if p.returncode != 0:
        raise RuntimeError(f"swift sha failed: {p.stderr}")
    return json.loads(p.stdout)["sha256"]


def swift_compare(binary: Path, a: str, b: str) -> int:
    p = run([binary, "compare", a, b])
    if p.returncode != 0:
        raise RuntimeError(f"swift compare failed: {p.stderr}")
    return int(p.stdout.strip())


# ───────────────────────────── feeds ─────────────────────────────

def candidate_release(version: str, body: str, assets: list[tuple[str, int, str]], prerelease: bool = False) -> dict:
    """A GitHub `/releases` element for the candidate; `assets` = (name, size, url) in upload order."""
    return {
        "tag_name": f"v{version}",
        "name": f"Sage {version}",
        "body": body,
        "draft": False,
        "prerelease": prerelease,
        "published_at": dt.datetime.now(dt.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "assets": [{"name": n, "size": s, "browser_download_url": u} for n, s, u in assets],
    }


def feed_with(candidate: dict) -> list[dict]:
    """GitHub order (newest first), `per_page=20` → the candidate on top of the recorded kslive/sage releases."""
    recorded = [r for r in json.loads(RELEASES_FIXTURE.read_bytes()) if r["tag_name"] != candidate["tag_name"]]
    return ([candidate] + recorded)[:20]


# ───────────────────────────── bundle inspection ─────────────────────────────

MACHO_MAGICS = {b"\xca\xfe\xba\xbe", b"\xca\xfe\xba\xbf", b"\xcf\xfa\xed\xfe", b"\xce\xfa\xed\xfe",
                b"\xfe\xed\xfa\xcf", b"\xfe\xed\xfa\xce", b"\xbe\xba\xfe\xca"}


def macho_files(app: Path) -> list[Path]:
    out = []
    for root, _, files in os.walk(app):
        for f in files:
            p = Path(root) / f
            if p.is_symlink() or not p.is_file():
                continue
            with open(p, "rb") as fh:
                if fh.read(4) in MACHO_MAGICS:
                    out.append(p)
    return out


def lipo_archs(path: Path) -> set[str]:
    p = run(["lipo", "-archs", path])
    return set(p.stdout.split()) if p.returncode == 0 else set()


def parse_os_version(s: str) -> tuple[int, ...]:
    return tuple(int(x) for x in re.findall(r"\d+", s)[:3]) or (0,)


def check_bundle(zip_path: Path, version: str, rep: Report, work: Path) -> None:
    with zipfile.ZipFile(zip_path) as z:
        names = z.namelist()
    tops = {n.split("/", 1)[0] for n in names}
    stray = sorted(t for t in tops if t not in (f"{APP_NAME}.app", "__MACOSX"))
    rep.check(not stray, "zip.layout", f"entries only under {APP_NAME}.app/ (+ __MACOSX/ AppleDouble)",
              f"unexpected top-level entries {stray[:5]} — package just Sage.app with scripts/build-app.sh")

    dest = work / "unzipped"
    dest.mkdir()
    p = run(["/usr/bin/ditto", "-x", "-k", zip_path, dest])
    if not rep.check(p.returncode == 0, "zip.ditto", "`ditto -x -k` (what 1.x runs) extracts it",
                     f"`ditto -x -k` failed: {p.stderr.strip()[:300]} → 1.x: installFailed"):
        return
    entries = sorted(os.listdir(dest))
    apps = [e for e in entries if Path(e).suffix == ".app"]
    if not rep.check(apps == [f"{APP_NAME}.app"], "zip.single-app",
                     f"exactly one top-level .app: {APP_NAME}.app",
                     f"top-level .app entries {apps} — 1.x stages the FIRST .app of an unordered listing "
                     f"(none → noAppInArchive)"):
        return
    others = [e for e in entries if e not in apps]
    if others:
        rep.warn("zip.extras", f"other top-level entries after extraction: {others[:5]}")
    app = dest / apps[0]

    plist_path = app / "Contents" / "Info.plist"
    if not rep.check(plist_path.is_file(), "plist.present", "Contents/Info.plist present", "Contents/Info.plist missing"):
        return
    info = plistlib.loads(plist_path.read_bytes())
    rep.check(info.get("CFBundleIdentifier") == BUNDLE_ID, "plist.bundle-id", f"CFBundleIdentifier {BUNDLE_ID}",
              f"CFBundleIdentifier {info.get('CFBundleIdentifier')!r} ≠ {BUNDLE_ID} (defaults, TCC, login item, Ember links)")
    rep.check(info.get("CFBundleName") == APP_NAME and info.get("CFBundleExecutable") == APP_NAME, "plist.name",
              f"CFBundleName/CFBundleExecutable {APP_NAME}",
              f"CFBundleName {info.get('CFBundleName')!r}, CFBundleExecutable {info.get('CFBundleExecutable')!r} (want {APP_NAME!r})")
    if "CFBundleDisplayName" in info and info["CFBundleDisplayName"] != APP_NAME:
        rep.warn("plist.display-name", f"CFBundleDisplayName {info['CFBundleDisplayName']!r} (1.1.0: {APP_NAME!r})")
    short = info.get("CFBundleShortVersionString")
    rep.check(short == version, "plist.version", f"CFBundleShortVersionString {short} == tag version",
              f"CFBundleShortVersionString {short!r} ≠ {version!r} → 1.x/2.x re-offer the update forever")
    build = str(info.get("CFBundleVersion", ""))
    rep.check(build.isdigit() and int(build) > min_build(), "plist.build", f"CFBundleVersion {build} > {min_build()}",
              f"CFBundleVersion {build!r} must be an integer > {min_build()} (Sage 1.1.0, `date +%s` scheme)")
    min_os = str(info.get("LSMinimumSystemVersion", ""))
    rep.check(bool(min_os) and parse_os_version(min_os) <= MAX_MIN_OS, "plist.min-os",
              f"LSMinimumSystemVersion {min_os} ≤ 15.0",
              f"LSMinimumSystemVersion {min_os!r} — must be ≤ 15.0 (1.1.0 users on macOS 15 would get a bundle that cannot launch)")
    schemes = [s for t in info.get("CFBundleURLTypes", []) for s in t.get("CFBundleURLSchemes", [])]
    rep.check(URL_SCHEME in schemes and DEV_URL_SCHEME not in schemes, "plist.url-scheme",
              f"URL scheme `{URL_SCHEME}` declared (Ember «Open in Sage»)",
              f"URL schemes {schemes} — prod must declare `{URL_SCHEME}` and never `{DEV_URL_SCHEME}`")
    mic = str(info.get("NSMicrophoneUsageDescription", ""))
    rep.check(bool(mic) and "whisper" not in mic.lower(), "plist.mic", "NSMicrophoneUsageDescription present, no Whisper",
              "NSMicrophoneUsageDescription missing or still mentions Whisper")
    env = info.get("LSEnvironment")
    rep.check(isinstance(env, dict) and str(env.get("MallocSpaceEfficient")) == "1", "plist.malloc-space-efficient",
              "LSEnvironment MallocSpaceEfficient=1 (freed heap leaves the footprint)",
              "LSEnvironment MallocSpaceEfficient=1 missing → idle footprint ~2×, local model unload leaves ~110 MB")

    exe = app / "Contents" / "MacOS" / str(info.get("CFBundleExecutable", APP_NAME))
    if rep.check(exe.is_file() and os.access(exe, os.X_OK), "binary.present", f"Contents/MacOS/{exe.name} executable",
                 f"main executable {exe.name} missing or not executable"):
        archs = lipo_archs(exe)
        rep.check(REQUIRED_ARCHS <= archs, "binary.universal", f"main executable archs {sorted(archs)}",
                  f"main executable archs {sorted(archs)} — must contain x86_64 + arm64 (1.x has no rollback: an "
                  f"arm64-only build bricks Intel installs)")
        thin = [str(m.relative_to(app)) for m in macho_files(app) if m != exe and not REQUIRED_ARCHS <= lipo_archs(m)]
        rep.check(not thin, "binary.universal-all", "every Mach-O in the bundle is universal",
                  f"{len(thin)} Mach-O file(s) without x86_64+arm64: {thin[:8]}")

    p = run(["codesign", "--verify", "--deep", "--strict", "--verbose=2", app])
    rep.check(p.returncode == 0, "seal", "`codesign --verify --deep --strict` passes",
              f"invalid seal: {(p.stderr or p.stdout).strip().splitlines()[-1:]} — the swapped-in app would not launch")
    p = run(["codesign", "-d", "--verbose=2", app])
    ident = re.search(r"^Identifier=(.+)$", p.stderr, re.M)
    if ident and ident.group(1) != BUNDLE_ID:
        rep.warn("seal.identifier", f"code signature identifier {ident.group(1)!r} ≠ {BUNDLE_ID}")
    authority = re.findall(r"^Authority=(.+)$", p.stderr, re.M)
    rep.info("seal.identity", f"signed by {authority[0] if authority else 'ad-hoc'} "
                              f"(1.1.0: «Ember Signing»; another identity → one microphone re-prompt)")

    p = run(["xattr", "-r", app])
    attrs: dict[str, int] = {}
    for line in p.stdout.splitlines():
        name = line.rsplit(": ", 1)[-1]
        attrs[name] = attrs.get(name, 0) + 1
    rep.check("com.apple.quarantine" not in attrs, "xattr.quarantine", "no com.apple.quarantine inside the zip",
              f"{attrs.get('com.apple.quarantine')} file(s) carry com.apple.quarantine — `xattr -cr` before zipping")
    rest = {k: v for k, v in attrs.items() if k != "com.apple.quarantine"}
    # macOS can mark every newly created file, including the output of
    # ditto. Distinguish that local stamp from metadata shipped in a zip.
    provenance = "com.apple.provenance"
    if provenance in rest and not any(n.startswith("__MACOSX/") or Path(n).name.startswith("._") for n in names):
        probe = work / "created-here"
        probe.touch()
        try:
            def stamp(path: Path) -> str:
                p = run(["/usr/bin/xattr", "-s", "-px", provenance, path])
                return p.stdout.strip() if p.returncode == 0 else ""

            local = stamp(probe)
            matches = sum(stamp(f) == local for f in dest.rglob("*")) if local else 0
            if matches == rest[provenance]:
                rep.info("xattr.local", f"{rest.pop(provenance)} entries match a new file on this Mac, no AppleDouble entries")
        except OSError:
            pass  # Leave the warning intact when provenance cannot be confirmed.
    if rest:
        rep.warn("xattr.other", f"extended attributes after extraction: {rest}")


# ───────────────────────────── release-check ─────────────────────────────

def check_body(body: str, zip_sha: str, rep: Report) -> None:
    runs = list(HEX_RUN.finditer(body))
    first = sha256_from_notes_1x(body)
    if first is None:
        rep.fail("body.1x-checksum", "no 64-hex run in the body — the contract requires the zip SHA-256 in the body "
                                     "(1.x would fall back to the sidecar, 2.x prefers the sidecar)")
    else:
        rep.check(first == zip_sha, "body.1x-checksum",
                  f"first [a-fA-F0-9]{{64}} run of the body == zip SHA-256 {zip_sha[:12]}…",
                  f"1.x CHECKSUM TRAP: the first [a-fA-F0-9]{{64}} run of the body is {first[:12]}…, the zip is "
                  f"{zip_sha[:12]}… — every 1.0.0–1.1.0 client would stop at checksumMismatch forever")
    if runs:
        rep.check(len(runs[0].group(0)) == 64, "body.hex-run-length", "the hash is a standalone 64-hex token",
                  f"the first hex run is {len(runs[0].group(0))} chars long (adjacent hex chars; 1.x truncates, 2.x rejects)")
    rep.check(len(runs) <= 1, "body.single-hex-run", "no other run of ≥ 64 hex chars in the body",
              f"{len(runs)} runs of ≥ 64 hex chars — only the zip SHA-256 may appear (keep model/helper hashes out)")
    sha2 = sha256_from_notes_2x(body)
    rep.check(sha2 == zip_sha, "body.2x-checksum", "2.x rule (labelled, bounded) reads the same hash",
              f"2.x rule reads {sha2[:12] + '…' if sha2 else 'nothing'} from the body")

    lines = body.splitlines()
    rule_idx = max((i for i, l in enumerate(lines) if l.strip() == "---"), default=None)
    footer = lines[rule_idx + 1:] if rule_idx is not None else []
    if any(re.fullmatch(r"\s*SHA-?256:?\s*`?" + re.escape(zip_sha) + r"`?\s*", l, re.I) for l in footer):
        rep.ok("body.footer", "footer after the last `---` carries `SHA256: <hash>`")
    else:
        rep.warn("body.footer", "recommended form: final `---` line, then `SHA256: <hash>` (specs/03 §5.3)")
    has_en = re.search(r"^## .*(🇬🇧|English)", body, re.M)
    has_ru = re.search(r"^## .*(🇷🇺|Русск)", body, re.M)
    if has_en and has_ru:
        rep.ok("body.languages", "English and Russian sections present (What's New extraction)")
    else:
        rep.warn("body.languages", "missing `## 🇬🇧 English …` / `## 🇷🇺 Русский …` heading(s)")
    if re.search(r"^## .*(🇨🇳|中文)", body, re.M):
        rep.warn("body.languages.zh", "Chinese section present — 2.0 drops zh")


def check_assets(assets: list[Path], version: str, rep: Report) -> tuple[Path | None, Path | None]:
    names = [a.name for a in assets]
    zips = [a for a in assets if a.name.lower().endswith(".zip")]
    shas = [a for a in assets if a.name.lower().endswith(".sha256")]
    want_zip, want_sha = f"{APP_NAME}-{version}.zip", f"{APP_NAME}-{version}.zip.sha256"
    rep.check(len(zips) == 1, "assets.one-zip", f"exactly one .zip asset ({want_zip})",
              f"{len(zips)} .zip assets {[z.name for z in zips]} — 1.x installs the FIRST .zip of the release")
    rep.check(len(shas) == 1, "assets.one-sha256", f"exactly one .sha256 asset ({want_sha})",
              f"{len(shas)} .sha256 assets {[s.name for s in shas]}")
    if zips:
        rep.check(zips[0].name == want_zip, "assets.zip-name", want_zip, f"zip asset named {zips[0].name!r}, want {want_zip!r}")
    if shas:
        rep.check(shas[0].name == want_sha, "assets.sha256-name", want_sha, f"sidecar named {shas[0].name!r}, want {want_sha!r}")
    extra = [n for n in names if not n.lower().endswith((".zip", ".sha256"))]
    if extra:
        rep.warn("assets.extra", f"additional assets {extra}")
    missing = [a for a in assets if not a.is_file()]
    for a in missing:
        rep.fail("assets.exists", f"{a} does not exist")
    return (zips[0] if zips and zips[0].is_file() else None), (shas[0] if shas and shas[0].is_file() else None)


def check_feeds(version: str, body: str, zip_path: Path, sidecar: Path | None, asset_order: list[Path], zip_sha: str,
                rep: Report, work: Path, use_swift: bool) -> None:
    """What every shipped client does with the published release among the real recorded ones."""
    assets = [(a.name, a.stat().st_size if a.is_file() else 0,
               f"https://github.com/{UPDATES_REPO}/releases/download/v{version}/{urllib.parse.quote(a.name)}")
              for a in asset_order]
    feed = feed_with(candidate_release(version, body, assets))
    feed_path = work / "feed.json"
    feed_path.write_text(json.dumps(feed))
    sidecar_text = sidecar.read_text(errors="replace") if sidecar else None
    want_url = assets[[a.name for a in asset_order].index(zip_path.name)][2]

    py_releases = decode_github_releases_1x(feed_path.read_bytes())
    for label, (ref, currents) in UPDATER_VARIANTS.items():
        binary = swift_tool(ref) if use_swift else None
        for cur in currents:
            picked = pick_update_1x(py_releases, cur)
            expected = (picked or {}).get("sha256")
            if picked and expected is None and sidecar_text is not None:
                expected = sha256_from_notes_1x(sidecar_text)  # 1.x falls back to the sidecar only without a body hash
            ok = bool(picked) and picked["version"] == version and picked["downloadURL"] == want_url and expected == zip_sha
            rep.check(ok, f"feed.1x[{cur}]",
                      f"1.x {cur} (re-implemented rules) picks {version}, verifies against {zip_sha[:12]}…",
                      f"1.x {cur} would pick {picked and picked['version']} / url {picked and picked['downloadURL']} / "
                      f"expected sha {expected and expected[:12]} (zip {zip_sha[:12]})")
            if binary:
                sw = swift_decode(binary, feed_path, cur).get("picked")
                sw_expected = (sw or {}).get("sha256")
                ok = bool(sw) and sw["version"] == version and sw["downloadURL"] == want_url and (
                    sw_expected == zip_sha or (sw_expected is None and sidecar_text is not None
                                               and sha256_from_notes_1x(sidecar_text) == zip_sha))
                rep.check(ok, f"feed.1x-swift[{cur}]",
                          f"compiled {ref} UpdateLogic agrees ({version}, {zip_sha[:12]}…)",
                          f"compiled {ref} UpdateLogic picks {sw and sw['version']} sha {sw_expected and sw_expected[:12]}")
    # 2.x: the release must stay installable by the Rust updater too (future 2.0.x → 2.0.y).
    want2 = expected_sha_2x(body, sidecar_text)
    rep.check(want2 == zip_sha, "feed.2x", "2.x rules (sidecar first, labelled/bounded body) verify against the zip",
              f"2.x rules would expect {want2 or 'nothing (MissingChecksum)'}")


def check_release_json(rel: dict, version: str, body: str | None, asset_order: list[Path], rep: Report) -> None:
    rep.check(rel.get("tag_name") == f"v{version}", "release.tag", f"tag v{version}", f"tag {rel.get('tag_name')!r} ≠ v{version}")
    rep.check(rel.get("prerelease") is False, "release.prerelease", "not a prerelease (1.x stable channel sees it)",
              "prerelease: invisible to every 1.x client (channel hard-coded .stable)")
    if rel.get("draft"):
        rep.info("release.draft", "draft: invisible to unauthenticated clients until published")
    if rel.get("target_commitish") in ("main", "master"):
        rep.warn("release.target", "target_commitish is main (App Store variant): the v-tag must already exist on the "
                                    "Rust commit (`--target <sha>`), never let GitHub create it from main")
    names = [a.get("name") for a in rel.get("assets", [])]
    rep.check(not names or names == [a.name for a in asset_order], "release.assets",
              f"release assets {names}", f"release assets {names} ≠ checked files {[a.name for a in asset_order]}")
    if body is not None and rel.get("body") is not None:
        rep.check(rel["body"].replace("\r\n", "\n") == body.replace("\r\n", "\n"), "release.body",
                  "release body == checked body", "release body differs from --body")


def check_helper_release(rel: dict, rep: Report) -> None:
    names = [a.get("name", "") for a in rel.get("assets", [])]
    bad = [n for n in names if n.lower().endswith((".zip", ".sha256"))]
    rep.check(bool(rel.get("prerelease")), "helper.prerelease", "TinyASR helper release is a prerelease",
              "TinyASR helper release must be a prerelease (1.x stable never sees it)")
    rep.check(not bad, "helper.no-zip", "helper release has no .zip/.sha256 assets",
              f"helper release carries {bad} — a .zip there could be installed as an app update")


def release_check(version: str, body: str | None, assets: list[Path], rep: Report, *, release_json: dict | None = None,
                  helper_json: dict | None = None, use_swift: bool = True) -> Report:
    rep.check(bool(re.fullmatch(r"\d+\.\d+\.\d+", version)), "version.format", f"version {version}",
              f"version {version!r} is not X.Y.Z (1.x ignores anything after '-')")
    rep.check(compare_versions_1x(version, "1.1.0") > 0, "version.newer", f"{version} > 1.1.0 for every 1.x client",
              f"{version} is not newer than 1.1.0 under the 1.x comparison")
    if body is None and release_json is not None:
        body = release_json.get("body")
    zip_path, sidecar = check_assets(assets, version, rep)
    if zip_path is None:
        rep.fail("zip.present", "no app zip to check")
        return rep
    zip_sha = sha256_file(zip_path)
    rep.info("zip.sha256", f"{zip_path.name} {zip_sha}")
    if sidecar is not None:
        raw = sidecar.read_bytes()
        if raw == (zip_sha + "\n").encode():
            rep.ok("sidecar.matches-zip", "sidecar = 64 lowercase hex + LF = zip SHA-256")
        elif sha256_from_notes_1x(raw.decode(errors="replace")) == zip_sha:
            rep.ok("sidecar.matches-zip", "sidecar hash == zip SHA-256")
            rep.warn("sidecar.format", f"sidecar is {len(raw)} bytes; release format is exactly 64 lowercase hex + LF")
        else:
            rep.fail("sidecar.matches-zip", f"sidecar hash {raw[:12]!r}… ≠ zip SHA-256 {zip_sha[:12]}…")
    if body is None:
        rep.fail("body.present", "no release body given (--body or --release-json)")
    else:
        check_body(body, zip_sha, rep)
    work = temp_root("sage-release-check.")
    try:
        check_bundle(zip_path, version, rep, work)
        if body is not None:
            if use_swift:
                (work / "body.md").write_text(body)
                sw = swift_sha(swift_tool(UPDATER_VARIANTS["1.1.0"][0]), work / "body.md")
                rep.check(sw == zip_sha, "body.1x-swift", "compiled 1.1.0 UpdateLogic.sha256(fromNotes:) reads the zip hash",
                          f"compiled 1.1.0 UpdateLogic.sha256(fromNotes:) reads {sw}")
            check_feeds(version, body, zip_path, sidecar, assets, zip_sha, rep, work, use_swift)
    finally:
        shutil.rmtree(work, ignore_errors=True)
    if release_json is not None:
        check_release_json(release_json, version, body, assets, rep)
    if helper_json is not None:
        check_helper_release(helper_json, rep)
    return rep


# ───────────────────────────── rehearsal ─────────────────────────────

def real_home() -> Path:
    return Path(pwd.getpwuid(os.getuid()).pw_dir)


def real_state() -> dict[str, tuple]:
    """Read-only fingerprint of the owner's Sage install/data that the rehearsal must never change."""
    home = real_home()
    paths = [home / "Library/Application Support/Sage/PendingUpdate", Path("/Applications/Sage.app"),
             Path("/Applications/Sage.app/Contents/Info.plist"), home / "Library/Preferences/com.sage.app.plist"]
    out = {}
    for p in paths:
        try:
            st = p.stat()
            out[str(p)] = (True, st.st_mtime_ns, st.st_size)
        except FileNotFoundError:
            out[str(p)] = (False, None, None)
    return out


def sage_running() -> bool:
    return run(["/usr/bin/pgrep", "-x", APP_NAME]).returncode == 0


class _LoggingHandler(http.server.SimpleHTTPRequestHandler):
    def log_message(self, *_args) -> None:
        pass

    def do_GET(self) -> None:  # noqa: N802
        self.server.requests.append({"path": urllib.parse.unquote(self.path), "ua": self.headers.get("User-Agent")})  # type: ignore[attr-defined]
        super().do_GET()


@dataclass
class Scenario:
    name: str
    expect_exit: tuple[int, ...]   # 18 = 1.x picked a recorded GitHub release instead of the candidate (not downloaded)
    installs: bool
    http: list[str]          # expected asset GETs in order: "zip" / "sha256"
    doc: str


SCENARIOS = {
    "ok": Scenario("ok", (0,), True, ["zip"], "body carries the hash → 1.x downloads, verifies, stages, swaps"),
    "sidecar": Scenario("sidecar", (0,), True, ["sha256", "zip"], "no hash in the body → 1.x verifies via the .sha256 sidecar"),
    "trap": Scenario("trap", (11,), False, ["zip"], "a foreign 64-hex string precedes the zip hash → checksumMismatch, nothing installed"),
    "prerelease": Scenario("prerelease", (10, 18), False, [],
                           "the candidate is a prerelease → invisible to 1.x (stable channel); 1.0.x is offered 1.1.0"),
}


def placeholder_1x_app(apps: Path, version: str) -> Path:
    app = apps / f"{APP_NAME}.app"
    (app / "Contents" / "Resources").mkdir(parents=True)
    (app / "Contents" / "Info.plist").write_bytes(plistlib.dumps({
        "CFBundleIdentifier": BUNDLE_ID, "CFBundleName": APP_NAME, "CFBundleShortVersionString": version}))
    (app / "Contents" / "Resources" / "placeholder-1x.txt").write_text("installed 1.x placeholder\n")
    return app


def body_for(scenario: str, base_body: str | None, zip_sha: str, version: str) -> str:
    body = base_body if base_body is not None else (
        f"Sage {version}.\n\n## 🇬🇧 English — Sage {version}\nSynthetic rehearsal notes.\n\n"
        f"## 🇷🇺 Русский — Sage {version}\nСинтетические заметки.\n\n---\nSHA256: {zip_sha}\n")
    if scenario == "sidecar":
        return HEX_RUN.sub("<hash in sidecar>", body)
    if scenario == "trap":
        decoy = hashlib.sha256(b"sage-rs rehearsal decoy").hexdigest()
        return f"Model file `{decoy}`.\n\n" + body
    return body


def wait_for_swap(dst: Path, staging: Path, version: str, timeout: float = 60.0) -> bool:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        plist = dst / "Contents" / "Info.plist"
        if not staging.exists() and plist.is_file():
            try:
                if plistlib.loads(plist.read_bytes()).get("CFBundleShortVersionString") == version:
                    return True
            except Exception:  # noqa: BLE001 — mid-copy
                pass
        time.sleep(0.2)
    return False


@functools.cache
def user_temp_dir() -> Path:
    """`FileManager.temporaryDirectory` (= `confstr(_CS_DARWIN_USER_TEMP_DIR)`, ignores `TMPDIR`): where 1.x's
    `DownloadDelegate` moves `sage-update-<UUID>.zip` and never deletes it."""
    p = run(["/usr/bin/getconf", "DARWIN_USER_TEMP_DIR"])
    return Path(p.stdout.strip() or tempfile.gettempdir()).resolve()


def remove_rehearsal_zips(before: set[Path], zip_sha: str) -> None:
    """Deletes the 1.x temp zips this run left behind (also after checksumMismatch, where the harness never sees the
    path): only files that appeared during the run AND are byte-identical to the served candidate zip."""
    for f in set(user_temp_dir().glob("sage-update-*.zip")) - before:
        try:
            if sha256_file(f) == zip_sha:
                f.unlink()
        except OSError:
            pass


def rehearse_one(base: Path, port: int, server, binary: Path, label: str, current: str, mode: str, scenario: Scenario,
                 zip_path: Path, version: str, body: str | None, sidecar: Path | None, rep: Report) -> Path | None:
    tag = f"{label}-{mode}-{scenario.name}"
    rd = base / tag
    home, apps, www, tmp = rd / "home", rd / "Applications", rd / "www", rd / "tmp"
    for d in (home, apps, www, tmp):
        d.mkdir(parents=True)
    placeholder_1x_app(apps, current)
    zip_name, sha_name = f"{APP_NAME}-{version}.zip", f"{APP_NAME}-{version}.zip.sha256"
    if run(["cp", "-c", zip_path, www / zip_name]).returncode != 0:
        shutil.copyfile(zip_path, www / zip_name)
    zip_sha = sha256_file(www / zip_name)
    (www / sha_name).write_bytes(sidecar.read_bytes() if sidecar else (zip_sha + "\n").encode())
    opener = rd / "opener.sh"
    opener.write_text(f"#!/bin/sh\nprintf '%s\\n' \"$@\" >> '{rd / 'opener.log'}'\n")
    opener.chmod(0o755)

    def url(name: str) -> str:
        return f"http://127.0.0.1:{port}/{urllib.parse.quote(f'{tag}/www/{name}')}"

    text = body_for(scenario.name, body, zip_sha, version)
    feed = feed_with(candidate_release(version, text, [(zip_name, (www / zip_name).stat().st_size, url(zip_name)),
                                                       (sha_name, (www / sha_name).stat().st_size, url(sha_name))],
                                       prerelease=scenario.name == "prerelease"))
    (rd / "feed.json").write_text(json.dumps(feed, ensure_ascii=False))
    env = {"PATH": "/usr/bin:/bin:/usr/sbin:/sbin", "HOME": str(home), "CFFIXED_USER_HOME": str(home), "TMPDIR": f"{tmp}/",
           "SAGE_1X_APPLICATIONS": str(apps), "SAGE_1X_OPENER": str(opener), "LANG": "en_US.UTF-8"}
    first_req = len(server.requests)
    before = set(user_temp_dir().glob("sage-update-*.zip"))
    try:
        with open(rd / "harness.jsonl", "w") as out, open(rd / "harness.err", "w") as err:
            p = subprocess.run([str(binary), "rehearse", "--feed", str(rd / "feed.json"), "--current", current, "--mode", mode],
                               env=env, stdout=out, stderr=err, timeout=300)
    finally:
        remove_rehearsal_zips(before, zip_sha)
    events = [json.loads(l) for l in (rd / "harness.jsonl").read_text().splitlines() if l.startswith("{")]
    name = f"rehearse[{label} {current} → {version}, {mode}, {scenario.name}]"
    got = HARNESS_EXIT.get(p.returncode, str(p.returncode))
    picked = next((e.get("picked") for e in events if e.get("event") == "check"), None)
    exit_ok = p.returncode in scenario.expect_exit and (scenario.installs or not picked or picked.get("version") != version
                                                         or scenario.name == "trap")
    want = "/".join(HARNESS_EXIT[c] for c in scenario.expect_exit)
    if not rep.check(exit_ok, name + ".exit",
                     f"1.x updater ended with {got} (picked {picked and picked.get('version')}) as expected",
                     f"1.x updater ended with {got} (picked {picked and picked.get('version')}), expected {want}; "
                     f"stderr: {(rd / 'harness.err').read_text()[-400:]!r}; events: {[e.get('event') for e in events]}"):
        return None

    dst = apps / f"{APP_NAME}.app"
    staging = home / "Library/Application Support/Sage/PendingUpdate"
    if scenario.installs:
        swapped = wait_for_swap(dst, staging, version)
        rep.check(swapped, name + ".swap", f"helper swapped {dst.name} to {version} and removed PendingUpdate",
                  f"swap did not complete within 60 s (staging exists: {staging.exists()})")
        if swapped:
            info = plistlib.loads((dst / "Contents" / "Info.plist").read_bytes())
            rep.check(info.get("CFBundleIdentifier") == BUNDLE_ID and not (dst / "Contents/Resources/placeholder-1x.txt").exists(),
                      name + ".bundle", "installed bundle is the candidate (old bundle gone)",
                      "installed bundle is not the candidate")
            v = run(["codesign", "--verify", "--deep", "--strict", dst])
            rep.check(v.returncode == 0, name + ".seal", "installed bundle passes codesign --verify --deep --strict",
                      f"installed bundle seal broken: {v.stderr.strip()[-200:]}")
            q = run(["xattr", "-r", dst])
            rep.check("com.apple.quarantine" not in q.stdout, name + ".quarantine", "no quarantine on the installed bundle",
                      "quarantine attribute on the installed bundle")
        opened = (rd / "opener.log").read_text().splitlines() if (rd / "opener.log").exists() else []
        want_open = [str(dst.resolve())] if mode == "restart" else []
        rep.check(opened == want_open, name + ".relaunch",
                  "relaunch line ran with the installed bundle" if mode == "restart" else "no relaunch on quit (1.x)",
                  f"opener calls {opened}, expected {want_open}")
    else:
        untouched = (dst / "Contents/Resources/placeholder-1x.txt").exists() and not staging.exists()
        rep.check(untouched, name + ".untouched", "installed 1.x bundle untouched, nothing staged",
                  f"installed bundle changed or staging left behind (staging exists: {staging.exists()})")

    reqs = [r for r in server.requests[first_req:] if r["path"].startswith(f"/{tag}/")]
    kinds = ["sha256" if r["path"].endswith(".sha256") else "zip" for r in reqs]
    rep.check(kinds == scenario.http, name + ".http", f"asset requests {kinds}", f"asset requests {kinds}, expected {scenario.http}")
    feed_reqs = [r for e in events for r in e.get("requests", [])]
    gh = [r for r in feed_reqs if r.get("served")]
    blocked = [r["url"] for r in feed_reqs if not r.get("served")]
    rep.check(bool(gh) and all(r.get("userAgent") == "Sage-Updater" and r.get("accept") == "application/vnd.github+json"
                               and r["url"].endswith(f"/repos/{UPDATES_REPO}/releases?per_page=20") for r in gh) and not blocked,
              name + ".feed", "feed fetched as 1.x does (per_page=20, Sage-Updater UA), no other network",
              f"feed requests {gh}, blocked {blocked}")
    return dst if scenario.installs else None


def smoke_installed(app: Path, base: Path, version: str, rep: Report, arch: str = "", language: str = "ru") -> None:
    """Launch only the temporary, sealed production copy, with its own home, files and defaults.

    The dev live-qa runner deliberately rejects com.sage.app. Execute this copy by
    absolute path instead of asking LaunchServices to find an app with that id.
    """
    root = base.resolve(strict=True)
    app = app.resolve(strict=True)
    exe = (app / "Contents/MacOS/Sage").resolve(strict=True)
    if (root == real_home() or not root.name.endswith(".noindex") or root not in app.parents
            or app not in exe.parents or app.name != "Sage.app" or app == Path("/Applications/Sage.app").resolve()):
        raise ValueError("the launch target must be a temporary copy inside this rehearsal")
    info = plistlib.loads((app / "Contents/Info.plist").read_bytes())
    if (info["CFBundleIdentifier"] != BUNDLE_ID or info["CFBundleShortVersionString"] != version
            or run(["/usr/bin/codesign", "--verify", "--deep", "--strict", app]).returncode != 0):
        raise ValueError("unexpected build or damaged signature")
    if arch not in ("", "arm64", "x86_64"):
        raise ValueError("unsupported launch architecture")
    # Keep the real updater active (it delivers the built-in 2.0 welcome)
    # without letting a smoke profile contact a public release or stage it.
    feed_root = Path(tempfile.mkdtemp(prefix="offline-feed.", dir=root))
    (feed_root / "releases").write_text("[]")
    handler = functools.partial(http.server.SimpleHTTPRequestHandler, directory=str(feed_root))
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        profiles(app, exe, root, version, rep, arch, f"http://127.0.0.1:{server.server_port}/releases", language)
    finally:
        server.shutdown()
        server.server_close()


def profiles(app: Path, exe: Path, root: Path, version: str, rep: Report, arch: str, feed_url: str, language: str) -> None:
    import uuid

    for mode in ("fresh", "upgrade"):
        name = f"launch.{arch or 'native'}.{language}.{mode}"
        home = Path(tempfile.mkdtemp(prefix=name + ".", dir=root))
        vault = home / "Notes"
        vault.mkdir()
        note = vault / "Monday.md"
        note.write_text("# Monday\n\nThis note survives the update.\n")
        original = note.read_bytes()
        suite = "com.sage.app.rs.OTA." + uuid.uuid4().hex
        prefs = {"sage.language": language, "sage.gen.launch": False,
                 "sage.git.autosync": False, "sage.update.auto": False}
        start = "heartbeat;until:30:assert-root;first-frame"
        if mode == "upgrade":
            prefs.update({"sage.onboarded": True, "sage.whatsnew.version": "1.1.0", "sage.vault.path": str(vault),
                          "sage.update.pending.version": version, "sage.update.pending.path": str(app)})
            metric, button = (("after 20 replies", "Try it in chat") if language == "en"
                              else ("после 20 ответов", "Попробовать в чате"))
            steps = (f"until:10:assert-route:whats-new;wait:3.4;assert-text:{metric};snap:release-news;"
                     f"assert-no-animations;click:{button};until:5:assert-route:chat;"
                     "route:editor;open:@first;until:15:assert-editor-ready;assert-editor-text:~*survives the update*")
        else:
            steps = "until:10:assert-route:onboarding;wait:2;snap:release-first;assert-no-animations:loop=16"
        try:
            run(["/usr/bin/defaults", "import", suite, "-"], input=plistlib.dumps(prefs).decode(), check=True)
            for d in ("tmp", "Library/Application Support", "Library/Preferences", "snaps"):
                (home / d).mkdir(parents=True, exist_ok=True)
            out = home / "results.jsonl"
            env = {"PATH": "/usr/bin:/bin:/usr/sbin:/sbin", "LANG": "en_US.UTF-8", "HOME": str(home),
                   "TMPDIR": str(home / "tmp") + "/", "CFFIXED_USER_HOME": str(home), "SAGE_DEFAULTS_SUITE": suite,
                   "SAGE_QA": "1", "SAGE_NO_PROMPTS": "1", "SAGE_QA_RESULTS": str(out),
                   "SAGE_UPDATE_FEED": feed_url,
                   "SAGE_DEV_ACTIONS": f"scenario:{mode};{start};{steps};heartbeat:check;quit",
                   "SAGE_DEV_SNAP_DIR": str(home / "snaps"), "MallocSpaceEfficient": "1"}
            cmd = ["/usr/bin/arch", "-" + arch, exe] if arch else [exe]
            result = run(cmd, env=env, cwd=home, timeout=70)
            rows = [json.loads(line) for line in out.read_text().splitlines()] if out.exists() else []
            bad = [r["step"] for r in rows if r.get("ok") is False]
            ok = result.returncode == 0 and rows and rows[-1].get("done") and rows[-1].get("failures") == 0 and not bad
            rep.check(bool(ok), name, f"hidden {mode} run completed ({max(0, len(rows) - 1)} steps)",
                      f"exit {result.returncode}, failed {bad}, {result.stderr[-300:]}")
            if mode == "upgrade":
                saved = plistlib.loads(run(["/usr/bin/defaults", "export", suite, "-"], check=True).stdout.encode())
                ok = (saved.get("sage.whatsnew.version") == version and not saved.get("sage.update.pending.version")
                      and not saved.get("sage.update.pending.path") and note.read_bytes() == original)
                rep.check(ok, name + ".handoff", "2.0 welcome acknowledged, pending keys cleared, note unchanged",
                          "incorrect post-upgrade state")
                if ok:
                    out = home / "second-launch.jsonl"
                    env["SAGE_QA_RESULTS"] = str(out)
                    env["SAGE_DEV_ACTIONS"] = (f"scenario:return;{start};until:10:assert-route:editor;"
                                              "wait:2;assert-route:editor;assert-root;heartbeat:check;quit")
                    second = run(cmd, env=env, cwd=home, timeout=40)
                    rows = [json.loads(line) for line in out.read_text().splitlines()] if out.exists() else []
                    ok = (second.returncode == 0 and rows and rows[-1].get("done")
                          and rows[-1].get("failures") == 0 and note.read_bytes() == original)
                    rep.check(bool(ok), name + ".relaunch", "second launch returns to the editor without repeating the welcome",
                              "unexpected route, failed launch, or note changed on relaunch")
        except (OSError, ValueError, subprocess.SubprocessError) as e:
            rep.fail(name, str(e))
        finally:
            run(["/usr/bin/defaults", "delete", suite])


def rehearse(zip_path: Path, version: str, body: str | None, sidecar: Path | None, variants: list[str], modes: list[str],
             scenarios: list[str], keep: bool, launch: bool, rep: Report) -> Report:
    before = real_state()
    base = temp_root("sage-ota-rehearsal.")
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), functools.partial(_LoggingHandler, directory=str(base)))
    server.requests = []  # type: ignore[attr-defined]
    threading.Thread(target=server.serve_forever, daemon=True).start()
    port = server.server_address[1]
    installed: list[Path] = []
    try:
        for label in variants:
            ref, currents = UPDATER_VARIANTS[label]
            binary = swift_tool(ref)
            current = currents[-1]
            for sc in scenarios:
                for mode in (modes if SCENARIOS[sc].installs else modes[:1]):
                    dst = rehearse_one(base, port, server, binary, label, current, mode, SCENARIOS[sc], zip_path, version,
                                       body, sidecar, rep)
                    if dst:
                        installed.append(dst)
        if launch:
            if not installed:
                rep.fail("launch", "nothing was installed, nothing to launch")
            else:
                for language in ("ru", "en"):
                    smoke_installed(installed[-1], base, version, rep, language=language)
    finally:
        server.shutdown()
        for dst in installed:
            run([LSREGISTER, "-u", dst])
        after = real_state()
        changed = [k for k in before if before[k] != after[k]]
        prefs = str(real_home() / "Library/Preferences/com.sage.app.plist")
        hard = [k for k in changed if k != prefs]
        rep.check(not hard, "guard.real-install-untouched",
                  "/Applications/Sage.app and ~/Library/Application Support/Sage/PendingUpdate unchanged",
                  f"CHANGED during the rehearsal: {hard}")
        if prefs in changed:
            (rep.info if sage_running() else rep.fail)("guard.real-defaults",
                                                       "com.sage.app.plist changed while the user's Sage was running"
                                                       if sage_running() else "com.sage.app.plist changed during the rehearsal")
        if keep:
            rep.info("rehearsal.dir", str(base))
        else:
            shutil.rmtree(base, ignore_errors=True)
    return rep


# ───────────────────────────── synthetic bundle (self-tests) ─────────────────────────────

def make_fixture_app(root: Path, *, version: str = "2.0.0", build: int | None = None,
                     archs: tuple[str, ...] = ("arm64", "x86_64"), bundle_id: str = BUNDLE_ID, min_os: str = "15.0",
                     schemes: tuple[str, ...] = (URL_SCHEME,), mic: str = "Sage uses the microphone for dictation.",
                     space_efficient: bool = True, break_seal: bool = False) -> Path:
    """Tiny signed `Sage.app` (C stub, synthetic Info.plist). Never launched, never registered."""
    app = root / f"{APP_NAME}.app"
    macos, res = app / "Contents" / "MacOS", app / "Contents" / "Resources"
    macos.mkdir(parents=True)
    res.mkdir(parents=True)
    src = root / "stub.c"
    src.write_text("int main(void) { return 0; }\n")
    arch_args = [x for a in archs for x in ("-arch", a)]
    # Isolated TMPDIR: the CLT clang driver leaves `stub-*`/`empty-*` dirs in $TMPDIR on universal builds.
    ctmp = root / "clang-tmp"
    ctmp.mkdir(exist_ok=True)
    p = run(["clang", *arch_args, "-mmacosx-version-min=11.0", "-o", macos / APP_NAME, src],
            env={**os.environ, "TMPDIR": f"{ctmp}/"})
    shutil.rmtree(ctmp, ignore_errors=True)
    if p.returncode != 0:
        raise RuntimeError(f"clang failed: {p.stderr}")
    (app / "Contents" / "Info.plist").write_bytes(plistlib.dumps({
        "CFBundleIdentifier": bundle_id, "CFBundleName": APP_NAME, "CFBundleDisplayName": APP_NAME,
        "CFBundleExecutable": APP_NAME, "CFBundlePackageType": "APPL", "CFBundleShortVersionString": version,
        "CFBundleVersion": str(build if build is not None else min_build() + 1000), "LSMinimumSystemVersion": min_os,
        "CFBundleURLTypes": [{"CFBundleURLName": bundle_id, "CFBundleURLSchemes": list(schemes)}],
        "NSMicrophoneUsageDescription": mic,
        **({"LSEnvironment": {"MallocSpaceEfficient": "1"}} if space_efficient else {})}))
    (res / "notes.txt").write_text("synthetic fixture resource\n")
    p = run(["codesign", "-s", "-", "--force", "--timestamp=none", app])
    if p.returncode != 0:
        raise RuntimeError(f"codesign failed: {p.stderr}")
    if break_seal:
        (res / "notes.txt").write_text("modified after signing\n")
    return app


def make_zip(app: Path, zip_path: Path) -> Path:
    p = run(["/usr/bin/ditto", "-c", "-k", "--sequesterRsrc", "--keepParent", app, zip_path])
    if p.returncode != 0:
        raise RuntimeError(f"ditto failed: {p.stderr}")
    return zip_path


def write_sidecar(zip_path: Path, content: str | None = None) -> Path:
    sc = zip_path.with_name(zip_path.name + ".sha256")
    sc.write_text(content if content is not None else sha256_file(zip_path) + "\n")
    return sc


def release_body(zip_sha: str, version: str = "2.0.0", prefix: str = "", suffix: str = "") -> str:
    return (f"{prefix}Sage {version} — synthetic notes.\n\n## 🇬🇧 English — Sage {version}\nNew agent chat.\n\n"
            f"## 🇷🇺 Русский — Sage {version}\nНовый чат с агентом.\n\n---\nSHA256: {zip_sha}{suffix}\n")


# ───────────────────────────── self-tests ─────────────────────────────

class SelfTest:
    def __init__(self) -> None:
        self.passed = 0
        self.failures: list[str] = []

    def expect(self, cond: bool, name: str, detail: str = "") -> None:
        if cond:
            self.passed += 1
            print(f"  ok   {name}", flush=True)
        else:
            self.failures.append(f"{name}: {detail}")
            print(f"  FAIL {name}: {detail}", flush=True)


VERSION_CASES = [("1.1.0", "2.0.0"), ("v2.0.0", "1.1.0"), ("2.0.0-beta.1", "2.0.0"), ("latest", "1.0.0"), ("1.0", "1.0.0"),
                 (" 2.0 ", "1.9"), ("-1.0", "0.9"), ("1..2", "1.2"), ("1.0.0a", "1.0.0"), ("1.99999999999999999999", "1.1"),
                 ("V3", "2.9.9"), ("2.0.0-rc-1", "2.0.0"), ("", ""), ("v", "0"), ("1.2.3.4", "1.2.3"), ("１.0", "1.0"),
                 ("2.0.0", "2.0"), ("10.0.0", "9.9.9"), ("1.1.0\t", "1.1.0"), ("v1.0.3", "V1.0.3")]


def selftest_rules(t: SelfTest, work: Path) -> None:
    print("rules: 1.x re-implementation vs compiled Swift, recorded kslive/sage feed, synthetic 2.0.0", flush=True)
    bins = {label: swift_tool(ref) for label, (ref, _) in UPDATER_VARIANTS.items()}
    sw = bins["1.1.0"]
    for a, b in VERSION_CASES:
        py, s = compare_versions_1x(a, b), swift_compare(sw, a, b)
        t.expect(py == s, f"compareVersions({a!r}, {b!r}) = {s}", f"python {py}")
    h1, h2 = hashlib.sha256(b"a").hexdigest(), hashlib.sha256(b"b").hexdigest()
    bodies = {"labelled": f"notes\n---\nSHA256: {h1}\n", "decoy-first": f"model {h2}\n---\nSHA256: {h1}\n",
              "65-run": f"SHA256: {h1}f\n", "upper": f"SHA-256 `{h1.upper()}`", "none": "no hash here",
              "split": f"{h1[:30]}\n{h1[30:]}", "unicode": f"Привет 🇷🇺 {h1}", "v110-fenced": f"**SHA-256** `Sage-1.1.0.zip`:\n```\n{h1}\n```"}
    for name, text in bodies.items():
        f = work / f"body-{name}.md"
        f.write_text(text)
        t.expect(sha256_from_notes_1x(text) == swift_sha(sw, f), f"sha256(fromNotes:) {name}",
                 f"python {sha256_from_notes_1x(text)} swift {swift_sha(sw, f)}")
    t.expect(sha256_from_notes_1x(bodies["decoy-first"]) == h2, "1.x takes the decoy (the trap)")
    t.expect(sha256_from_notes_2x(bodies["decoy-first"]) == h1, "2.x takes the labelled hash")
    t.expect(sha256_from_notes_2x(bodies["65-run"]) is None, "2.x rejects a 65-hex run")

    recorded = json.loads(RELEASES_FIXTURE.read_bytes())
    py = decode_github_releases_1x(RELEASES_FIXTURE.read_bytes())
    for label, (ref, currents) in UPDATER_VARIANTS.items():
        s = swift_decode(bins[label], RELEASES_FIXTURE, currents[0])
        strip = [{k: v for k, v in r.items() if k != "notes"} for r in py]
        t.expect(strip == s["releases"], f"decode recorded feed: python == compiled {ref}",
                 f"python {strip[:1]} swift {s['releases'][:1]}")
    for r, d in zip(recorded, py):
        digest = next(a.get("digest", "") for a in r["assets"] if a["name"].endswith(".zip"))
        t.expect(f"sha256:{d['sha256']}" == digest, f"{r['tag_name']}: body's first 64-hex == GitHub zip digest")

    zip_sha = hashlib.sha256(b"synthetic zip").hexdigest()
    for pre in (False, True):
        cand = candidate_release("2.0.0", release_body(zip_sha),
                                 [("Sage-2.0.0.zip", 1, "http://127.0.0.1/Sage-2.0.0.zip"),
                                  ("Sage-2.0.0.zip.sha256", 65, "http://127.0.0.1/Sage-2.0.0.zip.sha256")], prerelease=pre)
        feed = work / f"feed-{pre}.json"
        feed.write_text(json.dumps(feed_with(cand)))
        releases = decode_github_releases_1x(feed.read_bytes())
        for label, (ref, currents) in UPDATER_VARIANTS.items():
            for cur in currents:
                for channel in ("stable", "beta"):
                    want = "2.0.0" if (channel == "beta" or not pre) else ("1.1.0" if cur != "1.1.0" else None)
                    p = pick_update_1x(releases, cur, channel)
                    s = swift_decode(bins[label], feed, cur, channel)["picked"]
                    t.expect((p and p["version"]) == want == (s and s["version"]),
                             f"{ref} from {cur}, {channel}, prerelease={pre} → {want}",
                             f"python {p and p['version']} swift {s and s['version']}")
                    if want == "2.0.0":
                        t.expect(s["sha256"] == zip_sha, f"{ref} from {cur}: verifies 2.0.0 against the zip hash")


def selftest_release_check(t: SelfTest, work: Path) -> None:
    print("release-check: synthetic Sage.app, positive + negative cases", flush=True)
    cache: dict[str, Path] = {}

    def fixture(name: str, **kw) -> Path:
        d = work / f"fx-{name}"
        d.mkdir()
        app = make_fixture_app(d, **kw)
        z = make_zip(app, d / f"{APP_NAME}-{kw.get('version_asset', '2.0.0')}.zip")
        cache[name] = z
        return z

    def case(name: str, expect: set[str], *, zip_path: Path, body: str | None = None, sidecar: str | None = None,
             extra: list[Path] | None = None, version: str = "2.0.0", release_json: dict | None = None) -> None:
        sc = write_sidecar(zip_path, sidecar)
        b = body if body is not None else release_body(sha256_file(zip_path))
        rep = release_check(version, b, [zip_path, sc, *(extra or [])], Report(quiet=True), release_json=release_json)
        failed = rep.failed_rules
        ok = (not failed) if not expect else expect <= failed
        t.expect(ok, f"release-check {name} → {'PASS' if not expect else 'FAIL ' + ','.join(sorted(expect))}",
                 f"failed rules {sorted(failed)}; " + "; ".join(d for s, r, d in rep.items if s == "FAIL")[:600])

    good = fixture("good")
    gsha = sha256_file(good)
    case("good release", set(), zip_path=good)
    decoy = hashlib.sha256(b"model weights").hexdigest()
    case("checksum trap (foreign hash first)", {"body.1x-checksum", "body.single-hex-run", "feed.1x[1.1.0]",
                                                 "feed.1x-swift[1.1.0]", "body.1x-swift"},
         zip_path=good, body=release_body(gsha, prefix=f"Model: {decoy}\n"))
    case("body without hash", {"body.1x-checksum"}, zip_path=good, body="Sage 2.0.0\n")
    case("65-hex run", {"body.hex-run-length", "body.2x-checksum"}, zip_path=good, body=release_body(gsha, suffix="a"))
    case("second hash after the zip hash", {"body.single-hex-run"}, zip_path=good,
         body=release_body(gsha) + f"\nModel: {decoy}\n")
    second = good.with_name("Sage-2.0.0-extras.zip")
    shutil.copyfile(good, second)
    case("second .zip asset", {"assets.one-zip"}, zip_path=good, extra=[second])
    second.unlink()
    case(".sha256 mismatch", {"sidecar.matches-zip"}, zip_path=good, sidecar=decoy + "\n")
    case("non-universal binary", {"binary.universal"}, zip_path=fixture("thin", archs=("arm64",)))
    case("invalid seal", {"seal"}, zip_path=fixture("broken-seal", break_seal=True))
    case("version mismatch", {"plist.version"}, zip_path=fixture("v201", version="2.0.1"))
    case("Whisper in mic text", {"plist.mic"}, zip_path=fixture("mic", mic="Sage uses Whisper to transcribe."))
    case("wrong bundle id", {"plist.bundle-id"}, zip_path=fixture("bid", bundle_id="com.sage.app.rs"))
    case("min OS 15.1", {"plist.min-os"}, zip_path=fixture("minos", min_os="15.1"))
    case("dev URL scheme", {"plist.url-scheme"}, zip_path=fixture("scheme", schemes=("sage-rs",)))
    case("CFBundleVersion not above 1.1.0", {"plist.build"}, zip_path=fixture("build", build=min_build()))
    case("no MallocSpaceEfficient", {"plist.malloc-space-efficient"}, zip_path=fixture("malloc", space_efficient=False))
    case("prerelease release JSON", {"release.prerelease"}, zip_path=good,
         release_json={"tag_name": "v2.0.0", "prerelease": True, "assets": []})

    d = work / "fx-two-apps"
    (d / "pkg").mkdir(parents=True)
    make_fixture_app(d / "pkg")
    shutil.copytree(d / "pkg" / f"{APP_NAME}.app", d / "pkg" / "Other.app", symlinks=True)
    two = d / "Sage-2.0.0.zip"
    run(["/usr/bin/ditto", "-c", "-k", "--sequesterRsrc", d / "pkg", two])
    case("two apps in the zip", {"zip.single-app"}, zip_path=two)


def selftest_rehearse(t: SelfTest, work: Path) -> None:
    print("rehearsal: compiled 1.0.x and 1.1.0 updaters install a synthetic 2.0.0 zip into a temp Applications", flush=True)
    d = work / "rehearse-fixture"
    d.mkdir()
    z = make_zip(make_fixture_app(d), d / "Sage-2.0.0.zip")
    rep = rehearse(z, "2.0.0", None, None, list(UPDATER_VARIANTS), ["quit", "restart"], list(SCENARIOS), False, False,
                   Report(quiet=True))
    for s, r, detail in rep.items:
        if s in ("PASS", "FAIL"):
            t.expect(s == "PASS", r, detail)


def self_test(parts: list[str]) -> int:
    t = SelfTest()
    work = temp_root("sage-ota-selftest.")
    started = time.monotonic()
    try:
        if "rules" in parts:
            selftest_rules(t, work)
        if "release-check" in parts:
            selftest_release_check(t, work)
        if "rehearse" in parts:
            selftest_rehearse(t, work)
    finally:
        shutil.rmtree(work, ignore_errors=True)
    print(f"self-test: {t.passed} passed, {len(t.failures)} failed in {time.monotonic() - started:.1f} s")
    for f in t.failures:
        print(f"  FAIL {f}")
    return 1 if t.failures else 0


# ───────────────────────────── CLI ─────────────────────────────

def _load_json(path: str | None) -> dict | None:
    return json.loads(Path(path).read_text()) if path else None


def main(argv: list[str]) -> int:
    ap = argparse.ArgumentParser(prog="ota_rules.py", description=__doc__.split("\n\n")[0])
    sub = ap.add_subparsers(dest="cmd", required=True)

    rc = sub.add_parser("release-check", help="check a release candidate against the 1.x/2.x OTA contract")
    rc.add_argument("--version", help="release version X.Y.Z (tag without v)")
    rc.add_argument("--body", help="release body (Markdown file)")
    rc.add_argument("--asset", action="append", default=[], help="asset file in upload order (zip, .sha256, …)")
    rc.add_argument("--release-json", help="GitHub release object (e.g. `gh api repos/kslive/sage/releases/tags/vX`)")
    rc.add_argument("--helper-release-json", help="GitHub release object of the TinyASR helper prerelease")
    rc.add_argument("--no-swift", action="store_true", help="skip the compiled 1.x Swift cross-check")
    rc.add_argument("--json", help="write the report as JSON")
    rc.add_argument("--self-test", action="store_true", help="run rule cross-checks + negative cases on a synthetic bundle")

    rh = sub.add_parser("rehearse", help="install a candidate zip with the real 1.x updater into a temp Applications")
    rh.add_argument("--zip", help="candidate Sage-X.Y.Z.zip")
    rh.add_argument("--version", help="defaults to the X.Y.Z of the zip name")
    rh.add_argument("--body", help="release body to publish (default: synthetic body with `SHA256: <zip>`)")
    rh.add_argument("--sha256", help="sidecar to publish (default: computed)")
    rh.add_argument("--from", dest="variants", default=",".join(UPDATER_VARIANTS),
                    help=f"1.x updater variants ({','.join(UPDATER_VARIANTS)})")
    rh.add_argument("--mode", default="quit,restart", help="quit (applyPendingOnQuit) and/or restart (relaunch)")
    rh.add_argument("--scenario", default="ok", help=f"{','.join(SCENARIOS)} or all")
    rh.add_argument("--keep", action="store_true", help="keep the temp rehearsal dir")
    rh.add_argument("--launch", action="store_true", help="check fresh and upgraded profiles in the isolated signed copy")
    rh.add_argument("--json", help="write the report as JSON")
    rh.add_argument("--self-test", action="store_true", help="all scenarios × variants × modes on a synthetic bundle")

    st = sub.add_parser("self-test")
    st.add_argument("--parts", default="rules,release-check,rehearse")

    a = ap.parse_args(argv)
    if a.cmd == "self-test":
        return self_test(a.parts.split(","))
    if a.cmd == "release-check":
        if a.self_test:
            return self_test(["rules", "release-check"])
        if not a.version or not a.asset:
            ap.error("release-check needs --version and --asset …")
        body = Path(a.body).read_text() if a.body else None
        rep = release_check(a.version, body, [Path(x) for x in a.asset], Report(), release_json=_load_json(a.release_json),
                            helper_json=_load_json(a.helper_release_json), use_swift=not a.no_swift)
    else:
        if a.self_test:
            return self_test(["rehearse"])
        if not a.zip:
            ap.error("rehearse needs --zip")
        zip_path = Path(a.zip).resolve()
        version = a.version or (re.fullmatch(rf"{APP_NAME}-(.+)\.zip", zip_path.name) or [None, None])[1]
        if not version:
            ap.error("cannot derive the version from the zip name; pass --version")
        scenarios = list(SCENARIOS) if a.scenario == "all" else a.scenario.split(",")
        variants = a.variants.split(",")
        modes = a.mode.split(",")
        for x in scenarios:
            if x not in SCENARIOS:
                ap.error(f"unknown scenario {x}")
        for x in variants:
            if x not in UPDATER_VARIANTS:
                ap.error(f"unknown variant {x}")
        for x in modes:
            if x not in ("quit", "restart"):
                ap.error(f"unknown mode {x}")
        rep = rehearse(zip_path, version, Path(a.body).read_text() if a.body else None,
                       Path(a.sha256) if a.sha256 else None, variants, modes, scenarios, a.keep, a.launch, Report())
    if a.json:
        Path(a.json).write_text(json.dumps(rep.to_json(), ensure_ascii=False, indent=2))
    print(rep.summary())
    return 1 if rep.failed_rules else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
