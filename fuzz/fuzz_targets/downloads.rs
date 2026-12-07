#![no_main]

use std::fs;
use std::path::Component;

use libfuzzer_sys::fuzz_target;
use tidewise_helper::downloads::{
    DownloadWatch, MAX_CACHE_FOLDERS, list_file, package_file, parse_cache_folders,
};
use tidewise_helper_protocol::{Activity, TransactionItem};
use tidewise_names::is_helper_repo_name;

const GO: &str = "go-2:1.27.4-1-x86_64.pkg.tar.zst";

// The root helper reads two kinds of outside text while it follows downloads (WBS 6.17): the lines of
// `pacman-conf CacheDir`, and file names in a folder that pacman's download user can write. The input is used as both.
fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    if let Some(folders) = parse_cache_folders(text) {
        assert!(!folders.is_empty() && folders.len() <= MAX_CACHE_FOLDERS);
        for folder in folders {
            assert!(folder.is_absolute());
            assert!(!folder.components().any(|part| part == Component::ParentDir));
            assert!(!folder.to_string_lossy().chars().any(char::is_control));
        }
    }
    if let Some((name_and_version, complete)) = package_file(text) {
        // It is a leading part of the name, followed by "-<arch>.pkg.tar".
        assert!(text.starts_with(name_and_version));
        assert!(text[name_and_version.len()..].starts_with('-'));
        assert!(text.contains(".pkg.tar"));
        assert!(!text.ends_with(".sig") && !text.ends_with(".sig.part"));
        assert_eq!(complete, !text.ends_with(".part"));
    }
    if let Some((repo, complete)) = list_file(text) {
        assert!(is_helper_repo_name(repo.as_str()));
        assert_eq!(complete, !text.ends_with(".part"));
    }

    watch_a_folder(text, data.len());
});

// Decision 0019: the watch reads the cache folder's own file names and sizes before pacman starts (the `.part` files
// it resumes), then the new download folder. Every line of the input is a file name in both, with a size made from
// the line; an odd-sized input also holds go's own `.part` so the baseline is used whatever the names are.
// Whatever the names, a reading is `Unknown` or counts no more than what the download folder holds and carries the
// total it was given; nothing panics.
fn watch_a_folder(text: &str, len: usize) {
    let work = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/downloads-work");
    let _ = fs::remove_dir_all(&work);
    let new = work.join("download-new");
    if fs::create_dir_all(&work).is_err() {
        return;
    }
    let mut names: Vec<(&str, u64)> = text
        .lines()
        .take(40)
        .map(|line| (line, line.len() as u64 * 7))
        .collect();
    let go_part = format!("{GO}.part");
    if len % 2 == 1 {
        names.push((&go_part, (len % 1000) as u64));
    }
    let transaction = vec![
        TransactionItem {
            repo: "extra".to_string(),
            name: "go".to_string(),
            version: "2:1.27.4-1".to_string(),
        },
        TransactionItem {
            repo: "extra".to_string(),
            name: "vim".to_string(),
            version: "9.1-2".to_string(),
        },
    ];
    // The cache folder's own files, as they are before pacman starts. Names that are not a plain file name are skipped.
    for (name, size) in &names {
        if !name.is_empty() && !name.contains(['/', '\0']) && *name != "." && *name != ".." {
            let _ = fs::write(work.join(name), vec![0u8; *size as usize]);
        }
    }
    let mut watch = DownloadWatch::packages(work.clone(), &transaction, 123_456);
    // The download folder appears only now, as pacman makes it.
    if fs::create_dir(&new).is_err() {
        return;
    }
    let mut in_folder = 0u64;
    for (name, size) in &names {
        if !name.is_empty() && !name.contains(['/', '\0']) && *name != "." && *name != ".." {
            let size = size * 2;
            if fs::write(new.join(name), vec![0u8; size as usize]).is_ok() {
                in_folder += size;
            }
        }
    }
    match watch.sample() {
        Some(Activity::Packages { bytes, total, .. }) => {
            assert!(bytes <= in_folder, "{bytes} > {in_folder}");
            assert!(total.is_none() || total == Some(123_456));
        }
        Some(Activity::Unknown) | None => {}
        other => panic!("not a package reading: {other:?}"),
    }
    let _ = fs::remove_dir_all(&work);
}
