//! WBS 6.7a, measured first: what real pacman says, and what the helper sends, when a run FAILS for each of the classes
//! the app is going to word (disk full, conflicting files, signature and keyring, damaged download, network).
//!
//! These are measurements, not tests of a behaviour: each one sets a class up, runs the commands of the helper's flow
//! by hand in the helper's order (the dry run, the download-only check, the real run with the helper's options), then
//! runs the helper itself on a fresh copy of the same set-up, and prints everything between markers:
//!
//!     === FIXTURE <case>.<stage>.<stdout|stderr> ===
//!     ...
//!     === END ===
//!
//! `tests/container/extract-fixtures.sh` cuts a run's output into files under `tests/fixtures/pacman-failure/`, so
//! nothing is typed by hand. Run with `tests/container/run.sh measure_failures --nocapture`.
//!
//! What is the same as in the helper, and what is not:
//! - the dry run and the real run use the helper's own options (`--print --print-format '%r/%n %v'`,
//!   `--noconfirm --ask 66`), root, an empty environment but `PATH` and `LC_ALL=C`, and stdin from `/dev/null`;
//! - the download-only check (`-Sw`, `-Suw`) is run with a cache folder of its own and pacman's real database folder,
//!   not with the helper's check folder of links (6.22). The links lead to the same databases; only the place of
//!   `db.lck` differs;
//! - the helper's own run is the real `tidewise-helper`, so its final line, its notices and the `Details` it sends are
//!   exactly what the app would receive.
//!
//! The packages are made here, at test time, with `bsdtar` and `repo-add` (the image has both and no network is
//! needed), into a repository `tidewise-fail` that these tests add to `pacman.conf`. `CheckSpace` is commented out in
//! the image (Docker's base image does that), so the disk tests switch it on or off on purpose. The small disk is a
//! 64 KiB tmpfs that `run.sh` mounts at `/opt/tidewise-small` for this file only.
//!
//! Real pacman, as root: only inside the test container. Not part of CI.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output, Stdio};

use tidewise_pacman::{FailureKind, judge_failure};

mod common;
use common::*;

const FAIL_REPO: &str = "tidewise-fail";
const FAIL_DIR: &str = "/srv/tidewise-fail";
const BUILD_DIR: &str = "/var/tmp/measure-build";
const KEYS_DIR: &str = "/var/tmp/measure-gnupg";
const PACMAN_KEYRING: &str = "/etc/pacman.d/gnupg";
const SMALL: &str = "/opt/tidewise-small";
const SHARE: &str = "/usr/share/tidewise-fail";
const CHECK_CACHE: &str = "/var/tmp/measure-check-cache/";
const REAL_CACHE: &str = "/var/cache/pacman/pkg";

// ---- what is printed -----------------------------------------------------------------------------------------

fn emit(name: &str, text: &str) {
    println!("=== FIXTURE {name} ===");
    println!("{text}");
    println!("=== END ===");
}

// ---- programs --------------------------------------------------------------------------------------------------

