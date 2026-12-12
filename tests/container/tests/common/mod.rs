//! Support shared by the container tests of the helper (WBS 5.3a and 5.3b). Only compiled into test binaries that say
//! `mod common;`. Everything here runs inside the Tidewise test container, as its root; the guard in each test makes
//! sure of that.
//!
//! Not product code: it may use a shell or edit `/etc/pacman.conf`, because the container is thrown away.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixDatagram;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::time::{Duration, Instant};

use tidewise_container_tests::require_container;

pub const HELPER: &str = "/opt/tidewise/tidewise-helper";
/// The name pkexec gives the helper as argv[0] (what the policy's `exec.path` and the package say). The helper refuses
/// to start under any other name (5.4b), so the tests, which run the binary from the read-only mount above, pass this.
pub const HELPER_ARGV0: &str = "/usr/lib/tidewise/tidewise-helper";
pub const JOURNAL_DIR: &str = "/run/systemd/journal";
pub const JOURNAL_SOCKET: &str = "/run/systemd/journal/socket";
pub const WORK_DIR: &str = "/run/tidewise-helper";
pub const REPO_DIR: &str = "/srv/tidewise-test";
pub const LATER_DIR: &str = "/srv/tidewise-later";

/// The protocol's request cap (2 MiB, `MAX_REQUEST_BYTES` in `crates/helper-protocol`).
pub const MAX_REQUEST_BYTES: usize = 2 * 1024 * 1024;

pub fn assert_inside_the_test_container() {
    let guard = require_container();
    assert!(
        guard.is_ok(),
        "refusing to run: {}",
        guard.err().map(|why| why.to_string()).unwrap_or_default()
    );
}

// ---- a fake journald ------------------------------------------------------------------------------------

pub struct FakeJournal {
    socket: UnixDatagram,
}

impl FakeJournal {
    pub fn start() -> FakeJournal {
        fs::create_dir_all(JOURNAL_DIR).unwrap();
        let _ = fs::remove_file(JOURNAL_SOCKET);
        let socket = UnixDatagram::bind(JOURNAL_SOCKET).unwrap();
        socket.set_nonblocking(true).unwrap();
        FakeJournal { socket }
    }

    /// Everything that was sent so far (the helper has already exited, so the datagrams are queued).
    pub fn datagrams(&self) -> Vec<String> {
        let mut found = Vec::new();
        let mut buffer = vec![0u8; 64 * 1024];
        while let Ok(n) = self.socket.recv(&mut buffer) {
            found.push(String::from_utf8_lossy(&buffer[..n]).into_owned());
        }
        found
    }
}

impl Drop for FakeJournal {
    fn drop(&mut self) {
        let _ = fs::remove_file(JOURNAL_SOCKET);
        let _ = fs::remove_dir(JOURNAL_DIR);
        let _ = fs::remove_dir("/run/systemd");
    }
}

// ---- running the helper ---------------------------------------------------------------------------------

pub struct Ran {
    pub status: ExitStatus,
    pub stdout: String,
    pub stderr: String,
}

impl Ran {
    /// The lines of stdout, without their new lines.
    pub fn lines(&self) -> Vec<&str> {
        self.stdout
            .split_inclusive('\n')
            .map(|l| l.trim_end())
            .collect()
    }
}

/// Starts the helper with an empty environment plus `envs`, stdin as a pipe.
pub fn spawn(
    program: &str,
    args: &[&str],
    envs: &[(&str, &str)],
    stdout: Stdio,
    stderr: Stdio,
) -> Child {
    let mut command = Command::new(program);
    if program == HELPER {
        command.arg0(HELPER_ARGV0);
    }
    command
        .args(args)
        .env_clear()
        .envs(envs.iter().copied())
        .stdin(Stdio::piped())
        .stdout(stdout)
        .stderr(stderr)
        .spawn()
        .unwrap()
}

/// Writes `stdin` to the child on a thread (so a child that stops reading cannot block us) and closes it.
pub fn feed(child: &mut Child, stdin: &[u8]) -> std::thread::JoinHandle<()> {
    let mut pipe = child.stdin.take().unwrap();
    let data = stdin.to_vec();
    std::thread::spawn(move || {
        let _ = pipe.write_all(&data);
    })
}

pub fn run_with(args: &[&str], envs: &[(&str, &str)], stdin: &[u8]) -> Ran {
    let mut child = spawn(HELPER, args, envs, Stdio::piped(), Stdio::piped());
    let writer = feed(&mut child, stdin);
    let output = child.wait_with_output().unwrap();
    writer.join().unwrap();
    Ran {
        status: output.status,
        stdout: String::from_utf8(output.stdout).unwrap(),
        stderr: String::from_utf8(output.stderr).unwrap(),
    }
}

pub fn run(summary: &str, stdin: &[u8]) -> Ran {
    run_with(&[summary], &[], stdin)
}

