//! The app's own check before the password (WBS 6.20b, decision 0011): `tidewise_pacman`'s resolver and update
//! review, run as `nobody` against the real pacman, fakeroot and setpriv, with the real helper installing what the
//! app calls ready.
//!
//! As in `app_private_refresh.rs`, the test binary starts itself again as `nobody` ("child mode"); the parent, as
//! root, sets the world up. The name starts with `app_private`, so `run.sh` starts this file without
//! `no-new-privileges`, as an ordinary user's session is.
//!
//! Real pacman, inside the Tidewise test container only (`tests/container/run.sh`).

use std::fs;
use std::os::unix::fs::{PermissionsExt, chown, symlink};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::sync::atomic::AtomicBool;

use tidewise_pacman::{
    Lists, PackageRef, ProviderAnswer, Question, RefreshWhy, Resolution, ResolveInput, Role,
    UpdateLookup, refresh_private_lists, resolve, update_lookup,
};

mod common;
use common::*;

const NOBODY: u32 = 65534;
const RUNTIME: &str = "/tmp/tw-run";
const CHECK: &str = "/tmp/tw-run/tidewise/check/";
const REAL_LOCK: &str = "/var/lib/pacman/db.lck";
const IMAGE_CONF: &str = "/tmp/tw-image-pacman.conf";
const MOVED_DB: &str = "/var/lib/tidewise-moved-db";
const ROOT_COPY: &str = "/tmp/tw-rootcheck/";

fn dummy(name: &str) -> String {
    format!("tidewise-dummy-{name}")
}

// ---- child mode: what runs as nobody -----------------------------------------------------------------------

/// Not a test of its own: without `TW_CHECK` it does nothing and passes.
#[test]
#[ignore = "runs real pacman: only inside the test container (tests/container/run.sh)"]
fn app_check_child() {
    let Ok(what) = std::env::var("TW_CHECK") else {
        return;
    };
    let list = |name: &str| -> Vec<String> {
        std::env::var(name)
            .unwrap_or_default()
            .split(',')
            .filter(|word| !word.is_empty())
            .map(str::to_string)
            .collect()
    };
    let said = match what.as_str() {
        "install" => {
            let input = ResolveInput {
                targets: list("TW_TARGETS")
                    .iter()
                    .map(|name| PackageRef {
                        repo: REPO.to_string(),
                        name: dummy(name),
                    })
                    .collect(),
                provider_answers: list("TW_ANSWERS")
                    .iter()
                    .filter_map(|pair| pair.split_once(':'))
                    .map(|(dependency, chosen)| ProviderAnswer {
                        dependency: dependency.to_string(),
                        chosen: PackageRef {
                            repo: REPO.to_string(),
                            name: dummy(chosen),
                        },
                    })
                    .collect(),
                ..ResolveInput::default()
            };
            installed_summary(resolve(&input))
        }
        "update" => {
            let lists = refresh_private_lists(RefreshWhy::AfterRefusal, &AtomicBool::new(false));
            let Lists::Private(folder) = lists else {
                panic!("no private lists: {lists:?}");
            };
            update_summary(update_lookup(Some(&folder)))
        }
        // The app's command, by hand, in the folder the app made: its exact bytes and exit status.
        "raw" => {
            let output = Command::new("/usr/bin/setpriv")
                .args([
                    "--no-new-privs",
                    "/usr/bin/fakeroot",
                    "--",
                    "/usr/bin/pacman",
                ])
                .args(["-Sw", "--dbpath", CHECK, "--cachedir"])
                .arg(format!("{CHECK}cache/"))
                .args(["--logfile", "/dev/null", "--"])
                .args(
                    list("TW_TARGETS")
                        .iter()
                        .map(|n| format!("{REPO}/{}", dummy(n))),
                )
                .env_clear()
                .env("LC_ALL", "C")
                .stdin(Stdio::null())
                .output()
                .unwrap();
            raw_words(&output)
        }
        other => panic!("unknown: {other}"),
    };
    println!("SAID {said}");
}

