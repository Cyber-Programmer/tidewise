//! WBS 8.2: the app's own deleting, run as an ordinary user over a cache that holds other users' files. Only root can
//! set such a cache up, so the test does that and then runs itself again as uid 1000 (`setpriv`).
//!
//! Real files, as root: only inside the test container. Not part of CI.

use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::{PermissionsExt, chown};
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use tidewise_container_tests::require_container;
use tidewise_core::app_caches::{delete_caches, scan};
use tidewise_core::cache_home::CacheHome;
use tidewise_core::delete::Why;
use tidewise_core::walk::Limits;

const PERSON: u32 = 1000;
const OTHER: u32 = 1001;
const HOME: &str = "/var/tmp/tidewise-delete";
const AS_PERSON: &str = "TIDEWISE_AS_PERSON";
const NAME: &str = "app_delete_leaves_and_counts_what_belongs_to_others";

fn assert_inside_the_test_container() {
    let guard = require_container();
    assert!(
        guard.is_ok(),
        "refusing to run: {}",
        guard.err().map(|why| why.to_string()).unwrap_or_default()
    );
}

/// A folder or file of `owner`'s, writable by nobody else.
fn make(below: &str, owner: u32, folder: bool) {
    let path = Path::new(HOME).join(below);
    if folder {
        fs::create_dir_all(&path).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    } else {
        fs::write(&path, below).unwrap();
    }
    chown(&path, Some(owner), Some(owner)).unwrap();
}

#[test]
#[ignore = "makes other users' files as root: only inside the test container (tests/container/run.sh)"]
fn app_delete_leaves_and_counts_what_belongs_to_others() {
    // In both halves: the second one deletes, and only an environment variable picks it.
    assert_inside_the_test_container();
    if std::env::var_os(AS_PERSON).is_some() {
        return delete_as_the_person();
    }
    make("", PERSON, true);
    make(".cache", PERSON, true);
    make(".cache/app", PERSON, true);
    make(".cache/app/mine", PERSON, false);
    make(".cache/app/roots", 0, false);
    make(".cache/app/theirs", OTHER, true);
    make(".cache/app/theirs/file", OTHER, false);
    make(".cache/app/sub", PERSON, true);
    make(".cache/app/sub/mine", PERSON, false);
    make(".cache/app/sub/roots", 0, false);
    make(".cache/roots-folder", 0, true);
    make(".cache/roots-folder/file", 0, false);

    let status = Command::new("/usr/bin/setpriv")
        .args([
            &format!("--reuid={PERSON}"),
            &format!("--regid={PERSON}"),
            "--clear-groups",
            "--",
        ])
        .arg(std::env::current_exe().unwrap())
        .args([NAME, "--exact", "--ignored", "--nocapture"])
        .env(AS_PERSON, "1")
        .status()
        .unwrap();
    assert!(status.success());
}

fn delete_as_the_person() {
    let cache = Path::new(HOME).join(".cache");
    let proc_root = Path::new("/proc");
    let of = CacheHome::new(None, None, None, Some(HOME.as_ref())).unwrap();
    let found = scan(&of, proc_root, PERSON, &Limits::default(), &|| {
        Duration::ZERO
    })
    .unwrap();
    let names: Vec<OsString> = ["app", "roots-folder"].map(OsString::from).into();
    let done = delete_caches(&found, &names, proc_root, PERSON, &mut |_| {}).unwrap();

    let app = &done[0].deleted;
    let mut left: Vec<(String, Why)> = app
        .left
        .iter()
        .map(|left| (left.path.display().to_string(), left.why))
        .collect();
    left.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(
        left,
        [
            ("app/roots".to_string(), Why::OtherOwner),
            ("app/sub/roots".to_string(), Why::OtherOwner),
            ("app/theirs".to_string(), Why::OtherOwner),
        ]
    );
    assert_eq!((app.files, app.not_yours), (2, 3));
    assert_eq!(done[1].deleted.left[0].why, Why::OtherOwner);

    let there = |below: &str| cache.join(below).exists();
    assert!(!there("app/mine") && !there("app/sub/mine"));
    for kept in [
        "app/roots",
        "app/sub/roots",
        "app/theirs/file",
        "roots-folder/file",
    ] {
        assert!(there(kept), "{kept}");
    }
}
