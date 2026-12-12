#!/usr/bin/env python3
"""Sage localization generator (en + ru; Chinese dropped in 2.0).

Inputs
  1. Sage 1.1.0 strings, extracted mechanically from `Projects/Localization/Sources/Strings{EN,RU}.swift`
     into `gen/strings.v1.json` (key path -> {en, ru}, Swift declaration order). Re-extracted on every run
     when the Swift sources exist (the Rust repo keeps working without them: the JSON is checked in).
  2. `gen/strings.2_0.json`: 2.0 additions and overrides, one object per key:
     {"key": "chat.scopeVault", "en": "...", "ru": "...", "status": "draft" | "approved", "from": "W12", "note": "..."}.
     Slices send new strings to SageCore; they land here as `draft` until the owner approves the batch.
     Larger per-slice batches live in `gen/strings.2_0.d/<slice>.json` (same shape, read in file-name order).
     An entry whose key exists in v1 overrides the 1.1.0 text (e.g. removing the Chinese language name).
     Overridden 1.1.0 texts are not kept in `strings.v1.json` (marked `superseded`), so no Chinese text
     survives anywhere in the Rust tree.

Output
  `src/localization/generated.rs`: `Key` enum (one variant per key path, CamelCase), name/en/ru/draft tables.

Conventions: `{name}` placeholders (filled by `localization::fill`), identical sets in en and ru; plural
strings hold `|`-separated forms — en `one|other`, ru `one|few|many` (`localization::plural`).

Checks (fail the run): duplicate keys, empty values, CJK characters in any value, unknown status,
malformed plurals, en/ru placeholder mismatch.

Usage: python3 rust/crates/sage-core/gen/localization.py   (from anywhere; paths are resolved from this file)
"""

import json
import re
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
CRATE = HERE.parent
REPO = CRATE.parent.parent.parent  # sage-rs/
SWIFT_DIR = REPO / "Projects" / "Localization" / "Sources"
V1_JSON = HERE / "strings.v1.json"
V2_JSON = HERE / "strings.2_0.json"
V2_DIR = HERE / "strings.2_0.d"
OUT = CRATE / "src" / "localization" / "generated.rs"

CJK = re.compile(r"[\u2E80-\u2FFF\u3000-\u303F\u3040-\u30FF\u3400-\u4DBF\u4E00-\u9FFF\uF900-\uFAFF\uFF00-\uFFEF]")
PLACEHOLDER = re.compile(r"\{[A-Za-z_]+\}")


def tokenize(src: str):
    """Tokens of the Swift `Strings(...)` initializer: identifiers, punctuation, string literals."""
    i, n = 0, len(src)
    while i < n:
        c = src[i]
        if c.isspace():
            i += 1
        elif src.startswith("//", i):
            i = src.index("\n", i) if "\n" in src[i:] else n
        elif c == '"':
            j, out = i + 1, []
            while src[j] != '"':
                if src[j] == "\\":
                    nxt = src[j + 1]
                    if nxt == "u":
                        end = src.index("}", j)
                        out.append(chr(int(src[j + 3:end], 16)))
                        j = end + 1
                        continue
                    out.append({"n": "\n", "t": "\t", '"': '"', "\\": "\\", "'": "'", "0": "\0"}[nxt])
                    j += 2
                    continue
                if src[j] == "\\(":
                    raise SystemExit("string interpolation in Strings*.swift is not supported")
                out.append(src[j])
                j += 1
            yield ("str", "".join(out))
            i = j + 1
        elif c.isalpha() or c == "_":
            j = i
            while j < n and (src[j].isalnum() or src[j] == "_"):
                j += 1
            yield ("id", src[i:j])
            i = j
        else:
            yield ("p", c)
            i += 1


def extract(path: Path) -> list:
    """Ordered [(key path, value)] of `public static let xx = Strings(...)`."""
    src = path.read_text(encoding="utf-8")
    start = src.index("= Strings(")
    toks = list(tokenize(src[start + 1:]))
    # toks: Strings ( label : value , ... )
    assert toks[0] == ("id", "Strings") and toks[1] == ("p", "(")
    out, stack, label, k = [], [], None, 2
    while k < len(toks):
        kind, val = toks[k]
        if kind == "id" and k + 1 < len(toks) and toks[k + 1] == ("p", ":"):
            label = val
            k += 2
            continue
        if kind == "id" and k + 1 < len(toks) and toks[k + 1] == ("p", "("):
            stack.append(label)
            k += 2
            continue
        if kind == "str":
            out.append((".".join(stack + [label]), val))
        elif kind == "p" and val == ")":
            if not stack:
                break
            stack.pop()
        k += 1
    return out


def camel(path: str) -> str:
    parts = []
    for seg in path.split("."):
        parts.append(seg[0].upper() + seg[1:])
    return "".join(parts)


def rust_str(s: str) -> str:
    return json.dumps(s, ensure_ascii=False)


