//! What the real helper, as root, reports as the download total and the bytes while real pacman downloads (WBS 6.26,
//! decision 0019): the total is pacman's own `%s` of the dry run, and the bytes count only what this run fetches,
//! so they are the same kind of number. Two cases that used to break that: an old `.part` pacman resumes, and a
//! package that is already in the cache. The downloads come from a slow mirror on 127.0.0.1 (the container has no
//! network).
//!
//! Real pacman, as root: only inside the test container (`tests/container/run.sh`).

use std::fs;

mod common;
mod mirror;
use common::*;
use mirror::{BASE, Mirror, Policy, Timeline, make_package};

const BIG: &str = "m-big";
const SMALL: &str = "m-small";
const BIG_SIZE: usize = 200_000;
const SMALL_SIZE: usize = 60_000;
const CACHE: &str = "/var/cache/pacman/pkg";

fn file_of(name: &str) -> String {
    format!("{name}-1.0-1-any.pkg.tar.zst")
}

fn mirror_file(name: &str) -> String {
    format!("{BASE}/mirror/m-extra/{}", file_of(name))
}

/// A world with one more repository, served by a mirror on 127.0.0.1: `m-extra`, holding two packages.
fn world_with_a_mirror() -> Mirror {
    reset_world();
    if !std::path::Path::new(&format!("{BASE}/mirror/m-extra")).exists() {
        make_package("m-extra", BIG, BIG_SIZE, None);
        make_package("m-extra", SMALL, SMALL_SIZE, None);
    }
    let mirror = Mirror::start("A", Timeline::new());
    let conf = fs::read_to_string("/etc/pacman.conf").unwrap();
    let conf = conf.split("\n[m-extra]").next().unwrap();
    fs::write(
        "/etc/pacman.conf",
        format!(
            "{conf}\n[m-extra]\nSigLevel = Never\nServer = http://127.0.0.1:{}/m-extra\n",
            mirror.port
        ),
    )
    .unwrap();
    assert!(pacman(&["-Syy"]).status.success());
    for name in [BIG, SMALL] {
        let _ = pacman(&["-Rns", "--noconfirm", "--", name]);
        let _ = fs::remove_file(format!("{CACHE}/{}", file_of(name)));
        let _ = fs::remove_file(format!("{CACHE}/{}.part", file_of(name)));
    }
    mirror
}

/// The number after `"key":` in a line.
fn number(line: &str, key: &str) -> Option<u64> {
    let after = line.split(&format!("\"{key}\":")).nth(1)?;
    let digits: String = after.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

/// (bytes, total) of every package reading in a run's lines.
fn readings(lines: &[&str]) -> Vec<(u64, Option<u64>)> {
    lines
        .iter()
        .filter(|line| line.starts_with("{\"activity\":{\"packages\""))
        .map(|line| (number(line, "bytes").unwrap(), number(line, "total")))
        .collect()
}

fn len_of(path: &str) -> u64 {
    fs::metadata(path).unwrap().len()
}

#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn a_resumed_part_is_neither_counted_as_downloaded_nor_left_out_of_the_total() {
    assert_inside_the_test_container();
    let mirror = world_with_a_mirror();
    let _journal = FakeJournal::start();
    let items = confirmed("-S", &[&format!("m-extra/{BIG}")]);
    let (request, summary) = install_request(&[("m-extra", BIG)], &[], &items);

    // What `Ctrl-C` leaves behind: the first half of the package as a top-level `.part` in the cache folder.
    let whole = fs::read(mirror_file(BIG)).unwrap();
    let half = whole.len() / 2;
    fs::write(format!("{CACHE}/{}.part", file_of(BIG)), &whole[..half]).unwrap();

    mirror.set(Policy {
        rate: 25_000,
        stall: None,
    });
    let ran = run(&summary, request.as_bytes());
    assert_eq!(ran.status.code(), Some(0), "{}\n{}", ran.stdout, ran.stderr);
    let lines = ran.lines();
    assert_eq!(lines.last(), Some(&"{\"finished\":\"ok\"}"));

    let readings = readings(&lines);
    assert!(readings.len() >= 3, "{lines:#?}");
    // The total is pacman's own `%s`: the file's size minus the part.
    let total = (whole.len() - half) as u64;
    assert!(
        readings.iter().all(|(_, t)| *t == Some(total)),
        "{readings:?} (want total {total})"
    );
    // The bytes start from nothing, never pass the total, and get most of the way there.
    let bytes: Vec<u64> = readings.iter().map(|(b, _)| *b).collect();
    assert!(bytes.windows(2).all(|pair| pair[0] <= pair[1]), "{bytes:?}");
    assert!(bytes.iter().all(|b| *b <= total), "{bytes:?} total {total}");
    assert!(
        bytes[0] < total / 2,
        "the first reading must not start at the old part: {bytes:?}"
    );
    assert!(*bytes.last().unwrap() >= total / 2, "{bytes:?}");
    assert_eq!(installed_version(BIG).as_deref(), Some("1.0-1"));
}

#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn a_package_already_in_the_cache_is_not_in_the_total_and_does_not_hold_the_bar_back() {
    assert_inside_the_test_container();
    let mirror = world_with_a_mirror();
    let _journal = FakeJournal::start();
    let items = confirmed(
        "-S",
        &[&format!("m-extra/{BIG}"), &format!("m-extra/{SMALL}")],
    );
    assert_eq!(items.len(), 2);
    let (request, summary) = install_request(&[("m-extra", BIG), ("m-extra", SMALL)], &[], &items);

    // One package is already there, complete.
    fs::copy(mirror_file(SMALL), format!("{CACHE}/{}", file_of(SMALL))).unwrap();

    mirror.set(Policy {
        rate: 50_000,
        stall: None,
    });
    let ran = run(&summary, request.as_bytes());
    assert_eq!(ran.status.code(), Some(0), "{}\n{}", ran.stdout, ran.stderr);
    let lines = ran.lines();
    assert_eq!(lines.last(), Some(&"{\"finished\":\"ok\"}"));

    let readings = readings(&lines);
    assert!(readings.len() >= 3, "{lines:#?}");
    // Only the package that is fetched is in the total.
    let total = len_of(&mirror_file(BIG));
    assert!(
        readings.iter().all(|(_, t)| *t == Some(total)),
        "{readings:?} (want total {total})"
    );
    let bytes: Vec<u64> = readings.iter().map(|(b, _)| *b).collect();
    assert!(bytes.iter().all(|b| *b <= total), "{bytes:?} total {total}");
    // The bar gets to the end: the last look is within a second or two of the finish (50 kB/s).
    assert!(
        *bytes.last().unwrap() + 120_000 >= total,
        "{bytes:?} total {total}"
    );
    assert_eq!(installed_version(BIG).as_deref(), Some("1.0-1"));
    assert_eq!(installed_version(SMALL).as_deref(), Some("1.0-1"));
}