fn tool(program: &str, args: &[&str]) -> Output {
    Command::new(program)
        .args(args)
        .env_clear()
        .env("PATH", "/usr/bin")
        .env("HOME", "/root")
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn tool_ok(program: &str, args: &[&str]) -> Output {
    let output = tool(program, args);
    assert!(
        output.status.success(),
        "{program} {args:?} failed: {}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

fn gpg(args: &[&str]) -> Output {
    let mut all = vec!["--homedir", KEYS_DIR, "--batch", "--yes", "--no-tty"];
    all.extend_from_slice(args);
    tool_ok("/usr/bin/gpg", &all)
}

// ---- packages and the repository -----------------------------------------------------------------------------

struct Pkg {
    name: &'static str,
    version: &'static str,
    depends: &'static [&'static str],
    files: Vec<(&'static str, Vec<u8>)>,
}

fn pkg(
    name: &'static str,
    version: &'static str,
    depends: &'static [&'static str],
    files: Vec<(&'static str, Vec<u8>)>,
) -> Pkg {
    Pkg {
        name,
        version,
        depends,
        files,
    }
}

fn text_file(path: &'static str, text: &str) -> (&'static str, Vec<u8>) {
    (path, text.as_bytes().to_vec())
}

/// Builds the package file into `FAIL_DIR` and returns its path. No `makepkg` (it refuses root): a `.PKGINFO` and the
/// files, packed with `bsdtar`.
fn build(pkg: &Pkg) -> String {
    let tree = format!("{BUILD_DIR}/tree-{}-{}", pkg.name, pkg.version);
    let _ = fs::remove_dir_all(&tree);
    fs::create_dir_all(&tree).unwrap();
    let mut size = 0;
    let mut tops: Vec<&str> = Vec::new();
    for (path, bytes) in &pkg.files {
        let full = format!("{tree}{path}");
        fs::create_dir_all(Path::new(&full).parent().unwrap()).unwrap();
        fs::write(&full, bytes).unwrap();
        size += bytes.len();
        let top = path.trim_start_matches('/').split('/').next().unwrap();
        if !tops.contains(&top) {
            tops.push(top);
        }
    }
    let mut info = format!(
        "pkgname = {name}\npkgbase = {name}\npkgver = {version}-1\npkgdesc = Tidewise failure measurement\n\
         url = https://github.com/Cyber-Programmer/tidewise\nbuilddate = 1700000000\npackager = Tidewise test\n\
         size = {size}\narch = any\nlicense = GPL-3.0-or-later\n",
        name = pkg.name,
        version = pkg.version,
    );
    for dependency in pkg.depends {
        info.push_str(&format!("depend = {dependency}\n"));
    }
    fs::write(format!("{tree}/.PKGINFO"), info).unwrap();
    let file = format!("{FAIL_DIR}/{}-{}-1-any.pkg.tar.zst", pkg.name, pkg.version);
    let mut args = vec![
        "--zstd",
        "-cf",
        file.as_str(),
        "-C",
        tree.as_str(),
        ".PKGINFO",
    ];
    args.extend(tops);
    tool_ok("/usr/bin/bsdtar", &args);
    file
}

fn flip_last_byte(path: &str) {
    let mut bytes = fs::read(path).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 0xff;
    fs::write(path, bytes).unwrap();
}

/// How the packages of a repository are made to fail, if at all.
#[derive(Clone, Copy, PartialEq)]
enum Damage {
    None,
    /// Signed by the measurement key, then changed: the signature no longer fits the file.
    SignedThenChanged,
    /// Changed after `repo-add` wrote its checksum.
    ChangedAfterRepoAdd,
}

/// A fresh `tidewise-fail` repository of `packages`, in `pacman.conf` with `siglevel`, refreshed. `signed` puts a
/// signature by the measurement key next to each package, before `repo-add`, which records it.
fn make_repo(packages: &[Pkg], siglevel: &str, signed: bool, damage: Damage) {
    let _ = fs::remove_dir_all(FAIL_DIR);
    fs::create_dir_all(FAIL_DIR).unwrap();
    let mut files = Vec::new();
    for package in packages {
        let file = build(package);
        if signed {
            let leaf = leaf_fingerprint();
            gpg(&[
                "--local-user",
                &leaf,
                "--detach-sign",
                "--no-armor",
                "--output",
                &format!("{file}.sig"),
                &file,
            ]);
        }
        if damage == Damage::SignedThenChanged {
            // A flipped byte makes `repo-add` refuse the archive, so the file is replaced by another, readable package
            // of the same name and version: the signature stays the old one and no longer fits.
            let mut files = package.files.clone();
            files.push(text_file(
                "/usr/share/tidewise-fail/changed.txt",
                "changed\n",
            ));
            build(&Pkg {
                name: package.name,
                version: package.version,
                depends: package.depends,
                files,
            });
        }
        files.push(file);
    }
    let database = format!("{FAIL_DIR}/{FAIL_REPO}.db.tar.gz");
    let mut args = vec![database.as_str()];
    args.extend(files.iter().map(String::as_str));
    tool_ok("/usr/bin/repo-add", &args);
    if damage == Damage::ChangedAfterRepoAdd {
        for file in &files {
            flip_last_byte(file);
        }
    }
    tool_ok("/usr/bin/chmod", &["-R", "a+rX", FAIL_DIR]);
    set_fail_repo(siglevel, &format!("file://{FAIL_DIR}"));
    let refreshed = pacman(&["-Syy"]);
    assert!(
        refreshed.status.success(),
        "-Syy: {}",
        String::from_utf8_lossy(&refreshed.stderr)
    );
}

fn drop_fail_repo() {
    let conf = fs::read_to_string("/etc/pacman.conf").unwrap();
    let mut kept = String::new();
    let mut skipping = false;
    for line in conf.lines() {
        if line.starts_with('[') {
            skipping = line == format!("[{FAIL_REPO}]");
        }
        if !skipping {
            kept.push_str(line);
            kept.push('\n');
        }
    }
    fs::write("/etc/pacman.conf", kept).unwrap();
}

fn set_fail_repo(siglevel: &str, server: &str) {
    drop_fail_repo();
    let mut conf = fs::read_to_string("/etc/pacman.conf").unwrap();
    conf.push_str(&format!(
        "\n[{FAIL_REPO}]\nSigLevel = {siglevel}\nServer = {server}\n"
    ));
    fs::write("/etc/pacman.conf", conf).unwrap();
}

/// `CacheDir` in `[options]`; `None` puts back the image's own.
fn set_cache_dir(path: Option<&str>) {
    let conf = fs::read_to_string("/etc/pacman.conf").unwrap();
    let kept: Vec<&str> = conf
        .lines()
        .filter(|line| !line.starts_with("CacheDir"))
        .collect();
    let mut text = kept.join("\n") + "\n";
    if let Some(path) = path {
        text = text.replacen("[options]\n", &format!("[options]\nCacheDir = {path}\n"), 1);
    }
    fs::write("/etc/pacman.conf", text).unwrap();
}

fn set_check_space(on: bool) {
    let conf = fs::read_to_string("/etc/pacman.conf").unwrap();
    let conf = conf.replace("\nCheckSpace\n", "\n#CheckSpace\n");
    let conf = if on {
        conf.replace("\n#CheckSpace\n", "\nCheckSpace\n")
    } else {
        conf
    };
    fs::write("/etc/pacman.conf", conf).unwrap();
}

// ---- keys ------------------------------------------------------------------------------------------------------

struct Keys {
    root: String,
    middle: String,
    leaf: String,
}

fn fingerprint_of(uid: &str) -> String {
    let listing = String::from_utf8(gpg(&["--with-colons", "--list-keys", uid]).stdout).unwrap();
    listing
        .lines()
        .find(|line| line.starts_with("fpr:"))
        .and_then(|line| line.split(':').nth(9))
        .unwrap()
        .to_string()
}

/// Three throwaway keys: `leaf` signs the packages, `middle` certified `leaf`, `root` certified `middle`. The chain is
/// there to make a signature that pacman judges "marginal".
fn make_keys() -> Keys {
    let _ = tool(
        "/usr/bin/gpgconf",
        &["--homedir", KEYS_DIR, "--kill", "gpg-agent"],
    );
    let _ = fs::remove_dir_all(KEYS_DIR);
    fs::create_dir_all(KEYS_DIR).unwrap();
    fs::set_permissions(KEYS_DIR, fs::Permissions::from_mode(0o700)).unwrap();
    for name in ["root", "middle", "leaf"] {
        gpg(&[
            "--passphrase",
            "",
            "--quick-generate-key",
            &format!("Tidewise measure {name} <{name}@example.invalid>"),
            "ed25519",
            "sign",
            "never",
        ]);
    }
    let keys = Keys {
        root: fingerprint_of("root@example.invalid"),
        middle: fingerprint_of("middle@example.invalid"),
        leaf: fingerprint_of("leaf@example.invalid"),
    };
    gpg(&["--local-user", &keys.root, "--quick-sign-key", &keys.middle]);
    gpg(&["--local-user", &keys.middle, "--quick-sign-key", &keys.leaf]);
    for (file, fingerprint) in [
        ("root", &keys.root),
        ("middle", &keys.middle),
        ("leaf", &keys.leaf),
    ] {
        gpg(&[
            "--output",
            &format!("{KEYS_DIR}/{file}.gpg"),
            "--export",
            fingerprint,
        ]);
    }
    fs::write(
        format!("{KEYS_DIR}/fingerprints"),
        format!("{}\n{}\n{}\n", keys.root, keys.middle, keys.leaf),
    )
    .unwrap();
    keys
}

fn leaf_fingerprint() -> String {
    fs::read_to_string(format!("{KEYS_DIR}/fingerprints"))
        .unwrap()
        .lines()
        .nth(2)
        .unwrap()
        .to_string()
}

/// What pacman's keyring says about the signing key, in gpg's own words (`[unknown]`, `[marginal]`, `[full]`).
fn emit_leaf_validity(case: &str) {
    let text = String::from_utf8_lossy(&keyring(&["--list-keys", &leaf_fingerprint()]).stdout)
        .into_owned();
    let text = if text.trim().is_empty() {
        "(the key is not in pacman's keyring)".to_string()
    } else {
        text
    };
    emit(&format!("{case}.leaf-key"), &text);
}

fn keyring(args: &[&str]) -> Output {
    let mut all = vec!["--homedir", PACMAN_KEYRING, "--batch", "--yes", "--no-tty"];
    all.extend_from_slice(args);
    tool("/usr/bin/gpg", &all)
}

/// Takes the measurement keys (and their trust) out of pacman's keyring again.
fn forget_keys() {
    if let Ok(text) = fs::read_to_string(format!("{KEYS_DIR}/fingerprints")) {
        for fingerprint in text.lines() {
            let _ = keyring(&["--delete-keys", fingerprint]);
        }
    }
}

fn add_key_to_pacman(file: &str) {
    tool_ok(
        "/usr/bin/pacman-key",
        &["--add", &format!("{KEYS_DIR}/{file}.gpg")],
    );
}

// ---- the starting point ------------------------------------------------------------------------------------------

fn clear_folder(path: &str) {
    if let Ok(entries) = fs::read_dir(path) {
        for entry in entries.flatten() {
            let path = entry.path();
            let _ = fs::remove_dir_all(&path);
            let _ = fs::remove_file(&path);
        }
    }
}

/// The container as the image left it, minus anything an earlier measurement added.
fn base(check_space: bool) {
    forget_keys();
    drop_fail_repo();
    set_cache_dir(None);
    set_check_space(check_space);
    reset_world();
    let installed: Vec<String> = pacman_stdout(&["-Qq"])
        .lines()
        .filter(|name| name.starts_with("tidewise-fail-"))
        .map(str::to_string)
        .collect();
    if !installed.is_empty() {
        let mut args = vec!["-Rdd", "--noconfirm", "--"];
        args.extend(installed.iter().map(String::as_str));
        let _ = pacman(&args);
    }
    let _ = fs::remove_dir_all(SHARE);
    clear_folder(SMALL);
    let _ = fs::remove_dir_all(CHECK_CACHE);
    if let Ok(entries) = fs::read_dir(REAL_CACHE) {
        for entry in entries.flatten() {
            if entry
                .file_name()
                .to_string_lossy()
                .starts_with("tidewise-fail-")
            {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
}

// ---- looking at what happened --------------------------------------------------------------------------------

/// Names and sizes of what is in `path` (and "(missing)" if there is no such folder).
fn listing(path: &str, prefix: &str) -> String {
    let Ok(entries) = fs::read_dir(path) else {
        return format!("{path}: (missing)\n");
    };
    let mut lines: Vec<String> = entries
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with(prefix))
        .map(|entry| {
            let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
            format!("{} {size}", entry.file_name().to_string_lossy())
        })
        .collect();
    lines.sort();
    if lines.is_empty() {
        return format!("{path}: (nothing)\n");
    }
    format!("{path}:\n  {}\n", lines.join("\n  "))
}

/// What the run left behind, in words that a person can compare between runs.
fn aftermath(before: &str) -> String {
    let after = package_list();
    let added: Vec<&str> = after.lines().filter(|l| !before.contains(l)).collect();
    let gone: Vec<&str> = before.lines().filter(|l| !after.contains(l)).collect();
    format!(
        "installed or changed: {added:?}\nremoved: {gone:?}\n{}{}{}",
        listing(REAL_CACHE, "tidewise-fail-"),
        listing(SMALL, ""),
        listing(SHARE, ""),
    )
}

fn stage(case: &str, name: &str, output: &Output, summary: &mut String) {
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    summary.push_str(&format!(
        "{name}: exit {:?}, stdout {} bytes, stderr {} bytes\n",
        output.status.code(),
        stdout.len(),
        stderr.len()
    ));
    if !stdout.is_empty() {
        emit(&format!("{case}.{name}.stdout"), &stdout);
    }
    if !stderr.is_empty() {
        emit(&format!("{case}.{name}.stderr"), &stderr);
    }
}

/// What the helper's run must turn out to be: the words `judge_failure` finds in what the helper sends, what is left
/// on the system, and what became of the downloaded file. A measurement that is also a check: a pacman or image
/// refresh that changes the words fails here, before the app's tests (which use the saved copies) notice.
struct Expect {
    kind: FailureKind,
    /// pacman's closing line proves it stopped before touching a package.
    before_changes: bool,
    /// `pacman -Q` is the same after the helper's run as before it.
    unchanged: bool,
    /// Whether the downloaded package file is gone from the cache afterwards (`None`: not asserted).
    cached_package_deleted: Option<bool>,
}

fn expect(
    kind: FailureKind,
    before_changes: bool,
    unchanged: bool,
    cached_package_deleted: Option<bool>,
) -> Option<Expect> {
    Some(Expect {
        kind,
        before_changes,
        unchanged,
        cached_package_deleted,
    })
}

/// One class of failure. `targets` are `repo/name`; with none, the operation is a system update.
struct Case<'a> {
    name: &'a str,
    targets: &'a [&'a str],
    /// Run again as the helper does it, after `setup` has put the world back.
    helper: bool,
    expect: Option<Expect>,
}

/// The `Details` of the helper's final `pacman_failed` line, as pacman printed them.
fn details_of(stdout: &str) -> Option<String> {
    let last = stdout.lines().last()?;
    let rest = last.strip_prefix("{\"finished\":{\"error\":{\"pacman_failed\":\"")?;
    let quoted = rest.strip_suffix("\"}}}")?;
    Some(
        quoted
            .replace("\\n", "\n")
            .replace("\\\"", "\"")
            .replace("\\\\", "\\"),
    )
}

/// Runs the helper's commands by hand, then the helper itself on a fresh copy of the set-up. Panics only if nothing
/// failed anywhere: then the class was not reproduced, and that must not look like a measurement.
fn measure(case: &Case, setup: &dyn Fn()) {
    let update = case.targets.is_empty();
    let mut summary = format!("case: {}\n", case.name);
    let mut failed = false;

    setup();
    let before = package_list();
    let names: Vec<&str> = case.targets.to_vec();
    let with_names = |head: &[&str]| -> Vec<String> {
        let mut args: Vec<String> = head.iter().map(|s| s.to_string()).collect();
        if !names.is_empty() {
            args.push("--".to_string());
            args.extend(names.iter().map(|s| s.to_string()));
        }
        args
    };
    let run_pacman = |args: Vec<String>| {
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        pacman(&refs)
    };
    let operation = if update { "-Su" } else { "-S" };

    let print = run_pacman(with_names(&[
        operation,
        "--print",
        "--print-format",
        "%r/%n %v",
    ]));
    stage(case.name, "print", &print, &mut summary);
    failed |= !print.status.success();

    fs::create_dir_all(CHECK_CACHE).unwrap();
    let check_operation = if update { "-Suw" } else { "-Sw" };
    let check = run_pacman(with_names(&[
        check_operation,
        "--cachedir",
        CHECK_CACHE,
        "--logfile",
        "/dev/null",
    ]));
    stage(case.name, "check", &check, &mut summary);
    failed |= !check.status.success();
    summary.push_str(&format!("check cache: {}", listing(CHECK_CACHE, "")));

    let real = run_pacman(with_names(&[operation, "--noconfirm", "--ask", "66"]));
    stage(case.name, "real", &real, &mut summary);
    failed |= !real.status.success();
    summary.push_str(&format!(
        "after the real run by hand:\n{}",
        aftermath(&before)
    ));

    if case.helper {
        setup();
        let before = package_list();
        let items = confirmed(operation, case.targets);
        let (request, words) = if update {
            update_request(&items)
        } else {
            let pairs: Vec<(&str, &str)> = case
                .targets
                .iter()
                .map(|target| target.split_once('/').unwrap())
                .collect();
            install_request(&pairs, &[], &items)
        };
        let _journal = FakeJournal::start();
        let ran = run(&words, request.as_bytes());
        summary.push_str(&format!("helper: exit {:?}\n", ran.status.code()));
        emit(&format!("{}.helper.stdout", case.name), &ran.stdout);
        if !ran.stderr.is_empty() {
            emit(&format!("{}.helper.stderr", case.name), &ran.stderr);
        }
        failed |= ran.status.code() != Some(0);
        summary.push_str(&format!("after the helper:\n{}", aftermath(&before)));
        if let Some(expect) = &case.expect {
            let details = details_of(&ran.stdout).unwrap_or_default();
            let judged = judge_failure(&details);
            assert_eq!(
                (judged.kind, judged.before_changes),
                (expect.kind, expect.before_changes),
                "{}: {details}",
                case.name
            );
            if expect.unchanged {
                assert_eq!(package_list(), before, "{}: packages changed", case.name);
            }
            if let Some(deleted) = expect.cached_package_deleted {
                let cached = fs::read_dir(REAL_CACHE).unwrap().flatten().any(|entry| {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    name.starts_with("tidewise-fail-") && name.ends_with(".pkg.tar.zst")
                });
                assert_eq!(!cached, deleted, "{}: the cached package", case.name);
            }
        }
    }
    emit(&format!("{}.summary", case.name), &summary);
    assert!(
        failed,
        "{}: nothing failed, so this class was not reproduced",
        case.name
    );
}

fn small_disk() -> bool {
    Path::new(SMALL).is_dir()
        && fs::read_to_string("/proc/mounts")
            .unwrap_or_default()
            .lines()
            .any(|line| line.split(' ').nth(1) == Some(SMALL))
}

fn the_files() -> Vec<(&'static str, Vec<u8>)> {
    vec![text_file(
        "/usr/share/tidewise-fail/file.txt",
        "from the package\n",
    )]
}

/// Bytes that are not all zero, so the file is really written and not left as a hole (a tmpfs does not count holes).
fn not_zeros(length: usize) -> Vec<u8> {
    (0..length).map(|i| (i % 251) as u8 + 1).collect()
}

fn big() -> Pkg {
    pkg(
        "tidewise-fail-big",
        "1.0",
        &[],
        vec![("/opt/tidewise-small/big.bin", not_zeros(1 << 20))],
    )
}

// ---- disk full ---------------------------------------------------------------------------------------------------

#[test]
#[ignore = "measurement: runs real pacman as root, only inside the test container"]
fn measure_failures_disk_full_before_any_change() {
    assert_inside_the_test_container();
    assert!(small_disk(), "run.sh must mount a small tmpfs at {SMALL}");
    measure(
        &Case {
            name: "disk-before",
            targets: &["tidewise-fail/tidewise-fail-big"],
            helper: true,
            expect: expect(FailureKind::DiskFull, true, true, None),
        },
        &|| {
            base(true);
            make_repo(&[big()], "Never", false, Damage::None);
        },
    );
}

#[test]
#[ignore = "measurement: runs real pacman as root, only inside the test container"]
fn measure_failures_disk_full_after_something_was_installed() {
    assert_inside_the_test_container();
    assert!(small_disk(), "run.sh must mount a small tmpfs at {SMALL}");
    // CheckSpace is off (as in the image): the first package goes in, the second runs out of room while it is unpacked.
    measure(
        &Case {
            name: "disk-after",
            targets: &["tidewise-fail/tidewise-fail-big"],
            helper: true,
            expect: expect(FailureKind::WriteFailed, false, false, None),
        },
        &|| {
            base(false);
            let first = pkg(
                "tidewise-fail-first",
                "1.0",
                &[],
                vec![text_file("/usr/share/tidewise-fail/first.txt", "first\n")],
            );
            let mut second = big();
            second.depends = &["tidewise-fail-first"];
            make_repo(&[first, second], "Never", false, Damage::None);
        },
    );
}

/// Bytes that do not compress, so a package of this size is also big on the wire.
fn random_bytes(length: usize) -> Vec<u8> {
    let mut x: u64 = 0x2545_F491_4F6C_DD1D;
    (0..length)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 32) as u8
        })
        .collect()
}

