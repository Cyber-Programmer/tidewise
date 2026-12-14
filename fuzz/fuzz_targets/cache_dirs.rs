#![no_main]

use libfuzzer_sys::fuzz_target;
use tidewise_pacman::parse_cache_dirs;

// What `pacman-conf CacheDir` printed. No panic; every folder taken is absolute, has no `..` and is on its own line.
fuzz_target!(|data: &[u8]| {
    let text = String::from_utf8_lossy(data);
    if let Ok(folders) = parse_cache_dirs(&text) {
        assert!(!folders.is_empty() && folders.len() <= 16);
        for folder in folders {
            assert!(folder.is_absolute());
            assert!(folder.components().all(|part| part.as_os_str() != ".."));
            assert!(
                text.lines()
                    .any(|line| std::path::Path::new(line) == folder)
            );
        }
    }
});
