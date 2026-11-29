//! Which cache folder pacman downloads into when `pacman.conf` names more than one (WBS 6.17).
//!
//! The helper watches one folder to report download progress, so its choice rests on this. pacman.conf(5): the folders
//! "are tried in the order they are listed", and a missing file "will be downloaded to the first cache directory with
//! write access". These runs show what that means for a folder that is missing, read-only or not a folder.
//!
//! Real pacman, as root, inside the Tidewise test container only (`tests/container/run.sh`).

use std::fs;
use std::path::Path;

mod common;
use common::*;

const ROOT: &str = "/tmp/cachedir";
const PACKAGE: &str = "tidewise-dummy-hello";

/// Downloads the dummy package with `first` listed before a good second folder, and says where it landed.
fn download_with(case: &str, first: &str) -> (Option<i32>, bool, bool) {
    let second = format!("{ROOT}/{case}/second");
    fs::create_dir_all(&second).unwrap();
    let conf = format!("{ROOT}/{case}/pacman.conf");
    fs::write(
        &conf,
        format!(
            "[options]\nArchitecture = auto\nSigLevel = Never\nDownloadUser = alpm\nCacheDir = {first}\n\
             CacheDir = {second}\n\n[tidewise-test]\nServer = file://{REPO_DIR}\n"
        ),
    )
    .unwrap();
    println!(
        "--- {case}: pacman-conf says {:?}",
        String::from_utf8_lossy(
            &std::process::Command::new("/usr/bin/pacman-conf")
                .args(["--config", &conf, "CacheDir"])
                .output()
                .unwrap()
                .stdout
        )
    );
    let output = pacman(&[
        "-Sw",
        "--noconfirm",
        "--config",
        &conf,
        "--logfile",
        "/dev/null",
        "--",
        PACKAGE,
    ]);
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    println!("exit {:?}\nstderr: {stderr}", output.status.code());
    let holds_package = |dir: &str| {
        fs::read_dir(dir).is_ok_and(|entries| {
            entries.flatten().any(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(&format!("{PACKAGE}-"))
            })
        })
    };
    let landed = (holds_package(first), holds_package(&second));
    println!("in first: {}, in second: {}", landed.0, landed.1);
    (output.status.code(), landed.0, landed.1)
}

#[test]
#[ignore = "real pacman as root: only inside the test container"]
fn which_cache_folder_pacman_downloads_into_when_there_are_two() {
    assert_inside_the_test_container();

    // A missing folder is made, and used.
    let missing = format!("{ROOT}/missing/not-there");
    assert_eq!(download_with("missing", &missing), (Some(0), true, false));
    assert!(Path::new(&missing).is_dir());

    // `/sys` is mounted read-only in the container. An existing folder there is passed over, and so is a missing one
    // that cannot be made.
    assert_eq!(
        download_with("read-only", "/sys/kernel"),
        (Some(0), false, true)
    );
    assert_eq!(
        download_with("uncreatable", "/sys/tidewise-cache"),
        (Some(0), false, true)
    );

    // Something that is not a folder is NOT passed over: pacman fails.
    let file = format!("{ROOT}/a-file/first");
    fs::create_dir_all(format!("{ROOT}/a-file")).unwrap();
    fs::write(&file, b"not a folder").unwrap();
    assert_eq!(download_with("a-file", &file), (Some(1), false, false));

    // A folder without a write bit is passed over, although root could write there.
    let locked = format!("{ROOT}/mode-555/first");
    fs::create_dir_all(&locked).unwrap();
    run_ok("/usr/bin/chmod", &["555", &locked]);
    assert_eq!(download_with("mode-555", &locked), (Some(0), false, true));
}

fn run_ok(program: &str, args: &[&str]) {
    assert!(
        std::process::Command::new(program)
            .args(args)
            .status()
            .unwrap()
            .success()
    );
}