/// A package whose download alone does not fit on the small disk, which these two cases make pacman's cache folder.
fn heavy_download(case: &str, check_space: bool) {
    measure(
        &Case {
            name: case,
            targets: &["tidewise-fail/tidewise-fail-heavy"],
            helper: true,
            expect: expect(FailureKind::DiskFull, true, true, None),
        },
        &|| {
            base(check_space);
            make_repo(
                &[pkg(
                    "tidewise-fail-heavy",
                    "1.0",
                    &[],
                    vec![("/usr/share/tidewise-fail/heavy.bin", random_bytes(200_000))],
                )],
                "Never",
                false,
                Damage::None,
            );
            set_cache_dir(Some("/opt/tidewise-small/"));
        },
    );
}

#[test]
#[ignore = "measurement: runs real pacman as root, only inside the test container"]
fn measure_failures_disk_full_while_downloading_with_the_space_check() {
    assert_inside_the_test_container();
    assert!(small_disk(), "run.sh must mount a small tmpfs at {SMALL}");
    heavy_download("disk-download-checked", true);
}

#[test]
#[ignore = "measurement: runs real pacman as root, only inside the test container"]
fn measure_failures_disk_full_while_downloading_without_the_space_check() {
    assert_inside_the_test_container();
    assert!(small_disk(), "run.sh must mount a small tmpfs at {SMALL}");
    heavy_download("disk-download-unchecked", false);
}

