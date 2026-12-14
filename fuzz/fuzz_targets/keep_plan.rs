#![no_main]

use std::cmp::Ordering;
use std::collections::{BTreeSet, HashSet};

use libfuzzer_sys::fuzz_target;
use tidewise_pacman::{
    CacheEntry, CacheFile, EntryKind, KeepCount, Ticked, plan_clean_within, plan_keep, vercmp,
};

// The keep-N planner (decision 0022). The input: a first byte for N, then lines, `i name version` for an installed
// package, `s name version` for one a sync database names (`CleanMethod = KeepCurrent`) and `f|d|l|o name` for a cache
// entry. Whatever it says, the lists hold only regular files of the input, never a `.part`, never an installed or synced
// version, never a file twice; a signature is listed alone only when nothing is there under its package's name.
//
// Then the same entries, split into two folders, go through the capped clean: a small cap from the first byte stands in
// for 5,000. It never names more than the cap, and what it names is the first part of the fixed order (old versions,
// then removed apps, each by name in byte order), which each folder's files follow.
fuzz_target!(|data: &[u8]| {
    let Some((&first, rest)) = data.split_first() else {
        return;
    };
    let keep = KeepCount::new(1 + first % 3).unwrap_or_default();
    let text = String::from_utf8_lossy(rest);
    let mut entries = Vec::new();
    let mut installed = Vec::new();
    let mut synced = Vec::new();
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
            "s" => {
                if let Some((name, version)) = rest.split_once(' ') {
                    synced.push((name.to_string(), version.to_string()));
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

    let plan = plan_keep(&entries, &installed, &synced, keep);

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
        if file.lone_signature {
            assert!(signature.is_some());
            assert!(entries.iter().all(|entry| entry.file_name != package));
        }
        let there = (!file.lone_signature).then_some(package);
        for name in [there, signature].into_iter().flatten() {
            assert!(files.contains(name), "not a file of the input: {name:?}");
            assert!(!name.ends_with(".part"));
            assert!(listed.insert(name.to_string()), "listed twice: {name:?}");
        }
        assert!(synced.iter().all(|(name, version)| {
            *name != file.name || vercmp(version, &file.version) != Ordering::Equal
        }));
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

    let cap = usize::from(first / 8);
    let ticked = Ticked {
        old_versions: first & 4 == 0,
        removed_apps: true,
    };
    let (left, right) = entries.split_at(entries.len() / 2);
    let folders = [left, right];
    let all = plan_clean_within(&folders, &installed, &synced, keep, ticked, usize::MAX);
    let capped = plan_clean_within(&folders, &installed, &synced, keep, ticked, cap);
    let in_order = |old: &BTreeSet<String>, removed: &BTreeSet<String>| {
        old.iter().chain(removed).cloned().collect::<Vec<String>>()
    };
    let whole = in_order(&all.old_versions, &all.removed_apps);
    let taken = in_order(&capped.old_versions, &capped.removed_apps);
    assert_eq!(taken.len(), whole.len().min(cap));
    assert!(whole.starts_with(&taken));
    assert_eq!(taken.len() + capped.waiting, whole.len());
    assert!(ticked.old_versions || capped.old_versions.is_empty());
    for folder in &capped.folders {
        for (files, names) in [
            (&folder.old_versions, &capped.old_versions),
            (&folder.removed_apps, &capped.removed_apps),
        ] {
            assert!(
                files
                    .iter()
                    .all(|file| names.contains(&file.package.file_name))
            );
        }
    }
});
