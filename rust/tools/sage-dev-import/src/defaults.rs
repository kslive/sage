//! Read-only access to another app's defaults domain (`persistentDomain(forName:)`, never a
//! write) and the filtered plist export of the snapshot.

use std::path::Path;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_foundation::{NSDictionary, NSString, NSURL, NSUserDefaults};

use crate::{Guard, Result};

fn persistent(domain: &str) -> Option<Retained<NSDictionary<NSString, AnyObject>>> {
    NSUserDefaults::standardUserDefaults().persistentDomainForName(&NSString::from_str(domain))
}

/// A string value of `domain` (read-only).
pub fn read_string(domain: &str, key: &str) -> Option<String> {
    let v = persistent(domain)?.objectForKey(&NSString::from_str(key))?;
    v.downcast_ref::<NSString>().map(|s| s.to_string())
}

#[derive(Debug, Default)]
pub struct Filtered {
    pub kept: Vec<String>,
    pub skipped: Vec<String>,
}

/// Writes the keys of `domain` for which `keep` is true (CF types preserved) as an XML plist to
/// `out` (which `guard` must allow). A missing domain gives an empty plist.
pub fn export_filtered(domain: &str, keep: &dyn Fn(&str) -> bool, out: &Path, guard: &Guard) -> Result<Filtered> {
    guard.check(out);
    let mut f = Filtered::default();
    let (mut keys, mut objs) = (Vec::new(), Vec::new());
    if let Some(dict) = persistent(domain) {
        for key in dict.allKeys().iter() {
            let k = key.to_string();
            if !keep(&k) {
                f.skipped.push(k);
                continue;
            }
            if let Some(v) = dict.objectForKey(&key) {
                keys.push(key);
                objs.push(v);
                f.kept.push(k);
            }
        }
    }
    let key_refs: Vec<&NSString> = keys.iter().map(|k| &**k).collect();
    let obj_refs: Vec<&AnyObject> = objs.iter().map(|o| &**o).collect();
    let dict = NSDictionary::<NSString, AnyObject>::from_slices(&key_refs, &obj_refs);
    let url = NSURL::fileURLWithPath(&NSString::from_str(&out.to_string_lossy()));
    // SAFETY: every value came out of a defaults domain, so the dictionary is a property list.
    unsafe { dict.writeToURL_error(&url) }.map_err(|e| format!("write {}: {}", out.display(), e.localizedDescription()))?;
    f.kept.sort();
    f.skipped.sort();
    Ok(f)
}
