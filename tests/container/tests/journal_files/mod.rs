//! Journal files made by a test (WBS 8.4 and batch C): `systemd-journal-remote` writes them with entry times the test
//! chooses, and they get the name journald gives an archived file. Nothing of any real journal is used.
//!
//! Only compiled into test binaries that say `mod journal_files;`.
#![allow(dead_code)]

use std::io::Write;
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

pub const SEQUENCE_ID: &str = "11111111111111111111111111111111";
pub const DAY: u64 = 24 * 60 * 60 * 1_000_000;

pub fn now() -> u64 {
    u64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_micros(),
    )
    .unwrap()
}

/// A journal file with one entry at each of `times` (microseconds since 1970), in that order.
pub fn make_journal(path: &str, times: &[u64]) {
    let mut remote = Command::new("/usr/lib/systemd/systemd-journal-remote")
        .args(["--split-mode=none", &format!("--output={path}"), "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let mut entries = String::new();
    for (index, time) in times.iter().enumerate() {
        entries.push_str(&format!(
            "__REALTIME_TIMESTAMP={time}\n__MONOTONIC_TIMESTAMP={}\n\
             _BOOT_ID=22222222222222222222222222222222\n_MACHINE_ID=33333333333333333333333333333333\n\
             MESSAGE=made by a Tidewise test {index}\n\n",
            index + 1
        ));
    }
    remote
        .stdin
        .take()
        .unwrap()
        .write_all(entries.as_bytes())
        .unwrap();
    assert!(remote.wait().unwrap().success());
}

/// The name journald gives an archived file: the sequence id, the first entry's number and its time, in hexadecimal.
pub fn archived_name(first_number: u64, first_time: u64) -> String {
    format!("system@{SEQUENCE_ID}-{first_number:016x}-{first_time:016x}.journal")
}