pub fn full() -> Stdio {
    Stdio::from(OpenOptions::new().write(true).open("/dev/full").unwrap())
}

pub fn wait_up_to(child: &mut Child, limit: Duration) -> Option<ExitStatus> {
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return Some(status);
        }
        if start.elapsed() > limit {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Waits until `path` exists (true) or `limit` passes (false).
pub fn wait_for_file(path: &str, limit: Duration) -> bool {
    let start = Instant::now();
    while start.elapsed() < limit {
        if Path::new(path).exists() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

pub fn assert_fields(datagram: &str, expected: &[(&str, &str)]) {
    for (key, value) in expected {
        let line = format!("{key}={value}\n");
        assert!(datagram.contains(&line), "missing {line:?} in {datagram:?}");
    }
}

// ---- pacman, as the test's own tool ----------------------------------------------------------------------

/// pacman as root with the same fixed environment the helper uses.
pub fn pacman(args: &[&str]) -> Output {
    Command::new("/usr/bin/pacman")
        .args(args)
        .env_clear()
        .env("PATH", "/usr/bin")
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

pub fn pacman_stdout(args: &[&str]) -> String {
    String::from_utf8_lossy(&pacman(args).stdout).into_owned()
}

pub fn pacman_stderr(args: &[&str]) -> String {
    String::from_utf8_lossy(&pacman(args).stderr).into_owned()
}

/// `pacman -Q`: every installed package and version, as text (used to see that nothing changed).
pub fn package_list() -> String {
    pacman_stdout(&["-Q"])
}

/// The installed version of `name`, if it is installed.
pub fn installed_version(name: &str) -> Option<String> {
    let output = pacman(&["-Q", "--", name]);
    if !output.status.success() {
        return None;
    }
    String::from_utf8_lossy(&output.stdout)
        .split_whitespace()
        .nth(1)
        .map(str::to_string)
}

/// The "Install Reason" line of `pacman -Qi`.
pub fn install_reason(name: &str) -> String {
    pacman_stdout(&["-Qi", "--", name])
        .lines()
        .find(|line| line.starts_with("Install Reason"))
        .map(|line| {
            line.split_once(':')
                .map(|(_, v)| v.trim().to_string())
                .unwrap_or_default()
        })
        .unwrap_or_default()
}

/// (size, mode, mtime seconds, mtime nanoseconds) of everything under the folders where a helper could do harm.
/// Metadata only: no file is opened, no link is followed.
pub fn snapshot() -> BTreeMap<String, (u64, u32, i64, i64)> {
    fn walk(path: &Path, into: &mut BTreeMap<String, (u64, u32, i64, i64)>) {
        let Ok(meta) = fs::symlink_metadata(path) else {
            return;
        };
        into.insert(
            path.display().to_string(),
            (meta.size(), meta.mode(), meta.mtime(), meta.mtime_nsec()),
        );
        if meta.is_dir()
            && let Ok(entries) = fs::read_dir(path)
        {
            for entry in entries.flatten() {
                walk(&entry.path(), into);
            }
        }
    }
    let mut files = BTreeMap::new();
    for root in [
        "/etc",
        "/usr",
        "/var/lib/pacman",
        "/var/cache/pacman",
        "/var/log",
        "/root",
        "/opt",
        "/srv",
        "/home",
        "/boot",
        "/tmp",
    ] {
        walk(&PathBuf::from(root), &mut files);
    }
    files
}

/// The paths whose snapshot entry differs between the two (at most `limit`), for a readable failure.
pub fn differences(
    before: &BTreeMap<String, (u64, u32, i64, i64)>,
    after: &BTreeMap<String, (u64, u32, i64, i64)>,
) -> Vec<String> {
    let all: std::collections::BTreeSet<&String> = before.keys().chain(after.keys()).collect();
    all.into_iter()
        .filter(|path| before.get(*path) != after.get(*path))
        .take(10)
        .cloned()
        .collect()
}

// ---- the container's world: reset, newer packages -------------------------------------------------------

// Not named tidewise-*: reset_world removes every /tmp/tidewise-* marker, and this backup must survive it.
const ORIGINAL_DB: &str = "/tmp/original-test-repo.db";
const LATER_FILES: [&str; 19] = [
    "tidewise-dummy-forces-old-2.0-1-any.pkg.tar.zst",
    "tidewise-dummy-upd-self-2.0-1-any.pkg.tar.zst",
    "tidewise-dummy-new-foo-1.0-1-any.pkg.tar.zst",
    "tidewise-dummy-upd-foo-2.0-1-any.pkg.tar.zst",
    "tidewise-dummy-upd-grp-2.0-1-any.pkg.tar.zst",
    "tidewise-dummy-upd-ver-2.0-1-any.pkg.tar.zst",
    "tidewise-dummy-upd-so-2.0-1-any.pkg.tar.zst",
    "tidewise-dummy-upd-oneso-2.0-1-any.pkg.tar.zst",
    "tidewise-dummy-old-2.0-1-any.pkg.tar.zst",
    "tidewise-dummy-upd-single-2.0-1-any.pkg.tar.zst",
    "tidewise-dummy-upd-drop-2.0-1-any.pkg.tar.zst",
    "tidewise-dummy-upd-moving-2.0-1-any.pkg.tar.zst",
    "tidewise-dummy-upd-both-2.0-1-any.pkg.tar.zst",
    "tidewise-dummy-new-dep-1.0-1-any.pkg.tar.zst",
    "tidewise-dummy-upd-2.0-1-any.pkg.tar.zst",
    "tidewise-dummy-new-1.0-1-any.pkg.tar.zst",
    "tidewise-dummy-upd-virt-2.0-1-any.pkg.tar.zst",
    "tidewise-dummy-needs-upd-2.0-1-any.pkg.tar.zst",
    "tidewise-dummy-upd-conf-2.0-1-any.pkg.tar.zst",
];

/// Only the local test repository: core and extra would need the network to sync, and the helper's update flow runs
/// `pacman -Sy`. (Test container only.)
pub fn local_repository_only() {
    let conf = fs::read_to_string("/etc/pacman.conf").unwrap();
    let mut kept = String::new();
    let mut skipping = false;
    for line in conf.lines() {
        if line.starts_with('[') {
            skipping = line == "[core]" || line == "[extra]";
        }
        if !skipping {
            kept.push_str(line);
            kept.push('\n');
        }
    }
    fs::write("/etc/pacman.conf", kept).unwrap();
}

/// `IgnoreGroup = group` in pacman.conf. `reset_world` takes it out again.
pub fn ignore_group(group: &str) {
    let conf = fs::read_to_string("/etc/pacman.conf").unwrap();
    let conf = conf.replacen("[options]", &format!("[options]\nIgnoreGroup = {group}"), 1);
    fs::write("/etc/pacman.conf", conf).unwrap();
}

const FIRST_REPOSITORY: &str = "[tidewise-first]\nSigLevel = Never\nUsage = Sync Search Install\n\
                                Server = file:///srv/tidewise-first\n";

/// A second repository BEFORE the test one that holds `file` and takes no part in upgrades (`Usage` without
/// `Upgrade`), then a refresh. `reset_world` takes it out again.
pub fn first_repository_without_upgrade(file: &str) {
    fs::create_dir_all("/srv/tidewise-first").unwrap();
    fs::copy(
        format!("{REPO_DIR}/{file}"),
        format!("/srv/tidewise-first/{file}"),
    )
    .unwrap();
    let added = Command::new("/usr/bin/repo-add")
        .arg("/srv/tidewise-first/tidewise-first.db.tar.gz")
        .arg(format!("/srv/tidewise-first/{file}"))
        .env_clear()
        .env("PATH", "/usr/bin")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap();
    assert!(added.success(), "repo-add failed");
    let conf = fs::read_to_string("/etc/pacman.conf").unwrap();
    let conf = conf.replacen(
        &format!("[{REPO}]"),
        &format!("{FIRST_REPOSITORY}\n[{REPO}]"),
        1,
    );
    fs::write("/etc/pacman.conf", conf).unwrap();
    assert!(pacman(&["-Syy"]).status.success());
}

fn drop_first_repository() {
    let conf = fs::read_to_string("/etc/pacman.conf").unwrap();
    fs::write(
        "/etc/pacman.conf",
        conf.replace(&format!("{FIRST_REPOSITORY}\n"), ""),
    )
    .unwrap();
}

/// `IgnorePkg = name` in pacman.conf (test container only). `reset_world` takes it out again.
pub fn ignore_package(name: &str) {
    let conf = fs::read_to_string("/etc/pacman.conf").unwrap();
    let conf = conf.replacen("[options]", &format!("[options]\nIgnorePkg = {name}"), 1);
    fs::write("/etc/pacman.conf", conf).unwrap();
}

fn stop_ignoring() {
    let conf = fs::read_to_string("/etc/pacman.conf").unwrap();
    let kept: String = conf
        .lines()
        .filter(|line| {
            !line.starts_with("IgnorePkg = tidewise-")
                && !line.starts_with("IgnoreGroup = tidewise-")
        })
        .map(|line| format!("{line}\n"))
        .collect();
    fs::write("/etc/pacman.conf", kept).unwrap();
}

/// Puts the container back the way the image left it, as far as the tests care: no stale lock, the original
/// repository database, no dummy packages installed, no markers, no work folder. Call it first in every job test.
pub fn reset_world() {
    let _ = fs::remove_file("/var/lib/pacman/db.lck");
    // tidewise-dummy-breaker's install script removes the database's version file (keeping a copy); put it back, or
    // every pacman command after it fails.
    let version_file = "/var/lib/pacman/local/ALPM_DB_VERSION";
    let version_backup = "/tmp/tidewise-db-version-backup";
    if !Path::new(version_file).exists() && Path::new(version_backup).exists() {
        let _ = fs::copy(version_backup, version_file);
    }
    local_repository_only();
    stop_ignoring();
    drop_first_repository();
    if !Path::new(ORIGINAL_DB).exists() {
        fs::copy(format!("{REPO_DIR}/tidewise-test.db.tar.gz"), ORIGINAL_DB).unwrap();
    }
    for file in LATER_FILES {
        let _ = fs::remove_file(format!("{REPO_DIR}/{file}"));
    }
    fs::copy(ORIGINAL_DB, format!("{REPO_DIR}/tidewise-test.db.tar.gz")).unwrap();
    // -yy: refresh even if the database looks unchanged (its time may be the same second as the last one).
    let refreshed = pacman(&["-Syy"]);
    assert!(
        refreshed.status.success(),
        "reset: pacman -Syy failed: {}{}",
        String::from_utf8_lossy(&refreshed.stdout),
        String::from_utf8_lossy(&refreshed.stderr)
    );

    let installed: Vec<String> = pacman_stdout(&["-Qq"])
        .lines()
        .filter(|name| name.starts_with("tidewise-dummy-"))
        .map(str::to_string)
        .collect();
    if !installed.is_empty() {
        let mut args = vec!["-Rdd", "--noconfirm", "--"];
        args.extend(installed.iter().map(String::as_str));
        let _ = pacman(&args);
    }

    if let Ok(entries) = fs::read_dir("/tmp") {
        for entry in entries.flatten() {
            if entry.file_name().to_string_lossy().starts_with("tidewise-") {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
    let _ = fs::remove_dir_all(WORK_DIR);
    let _ = fs::remove_file(WORK_DIR);
    // The private copy of the package lists (6.10b) lives in /run, which the container keeps between tests: a private
    // lock or a list one test left would be the next test's starting point.
    let _ = fs::remove_dir_all("/run/tidewise-helper-lists");
    // The job lock and status (6.25a): one test's result must not be what the next one reads.
    let _ = fs::remove_dir_all("/run/tidewise-job");
}

/// Makes a newer package (from `/srv/tidewise-later`, not in the repository database) appear in the repository: copy,
/// `repo-add`, refresh the package lists.
pub fn add_newer(file: &str) {
    fs::copy(format!("{LATER_DIR}/{file}"), format!("{REPO_DIR}/{file}")).unwrap();
    let status = Command::new("/usr/bin/repo-add")
        .arg(format!("{REPO_DIR}/tidewise-test.db.tar.gz"))
        .arg(format!("{REPO_DIR}/{file}"))
        .env_clear()
        .env("PATH", "/usr/bin")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap();
    assert!(status.success(), "repo-add failed");
    assert!(pacman(&["-Syy"]).status.success(), "pacman -Syy failed");
}

/// Installs packages with plain pacman (the test's own setup, not the helper).
pub fn install_directly(names: &[&str]) {
    let mut args = vec!["-S", "--noconfirm", "--"];
    args.extend_from_slice(names);
    let output = pacman(&args);
    assert!(
        output.status.success(),
        "setup install failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

// ---- requests the way the app builds them ---------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub repo: String,
    pub name: String,
    pub version: String,
}

/// What `pacman <operation> --print --print-format '%r/%n %v' -- <names>` lists: the confirmed list the app would
/// show. `operation` is `-S` or `-Su`; `names` are `repo/name` targets (none for a plain system update).
pub fn confirmed(operation: &str, names: &[&str]) -> Vec<Item> {
    let mut full = vec![operation, "--print", "--print-format", "%r/%n %v"];
    if !names.is_empty() {
        full.push("--");
        full.extend_from_slice(names);
    }
    let text = pacman_stdout(&full);
    text.lines()
        .map(|line| {
            let (spec, version) = line.split_once(' ').unwrap();
            let (repo, name) = spec.split_once('/').unwrap();
            Item {
                repo: repo.to_string(),
                name: name.to_string(),
                version: version.to_string(),
            }
        })
        .collect()
}

fn count_text(count: usize) -> String {
    if count == 1 {
        " (1 package)".to_string()
    } else {
        format!(" ({count} packages)")
    }
}

fn items_json(items: &[Item]) -> String {
    let parts: Vec<String> = items
        .iter()
        .map(|i| {
            format!(
                r#"{{"repo":"{}","name":"{}","version":"{}"}}"#,
                i.repo, i.name, i.version
            )
        })
        .collect();
    format!("[{}]", parts.join(","))
}

fn refs_json(refs: &[(&str, &str)]) -> String {
    let parts: Vec<String> = refs
        .iter()
        .map(|(repo, name)| format!(r#"{{"repo":"{repo}","name":"{name}"}}"#))
        .collect();
    format!("[{}]", parts.join(","))
}

fn providers_json(providers: &[(&str, &str, &str)]) -> String {
    let parts: Vec<String> = providers
        .iter()
        .map(|(dependency, repo, name)| {
            format!(
                r#"{{"dependency":"{dependency}","chosen":{{"repo":"{repo}","name":"{name}"}}}}"#
            )
        })
        .collect();
    format!("[{}]", parts.join(","))
}

fn words(
    verb: &str,
    targets: &[(&str, &str)],
    providers: &[(&str, &str, &str)],
    total: usize,
) -> String {
    let mut text = verb.to_string();
    for (repo, name) in targets {
        text.push_str(&format!(" {repo}/{name}"));
    }
    if !providers.is_empty() {
        text.push_str(" with");
        for (_, repo, name) in providers {
            text.push_str(&format!(" {repo}/{name}"));
        }
    }
    text.push_str(&count_text(total));
    text
}

/// (the JSON of an install request, the summary the helper must be given in argv).
pub fn install_request(
    targets: &[(&str, &str)],
    providers: &[(&str, &str, &str)],
    items: &[Item],
) -> (String, String) {
    let json = format!(
        r#"{{"protocol_version":2,"action":{{"install":{{"targets":{},"providers":{},"transaction":{}}}}}}}"#,
        refs_json(targets),
        providers_json(providers),
        items_json(items)
    );
    (json, words("install", targets, providers, items.len()))
}

pub fn update_request(items: &[Item]) -> (String, String) {
    let json = format!(
        r#"{{"protocol_version":2,"action":{{"update_system":{{"transaction":{}}}}}}}"#,
        items_json(items)
    );
    (json, format!("update system{}", count_text(items.len())))
}

pub fn update_and_install_request(
    targets: &[(&str, &str)],
    providers: &[(&str, &str, &str)],
    items: &[Item],
) -> (String, String) {
    let json = format!(
        r#"{{"protocol_version":2,"action":{{"update_system_and_install":{{"targets":{},"providers":{},"transaction":{}}}}}}}"#,
        refs_json(targets),
        providers_json(providers),
        items_json(items)
    );
    (
        json,
        words("update system and install", targets, providers, items.len()),
    )
}

/// The repository name pacman prints for the test repository.
pub const REPO: &str = "tidewise-test";

// ---- more ways to start the helper ----------------------------------------------------------------------

/// Starts a job without waiting for it: stdout is a pipe the caller may drop, and the helper may lead its own process
/// group (so a test can signal exactly the helper's group). Returns the child and the thread that feeds the request.
pub fn spawn_job(
    summary: &str,
    request: &str,
    own_group: bool,
) -> (Child, std::thread::JoinHandle<()>) {
    let mut command = Command::new(HELPER);
    command
        .arg0(HELPER_ARGV0)
        .arg(summary)
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if own_group {
        command.process_group(0);
    }
    let mut child = command.spawn().unwrap();
    let writer = feed(&mut child, request.as_bytes());
    (child, writer)
}

/// Runs the helper with the given umask (`"077"`, `"000"`). The standard library cannot set a child's umask without
/// `unsafe`, so this test-only helper goes through a shell; the product never does.
pub fn run_under_umask(mask: &str, summary: &str, stdin: &[u8]) -> Ran {
    let mut child = Command::new("/usr/bin/bash")
        .args([
            "-c",
            "umask \"$1\" && exec -a \"$4\" \"$2\" \"$3\"",
            "bash",
            mask,
            HELPER,
            summary,
            HELPER_ARGV0,
        ])
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let writer = feed(&mut child, stdin);
    let output = child.wait_with_output().unwrap();
    writer.join().unwrap();
    Ran {
        status: output.status,
        stdout: String::from_utf8(output.stdout).unwrap(),
        stderr: String::from_utf8(output.stderr).unwrap(),
    }
}

/// The permission bits of `path` (not following a symlink).
pub fn mode_of(path: &str) -> u32 {
    fs::symlink_metadata(path).unwrap().mode() & 0o7777
}

pub fn pacman_log() -> String {
    fs::read_to_string("/var/log/pacman.log").unwrap_or_default()
}

// ---- polkitd and the real pkexec (moved here from polkit.rs in 5.5, so package.rs can use them) ----------

/// The polkit policy file's installed path.
pub const POLICY_PATH: &str = "/usr/share/polkit-1/actions/io.github.tidewise.helper.policy";

/// A system bus and a polkitd with the policy installed. Everything is stopped, and the file removed, on drop.
pub struct Polkit {
    bus: Child,
    polkitd: Child,
    /// True when this value wrote the policy file (`start`), so it removes it again; false when a package put it
    /// there (`start_installed`), and then the file is none of its business.
    owns_policy: bool,
}

impl Polkit {
    /// Installs `policy`, starts the bus and polkitd, and waits until pkaction can list actions.
    pub fn start(policy: &str) -> Polkit {
        assert_inside_the_test_container();
        fs::write(POLICY_PATH, policy).unwrap();
        Polkit::launch(true)
    }

    /// Starts the bus and polkitd with the policy file that is already there (5.5: the one the built package
    /// installed). Nothing is written, and the file is left alone on drop.
    pub fn start_installed() -> Polkit {
        assert_inside_the_test_container();
        assert!(
            Path::new(POLICY_PATH).is_file(),
            "the policy file is not installed: {POLICY_PATH}"
        );
        Polkit::launch(false)
    }

    fn launch(owns_policy: bool) -> Polkit {
        fs::create_dir_all("/run/dbus").unwrap();
        let bus = Command::new("/usr/bin/dbus-daemon")
            .args(["--system", "--nofork", "--nopidfile"])
            .env_clear()
            .stdin(Stdio::null())
            .spawn()
            .expect("could not start dbus-daemon");
        wait_for(|| Path::new("/run/dbus/system_bus_socket").exists());

        let polkitd = Command::new("/usr/lib/polkit-1/polkitd")
            .arg("--no-debug")
            .env_clear()
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .spawn()
            .expect("could not start polkitd");
        let started = Polkit {
            bus,
            polkitd,
            owns_policy,
        };
        // Listing every action succeeds only when polkitd has taken its name on the bus.
        wait_for(|| {
            let listing = Command::new("/usr/bin/pkaction")
                .env_clear()
                .env("LC_ALL", "C")
                .stdin(Stdio::null())
                .output();
            listing.is_ok_and(|listing| listing.status.success() && !listing.stdout.is_empty())
        });
        started
    }
}

impl Drop for Polkit {
    fn drop(&mut self) {
        let _ = self.polkitd.kill();
        let _ = self.polkitd.wait();
        let _ = self.bus.kill();
        let _ = self.bus.wait();
        if self.owns_policy {
            let _ = fs::remove_file(POLICY_PATH);
        }
        let _ = fs::remove_file("/run/dbus/system_bus_socket");
    }
}

/// Polls `ready` for up to 15 seconds.
pub fn wait_for(ready: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while !ready() {
        assert!(Instant::now() < deadline, "not ready after 15 seconds");
        std::thread::sleep(Duration::from_millis(100));
    }
}

pub struct Piped {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

/// `pkexec <program> <args>` as root, with an empty environment (plus `PATH` when given), the request on stdin.
pub fn pkexec(program: &str, args: &[&str], path: Option<&str>, stdin: &[u8]) -> Piped {
    pkexec_through(&[], program, args, path, stdin)
}

/// Like `pkexec`, but `wrapper` (a program by absolute path and its arguments, no shell) starts pkexec: for example
/// `["/usr/bin/env", "--ignore-signal=CHLD"]` or `["/usr/bin/prlimit", "--fsize=65536:"]`. What the wrapper sets up
/// (ignored signals, limits) is inherited by pkexec and, unless pkexec resets it, by the helper.
pub fn pkexec_through(
    wrapper: &[&str],
    program: &str,
    args: &[&str],
    path: Option<&str>,
    stdin: &[u8],
) -> Piped {
    // Through `timeout`: the test binary is process 1 of the container, and pkexec refuses to serve a parent that is
    // process 1 ("Refusing to render service to dead parents", exit 127). `timeout` is a real parent in between, and
    // a limit in case something waits for an agent that is not there.
    let mut command = Command::new("/usr/bin/timeout");
    command
        .arg("60")
        .args(wrapper)
        .arg("/usr/bin/pkexec")
        .arg(program)
        .args(args)
        .env_clear()
        .env("LC_ALL", "C")
        .current_dir("/")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(path) = path {
        command.env("PATH", path);
    }
    let mut child = command.spawn().expect("could not start pkexec");
    let writer = feed(&mut child, stdin);
    let output = child.wait_with_output().unwrap();
    writer.join().unwrap();
    Piped {
        code: output.status.code(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

/// An install of one dummy package and the summary for it, from the list `pacman --print` gives right now.
pub fn install_hello() -> (String, String) {
    let items = confirmed("-S", &[&format!("{REPO}/tidewise-dummy-hello")]);
    install_request(&[(REPO, "tidewise-dummy-hello")], &[], &items)
}

// ---- the built package (moved here from package.rs in 5.6, so package_hostile.rs can use it) -------------

/// Where the package image keeps what `makepkg` built (see `Containerfile.package`).
pub const PKG_DIR: &str = "/srv/tidewise-pkg";

/// The built package's file name, read from the recipe in the image: `tidewise-<pkgver>-<pkgrel>-x86_64.pkg.tar.zst`.
/// (`options=('!debug')` means there is no `tidewise-debug` package.)
pub fn package_file() -> String {
    let recipe =
        fs::read_to_string(format!("{PKG_DIR}/PKGBUILD")).expect("no PKGBUILD in the image");
    let value = |key: &str| {
        recipe
            .lines()
            .find_map(|line| line.strip_prefix(&format!("{key}=")))
            .unwrap_or_else(|| panic!("no {key}= in the PKGBUILD"))
            .to_string()
    };
    format!(
        "{PKG_DIR}/tidewise-{}-{}-x86_64.pkg.tar.zst",
        value("pkgver"),
        value("pkgrel")
    )
}

/// The package installed with `pacman -U` (as root, in the container) for the length of a test, and removed again on
/// drop (when a test already removed it, the removal fails and nobody minds).
pub struct Installed;

impl Installed {
    pub fn new() -> Installed {
        assert_inside_the_test_container();
        reset_world();
        let out = pacman(&["-U", "--noconfirm", &package_file()]);
        assert!(
            out.status.success(),
            "pacman -U failed:\n{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        Installed
    }
}

impl Drop for Installed {
    fn drop(&mut self) {
        let _ = pacman(&["-R", "--noconfirm", "tidewise"]);
    }
}

// ---- the private copy of the package lists (6.10b, decision 0007) ---------------------------------------

/// `--dbpath` of the update flow's private sync (with the slash pacman wants).
pub const PRIVATE_LISTS: &str = "/run/tidewise-helper-lists/";
pub const REAL_SYNC: &str = "/var/lib/pacman/sync";

/// `path` with exactly `mode`, whatever the umask says.
pub fn folder(path: &str, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    fs::create_dir_all(path).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

/// A private database folder the way the helper makes it: `dir` at `dir_mode`, a `local` link to the real local
/// database, and `sync/` at 0711. Anything already there is removed first (test container only).
pub fn private_folder(dir: &str, dir_mode: u32) {
    let _ = fs::remove_dir_all(dir);
    folder(dir, dir_mode);
    std::os::unix::fs::symlink("/var/lib/pacman/local", Path::new(dir).join("local")).unwrap();
    folder(&format!("{dir}/sync"), 0o711);
}

pub fn sha256(path: &str) -> String {
    let out = Command::new("/usr/bin/sha256sum")
        .arg(path)
        .output()
        .unwrap();
    assert!(out.status.success(), "sha256sum {path} failed");
    String::from_utf8_lossy(&out.stdout)
        .split_whitespace()
        .next()
        .unwrap()
        .to_string()
}

/// `name sha256` for every file directly in `dir`, sorted. Folders are listed by name only.
pub fn fingerprint(dir: &str) -> Vec<String> {
    let mut lines = Vec::new();
    for entry in fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if entry.file_type().unwrap().is_file() {
            lines.push(format!("{name} {}", sha256(path.to_str().unwrap())));
        } else {
            lines.push(format!("{name}/"));
        }
    }
    lines.sort();
    lines
}

/// Makes the repository newer than the real lists WITHOUT refreshing them (`add_newer` without its `-Syy`): a sync now
/// has something to download that the real `sync/` does not have.
pub fn change_repository_without_syncing(file: &str) {
    fs::copy(format!("{LATER_DIR}/{file}"), format!("{REPO_DIR}/{file}")).unwrap();
    let status = Command::new("/usr/bin/repo-add")
        .arg(format!("{REPO_DIR}/tidewise-test.db.tar.gz"))
        .arg(format!("{REPO_DIR}/{file}"))
        .env_clear()
        .env("PATH", "/usr/bin")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap();
    assert!(status.success(), "repo-add failed");
}

// ---- packages made at test time, for the removal measurements (WBS 7.6) ----------------------------------

const DUMMY_BUILD: &str = "/tmp/tidewise-rm-build";

/// Every package the removal measurements make starts with this, so `remove_measurement_packages` can find them.
pub const RM_PREFIX: &str = "tidewise-dummy-rm";

/// A package to build at test time. No `makepkg` (it refuses root): a `.PKGINFO` and the files, packed with `bsdtar`,
/// as `measure_failures.rs` does. A package with no files gets one marker file under `usr/share/tidewise-test/`.
#[derive(Default)]
pub struct Dummy<'a> {
    pub name: &'a str,
    pub depends: &'a [&'a str],
    pub optdepends: &'a [&'a str],
    pub provides: &'a [&'a str],
    pub groups: &'a [&'a str],
    /// Paths without a leading slash, as `.PKGINFO` wants them.
    pub backup: &'a [&'a str],
    /// (path without a leading slash, contents)
    pub files: &'a [(&'a str, &'a str)],
}

/// Builds the package and returns the path of the package file.
pub fn build_dummy(dummy: &Dummy) -> String {
    let tree = format!("{DUMMY_BUILD}/tree-{}", dummy.name);
    let _ = fs::remove_dir_all(&tree);
    fs::create_dir_all(&tree).unwrap();
    let marker = format!("usr/share/tidewise-test/{}.txt", dummy.name);
    let fallback = [(marker.as_str(), dummy.name)];
    let files: &[(&str, &str)] = if dummy.files.is_empty() {
        &fallback
    } else {
        dummy.files
    };
    let mut size = 0;
    let mut tops: Vec<&str> = Vec::new();
    for (path, contents) in files {
        let full = format!("{tree}/{path}");
        fs::create_dir_all(Path::new(&full).parent().unwrap()).unwrap();
        fs::write(&full, contents).unwrap();
        size += contents.len();
        let top = path.split('/').next().unwrap();
        if !tops.contains(&top) {
            tops.push(top);
        }
    }
    let mut info = format!(
        "pkgname = {name}\npkgbase = {name}\npkgver = 1.0-1\npkgdesc = Tidewise removal measurement\n\
         url = https://github.com/Cyber-Programmer/tidewise\nbuilddate = 1700000000\npackager = Tidewise test\n\
         size = {size}\narch = any\nlicense = GPL-3.0-or-later\n",
        name = dummy.name,
    );
    for (key, values) in [
        ("depend", dummy.depends),
        ("optdepend", dummy.optdepends),
        ("provides", dummy.provides),
        ("group", dummy.groups),
        ("backup", dummy.backup),
    ] {
        for value in values {
            info.push_str(&format!("{key} = {value}\n"));
        }
    }
    fs::write(format!("{tree}/.PKGINFO"), info).unwrap();
    let file = format!("{DUMMY_BUILD}/{}-1.0-1-any.pkg.tar.zst", dummy.name);
    let packed = Command::new("/usr/bin/bsdtar")
        .args(["--zstd", "-cf", &file, "-C", &tree, ".PKGINFO"])
        .args(tops)
        .status()
        .unwrap();
    assert!(packed.success(), "bsdtar failed");
    file
}

/// Builds and installs with `pacman -U`. `reason` is `--asexplicit` or `--asdeps`. All in one transaction, so the
/// packages may depend on each other.
pub fn install_dummies(reason: &str, dummies: &[Dummy]) {
    let files: Vec<String> = dummies.iter().map(build_dummy).collect();
    let mut args = vec!["-U", "--noconfirm", reason, "--"];
    args.extend(files.iter().map(String::as_str));
    let ran = run_pacman(&args);
    assert_eq!(
        ran.code, 0,
        "pacman -U failed: {}{}",
        ran.stdout, ran.stderr
    );
}

/// Removes every measurement package in one transaction, so one test cannot see another's orphans.
pub fn remove_measurement_packages() {
    let installed = pacman_stdout(&["-Qq"]);
    let ours: Vec<&str> = installed
        .lines()
        .filter(|name| name.starts_with(RM_PREFIX))
        .collect();
    if ours.is_empty() {
        return;
    }
    let mut args = vec!["-Rn", "--noconfirm", "--"];
    args.extend(ours);
    let ran = run_pacman(&args);
    assert_eq!(ran.code, 0, "cleanup failed: {}{}", ran.stdout, ran.stderr);
}

/// What one pacman run said.
pub struct Said {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

fn said(output: Output) -> Said {
    Said {
        code: output.status.code().expect("pacman was killed by a signal"),
        stdout: String::from_utf8(output.stdout).unwrap(),
        stderr: String::from_utf8(output.stderr).unwrap(),
    }
}

/// pacman as the container's root: empty environment, `LC_ALL=C`, stdin at its end.
pub fn run_pacman(args: &[&str]) -> Said {
    said(pacman(args))
}

/// The same as `nobody`, started the way the app's read side starts pacman: through `setpriv --no-new-privs`.
pub fn pacman_as_nobody(args: &[&str]) -> Said {
    let output = Command::new("/usr/bin/setpriv")
        .args([
            "--reuid=65534",
            "--regid=65534",
            "--clear-groups",
            "--no-new-privs",
            "--",
            "/usr/bin/pacman",
        ])
        .args(args)
        .env_clear()
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    said(output)
}

/// Collects fixture comparisons: each one is printed for `extract-fixtures.sh` at once, and all are judged at the end,
/// so one difference does not hide the next fixture.
#[derive(Default)]
pub struct Pins {
    differing: Vec<String>,
}

impl Pins {
    pub fn pin(&mut self, file: &str, saved: &str, now: &str) {
        println!("\n=== FIXTURE {file} ===\n{now}\n=== END ===");
        if saved != now {
            self.differing.push(file.to_string());
        }
    }

    pub fn assert_unchanged(self) {
        assert!(
            self.differing.is_empty(),
            "pacman no longer prints what these fixtures hold: {:?}",
            self.differing
        );
    }
}
