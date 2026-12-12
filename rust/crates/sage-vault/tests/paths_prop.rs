//! Property tests for path resolution: Cyrillic, spaces, NFD input, and duplicate names in sibling folders
//! (`Work/U/Meetings` vs `Work/W/Meetings`, the owner's real layout). Synthetic names and text only.

mod common;

use std::collections::BTreeMap;
use std::fs;

use common::{TempVault, rp};
use proptest::prelude::*;
use sage_vault::{NodeKind, RelPath};
use unicode_normalization::UnicodeNormalization;

/// One name segment: Latin/Cyrillic words, digits, spaces, punctuation, occasionally decomposed.
fn segment() -> impl Strategy<Value = String> {
    let word = prop_oneof![
        Just("Meetings".to_owned()),
        Just("Встречи".to_owned()),
        Just("Планёрка".to_owned()),
        Just("Йога".to_owned()),
        Just("2026-12-01".to_owned()),
        Just("Q4 plan".to_owned()),
        Just("заметка (копия)".to_owned()),
        Just("Café".to_owned()),
        Just("a_b-c".to_owned()),
        "[a-zA-Zа-яА-ЯёЁ0-9]{1,8}",
    ];
    (prop::collection::vec(word, 1..3), any::<bool>(), any::<bool>()).prop_map(|(words, spaced_join, nfd)| {
        let s = words.join(if spaced_join { " " } else { "_" });
        if nfd { s.nfd().collect() } else { s }
    })
}

fn rel_string() -> impl Strategy<Value = Vec<String>> {
    prop::collection::vec(segment(), 1..5)
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 512, ..ProptestConfig::default() })]

    /// Canonical form: NFC segments, '/'-joined; idempotent; parent/join/name/strip_prefix agree.
    #[test]
    fn relpath_canonical_roundtrip(segs in rel_string(), lead in any::<bool>(), double in any::<bool>()) {
        let sep = if double { "//" } else { "/" };
        let raw = format!("{}{}", if lead { "/" } else { "" }, segs.join(sep));
        let p = RelPath::new(&raw).unwrap();
        let expect: Vec<String> = segs.iter().map(|s| s.nfc().collect()).collect();
        prop_assert_eq!(p.as_str(), expect.join("/"));
        prop_assert_eq!(&RelPath::new(p.as_str()).unwrap(), &p);
        prop_assert_eq!(p.depth(), segs.len());
        prop_assert_eq!(p.name(), expect.last().unwrap().as_str());
        let parent = p.parent().unwrap();
        prop_assert_eq!(&parent.join(p.name()).unwrap(), &p);
        prop_assert!(p.starts_with(&parent));
        prop_assert!(p.starts_with(&RelPath::root()));
        let tail = p.strip_prefix(&parent).unwrap();
        prop_assert_eq!(tail.as_str(), p.name());
        let json = serde_json::to_string(&p).unwrap();
        prop_assert_eq!(&serde_json::from_str::<RelPath>(&json).unwrap(), &p);
    }

    /// No input string can produce a path that leaves the root.
    #[test]
    fn relpath_never_escapes(s in ".{0,40}") {
        if let Ok(p) = RelPath::new(&s) {
            prop_assert!(!p.as_str().starts_with('/'));
            prop_assert!(p.segments().all(|seg| seg != ".." && seg != "." && !seg.is_empty()));
        }
    }

    /// Sibling prefix confusion: "Work/U" never starts with "Work/U " or "Work/Un".
    #[test]
    fn starts_with_is_segment_wise(a in segment(), b in segment()) {
        let x = rp(&format!("Work/{a}"));
        let y = rp(&format!("Work/{a}{b}"));
        let nested = rp(&format!("Work/{a}/{b}"));
        let y_inside = y.starts_with(&x);
        prop_assert!(!y_inside);
        prop_assert!(nested.starts_with(&x));
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 24, ..ProptestConfig::default() })]

    /// On disk: every note in a random tree with duplicated leaf names across sibling folders resolves to
    /// exactly its own file — snapshot lookup, abs/rel round trip and content all agree.
    #[test]
    fn duplicates_in_sibling_folders_resolve_exactly(
        leaves in prop::collection::vec(segment(), 1..6),
        mids in prop::collection::vec(segment(), 1..4),
        nfd_lookup in any::<bool>(),
    ) {
        let t = TempVault::new();
        // Work/U/Meetings/<leaf>.md and Work/W/Meetings/<leaf>.md, plus <mid>/Meetings/<leaf>.md.
        let mut files: BTreeMap<RelPath, String> = BTreeMap::new();
        // APFS is case-insensitive: generated names that differ only by case are one file — keep the first.
        let mut seen = std::collections::HashSet::new();
        let mut folder_case: BTreeMap<String, String> = BTreeMap::new();
        let mut parents = vec!["Work/U/Meetings".to_owned(), "Work/W/Meetings".to_owned()];
        parents.extend(mids.iter().map(|m| format!("Work/{m}/Meetings")));
        for parent in &parents {
            let parent = RelPath::new(parent).unwrap();
            let canon_parent = folder_case.entry(parent.as_str().to_lowercase()).or_insert_with(|| parent.as_str().to_owned()).clone();
            for leaf in &leaves {
                let rel = RelPath::new(&format!("{canon_parent}/{leaf}.md")).unwrap();
                if seen.insert(rel.as_str().to_lowercase()) {
                    files.insert(rel, String::new());
                }
            }
        }
        for (rel, body) in files.iter_mut() {
            *body = format!("synthetic body of {rel}");
            t.write(rel.as_str(), body);
        }
        let v = t.open();
        let s = v.snapshot();
        let notes = s.notes_under(s.root).count();
        prop_assert_eq!(notes, files.len());
        for (rel, body) in &files {
            let lookup = if nfd_lookup { RelPath::new(&rel.as_str().nfd().collect::<String>()).unwrap() } else { rel.clone() };
            prop_assert_eq!(&lookup, rel);
            let id = s.find(&lookup).expect("in snapshot");
            prop_assert_eq!(&s.node(id).path, rel);
            prop_assert_eq!(s.node(id).kind, NodeKind::Note);
            let abs = v.abs(&lookup).unwrap();
            prop_assert_eq!(&v.rel(&abs).unwrap(), rel);
            prop_assert_eq!(&v.read(&lookup).unwrap().text, body);
            prop_assert_eq!(&fs::read_to_string(&abs).unwrap(), body);
        }
        // The two Meetings folders are distinct nodes with their own counts.
        let u = s.find(&rp("Work/U/Meetings")).unwrap();
        let w = s.find(&rp("Work/W/Meetings")).unwrap();
        prop_assert_ne!(u, w);
        let distinct_leaves = files.keys().filter(|p| p.starts_with(&rp("Work/U/Meetings"))).count();
        prop_assert_eq!(s.node(u).direct_notes as usize, distinct_leaves);
        prop_assert_eq!(s.node(w).direct_notes as usize, distinct_leaves);
        prop_assert!(s.notes_under(u).all(|n| n.path.starts_with(&rp("Work/U/Meetings"))));
    }
}
