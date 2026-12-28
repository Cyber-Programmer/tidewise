#![no_main]

use std::path::{Component, Path};

use libfuzzer_sys::fuzz_target;
use tidewise_core::user_dirs::main_folders;

// `user-dirs.dirs`, which anything running as the person can write (WBS 9.6). No panic; every folder is absolute, has
// no NUL and no `..`; and the usual folders are never all lost.
fuzz_target!(|data: &[u8]| {
    let folders = main_folders(Some(data), Path::new("/home/u"));
    assert!(!folders.is_empty());
    for folder in folders {
        assert!(folder.is_absolute());
        assert!(!folder.as_os_str().as_encoded_bytes().contains(&0));
        assert!(folder.components().all(|part| part != Component::ParentDir));
    }
});
