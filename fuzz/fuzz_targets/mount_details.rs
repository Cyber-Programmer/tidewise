#![no_main]

use std::path::Path;

use libfuzzer_sys::fuzz_target;
use tidewise_core::drives::plan_drives;
use tidewise_core::mountinfo::{parse_mount_details, reachable};
use tidewise_core::scan_plan::plan_scan;

// `/proc/self/mountinfo` as Storage reads it (WBS 9.4): the details of every line, the mounts that can be reached, the
// drives, and the plan of what is counted where. No panic; every mount and root is an absolute path; hiding only
// removes mounts; every mount of a drive is scanned or "Same files as" exactly once; a folder that is left out lies
// inside its mount and is never the mount itself.
fuzz_target!(|data: &[u8]| {
    let all = parse_mount_details(data);
    assert!(all.len() <= data.split(|&byte| byte == b'\n').count());
    for found in &all {
        assert!(found.mount.point.is_absolute());
        assert!(found.root.is_absolute());
    }
    let table = reachable(all.clone());
    assert!(table.len() <= all.len());
    let home = Path::new("/home/u");
    let listing = plan_drives(
        all,
        &|mount| (mount.device.0 != 0).then_some(mount.device),
        Some(home),
    );
    for drive in &listing.drives {
        assert!(!drive.mounts.is_empty());
        let plan = plan_scan(drive, &table, Some(home));
        assert_eq!(plan.scans.len() + plan.same.len(), drive.mounts.len());
        for planned in &plan.scans {
            for skip in &planned.skips {
                assert!(skip.path.starts_with(&planned.mount.mount.point));
                assert_ne!(skip.path, planned.mount.mount.point);
            }
        }
    }
});
