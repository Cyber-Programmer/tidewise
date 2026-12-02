//! What the app sees of a `db.lck` made before this boot (WBS 6.22): its own `look`, `decide` and `lock_age` against
//! the real helper meeting that lock. The app only looks; in a file of its own, so the container is a fresh one and
//! this test never has to remove a `db.lck`.
//!
//! Only inside the test container (`tests/container/run.sh`).

use std::fs::{self, File};
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::time::{Duration, SystemTime};

use tidewise_app::job_look::{Places, boot_id, lock_age, look};
use tidewise_app::reattach::{Answer, LockAge, decide};

mod common;
use common::*;

const DB_LOCK: &str = "/var/lib/pacman/db.lck";

#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn app_reattach_a_lock_from_before_this_boot_is_left_behind_and_stays_as_it_was() {
    assert_inside_the_test_container();
    // The helper's request is made first: nothing here is cleaned up afterwards, so no lock may be there yet.
    let (request, summary) = install_hello();
    assert!(!Path::new(DB_LOCK).exists(), "setup: not a fresh container");
    let lock = File::create_new(DB_LOCK).unwrap();
    lock.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1))
        .unwrap();
    drop(lock);
    let before = fs::symlink_metadata(DB_LOCK).unwrap();

    // The real /proc/stat of this container: its boot is long after 1970.
    assert_eq!(lock_age(&Places::system()), LockAge::LeftBehind);
    let seen = look(&Places::system());
    assert!(seen.db_lock && seen.db_lock_left, "{seen:?}");
    for me in [1000, 1007] {
        assert_eq!(
            decide(look(&Places::system()), me, &boot_id(), None),
            Answer::LockLeftBehind
        );
    }

    // The helper meets the same lock and refuses; the app would word that refusal by the lock's age.
    let ran = run(&summary, request.as_bytes());
    assert_eq!(ran.status.code(), Some(1), "{}", ran.stdout);
    assert!(ran.stdout.contains("database_locked"), "{}", ran.stdout);

    // Looked at, never opened or changed: the same file, the same time, still there.
    let after = fs::symlink_metadata(DB_LOCK).unwrap();
    assert_eq!(
        (after.ino(), after.size(), after.mtime(), after.mtime_nsec()),
        (
            before.ino(),
            before.size(),
            before.mtime(),
            before.mtime_nsec()
        )
    );
}