def load_v1(overridden: set) -> list:
    en_swift, ru_swift = SWIFT_DIR / "StringsEN.swift", SWIFT_DIR / "StringsRU.swift"
    if en_swift.exists() and ru_swift.exists():
        en, ru = extract(en_swift), extract(ru_swift)
        en_keys, ru_keys = [k for k, _ in en], [k for k, _ in ru]
        if set(en_keys) != set(ru_keys):
            raise SystemExit(f"en/ru key sets differ: {set(en_keys) ^ set(ru_keys)}")
        ru_map = dict(ru)
        rows = [{"key": k, "superseded": True} if k in overridden else {"key": k, "en": v, "ru": ru_map[k]}
                for k, v in en]
        V1_JSON.write_text(json.dumps(rows, ensure_ascii=False, indent=1) + "\n", encoding="utf-8")
    return json.loads(V1_JSON.read_text(encoding="utf-8"))


def main() -> int:
    v2 = json.loads(V2_JSON.read_text(encoding="utf-8")) if V2_JSON.exists() else []
    for extra in sorted(V2_DIR.glob("*.json")):
        v2 += json.loads(extra.read_text(encoding="utf-8"))
    seen = set()
    for r in v2:
        if r["key"] in seen:
            raise SystemExit(f"duplicate 2.0 key {r['key']}")
        seen.add(r["key"])
    v1 = load_v1({r["key"] for r in v2})
    rows, index = [], {}
    for r in v1:
        if r["key"] in index:
            raise SystemExit(f"duplicate v1 key {r['key']}")
        index[r["key"]] = len(rows)
        if r.get("superseded"):
            rows.append(None)  # filled by the 2.0 override below
            continue
        rows.append({"key": r["key"], "en": r["en"], "ru": r["ru"], "draft": False, "origin": "1.1.0"})
    for r in v2:
        status = r.get("status")
        if status not in ("draft", "approved"):
            raise SystemExit(f"{r['key']}: status must be draft|approved")
        row = {"key": r["key"], "en": r["en"], "ru": r["ru"], "draft": status == "draft", "origin": r.get("from", "2.0")}
        if r["key"] in index:
            rows[index[r["key"]]] = row
        else:
            index[r["key"]] = len(rows)
            rows.append(row)
    missing = [r["key"] for r in v1 if r.get("superseded") and rows[index[r["key"]]] is None]
    if missing:
        raise SystemExit(f"superseded 1.1.0 keys without a 2.0 entry: {missing}")
    names = set()
    for r in rows:
        name = camel(r["key"])
        if name in names:
            raise SystemExit(f"variant collision {name}")
        names.add(name)
        for lang in ("en", "ru"):
            if not r[lang].strip():
                raise SystemExit(f"{lang}.{r['key']} is empty")
            if CJK.search(r[lang]):
                raise SystemExit(f"{lang}.{r['key']} contains CJK text: {r[lang]!r}")
        if "|" in r["en"] or "|" in r["ru"]:
            if len(r["en"].split("|")) != 2 or len(r["ru"].split("|")) != 3:
                raise SystemExit(f"{r['key']}: plural needs en `one|other` and ru `one|few|many`")
        if set(PLACEHOLDER.findall(r["en"])) != set(PLACEHOLDER.findall(r["ru"])):
            raise SystemExit(f"{r['key']}: en/ru placeholders differ")

    n = len(rows)
    lines = [
        "// @generated by `gen/localization.py` from Sage 1.1.0 Strings{EN,RU}.swift (`gen/strings.v1.json`)",
        "// and `gen/strings.2_0.json`. Do not edit by hand: change the JSON and re-run the script.",
        "",
        "/// Every UI string key (Swift `Strings` path, CamelCase). `Key::name()` is the dotted Swift path.",
        "#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]",
        "#[repr(u16)]",
        "pub enum Key {",
    ]
    for r in rows:
        lines.append(f"    /// en: {r['en'][:80]}".rstrip())
        lines.append(f"    {camel(r['key'])},")
    lines += ["}", "", f"pub(crate) const COUNT: usize = {n};", ""]
    lines.append("impl Key {")
    lines.append("    /// All keys in declaration order.")
    lines.append(f"    pub const ALL: [Key; {n}] = [")
    for r in rows:
        lines.append(f"        Key::{camel(r['key'])},")
    lines.append("    ];")
    lines.append("}")
    lines.append("")
    lines.append(f"pub(crate) static NAMES: [&str; {n}] = [")
    lines += [f"    {rust_str(r['key'])}," for r in rows]
    lines.append("];")
    lines.append("")
    for lang, upper in (("en", "EN"), ("ru", "RU")):
        lines.append(f"pub(crate) static {upper}: [&str; {n}] = [")
        lines += [f"    {rust_str(r[lang])}," for r in rows]
        lines.append("];")
        lines.append("")
    lines.append("/// `true` = 2.0 draft copy awaiting the owner's approval.")
    lines.append(f"pub(crate) static DRAFT: [bool; {n}] = [")
    lines += [f"    {'true' if r['draft'] else 'false'}, // {r['key']}" for r in rows]
    lines.append("];")
    OUT.parent.mkdir(parents=True, exist_ok=True)
    OUT.write_text("\n".join(lines) + "\n", encoding="utf-8")
    drafts = sum(1 for r in rows if r["draft"])
    print(f"wrote {OUT.relative_to(REPO)}: {n} keys ({len(v1)} from 1.1.0, {len(v2)} 2.0 entries, {drafts} drafts)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
