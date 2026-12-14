#![no_main]

use libfuzzer_sys::fuzz_target;
use tidewise_pacman::{NotAPackage, parse_cache_name};

// File names in the package cache (decision 0022). Whatever the name: no panic, and a name that is taken as a
// package's is plain (nothing the helper could read as a path), written back from its parts, and never a `.part`.
fuzz_target!(|data: &[u8]| {
    let text = String::from_utf8_lossy(data);
    match parse_cache_name(&text) {
        Ok(parsed) => {
            assert!(!text.contains('/') && !text.contains('\0') && !text.ends_with(".part"));
            assert!(!text.starts_with('-') && !text.starts_with('.'));
            let start = format!("{}-{}-{}.pkg.tar", parsed.name, parsed.version, parsed.arch);
            assert!(text.starts_with(&start));
            assert_eq!(parsed.signature, text.ends_with(".sig"));
        }
        Err(why) => assert_eq!(why == NotAPackage::Partial, text.ends_with(".part")),
    }
});
