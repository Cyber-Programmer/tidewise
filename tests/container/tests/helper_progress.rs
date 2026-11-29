//! What the real helper, as root, reports while real pacman downloads (WBS 6.17): the steps, the download figures read
//! from the files pacman writes, and pacman's own lines. The downloads come from a slow mirror on 127.0.0.1 (the
//! container has no network).
//!
//! Real pacman, as root: only inside the test container (`tests/container/run.sh`).

use std::fs;

mod common;
mod mirror;
use common::*;
use mirror::{BASE, Mirror, Policy, Timeline, make_package};

const PACKAGE: &str = "m-big";
const SIZE: usize = 200_000;

/// A world with one more repository, served by a mirror on 127.0.0.1: `m-extra`, holding one 200 kB package.
fn world_with_a_mirror() -> Mirror {
    reset_world();
    let mirror_dir = format!("{BASE}/mirror/m-extra");
    if !std::path::Path::new(&mirror_dir).exists() {
        make_package("m-extra", PACKAGE, SIZE, None);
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
    mirror
}

fn slow(mirror: &Mirror, rate: usize) {
    mirror.set(Policy { rate, stall: None });
}

/// The number after `"key":` in a line.
fn number(line: &str, key: &str) -> Option<u64> {
    let after = line.split(&format!("\"{key}\":")).nth(1)?;
    let digits: String = after.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

fn position(lines: &[&str], wanted: &str) -> usize {
    lines
        .iter()
        .position(|line| line.contains(wanted))
        .unwrap_or_else(|| panic!("no line with {wanted}: {lines:#?}"))
}

#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn an_install_reports_its_steps_its_download_and_pacmans_lines() {
    assert_inside_the_test_container();
    let mirror = world_with_a_mirror();
    let journal = FakeJournal::start();
    let _ = pacman(&["-Rns", "--noconfirm", "--", PACKAGE]);
    let items = confirmed("-S", &[&format!("m-extra/{PACKAGE}")]);
    assert_eq!(items.len(), 1);
    let (request, summary) = install_request(&[("m-extra", PACKAGE)], &[], &items);

    // A leftover from a run that was killed, holding a file named like the package: it must not be counted.
    let file = format!("{PACKAGE}-{}-any.pkg.tar.zst", items[0].version);
    let stale = "/var/cache/pacman/pkg/download-stale";
    fs::create_dir_all(stale).unwrap();
    fs::write(format!("{stale}/{file}.part"), vec![0u8; 10 * SIZE]).unwrap();

    slow(&mirror, 25_000);
    let ran = run(&summary, request.as_bytes());
    assert_eq!(ran.status.code(), Some(0), "{}\n{}", ran.stdout, ran.stderr);
    let lines = ran.lines();
    assert_eq!(lines.last(), Some(&"{\"finished\":\"ok\"}"));

    let reading = position(&lines, "{\"step\":\"reading_details\"}");
    let choices = position(&lines, "{\"step\":\"checking_choices\"}");
    let verifying = position(&lines, "{\"step\":\"verifying_downloads\"}");
    assert!(reading < choices && choices < verifying);

    let figures: Vec<(usize, &str)> = lines
        .iter()
        .enumerate()
        .filter(|(_, line)| line.starts_with("{\"activity\":{\"packages\""))
        .map(|(at, line)| (at, *line))
        .collect();
    assert!(figures.len() >= 4, "{lines:#?}");
    assert!(
        figures
            .iter()
            .all(|(at, _)| choices < *at && *at < verifying)
    );
    let bytes: Vec<u64> = figures
        .iter()
        .map(|(_, line)| number(line, "bytes").unwrap())
        .collect();
    assert!(bytes.windows(2).all(|pair| pair[0] <= pair[1]), "{bytes:?}");
    // It grew while downloading, and the stale folder's file never counted.
    assert!(
        bytes.iter().any(|b| *b > 0 && *b < SIZE as u64),
        "{bytes:?}"
    );
    assert!(bytes.iter().all(|b| *b < SIZE as u64 + 20_000), "{bytes:?}");
    assert!(
        figures
            .iter()
            .any(|(_, line)| line.contains("\"current\":0")),
        "{figures:?}"
    );

    let installing = format!("{{\"output\":\"installing {PACKAGE}...\"}}");
    assert!(lines.contains(&installing.as_str()), "{lines:#?}");
    // Nothing from the dry run (its exact line) or the check (its question). The real run prints its own table.
    let dry_run = format!("{{\"output\":\"m-extra/{PACKAGE} {}\"}}", items[0].version);
    assert!(!lines.contains(&dry_run.as_str()), "{lines:#?}");
    assert!(!lines.iter().any(|l| l.contains("Proceed with download?")));
    assert_eq!(installed_version(PACKAGE).as_deref(), Some("1.0-1"));
    // The leftover is left alone.
    assert!(std::path::Path::new(&format!("{stale}/{file}.part")).exists());
    assert_eq!(journal.datagrams().len(), 2);
}

#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn an_update_reports_the_package_lists_while_it_syncs() {
    assert_inside_the_test_container();
    let mirror = world_with_a_mirror();
    let _journal = FakeJournal::start();
    install_directly(&["tidewise-dummy-upd"]);
    add_newer("tidewise-dummy-upd-2.0-1-any.pkg.tar.zst");
    let items = confirmed("-Su", &[]);
    let (request, summary) = update_request(&items);

    // The list is a few hundred bytes: this makes it take some seconds.
    slow(&mirror, 100);
    // An empty private folder, so the sync really downloads.
    let _ = fs::remove_file(format!("{PRIVATE_LISTS}sync/m-extra.db"));
    let ran = run(&summary, request.as_bytes());
    assert_eq!(ran.status.code(), Some(0), "{}\n{}", ran.stdout, ran.stderr);
    let lines = ran.lines();

    let order = [
        "\"getting_lists\"",
        "\"reading_details\"",
        "\"checking_choices\"",
        "\"checking_again\"",
        "\"verifying_downloads\"",
    ]
    .map(|step| position(&lines, step));
    assert!(order.windows(2).all(|pair| pair[0] < pair[1]), "{order:?}");

    let lists: Vec<&&str> = lines
        .iter()
        .filter(|line| line.starts_with("{\"activity\":{\"lists\""))
        .collect();
    assert!(
        lists
            .iter()
            .any(|line| line.contains("\"repo\":\"m-extra\"")),
        "{lines:#?}"
    );
    assert!(
        lines
            .iter()
            .any(|l| l.contains("{\"output\":\":: Synchronizing package databases...\"}")),
        "{lines:#?}"
    );
    assert_eq!(
        installed_version("tidewise-dummy-upd").as_deref(),
        Some("2.0-1")
    );
}
