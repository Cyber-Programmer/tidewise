//! What the app sees of the real helper's job (WBS 6.25b): its own `look` and `decide` against the helper running
//! pacman as root. The app itself only reads.
//!
//! Only inside the test container (`tests/container/run.sh`).

use std::fs;
use std::path::Path;
use std::process::{Child, Stdio};
use std::thread::JoinHandle;
use std::time::Duration;

use tidewise_app::job_look::{Places, boot_id, look};
use tidewise_app::reattach::{Answer, Lock, ShownKey, decide};

mod common;
use common::*;

/// The user the app and `pkexec` would name.
const CALLER: u32 = 1000;
/// The marker the slow package's install script leaves when it starts.
const SLOW_STARTED: &str = "/tmp/tidewise-slow-a-started";
const DB_LOCK: &str = "/var/lib/pacman/db.lck";

fn fresh() -> FakeJournal {
    reset_world();
    let _ = fs::remove_file(SLOW_STARTED);
    FakeJournal::start()
}

/// A slow install asked for by `CALLER`, started and waiting in its install script.
fn start_slow_install() -> (Child, JoinHandle<()>) {
    let package = "tidewise-dummy-slow-a";
    let items = confirmed("-S", &[&format!("{REPO}/{package}")]);
    let (request, summary) = install_request(&[(REPO, package)], &[], &items);
    let mut child = spawn(
        HELPER,
        &[&summary],
        &[("PKEXEC_UID", &CALLER.to_string())],
        Stdio::piped(),
        Stdio::piped(),
    );
    let writer = feed(&mut child, request.as_bytes());
    assert!(
        wait_for_file(SLOW_STARTED, Duration::from_secs(30)),
        "the install never started"
    );
    (child, writer)
}

/// Long enough after the last status write for a new `db.lck` not to count as the dead job's own (2 s).
fn status_is_old() -> bool {
    fs::metadata("/run/tidewise-job/status.json")
        .unwrap()
        .modified()
        .unwrap()
        .elapsed()
        .is_ok_and(|age| age > Duration::from_millis(2500))
}

fn seen_by(me: u32) -> Answer {
    decide(look(&Places::system()), me, &boot_id(), None)
}

#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn app_reattach_watches_a_running_job_and_then_finds_its_result() {
    assert_inside_the_test_container();
    let _journal = fresh();
    let (mut helper, writer) = start_slow_install();

    let seen = look(&Places::system());
    assert_eq!(seen.lock, Lock::Held(helper.id()), "{seen:?}");
    assert!(seen.db_lock);
    match seen_by(CALLER) {
        Answer::Watch(status) => {
            assert_eq!(status.helper_pid, helper.id());
            assert_eq!(status.outcome, None);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(seen_by(CALLER + 1), Answer::OtherUser);

    let ended = wait_up_to(&mut helper, Duration::from_secs(60)).expect("it did not finish");
    writer.join().unwrap();
    assert_eq!(ended.code(), Some(0));

    assert_eq!(look(&Places::system()).lock, Lock::Free);
    let Answer::Ended(status) = seen_by(CALLER) else {
        panic!("{:?}", seen_by(CALLER));
    };
    let key = ShownKey::of(&boot_id(), &status);
    assert_eq!(
        decide(look(&Places::system()), CALLER, &boot_id(), Some(&key)),
        Answer::Normal
    );
    assert_eq!(seen_by(CALLER + 1), Answer::Normal);
}

/// The helper killed while pacman goes on: never "another program" with its restart advice.
#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn app_reattach_a_killed_helper_stopped_reporting_then_is_unknown() {
    assert_inside_the_test_container();
    let _journal = fresh();
    let (mut helper, writer) = start_slow_install();
    // Killed at once: even without a status write after pacman took its lock, that lock is the job's own.
    helper.kill().unwrap();
    helper.wait().unwrap();
    writer.join().unwrap();

    assert!(Path::new(DB_LOCK).exists(), "pacman is still at work");
    assert!(matches!(seen_by(CALLER), Answer::StoppedReporting(_)));
    wait_for(|| !Path::new(DB_LOCK).exists());
    assert!(matches!(seen_by(CALLER), Answer::Unknown(_)));

    // A pacman started later takes a lock newer than the dead job's status.
    wait_for(status_is_old);
    fs::write(DB_LOCK, "").unwrap();
    assert!(look(&Places::system()).db_lock_newer);
    assert_eq!(seen_by(CALLER), Answer::OtherProgram);
    fs::remove_file(DB_LOCK).unwrap();
}

#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn app_reattach_pacmans_lock_without_a_job_is_another_program() {
    assert_inside_the_test_container();
    let _journal = fresh();
    fs::write(DB_LOCK, "").unwrap();
    // Whatever an earlier test left: this user has no job.
    assert_eq!(seen_by(CALLER + 7), Answer::OtherProgram);
    assert!(Path::new(DB_LOCK).exists(), "the app only looks");
    fs::remove_file(DB_LOCK).unwrap();
}
