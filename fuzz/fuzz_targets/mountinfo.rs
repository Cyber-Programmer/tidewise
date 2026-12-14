#![no_main]

use libfuzzer_sys::fuzz_target;
use tidewise_core::mountinfo::{mount_kind, parse_mountinfo};

// `/proc/self/mountinfo`. No panic; every mount point is absolute and listed once, and at most one mount a line.
fuzz_target!(|data: &[u8]| {
    let mounts = parse_mountinfo(data);
    assert!(mounts.len() <= data.split(|&byte| byte == b'\n').count());
    let mut points = std::collections::HashSet::new();
    for mount in &mounts {
        assert!(mount.point.is_absolute());
        assert!(points.insert(mount.point.clone()));
        let _ = mount_kind(mount);
    }
});