// ---- conflicting files ---------------------------------------------------------------------------------------------

#[test]
#[ignore = "measurement: runs real pacman as root, only inside the test container"]
fn measure_failures_conflict_with_a_file_nobody_owns() {
    assert_inside_the_test_container();
    measure(
        &Case {
            name: "conflict-unowned",
            targets: &["tidewise-fail/tidewise-fail-file"],
            helper: true,
            expect: expect(FailureKind::FileConflict, true, true, None),
        },
        &|| {
            base(true);
            make_repo(
                &[pkg("tidewise-fail-file", "1.0", &[], the_files())],
                "Never",
                false,
                Damage::None,
            );
            fs::create_dir_all(SHARE).unwrap();
            fs::write(format!("{SHARE}/file.txt"), "put here by hand\n").unwrap();
        },
    );
}

#[test]
#[ignore = "measurement: runs real pacman as root, only inside the test container"]
fn measure_failures_conflict_with_a_file_another_package_owns() {
    assert_inside_the_test_container();
    measure(
        &Case {
            name: "conflict-owned",
            targets: &["tidewise-fail/tidewise-fail-second"],
            helper: true,
            expect: expect(FailureKind::FileConflict, true, true, None),
        },
        &|| {
            base(true);
            make_repo(
                &[
                    pkg("tidewise-fail-owner", "1.0", &[], the_files()),
                    pkg("tidewise-fail-second", "1.0", &[], the_files()),
                ],
                "Never",
                false,
                Damage::None,
            );
            install_directly(&["tidewise-fail-owner"]);
        },
    );
}