fn raw_words(output: &Output) -> String {
    format!(
        "{:?} {:?} {:?}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn installed_summary(result: Result<Resolution, tidewise_pacman::PacmanError>) -> String {
    match result {
        Err(error) => format!("error: {error}"),
        Ok(Resolution::Blocked(blockers)) => format!("blocked {blockers:?}"),
        Ok(Resolution::NeedsAnswers(questions)) => questions
            .iter()
            .map(|question| match question {
                Question::ChooseProvider {
                    dependency,
                    needed_by,
                    candidates,
                    default,
                    ..
                } => format!(
                    "ask {dependency} for {} default={default} [{}]",
                    needed_by.as_deref().unwrap_or("-"),
                    candidates
                        .iter()
                        .map(|c| c.package.name.as_str())
                        .collect::<Vec<_>>()
                        .join(",")
                ),
                other => format!("question {other:?}"),
            })
            .collect::<Vec<_>>()
            .join("; "),
        Ok(Resolution::Ready(plan)) => {
            let items: Vec<String> = plan
                .items
                .iter()
                .map(|item| {
                    let role = if item.role == Role::Provider { "!" } else { "" };
                    format!("{}@{}{role}", item.package.name, item.version)
                })
                .collect();
            let providers: Vec<String> = plan
                .providers
                .iter()
                .map(|a| format!("{}:{}", a.dependency, a.chosen.name))
                .collect();
            format!(
                "ready asked={} items=[{}] providers=[{}]",
                plan.asked,
                items.join(","),
                providers.join(",")
            )
        }
    }
}

fn update_summary(result: Result<UpdateLookup, tidewise_pacman::PacmanError>) -> String {
    match result {
        Err(error) => format!("error: {error}"),
        Ok(UpdateLookup::HeldBlock(block)) => format!("held {block:?}"),
        Ok(UpdateLookup::Blocked(blocker)) => format!("blocked {blocker:?}"),
        Ok(UpdateLookup::Asks(questions)) => questions
            .iter()
            .map(|q| {
                let names: Vec<&str> = q.candidates.iter().map(|c| c.name.as_str()).collect();
                format!("ask {} [{}]", q.dependency, names.join(","))
            })
            .collect::<Vec<_>>()
            .join("; "),
        Ok(UpdateLookup::Plan(plan)) => {
            format!("plan asked={} items={}", plan.asked, plan.items.len())
        }
    }
}

// ---- parent mode -------------------------------------------------------------------------------------------

fn as_nobody(what: &str, targets: &[&str], answers: &[(&str, &str)]) -> String {
    let answers: Vec<String> = answers
        .iter()
        .map(|(dependency, chosen)| format!("{dependency}:{chosen}"))
        .collect();
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "app_check_child", "--nocapture"])
        .args(["--test-threads=1"])
        .env_clear()
        .env("XDG_RUNTIME_DIR", RUNTIME)
        .env("TW_CHECK", what)
        .env("TW_TARGETS", targets.join(","))
        .env("TW_ANSWERS", answers.join(","))
        .uid(NOBODY)
        .gid(NOBODY)
        .current_dir("/")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let line = stdout
        .lines()
        .find_map(|line| line.split_once("SAID ").map(|(_, rest)| rest))
        .unwrap_or_else(|| {
            panic!(
                "the child printed no result: {stdout}{}",
                String::from_utf8_lossy(&output.stderr)
            )
        });
    eprintln!("{what} {targets:?}: {line}");
    line.to_string()
}

fn install(targets: &[&str], answers: &[(&str, &str)]) -> String {
    as_nobody("install", targets, answers)
}

/// A fresh world with an empty runtime folder for `nobody`, and the sandbox settings of a normal machine.
fn start() {
    assert_inside_the_test_container();
    // Root's own set-up downloads need the image's setting back (root here has no CAP_SYS_ADMIN).
    if Path::new(IMAGE_CONF).exists() {
        fs::copy(IMAGE_CONF, "/etc/pacman.conf").unwrap();
    } else {
        fs::copy("/etc/pacman.conf", IMAGE_CONF).unwrap();
    }
    reset_world();
    sandbox_as_on_a_machine();
    let _ = fs::remove_dir_all(RUNTIME);
    fs::create_dir(RUNTIME).unwrap();
    fs::set_permissions(RUNTIME, fs::Permissions::from_mode(0o700)).unwrap();
    chown(RUNTIME, Some(NOBODY), Some(NOBODY)).unwrap();
}

