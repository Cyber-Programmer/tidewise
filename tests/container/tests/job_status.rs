//! The job lock and status file with the real helper as root and real pacman (WBS 6.25a, decision 0013, threat T-27).
//!
//! Only inside the test container (`tests/container/run.sh`).

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

mod common;
use common::*;

const JOB_DIR: &str = "/run/tidewise-job";
const STATUS: &str = "/run/tidewise-job/status.json";
const LOCK: &str = "/run/tidewise-job/lock";
/// The marker the slow package's install script leaves when it starts.
const SLOW_STARTED: &str = "/tmp/tidewise-slow-a-started";

fn install_one(name: &str) -> (String, String) {
    let package = format!("tidewise-dummy-{name}");
    let items = confirmed("-S", &[&format!("{REPO}/{package}")]);
    install_request(&[(REPO, &package)], &[], &items)
}

fn status() -> String {
    fs::read_to_string(STATUS).unwrap()
}

fn owner_and_mode(path: &str) -> (u32, u32, u32) {
    let meta = fs::symlink_metadata(path).unwrap();
    (meta.uid(), meta.gid(), meta.mode() & 0o7777)
}

/// The pids that hold a lock on the job lock file, as `/proc/locks` says (what the app reads).
fn holders() -> Vec<u32> {
    let meta = fs::metadata(LOCK).unwrap();
    let dev = meta.dev();
    let major = ((dev >> 8) & 0xfff) | ((dev >> 32) & !0xfff);
    let minor = (dev & 0xff) | ((dev >> 12) & !0xff);
    let id = format!("{major:02x}:{minor:02x}:{}", meta.ino());
    fs::read_to_string("/proc/locks")
        .unwrap()
        .lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>())
        .filter(|words| words.get(1) == Some(&"FLOCK") && words.get(5) == Some(&id.as_str()))
        .map(|words| words[4].parse().unwrap())
        .collect()
}

/// A world where the slow package can be installed again.
fn fresh() -> FakeJournal {
    reset_world();
    let _ = fs::remove_file(SLOW_STARTED);
    FakeJournal::start()
}

fn start_slow_install() -> (std::process::Child, std::thread::JoinHandle<()>) {
    let (request, summary) = install_one("slow-a");
    let started = spawn_job(&summary, &request, false);
    assert!(
        wait_for_file(SLOW_STARTED, Duration::from_secs(30)),
        "the install never started"
    );
    started
}

/// `setpriv` as `nobody`: any other user of the machine.
fn as_nobody(program: &str, args: &[&str]) -> std::process::Output {
    Command::new("/usr/bin/setpriv")
        .args(["--reuid=65534", "--regid=65534", "--clear-groups", "--"])
        .arg(program)
        .args(args)
        .env_clear()
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn a_real_install_leaves_its_result_and_a_free_lock() {
    assert_inside_the_test_container();
    let journal = fresh();
    let (request, summary) = install_one("hello");
    let ran = run(&summary, request.as_bytes());
    assert_eq!(ran.status.code(), Some(0), "{}\n{}", ran.stdout, ran.stderr);

    assert_eq!(owner_and_mode(JOB_DIR), (0, 0, 0o755));
    assert_eq!(owner_and_mode(STATUS), (0, 0, 0o644));
    assert_eq!(owner_and_mode(LOCK), (0, 0, 0o600));
    let status = status();
    assert!(status.contains("\"outcome\":\"ok\""), "{status}");
    assert!(status.contains("tidewise-dummy-hello"), "{status}");
    assert!(
        status.contains("installing tidewise-dummy-hello..."),
        "{status}"
    );
    assert!(!Path::new(&format!("{JOB_DIR}/status.json.new")).exists());
    assert_eq!(holders(), Vec::<u32>::new());
    assert_eq!(journal.datagrams().len(), 2);
}

#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn while_it_runs_the_helper_holds_the_lock_and_a_second_one_leaves_it_all_alone() {
    assert_inside_the_test_container();
    let journal = fresh();
    let (mut first, writer) = start_slow_install();

    assert_eq!(holders(), [first.id()]);
    let during = status();
    assert!(during.contains("\"outcome\":null"), "{during}");
    assert!(
        during.contains(&format!("\"helper_pid\":{}", first.id())),
        "{during}"
    );

    let (request, summary) = install_one("hello");
    let second = run(&summary, request.as_bytes());
    assert_eq!(second.status.code(), Some(1), "{}", second.stdout);
    assert!(
        second.stdout.contains("database_locked"),
        "{}",
        second.stdout
    );
    assert!(
        status().contains(&format!("\"helper_pid\":{}", first.id())),
        "the second one must not write over it"
    );

    let ended = wait_up_to(&mut first, Duration::from_secs(60)).expect("it did not finish");
    writer.join().unwrap();
    assert_eq!(ended.code(), Some(0));
    assert!(status().contains("\"outcome\":\"ok\""));
    assert_eq!(holders(), Vec::<u32>::new());
    assert_eq!(journal.datagrams().len(), 4);
}

