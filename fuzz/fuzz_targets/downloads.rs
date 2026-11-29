#![no_main]

use std::path::Component;

use libfuzzer_sys::fuzz_target;
use tidewise_helper::downloads::{MAX_CACHE_FOLDERS, list_file, package_file, parse_cache_folders};
use tidewise_names::is_helper_repo_name;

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
});