fn sandbox_as_on_a_machine() {
    let kept: String = fs::read_to_string("/etc/pacman.conf")
        .unwrap()
        .lines()
        .filter(|line| !line.trim_start().starts_with("DisableSandbox"))
        .map(|line| format!("{line}\n"))
        .collect();
    fs::write("/etc/pacman.conf", kept).unwrap();
}

/// For root's own pacman runs after `start` (they download from the local repository).
fn image_settings() {
    fs::copy(IMAGE_CONF, "/etc/pacman.conf").unwrap();
    // The copy was made before `reset_world` took core and extra out: with no network they cannot sync.
    local_repository_only();
}

fn assert_cache_empty() {
    let left = fs::read_dir(format!("{CHECK}cache/")).unwrap().count();
    assert_eq!(left, 0, "the check left something in its cache");
}

/// `name@version` entries of a `ready ... items=[...]` summary.
fn plan_items(summary: &str) -> Vec<Item> {
    let inner = summary
        .split_once("items=[")
        .and_then(|(_, rest)| rest.split_once("] providers=["))
        .map(|(items, _)| items)
        .unwrap_or_else(|| panic!("not a ready plan: {summary}"));
    inner
        .split(',')
        .map(|entry| {
            let (name, version) = entry.trim_end_matches('!').split_once('@').unwrap();
            Item {
                repo: REPO.to_string(),
                name: name.to_string(),
                version: version.to_string(),
            }
        })
        .collect()
}

/// What the app calls ready goes to the real helper, which asks pacman itself and installs exactly that.
fn the_helper_installs_it(targets: &[&str], answers: &[(&str, &str)], ready: &str) {
    image_settings();
    let items = plan_items(ready);
    let targets: Vec<String> = targets.iter().map(|t| dummy(t)).collect();
    let target_refs: Vec<(&str, &str)> = targets.iter().map(|t| (REPO, t.as_str())).collect();
    let chosen: Vec<(String, String)> = answers
        .iter()
        .map(|(dependency, name)| (dependency.to_string(), dummy(name)))
        .collect();
    let providers: Vec<(&str, &str, &str)> = chosen
        .iter()
        .map(|(dependency, name)| (dependency.as_str(), REPO, name.as_str()))
        .collect();
    let (request, summary) = install_request(&target_refs, &providers, &items);
    let ran = run(&summary, request.as_bytes());
    assert_eq!(ran.status.code(), Some(0), "{}\n{}", ran.stdout, ran.stderr);
    for item in &items {
        assert_eq!(
            installed_version(&item.name).as_deref(),
            Some(item.version.as_str()),
            "{}",
            item.name
        );
    }
}

// ---- measurement 1d: the user's check prints what root's does ------------------------------------------------

