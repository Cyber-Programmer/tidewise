//! Measurement for WBS 6.22, in a file of its own: a check in a linked folder while pacman's **real** `db.lck` is
//! held. The test makes that lock and leaves it: no `db.lck` is ever removed, and the container is thrown away
//! afterwards (each test file gets a fresh one).
//!
//! Real pacman, inside the Tidewise test container only (`tests/container/run.sh`).

use std::fs::{self, OpenOptions};
use std::path::Path;

mod check_folder_world;
mod common;
use check_folder_world::*;
use common::*;

#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn check_folder_a_check_does_not_need_the_real_lock() {
    setup();
    assert!(
        !Path::new(REAL_LOCK).exists(),
        "setup: not a fresh container"
    );
    let copy = copied_folder("copy-locked");
    let linked = check_folder("check-locked");
    let reference = said(&run_check(&copy, PLAIN));

    // `create_new`: never takes over a lock that was there.
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(REAL_LOCK)
        .unwrap();
    let before = real_side();
    assert!(before.contains_key(REAL_LOCK));

    // The control: this lock does stop a pacman that works on the real database.
    let real = pacman(&["-Sw", "--logfile", "/dev/null", "--", PLAIN]);
    let words = String::from_utf8_lossy(&real.stderr).into_owned();
    println!("MEASURED real database while locked: {words}");
    assert!(words.contains("unable to lock database"), "{words}");

    let found = said(&run_check(&linked, PLAIN));
    println!("MEASURED linked folder while locked: {found:?}");
    assert_eq!(found, reference);
    assert!(found.2.contains("Proceed with download?"), "{found:?}");
    assert_eq!(real_side(), before, "something real changed");
    assert!(fs::symlink_metadata(REAL_LOCK).unwrap().is_file());
    assert_folder_as_made(&linked);
}
