//! What moves the stamp Tidewise watches to know that installed packages changed (WBS 6.31):
//! `tidewise_pacman::{local_db_dir, db_stamp}` against the real pacman.
//!
//! Real pacman, as root, inside the Tidewise test container only (`tests/container/run.sh local_stamp`).

use std::path::PathBuf;

use tidewise_pacman::{DbStamp, db_stamp, local_db_dir};

mod common;
use common::*;

fn stamp_now() -> DbStamp {
    db_stamp(&local_db_dir().unwrap())
}

fn run_pacman(args: &[&str]) {
    let output = pacman(args);
    assert!(
        output.status.success(),
        "pacman {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn local_stamp_install_upgrade_and_remove_each_move_it() {
    assert_inside_the_test_container();
    reset_world();
    assert_eq!(
        local_db_dir().unwrap(),
        PathBuf::from("/var/lib/pacman/local")
    );

    let before = stamp_now();
    // Reading changes nothing.
    run_pacman(&["-Qi"]);
    assert_eq!(stamp_now(), before);

    install_directly(&["tidewise-dummy-upd"]);
    let installed = stamp_now();
    assert_ne!(installed, before, "install");

    add_newer("tidewise-dummy-upd-2.0-1-any.pkg.tar.zst");
    // A refresh of the package lists installs nothing.
    assert_eq!(stamp_now(), installed);
    install_directly(&["tidewise-dummy-upd"]);
    let upgraded = stamp_now();
    assert_ne!(upgraded, installed, "upgrade");

    run_pacman(&["-R", "--noconfirm", "--", "tidewise-dummy-upd"]);
    assert_ne!(stamp_now(), upgraded, "remove");
}

/// The known limit: `-D` rewrites a file inside the package's own folder, which leaves `local/` alone. Tidewise's own
/// `-D --asdeps` (after an install) is covered by the reload every finished job does; one run in a terminal is not
/// noticed until a job or a restart.
#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn local_stamp_a_changed_install_reason_does_not_move_it() {
    assert_inside_the_test_container();
    reset_world();
    install_directly(&["tidewise-dummy-hello"]);

    let before = stamp_now();
    run_pacman(&["-D", "--asdeps", "--", "tidewise-dummy-hello"]);
    assert_eq!(
        install_reason("tidewise-dummy-hello"),
        "Installed as a dependency for another package"
    );
    assert_eq!(stamp_now(), before);
}