/// The symlinked check folder as `nobody` under setpriv and fakeroot, against root's `-Sw` on a copy of the lists:
/// the same bytes and exit status. The real `sync/` is not written to, and the real `db.lck` is neither made nor
/// needed: the check works while somebody else holds it, and leaves it as it was.
#[test]
#[ignore = "runs real pacman: only inside the test container (tests/container/run.sh)"]
fn app_private_check_the_users_check_prints_exactly_what_roots_does() {
    start();
    // Any first check makes the folder.
    install(&["hello"], &[]);
    let shapes: [&[&str]; 4] = [
        &["hello"],
        &["needs-jack"],
        &["needs-vvirtual"],
        &["needs-jackso"],
    ];
    let lists = fingerprint(REAL_SYNC);
    fs::write(REAL_LOCK, b"held by another").unwrap();
    for targets in shapes {
        let users = as_nobody("raw", targets, &[]);

        let _ = fs::remove_dir_all(ROOT_COPY);
        fs::create_dir_all(format!("{ROOT_COPY}cache")).unwrap();
        let copied = Command::new("/usr/bin/cp")
            .args(["-a", REAL_SYNC, ROOT_COPY])
            .status()
            .unwrap();
        assert!(copied.success());
        symlink("/var/lib/pacman/local", format!("{ROOT_COPY}local")).unwrap();
        let roots = Command::new("/usr/bin/pacman")
            .args(["-Sw", "--dbpath", ROOT_COPY, "--cachedir"])
            .arg(format!("{ROOT_COPY}cache/"))
            .args(["--logfile", "/dev/null", "--"])
            .args(targets.iter().map(|n| format!("{REPO}/{}", dummy(n))))
            .env_clear()
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert_eq!(roots.status.code(), Some(1), "{targets:?}");
        assert_eq!(users, raw_words(&roots), "{targets:?}");
    }
    assert_eq!(fs::read(REAL_LOCK).unwrap(), b"held by another");
    fs::remove_file(REAL_LOCK).unwrap();
    let _ = fs::remove_dir_all(ROOT_COPY);
    assert_eq!(
        fingerprint(REAL_SYNC),
        lists,
        "the real lists were written to"
    );
    assert_cache_empty();
    assert!(!Path::new(&format!("{CHECK}db.lck")).exists());
}

// ---- the questions -------------------------------------------------------------------------------------------

/// Y-02: `glvnd` needs one driver by name and "any driver", which three provide. pacman takes the named one and asks
/// nothing, so neither does Tidewise.
#[test]
#[ignore = "runs real pacman: only inside the test container (tests/container/run.sh)"]
fn app_private_check_y_02_no_question_where_pacman_has_none() {
    start();
    let ready = install(&["gl-app"], &[]);
    assert!(ready.starts_with("ready asked=true "), "{ready}");
    assert!(ready.ends_with("providers=[]"), "{ready}");
    assert!(ready.contains(&dummy("gl-mesa")), "{ready}");
    assert!(!ready.contains(&dummy("gl-amber")), "{ready}");
    assert_cache_empty();
    assert!(!Path::new(REAL_LOCK).exists());
    the_helper_installs_it(&["gl-app"], &[], &ready);
}

#[test]
#[ignore = "runs real pacman: only inside the test container (tests/container/run.sh)"]
fn app_private_check_a_jack_choice_is_pacmans_question_and_the_answer_is_installed() {
    start();
    let (a, b) = (dummy("jack-a"), dummy("jack-b"));
    assert_eq!(
        install(&["needs-jack"], &[]),
        format!(
            "ask tidewise-jack for {} default=0 [{a},{b}]",
            dummy("needs-jack")
        )
    );
    let answers = [("tidewise-jack", "jack-b")];
    let ready = install(&["needs-jack"], &answers);
    assert!(ready.contains(&format!("{b}@1.0-1!")), "{ready}");
    assert!(!ready.contains(&a), "{ready}");
    the_helper_installs_it(&["needs-jack"], &answers, &ready);
}

#[test]
#[ignore = "runs real pacman: only inside the test container (tests/container/run.sh)"]
fn app_private_check_a_library_choice_is_asked_by_the_librarys_name() {
    start();
    assert_eq!(
        install(&["needs-jackso"], &[]),
        format!(
            "ask libtidewisejack.so=0-64 for {} default=0 [{},{}]",
            dummy("needs-jackso"),
            dummy("jack-a"),
            dummy("jack-b")
        )
    );
    let answers = [("libtidewisejack.so", "jack-b")];
    let ready = install(&["needs-jackso"], &answers);
    assert!(ready.starts_with("ready asked=true "), "{ready}");
    the_helper_installs_it(&["needs-jackso"], &answers, &ready);
}

/// U-03: a target provides the name at a version that does not fit. The old rules then found "no fit" and named
/// pacman's default without asking. pacman asks.
#[test]
#[ignore = "runs real pacman: only inside the test container (tests/container/run.sh)"]
fn app_private_check_u_03_pacmans_question_is_never_answered_unasked() {
    start();
    assert_eq!(
        install(&["u3-old", "u3-top"], &[]),
        format!(
            "ask tidewise-u3>=2 for {} default=0 [{},{}]",
            dummy("u3-top"),
            dummy("u3-d1"),
            dummy("u3-d2")
        )
    );
}