#[test]
#[ignore = "measurement: runs real pacman as root, only inside the test container"]
fn measure_failures_conflict_between_two_new_packages() {
    assert_inside_the_test_container();
    measure(
        &Case {
            name: "conflict-two-new",
            targets: &[
                "tidewise-fail/tidewise-fail-one",
                "tidewise-fail/tidewise-fail-two",
            ],
            helper: true,
            expect: expect(FailureKind::FileConflict, true, true, None),
        },
        &|| {
            base(true);
            make_repo(
                &[
                    pkg("tidewise-fail-one", "1.0", &[], the_files()),
                    pkg("tidewise-fail-two", "1.0", &[], the_files()),
                ],
                "Never",
                false,
                Damage::None,
            );
        },
    );
}

#[test]
#[ignore = "measurement: runs real pacman as root, only inside the test container"]
fn measure_failures_update_whose_new_version_conflicts_with_an_owned_file() {
    assert_inside_the_test_container();
    measure(
        &Case {
            name: "update-conflict-owned",
            targets: &[],
            helper: true,
            expect: expect(FailureKind::FileConflict, true, true, None),
        },
        &|| {
            base(true);
            let old = || {
                vec![
                    pkg(
                        "tidewise-fail-mover",
                        "1.0",
                        &[],
                        vec![text_file("/usr/share/tidewise-fail/mover.txt", "1\n")],
                    ),
                    pkg("tidewise-fail-owner", "1.0", &[], the_files()),
                ]
            };
            make_repo(&old(), "Never", false, Damage::None);
            install_directly(&["tidewise-fail-mover", "tidewise-fail-owner"]);
            // The new version of `mover` ships a file that `owner` owns.
            let new = vec![
                pkg(
                    "tidewise-fail-mover",
                    "2.0",
                    &[],
                    vec![
                        text_file("/usr/share/tidewise-fail/mover.txt", "2\n"),
                        text_file("/usr/share/tidewise-fail/file.txt", "taken\n"),
                    ],
                ),
                pkg("tidewise-fail-owner", "1.0", &[], the_files()),
            ];
            make_repo(&new, "Never", false, Damage::None);
        },
    );
}

