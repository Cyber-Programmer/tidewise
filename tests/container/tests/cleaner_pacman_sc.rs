//! What `pacman -Sc` removes (WBS 8.4, reading R1d): a measurement behind decision 0022.
//!
//! Real pacman, as root, inside the Tidewise test container only (`tests/container/run.sh cleaner`).

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

mod common;
use common::*;

const CACHE: &str = "/var/cache/pacman/pkg";
const UNUSED_DB: &str = "/var/lib/pacman/sync/tidewise-unused.db";

const INSTALLED: &str = "tidewise-dummy-upd-1.0-1-any.pkg.tar.zst";
const NEWER_THAN_INSTALLED: &str = "tidewise-dummy-upd-2.0-1-any.pkg.tar.zst";
const NOT_INSTALLED: &str = "tidewise-dummy-hello-1.0-1-any.pkg.tar.zst";

fn listing() -> BTreeSet<String> {
    fs::read_dir(CACHE)
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            let name = entry.file_name().into_string().unwrap();
            if entry.file_type().unwrap().is_dir() {
                format!("{name}/")
            } else {
                name
            }
        })
        .collect()
}

fn fill_the_cache() {
    let _ = fs::remove_dir_all(CACHE);
    fs::create_dir_all(CACHE).unwrap();
    for (from, file) in [
        (REPO_DIR, INSTALLED),
        (LATER_DIR, NEWER_THAN_INSTALLED),
        (REPO_DIR, NOT_INSTALLED),
    ] {
        fs::copy(format!("{from}/{file}"), format!("{CACHE}/{file}")).unwrap();
        fs::write(format!("{CACHE}/{file}.sig"), b"not a signature").unwrap();
    }
    // What else can be in a cache folder.
    fs::write(format!("{CACHE}/half-1.0-1-any.pkg.tar.zst.part"), b"half").unwrap();
    fs::write(
        format!("{CACHE}/broken-1.0-1-any.pkg.tar.zst"),
        b"not a package",
    )
    .unwrap();
    fs::write(format!("{CACHE}/a-note.txt"), b"not pacman's").unwrap();
    fs::create_dir(format!("{CACHE}/download-AbCd12")).unwrap();
    fs::write(format!("{CACHE}/download-AbCd12/inside"), b"x").unwrap();
}

#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn cleaner_sc_keeps_only_the_installed_versions_file() {
    assert_inside_the_test_container();
    reset_world();
    let installed = pacman(&["-S", "--noconfirm", "--", "tidewise-dummy-upd"]);
    assert!(installed.status.success());
    assert_eq!(
        installed_version("tidewise-dummy-upd").as_deref(),
        Some("1.0-1")
    );
    assert_eq!(installed_version("tidewise-dummy-hello"), None);
    fill_the_cache();
    fs::write(UNUSED_DB, b"a repository that pacman.conf no longer names").unwrap();
    let before = listing();

    let ran = pacman(&["-Sc", "--noconfirm"]);
    let after = listing();

    println!("=== FIXTURE pacman-sc.txt");
    println!("exit: {:?}", ran.status.code());
    println!("--- stdout\n{}", String::from_utf8_lossy(&ran.stdout));
    println!("--- stderr\n{}", String::from_utf8_lossy(&ran.stderr));
    println!("--- cache before\n{before:#?}");
    println!("--- cache after\n{after:#?}");
    println!(
        "--- unused database still there: {}",
        Path::new(UNUSED_DB).exists()
    );
    println!("=== END FIXTURE");

    assert!(ran.status.success());
    assert!(after.contains(INSTALLED), "the installed version's file");
    assert!(!after.contains(NOT_INSTALLED));
    assert!(!after.contains(NEWER_THAN_INSTALLED));
    reset_world();
}
