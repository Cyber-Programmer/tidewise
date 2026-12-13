//! What the cache looks like while pacman downloads, and after it is killed (WBS 8.4, reading R1f): a measurement
//! behind decision 0022. The download comes from a slow mirror on 127.0.0.1.
//!
//! Real pacman, as root, inside the Tidewise test container only (`tests/container/run.sh cleaner`).

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

mod common;
mod mirror;
use common::*;
use mirror::{BASE, Mirror, Timeline, at_rate, make_package};

const CACHE: &str = "/var/cache/pacman/pkg";
const LOCK: &str = "/var/lib/pacman/db.lck";

/// Every entry of the cache, one level into folders, with owner and mode.
fn listing() -> Vec<String> {
    let mut lines = Vec::new();
    let mut folders = vec![CACHE.to_string()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            let Ok(data) = fs::symlink_metadata(&path) else {
                continue;
            };
            let kind = if data.is_dir() { "dir " } else { "file" };
            lines.push(format!(
                "{kind} uid={} mode={:o} size={} {}",
                data.uid(),
                data.mode() & 0o7777,
                data.len(),
                path.strip_prefix(CACHE).unwrap().display()
            ));
            if data.is_dir() {
                folders.push(path.display().to_string());
            }
        }
    }
    lines.sort();
    lines
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn cleaner_lock_and_leftovers_of_a_download() {
    assert_inside_the_test_container();
    reset_world();
    let _ = fs::remove_dir_all(CACHE);
    fs::create_dir_all(CACHE).unwrap();
    make_package("m-extra", "m-big", 200_000, None);
    assert!(Path::new(&format!("{BASE}/mirror/m-extra")).exists());
    let mirror = Mirror::start("A", Timeline::new());
    let conf = fs::read_to_string("/etc/pacman.conf").unwrap();
    fs::write(
        "/etc/pacman.conf",
        format!(
            "{conf}\n[m-extra]\nSigLevel = Never\nServer = http://127.0.0.1:{}/m-extra\n",
            mirror.port
        ),
    )
    .unwrap();
    assert!(pacman(&["-Syy"]).status.success());
    mirror.set(at_rate(10_000));

    // Its own process group, so that the kill below also takes pacman's download process.
    let mut running = Command::new("/usr/bin/pacman")
        .args(["-Sw", "--noconfirm", "--", "m-big"])
        .env_clear()
        .env("PATH", "/usr/bin")
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_secs(5));
    let during = listing();
    let lock_during = Path::new(LOCK).exists();
    let cleaner = pacman(&["-Sc", "--noconfirm"]);
    let during_after_sc = listing();

    let group = format!("-{}", running.id());
    assert!(
        Command::new("/usr/bin/kill")
            .args(["-KILL", "--", &group])
            .status()
            .unwrap()
            .success()
    );
    running.wait().unwrap();
    std::thread::sleep(Duration::from_secs(1));
    let after_kill = listing();
    let lock_after_kill = Path::new(LOCK).exists();
    // Only so that the next pacman can run: the lock is this test's own leftover, in a throwaway container.
    let _ = fs::remove_file(LOCK);
    let after = pacman(&["-Sc", "--noconfirm"]);
    let after_clean = listing();

    println!("=== FIXTURE pacman-lock.txt");
    println!("--- during the download: db.lck there: {lock_during}\n{during:#?}");
    println!(
        "--- `pacman -Sc` meanwhile: exit {:?}\n{}{}",
        cleaner.status.code(),
        text(&cleaner.stdout),
        text(&cleaner.stderr)
    );
    println!("--- cache after that\n{during_after_sc:#?}");
    println!("--- after SIGKILL: db.lck there: {lock_after_kill}\n{after_kill:#?}");
    println!(
        "--- `pacman -Sc` then: exit {:?}\n{}{}",
        after.status.code(),
        text(&after.stdout),
        text(&after.stderr)
    );
    println!("--- cache at the end\n{after_clean:#?}");
    println!("=== END FIXTURE");

    assert!(lock_during, "pacman holds its lock while downloading");
    assert!(!cleaner.status.success(), "a second pacman is refused");
    assert!(lock_after_kill, "a killed pacman leaves its lock behind");
    // `-Sc` takes neither the folder a killed download left, nor the half-downloaded file in it.
    assert!(
        after_clean
            .iter()
            .any(|line| line.contains(" download-") && line.starts_with("dir "))
    );
    assert!(after_clean.iter().any(|line| line.ends_with(".part")));
    reset_world();
}