// ---- signatures and the keyring --------------------------------------------------------------------------------------

fn signed_package() -> Vec<Pkg> {
    vec![pkg("tidewise-fail-signed", "1.0", &[], the_files())]
}

const SIGNED: &[&str] = &["tidewise-fail/tidewise-fail-signed"];

#[test]
#[ignore = "measurement: runs real pacman as root, only inside the test container"]
fn measure_failures_signature_by_a_key_the_keyring_does_not_have() {
    assert_inside_the_test_container();
    measure(
        &Case {
            name: "signature-unknown-key",
            targets: SIGNED,
            helper: true,
            expect: expect(FailureKind::KeyringOutdated, true, true, Some(false)),
        },
        &|| {
            base(true);
            make_keys();
            make_repo(
                &signed_package(),
                "Required DatabaseNever",
                true,
                Damage::None,
            );
        },
    );
}

#[test]
#[ignore = "measurement: runs real pacman as root, only inside the test container"]
fn measure_failures_signature_by_a_key_in_the_keyring_nobody_trusts() {
    assert_inside_the_test_container();
    measure(
        &Case {
            name: "signature-unknown-trust",
            targets: SIGNED,
            helper: true,
            expect: expect(FailureKind::KeyringOutdated, true, true, Some(true)),
        },
        &|| {
            base(true);
            make_keys();
            add_key_to_pacman("leaf");
            emit_leaf_validity("signature-unknown-trust");
            make_repo(
                &signed_package(),
                "Required DatabaseNever",
                true,
                Damage::None,
            );
        },
    );
}