#[test]
#[ignore = "runs real pacman: only inside the test container (tests/container/run.sh)"]
fn app_private_check_an_update_with_a_choice_shows_pacmans_question() {
    start();
    image_settings();
    install_directly(&["tidewise-dummy-upd-virt", "tidewise-dummy-prov-a"]);
    let removed = pacman(&["-Rdd", "--noconfirm", "--", "tidewise-dummy-prov-a"]);
    assert!(removed.status.success(), "setup");
    add_newer("tidewise-dummy-upd-virt-2.0-1-any.pkg.tar.zst");
    sandbox_as_on_a_machine();
    assert_eq!(
        as_nobody("update", &[], &[]),
        format!(
            "ask tidewise-virtual [{},{}]",
            dummy("prov-a"),
            dummy("prov-b")
        )
    );
}

// ---- stopped before the password -----------------------------------------------------------------------------

#[test]
#[ignore = "runs real pacman: only inside the test container (tests/container/run.sh)"]
fn app_private_check_a_downgrade_is_said_before_the_password() {
    start();
    image_settings();
    let installed = pacman(&[
        "-U",
        "--noconfirm",
        "--",
        &format!("{LATER_DIR}/tidewise-dummy-upd-2.0-1-any.pkg.tar.zst"),
    ]);
    assert!(installed.status.success(), "setup: pacman -U");
    sandbox_as_on_a_machine();
    let said = install(&["needs-oldupd"], &[]);
    assert_eq!(
        said,
        format!(
            "blocked [Downgrade {{ package: \"{}\", installed: \"2.0-1\", new: \"1.0-1\" }}]",
            dummy("upd")
        )
    );

    // An update that forces the same.
    image_settings();
    install_directly(&["tidewise-dummy-forces-old"]);
    add_newer("tidewise-dummy-forces-old-2.0-1-any.pkg.tar.zst");
    sandbox_as_on_a_machine();
    let said = as_nobody("update", &[], &[]);
    assert!(said.starts_with("blocked Downgrade"), "{said}");
}

#[test]
#[ignore = "runs real pacman: only inside the test container (tests/container/run.sh)"]
fn app_private_check_a_moved_database_is_said_before_the_password() {
    start();
    let _ = fs::remove_dir_all(MOVED_DB);
    let copied = Command::new("/usr/bin/cp")
        .args(["-a", "/var/lib/pacman", MOVED_DB])
        .status()
        .unwrap();
    assert!(copied.success(), "setup: cp");
    let conf = fs::read_to_string("/etc/pacman.conf").unwrap();
    let moved = conf.replacen("[options]", &format!("[options]\nDBPath = {MOVED_DB}/"), 1);
    fs::write("/etc/pacman.conf", moved).unwrap();

    let install_said = install(&["hello"], &[]);
    let update_said = as_nobody("update", &[], &[]);
    let made_a_check_folder = Path::new(CHECK).exists();

    fs::write("/etc/pacman.conf", conf).unwrap();
    let _ = fs::remove_dir_all(MOVED_DB);

    let blocker = format!("DatabaseMoved {{ path: \"{MOVED_DB}\" }}");
    assert_eq!(install_said, format!("blocked [{blocker}]"));
    assert_eq!(update_said, format!("blocked {blocker}"));
    assert!(!made_a_check_folder);
}

#[test]
#[ignore = "runs real pacman: only inside the test container (tests/container/run.sh)"]
fn app_private_check_a_killed_checks_lock_is_removed_and_the_next_check_works() {
    start();
    assert!(install(&["hello"], &[]).starts_with("ready asked=true "));
    let stale = format!("{CHECK}db.lck");
    fs::write(&stale, b"").unwrap();
    chown(&stale, Some(NOBODY), Some(NOBODY)).unwrap();
    assert!(install(&["hello"], &[]).starts_with("ready asked=true "));
    assert!(!Path::new(&stale).exists());
    assert_cache_empty();
}
