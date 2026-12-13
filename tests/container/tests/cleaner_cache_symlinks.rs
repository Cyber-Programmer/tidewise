//! Links in and around the package cache (WBS 8.4, reading R1g; threat T-20): a measurement behind decision 0022.
//! What `pacman -Sc` does with them, and that a walk which never follows a link leaves every target alone.
//!
//! Real pacman, as root, inside the Tidewise test container only (`tests/container/run.sh cleaner`).

use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;

mod common;
use common::*;

const CACHE: &str = "/var/cache/pacman/pkg";
const PRECIOUS: &str = "/tmp/precious";
const PACKAGE_FILE: &str = "tidewise-dummy-hello-1.0-1-any.pkg.tar.zst";

/// Files that must never be touched: a plain one, and a real package outside the cache.
fn make_precious() -> [String; 3] {
    let _ = fs::remove_dir_all(PRECIOUS);
    fs::create_dir_all(format!("{PRECIOUS}/folder")).unwrap();
    let files = [
        format!("{PRECIOUS}/notes"),
        format!("{PRECIOUS}/folder/{PACKAGE_FILE}"),
        format!("{PRECIOUS}/{PACKAGE_FILE}"),
    ];
    fs::write(&files[0], b"keep me").unwrap();
    for file in &files[1..] {
        fs::copy(format!("{REPO_DIR}/{PACKAGE_FILE}"), file).unwrap();
    }
    files
}

fn links_in(folder: &str) {
    symlink(
        format!("{PRECIOUS}/{PACKAGE_FILE}"),
        format!("{folder}/{PACKAGE_FILE}"),
    )
    .unwrap();
    symlink(
        format!("{PRECIOUS}/notes"),
        format!("{folder}/notes-1.0-1-any.pkg.tar.zst"),
    )
    .unwrap();
    symlink(
        format!("{PRECIOUS}/folder"),
        format!("{folder}/folder-1.0-1-any.pkg.tar.zst"),
    )
    .unwrap();
}

fn listing(folder: &str) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

fn assert_untouched(files: &[String]) {
    for file in files {
        assert!(Path::new(file).exists(), "{file} is gone");
    }
}

fn empty_cache() {
    // `remove_dir_all` does not follow links, and the cache itself may be one from the run before.
    let _ = fs::remove_file(CACHE);
    let _ = fs::remove_dir_all(CACHE);
}

#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn cleaner_links_inside_the_cache_are_not_followed() {
    assert_inside_the_test_container();
    reset_world();
    empty_cache();
    fs::create_dir_all(CACHE).unwrap();
    let precious = make_precious();
    links_in(CACHE);
    let before = listing(CACHE);

    let ran = pacman(&["-Sc", "--noconfirm"]);

    println!("=== FIXTURE cache-links.txt");
    println!("exit: {:?}", ran.status.code());
    println!("{}", String::from_utf8_lossy(&ran.stdout));
    println!("{}", String::from_utf8_lossy(&ran.stderr));
    println!("--- before {before:#?}\n--- after {:#?}", listing(CACHE));
    println!("=== END FIXTURE");
    assert_untouched(&precious);
    reset_world();
}

#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn cleaner_a_linked_cache_folder_is_what_pacman_cleans() {
    assert_inside_the_test_container();
    reset_world();
    empty_cache();
    let precious = make_precious();
    let real = "/tmp/elsewhere";
    let _ = fs::remove_dir_all(real);
    fs::create_dir_all(real).unwrap();
    fs::copy(
        format!("{REPO_DIR}/{PACKAGE_FILE}"),
        format!("{real}/{PACKAGE_FILE}"),
    )
    .unwrap();
    fs::write(format!("{real}/a-note.txt"), b"not pacman's").unwrap();
    symlink(real, CACHE).unwrap();
    let before = listing(real);

    let ran = pacman(&["-Sc", "--noconfirm"]);

    println!("=== FIXTURE cache-is-a-link.txt");
    println!("exit: {:?}", ran.status.code());
    println!("{}", String::from_utf8_lossy(&ran.stdout));
    println!("{}", String::from_utf8_lossy(&ran.stderr));
    println!("--- before {before:#?}\n--- after {:#?}", listing(real));
    println!(
        "--- the cache is still a link: {}",
        fs::symlink_metadata(CACHE).unwrap().is_symlink()
    );
    println!("=== END FIXTURE");
    assert_untouched(&precious);
    // pacman went through the link and cleaned the folder it points at, so the helper has to refuse a linked folder.
    assert!(!Path::new(&format!("{real}/{PACKAGE_FILE}")).exists());
    empty_cache();
    fs::create_dir_all(CACHE).unwrap();
    reset_world();
}

/// The plan for T-20, as test code: refuse a cache folder that is a link, look at every entry without following it,
/// and unlink only what is a regular file.
fn unlink_regular_files(folder: &str) -> Result<usize, &'static str> {
    let data = fs::symlink_metadata(folder).map_err(|_| "cannot look at the folder")?;
    if !data.is_dir() {
        return Err("the cache folder is not a plain folder");
    }
    let mut removed = 0;
    for entry in fs::read_dir(folder).map_err(|_| "cannot list")? {
        let path = entry.map_err(|_| "cannot list")?.path();
        if fs::symlink_metadata(&path).map_err(|_| "gone")?.is_file() {
            fs::remove_file(&path).map_err(|_| "cannot remove")?;
            removed += 1;
        }
    }
    Ok(removed)
}

#[test]
#[ignore = "removes files as root: only inside the test container (tests/container/run.sh)"]
fn cleaner_a_walk_that_follows_nothing_touches_no_target() {
    assert_inside_the_test_container();
    let folder = "/tmp/walk";
    let _ = fs::remove_dir_all(folder);
    fs::create_dir_all(folder).unwrap();
    let precious = make_precious();
    links_in(folder);
    fs::write(format!("{folder}/old-1.0-1-any.pkg.tar.zst"), b"old").unwrap();

    assert_eq!(unlink_regular_files(folder), Ok(1));
    assert_eq!(listing(folder).len(), 3, "the three links stay");
    assert_untouched(&precious);

    let link = "/tmp/walk-link";
    let _ = fs::remove_file(link);
    symlink(PRECIOUS, link).unwrap();
    assert_eq!(
        unlink_regular_files(link),
        Err("the cache folder is not a plain folder")
    );
    assert_untouched(&precious);
}