/// Best effort: a key one marginally trusted key vouches for. If pacman's keyring cannot be set up like that here, the
/// class is reported as not reproduced, never invented.
#[test]
#[ignore = "measurement: runs real pacman as root, only inside the test container"]
fn measure_failures_signature_by_a_key_of_marginal_trust() {
    assert_inside_the_test_container();
    base(true);
    let keys = make_keys();
    for file in ["root", "middle", "leaf"] {
        add_key_to_pacman(file);
    }
    // `root` is trusted completely (6), `middle` marginally (4): `leaf`, vouched for by `middle` alone, is marginal.
    let trust = format!("{}:6:\n{}:4:\n", keys.root, keys.middle);
    fs::write(format!("{KEYS_DIR}/ownertrust"), trust).unwrap();
    let imported = keyring(&["--import-ownertrust", &format!("{KEYS_DIR}/ownertrust")]);
    let checked = keyring(&["--check-trustdb"]);
    emit(
        "signature-marginal.setup.stderr",
        &format!(
            "{}\n{}",
            String::from_utf8_lossy(&imported.stderr),
            String::from_utf8_lossy(&checked.stderr)
        ),
    );
    emit_leaf_validity("signature-marginal");
    measure(
        &Case {
            name: "signature-marginal",
            targets: SIGNED,
            helper: true,
            expect: expect(FailureKind::KeyringOutdated, true, true, Some(true)),
        },
        &|| {
            make_repo(
                &signed_package(),
                "Required DatabaseNever",
                true,
                Damage::None,
            );
        },
    );
}