#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn two_jobs_started_together_end_with_one_database_locked_and_neither_hangs() {
    assert_inside_the_test_container();
    let _journal = fresh();
    let (request, summary) = install_one("slow-a");
    let jobs = [
        spawn_job(&summary, &request, false),
        spawn_job(&summary, &request, false),
    ];
    let mut codes = Vec::new();
    for (mut child, writer) in jobs {
        let ended = wait_up_to(&mut child, Duration::from_secs(60)).expect("a job hung");
        writer.join().unwrap();
        let mut stdout = String::new();
        std::io::Read::read_to_string(&mut child.stdout.take().unwrap(), &mut stdout).unwrap();
        codes.push((ended.code(), stdout.contains("database_locked")));
    }
    codes.sort_unstable();
    assert_eq!(codes, [(Some(0), false), (Some(1), true)]);
    assert!(status().contains("\"outcome\":\"ok\""));
}

/// Whether the job lock can be taken right now, by taking it. `/proc/locks` cannot answer that here: in the
/// container's own pid namespace it hides a lock whose taker has exited, even while a child still holds it (review
/// 6.25a R-02).
fn lock_can_be_taken() -> bool {
    Command::new("/usr/bin/flock")
        .args(["-n", LOCK, "/usr/bin/true"])
        .status()
        .unwrap()
        .success()
}

/// A killed helper: the kernel frees its lock, and the file has no result. pacman and its script live on, and must not
/// be holding the lock (the descriptor is close-on-exec).
#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn a_killed_helper_leaves_a_free_lock_and_a_status_without_a_result() {
    assert_inside_the_test_container();
    let _journal = fresh();
    let (mut helper, writer) = start_slow_install();
    assert_eq!(holders(), [helper.id()]);
    assert!(!lock_can_be_taken());

    helper.kill().unwrap();
    helper.wait().unwrap();
    writer.join().unwrap();
    assert!(
        Path::new("/var/lib/pacman/db.lck").exists(),
        "pacman is still at work"
    );
    assert!(
        lock_can_be_taken(),
        "something that outlived the helper holds it"
    );
    assert!(status().contains("\"outcome\":null"));
    // Let pacman finish its script before the next test.
    wait_for(|| !Path::new("/var/lib/pacman/db.lck").exists());
}

#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn another_user_can_read_the_status_and_cannot_take_the_lock_or_change_anything() {
    assert_inside_the_test_container();
    let _journal = fresh();
    let (request, summary) = install_one("hello");
    assert_eq!(run(&summary, request.as_bytes()).status.code(), Some(0));

    let read = as_nobody("/usr/bin/cat", &[STATUS]);
    assert!(read.status.success(), "{read:?}");
    assert_eq!(read.stdout, fs::read(STATUS).unwrap());
    // `flock` opens the file read-only to lock it, so mode 0600 is what keeps a user from holding it.
    let locked = as_nobody("/usr/bin/flock", &["-n", "-s", LOCK, "/usr/bin/true"]);
    assert!(!locked.status.success(), "{locked:?}");
    for args in [
        vec!["/usr/bin/touch", "/run/tidewise-job/mine"],
        vec!["/usr/bin/rm", STATUS],
        vec!["/usr/bin/truncate", "-s", "0", STATUS],
    ] {
        let attempt = as_nobody(args[0], &args[1..]);
        assert!(!attempt.status.success(), "{args:?}: {attempt:?}");
    }
}

/// Review 6.25a R-01, as root: a job whose status cannot be written must not leave the earlier job's "ok" behind. A
/// folder where the staged file goes stands in for a full `/run`.
#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn a_job_that_cannot_write_its_status_empties_the_earlier_one() {
    assert_inside_the_test_container();
    let journal = fresh();
    let (request, summary) = install_one("hello");
    assert_eq!(run(&summary, request.as_bytes()).status.code(), Some(0));
    assert!(status().contains("\"outcome\":\"ok\""));
    folder(&format!("{JOB_DIR}/status.json.new"), 0o755);
    let _ = journal.datagrams();

    let (request, summary) = install_one("lib");
    let ran = run(&summary, request.as_bytes());
    assert_eq!(ran.status.code(), Some(0), "{}\n{}", ran.stdout, ran.stderr);
    assert_eq!(status(), "");
    assert_eq!(owner_and_mode(STATUS), (0, 0, 0o644));
    let entries = journal.datagrams();
    assert_eq!(entries.len(), 3, "{entries:?}");
    assert!(entries[2].contains("TIDEWISE_STAGE=status_not_written\n"));
}

#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn a_job_folder_that_is_not_what_it_should_be_refuses_the_job() {
    assert_inside_the_test_container();
    let _journal = fresh();
    let (request, summary) = install_one("hello");
    folder(JOB_DIR, 0o777);
    let ran = run(&summary, request.as_bytes());
    assert_eq!(ran.status.code(), Some(1), "{}", ran.stdout);
    // The helper's own stop is a code since 6.7a; the words ("working folder") are the app's.
    assert!(
        ran.stdout
            .contains("{\"helper_stopped\":\"job_folder_unusable\"}"),
        "{}",
        ran.stdout
    );
    assert_eq!(installed_version("tidewise-dummy-hello"), None);
    assert_eq!(mode_of(JOB_DIR), 0o777, "not repaired");
    folder(JOB_DIR, 0o755);
}
