#![no_main]

use std::cmp::Ordering;
use std::collections::HashSet;

use libfuzzer_sys::fuzz_target;
use tidewise_pacman::{CacheEntry, CacheFile, EntryKind, KeepCount, plan_keep, vercmp};

// The keep-N planner (decision 0022). The input: a first byte for N, then lines, `i name version` for an installed
// package and `f|d|l|o name` for a cache entry. Whatever it says, the lists hold only regular files of the input, never
// a `.part`, never an installed version, never a file twice, and never a signature without its package.
fuzz_target!(|data: &[u8]| {
    let Some((&first, rest)) = data.split_first() else {
        return;
    };
    let keep = KeepCount::new(1 + first % 3).unwrap_or_default();
    let text = String::from_utf8_lossy(rest);
    let mut entries = Vec::new();
    let mut installed = Vec::new();
    for line in text.lines() {
        let Some((what, rest)) = line.split_once(' ') else {
            continue;
        };
        let kind = match what {
            "i" => {
                if let Some((name, version)) = rest.split_once(' ') {
                    installed.push((name.to_string(), version.to_string()));
                }
                continue;
            }
            "f" => EntryKind::File,
            "d" => EntryKind::Folder,
            "l" => EntryKind::Link,
            _ => EntryKind::Other,
        };
        entries.push(CacheEntry {
            file_name: rest.to_string(),
            kind,
            bytes: 1,
            disk_bytes: 1,
        });
    }

    let plan = plan_keep(&entries, &installed, &[], keep);

    // The first entry of a name is the one that counts.
    let mut firsts = HashSet::new();
    let files: HashSet<&str> = entries
        .iter()
        .filter(|entry| firsts.insert(entry.file_name.as_str()))
        .filter(|entry| entry.kind == EntryKind::File)
        .map(|entry| entry.file_name.as_str())
        .collect();
    let mut listed = HashSet::new();
    let mut check = |file: &CacheFile, of_installed: bool| {
        let package = file.package.file_name.as_str();
        assert!(!package.ends_with(".sig"));
        let signature = file.signature.as_ref().map(|s| s.file_name.as_str());
        if let Some(signature) = signature {
            assert_eq!(signature, format!("{package}.sig"));
        }
        for name in [Some(package), signature].into_iter().flatten() {
            assert!(files.contains(name), "not a file of the input: {name:?}");
            assert!(!name.ends_with(".part"));
            assert!(listed.insert(name.to_string()), "listed twice: {name:?}");
        }
        let mut versions = installed.iter().filter(|(name, _)| *name == file.name);
        if of_installed {
            assert!(versions.clone().next().is_some());
            assert!(versions.all(|(_, v)| vercmp(v, &file.version) != Ordering::Equal));
        } else {
            assert!(versions.next().is_none());
        }
    };
    for file in &plan.old_versions {
        check(file, true);
    }
    for file in &plan.removed_apps {
        check(file, false);
    }
});