#[test]
#[ignore = "measurement: runs real pacman as root, only inside the test container"]
fn measure_failures_signature_that_does_not_fit_the_package() {
    assert_inside_the_test_container();
    measure(
        &Case {
            name: "signature-damaged",
            targets: SIGNED,
            helper: true,
            expect: expect(FailureKind::DamagedDownload, true, true, Some(true)),
        },
        &|| {
            base(true);
            make_keys();
            add_key_to_pacman("leaf");
            emit_leaf_validity("signature-damaged");
            // TrustAll: the key is not the question here, the damaged file is.
            make_repo(
                &signed_package(),
                "Required DatabaseNever TrustAll",
                true,
                Damage::SignedThenChanged,
            );
        },
    );
}

#[test]
#[ignore = "measurement: runs real pacman as root, only inside the test container"]
fn measure_failures_checksum_that_does_not_fit_the_package() {
    assert_inside_the_test_container();
    measure(
        &Case {
            name: "checksum-damaged",
            targets: &["tidewise-fail/tidewise-fail-file"],
            helper: true,
            expect: expect(FailureKind::DamagedDownload, true, true, Some(true)),
        },
        &|| {
            base(true);
            make_repo(
                &[pkg("tidewise-fail-file", "1.0", &[], the_files())],
                "Never",
                false,
                Damage::ChangedAfterRepoAdd,
            );
        },
    );
}

// ---- the network ------------------------------------------------------------------------------------------------------

#[test]
#[ignore = "measurement: runs real pacman as root, only inside the test container"]
fn measure_failures_a_mirror_that_refuses_the_connection() {
    assert_inside_the_test_container();
    measure(
        &Case {
            name: "network-refused",
            targets: &["tidewise-fail/tidewise-fail-file"],
            helper: true,
            expect: expect(FailureKind::Download, true, true, None),
        },
        &|| {
            base(true);
            make_repo(
                &[pkg("tidewise-fail-file", "1.0", &[], the_files())],
                "Never",
                false,
                Damage::None,
            );
            // The lists are fresh, the packages are not reachable: the server moves after the refresh.
            set_fail_repo("Never", "http://127.0.0.1:1/");
        },
    );
}
