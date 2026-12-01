//! Measurement for WBS 6.22: can the install check run as root in a folder of its own whose `sync` is a link to
//! pacman's real one, instead of on a copy of the lists? It must print what the copy prints and write nothing through
//! the links, however it ends.
//!
//! No helper code is used: this is pacman 7.1.0 itself. Nothing is removed (see `check_folder_world`).
//!
//! Real pacman, inside the Tidewise test container only (`tests/container/run.sh`).

use std::io::Read;
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex};

mod check_folder_world;
mod common;
use check_folder_world::*;
use common::*;

/// Runs `target` in a linked folder and in a copied one, and holds both to the same answer with the real side untouched.
fn compare(name: &str, target: &str) -> (Option<i32>, String, String) {
    setup();
    assert!(!Path::new(REAL_LOCK).exists());
    let copy = copied_folder(&format!("copy-{name}"));
    let linked = check_folder(&format!("check-{name}"));

    let reference = said(&run_check(&copy, target));
    let before = real_side();
    let found = said(&run_check(&linked, target));
    let after = real_side();

    println!("MEASURED {name}: {found:?}");
    assert_eq!(found, reference, "{name}: not what the copy gives");
    assert_eq!(after, before, "{name}: something real changed");
    assert!(!Path::new(REAL_LOCK).exists());
    assert_folder_as_made(&linked);
    assert!(
        names_in(REAL_CACHE)
            .iter()
            .all(|file| !file.starts_with("tidewise-dummy-"))
    );
    found
}

#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn check_folder_a_package_that_is_not_cached() {
    let (exit, stdout, stderr) = compare("plain", PLAIN);
    // The check of decision 0011: the list, then "no" to the download at end of input.
    assert_eq!(exit, Some(1), "{stdout}\n{stderr}");
    assert!(stdout.contains("tidewise-dummy-hello"), "{stdout}");
    assert!(stderr.contains("Proceed with download?"), "{stderr}");
}

#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn check_folder_a_provider_question() {
    let (exit, stdout, stderr) = compare("asks", ASKS);
    assert_eq!(exit, Some(1), "{stdout}\n{stderr}");
    assert!(
        stdout.contains("providers available for tidewise-virtual"),
        "{stdout}"
    );
}

#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn check_folder_a_target_that_is_not_there() {
    let (exit, stdout, stderr) = compare("missing", MISSING);
    assert_eq!(exit, Some(1), "{stdout}\n{stderr}");
    assert!(stderr.contains("target not found"), "{stderr}");
}

/// pacman is killed while it waits at its provider question, with its private lock taken. Only that folder keeps
/// something; the next check, in a new folder, is as good as any.
#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn check_folder_a_killed_check_blocks_nothing() {
    setup();
    assert!(!Path::new(REAL_LOCK).exists());
    let killed = check_folder("check-killed");
    let before = real_side();

    // A pipe the test keeps open: pacman waits for an answer instead of reading end of input.
    let mut child = check_command(&killed, ASKS)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let seen = Arc::new(Mutex::new(Vec::<u8>::new()));
    let streams: [Box<dyn Read + Send>; 2] = [
        Box::new(child.stdout.take().unwrap()),
        Box::new(child.stderr.take().unwrap()),
    ];
    let readers = streams.map(|mut stream| {
        let seen = Arc::clone(&seen);
        std::thread::spawn(move || {
            let mut chunk = [0u8; 4096];
            while let Ok(n) = stream.read(&mut chunk) {
                if n == 0 {
                    break;
                }
                seen.lock().unwrap().extend_from_slice(&chunk[..n]);
            }
        })
    });
    wait_for(|| String::from_utf8_lossy(&seen.lock().unwrap()).contains("Enter a number"));
    assert!(child.try_wait().unwrap().is_none(), "pacman did not wait");
    assert!(Path::new(&format!("{killed}/db.lck")).exists());
    assert!(!Path::new(REAL_LOCK).exists(), "the real lock was taken");
    child.kill().unwrap(); // SIGKILL
    assert_eq!(child.wait().unwrap().code(), None);
    for reader in readers {
        reader.join().unwrap();
    }

    assert_eq!(real_side(), before, "something real changed");
    assert!(!Path::new(REAL_LOCK).exists());
    assert_eq!(names_in(&killed), ["cache", "db.lck", "local", "sync"]);
    assert!(names_in(&format!("{killed}/cache")).is_empty());

    // The same folder would refuse: that is what blocked every install until a restart.
    let again = said(&run_check(&killed, PLAIN));
    println!("MEASURED same folder again: {again:?}");
    assert!(again.2.contains("unable to lock database"), "{again:?}");

    let (exit, stdout, stderr) = compare("after-kill", PLAIN);
    assert_eq!(exit, Some(1), "{stdout}\n{stderr}");
    assert!(stderr.contains("Proceed with download?"), "{stderr}");
    assert!(
        Path::new(&format!("{killed}/db.lck")).exists(),
        "left as it was"
    );
}
