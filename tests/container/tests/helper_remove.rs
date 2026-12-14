//! The helper's removal job, end to end (WBS 7.4, decision 0021, threat T-29): the real `tidewise-helper` as real root,
//! running real `pacman -Rs`, inside the Tidewise test container. A removal that goes through, and every way it is
//! refused with nothing removed.
//!
//! The requests are built the way the app builds them: the confirmed list is what `pacman -Rs --print` says right now.
//! The packages are made at test time (`install_dummies`).
//!
//! Real pacman, as root: only inside the test container (`tests/container/run.sh`).

use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;

mod common;
use common::*;

const LOCK: &str = "/var/lib/pacman/db.lck";
const CONF: &str = "/etc/pacman.conf";
const DB_VERSION: &str = "/var/lib/pacman/local/ALPM_DB_VERSION";
const OK_LINE: &str = "{\"finished\":\"ok\"}";

/// The list the app would show for `targets`: `(name, version)` as `pacman -Rs --print` gives them.
fn listed(targets: &[&str]) -> Vec<(String, String)> {
    let mut args = vec!["-Rs", "--print", "--print-format", "%n %v", "--"];
    args.extend_from_slice(targets);
    let said = run_pacman(&args);
    assert_eq!(said.code, 0, "{}{}", said.stdout, said.stderr);
    said.stdout
        .lines()
        .map(|line| {
            let (name, version) = line.split_once(' ').unwrap();
            (name.to_string(), version.to_string())
        })
        .collect()
}

fn item(name: &str) -> (String, String) {
    (name.to_string(), "1.0-1".to_string())
}

/// (the JSON of a removal request, the summary the helper must be given in argv).
fn remove_request(targets: &[&str], items: &[(String, String)]) -> (String, String) {
    let names: Vec<String> = targets.iter().map(|name| format!("\"{name}\"")).collect();
    let lines: Vec<String> = items
        .iter()
        .map(|(name, version)| format!(r#"{{"name":"{name}","version":"{version}"}}"#))
        .collect();
    let json = format!(
        r#"{{"protocol_version":4,"action":{{"remove":{{"targets":[{}],"transaction":[{}]}}}}}}"#,
        names.join(","),
        lines.join(",")
    );
    let count = match items.len() {
        1 => "1 package".to_string(),
        n => format!("{n} packages"),
    };
    (json, format!("remove {} ({count})", targets.join(" ")))
}

fn start() {
    assert_inside_the_test_container();
    reset_world();
}

fn pkg(name: &str) -> Dummy<'_> {
    Dummy {
        name,
        ..Dummy::default()
    }
}

/// An explicitly installed package and the dependency only it needs.
fn app_and_dependency(app: &str, dependency: &str) {
    install_dummies("--asdeps", &[pkg(dependency)]);
    install_dummies(
        "--asexplicit",
        &[Dummy {
            name: app,
            depends: &[dependency],
            ..Dummy::default()
        }],
    );
}

/// The helper's run of a request it must refuse: the error it ends with, and nothing changed.
fn refused(targets: &[&str], items: &[(String, String)], error: &str) {
    let journal = FakeJournal::start();
    let (request, summary) = remove_request(targets, items);
    let packages = package_list();
    let log = pacman_log();

    let ran = run(&summary, request.as_bytes());

    assert_eq!(ran.status.code(), Some(1), "{}\n{}", ran.stdout, ran.stderr);
    assert_eq!(
        ran.lines().last().copied(),
        Some(format!("{{\"finished\":{{\"error\":{error}}}}}").as_str()),
        "{}",
        ran.stdout
    );
    assert_eq!(package_list(), packages);
    assert_eq!(pacman_log(), log, "pacman wrote to its log");
    assert!(!Path::new(LOCK).exists());
    let entries = journal.datagrams();
    assert_eq!(entries.len(), 2, "{entries:?}");
    assert_fields(&entries[1], &[("PRIORITY", "4")]);
}

fn protected(package: &str, family: &str) -> String {
    format!(
        r#"{{"removal_refused":{{"protected":{{"package":"{package}","family":"{family}"}}}}}}"#
    )
}

// ---- the removal that goes through ------------------------------------------------------------------------

#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn a_removal_takes_exactly_the_confirmed_list_and_keeps_an_edited_config() {
    start();
    let journal = FakeJournal::start();
    let (app, dependency) = ("tidewise-dummy-rm40-app", "tidewise-dummy-rm40-dep");
    let config = "/etc/tidewise-rm40.conf";
    let _ = fs::remove_file(format!("{config}.pacsave"));
    install_dummies("--asdeps", &[pkg(dependency)]);
    install_dummies(
        "--asexplicit",
        &[Dummy {
            name: app,
            depends: &[dependency],
            backup: &["etc/tidewise-rm40.conf"],
            files: &[("etc/tidewise-rm40.conf", "packaged\n")],
            ..Dummy::default()
        }],
    );
    fs::write(config, "edited by the person\n").unwrap();
    let before = package_list();
    let items = listed(&[app]);
    assert_eq!(items.len(), 2, "{items:?}");
    let (request, summary) = remove_request(&[app], &items);

    let ran = run_with(&[&summary], &[("PKEXEC_UID", "1000")], request.as_bytes());

    assert_eq!(ran.status.code(), Some(0), "{}\n{}", ran.stdout, ran.stderr);
    assert_eq!(ran.lines().last(), Some(&OK_LINE), "{}", ran.stdout);
    assert!(!ran.stdout.contains("notice"), "{}", ran.stdout);
    assert!(
        ran.lines()[0].starts_with("{\"progress\":"),
        "{}",
        ran.stdout
    );
    assert!(ran.stdout.contains("\"installing\""), "{}", ran.stdout);
    // Exactly the two are gone and nothing else moved.
    let expected: String = before
        .lines()
        .filter(|line| !line.starts_with(app) && !line.starts_with(dependency))
        .map(|line| format!("{line}\n"))
        .collect();
    assert_eq!(package_list(), expected);
    assert!(pacman_log().contains(&format!("removed {app} (1.0-1)")));
    // Never `-n`: the edited file stays, under pacman's name for it.
    assert_eq!(
        fs::read_to_string(format!("{config}.pacsave")).unwrap(),
        "edited by the person\n"
    );
    assert!(!Path::new(LOCK).exists());

    let entries = journal.datagrams();
    assert_eq!(entries.len(), 2, "{entries:?}");
    assert_fields(
        &entries[1],
        &[
            ("PRIORITY", "6"),
            ("TIDEWISE_CALLER_UID", "1000"),
            ("TIDEWISE_OUTCOME", "ok"),
            ("TIDEWISE_SUMMARY", &summary),
        ],
    );
    fs::remove_file(format!("{config}.pacsave")).unwrap();
}

// ---- refused, with nothing removed ------------------------------------------------------------------------

/// T-09: something was installed between the app's review and the job.
#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn a_list_that_changed_since_the_review_is_refused() {
    start();
    let (app, dependency) = ("tidewise-dummy-rm41-app", "tidewise-dummy-rm41-dep");
    app_and_dependency(app, dependency);
    let reviewed = listed(&[app]);
    install_dummies(
        "--asexplicit",
        &[Dummy {
            name: "tidewise-dummy-rm41-late",
            depends: &[dependency],
            ..Dummy::default()
        }],
    );

    refused(&[app], &reviewed, "\"transaction_changed\"");
}

#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn a_forged_confirmed_list_is_refused() {
    start();
    let (app, dependency) = ("tidewise-dummy-rm42-app", "tidewise-dummy-rm42-dep");
    app_and_dependency(app, dependency);
    install_dummies("--asexplicit", &[pkg("tidewise-dummy-rm42-other")]);
    let real = listed(&[app]);

    let mut longer = real.clone();
    longer.push(item("tidewise-dummy-rm42-other"));
    let mut older = real.clone();
    older[0].1 = "0.9-1".to_string();
    let shorter = vec![item(app)];
    for items in [longer, older, shorter] {
        refused(&[app], &items, "\"transaction_changed\"");
    }
}

#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn a_protected_target_is_refused() {
    start();
    let version = installed_version("pacman").unwrap();
    refused(
        &["pacman"],
        &[("pacman".to_string(), version)],
        &protected("pacman", "core"),
    );
}

/// A kernel installed as a dependency: `-s` would take it.
#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn a_protected_package_pulled_in_by_s_is_refused() {
    start();
    let (app, kernel) = ("tidewise-dummy-rm43-app", "tidewise-dummy-rm43-kern");
    install_dummies(
        "--asdeps",
        &[Dummy {
            name: kernel,
            files: &[(
                "usr/lib/modules/0.0.0-tidewise43/pkgbase",
                "tidewise-dummy-rm43-kern\n",
            )],
            ..Dummy::default()
        }],
    );
    install_dummies(
        "--asexplicit",
        &[Dummy {
            name: app,
            depends: &[kernel],
            ..Dummy::default()
        }],
    );
    let items = listed(&[app]);
    assert_eq!(items.len(), 2, "{items:?}");

    refused(&[app], &items, &protected(kernel, "kernel"));
}

#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn a_needed_target_is_refused() {
    start();
    let (app, dependency) = ("tidewise-dummy-rm44-app", "tidewise-dummy-rm44-dep");
    app_and_dependency(app, dependency);

    refused(
        &[dependency],
        &[item(dependency)],
        "{\"removal_refused\":\"needed\"}",
    );
}

#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn a_group_name_and_an_unknown_name_are_refused() {
    start();
    install_dummies(
        "--asexplicit",
        &[Dummy {
            name: "tidewise-dummy-rm45",
            groups: &["tidewise-dummy-rm45-group"],
            ..Dummy::default()
        }],
    );
    refused(
        &["tidewise-dummy-rm45-group"],
        &[item("tidewise-dummy-rm45-group")],
        "{\"removal_refused\":\"group_name\"}",
    );
    refused(
        &["tidewise-dummy-rm45-nosuch"],
        &[item("tidewise-dummy-rm45-nosuch")],
        "{\"removal_refused\":\"not_installed\"}",
    );
}

/// Review 7.4 R-03: a name that is an installed package and an installed group.
#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn a_package_named_like_an_installed_group_is_refused_and_nothing_is_removed() {
    start();
    install_dummies(
        "--asexplicit",
        &[Dummy {
            name: "tidewise-dummy-rm46-member",
            groups: &["tidewise-dummy-rm46"],
            ..Dummy::default()
        }],
    );
    install_dummies("--asexplicit", &[pkg("tidewise-dummy-rm46")]);
    refused(
        &["tidewise-dummy-rm46"],
        &[item("tidewise-dummy-rm46")],
        "{\"removal_refused\":\"group_name\"}",
    );
}

/// The packaged pacman.conf with one more HoldPkg name; put back when dropped.
struct Holding(String);

impl Holding {
    fn also(name: &str) -> Holding {
        let original = fs::read_to_string(CONF).unwrap();
        let changed = original.replacen("HoldPkg", &format!("HoldPkg = {name}\nHoldPkg"), 1);
        assert_ne!(
            changed, original,
            "a HoldPkg line in the image's pacman.conf"
        );
        fs::write(CONF, changed).unwrap();
        Holding(original)
    }
}

impl Drop for Holding {
    fn drop(&mut self) {
        fs::write(CONF, &self.0).unwrap();
    }
}

/// A request made by hand: the app would never offer it.
#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn a_holdpkg_package_forced_through_a_request_is_refused_before_pacman_removes_anything() {
    start();
    let (app, held) = ("tidewise-dummy-rm46-app", "tidewise-dummy-rm46-held");
    app_and_dependency(app, held);
    let pulled_in = listed(&[app]);
    let _holding = Holding::also(held);

    refused(&[held], &[item(held)], &protected(held, "held"));
    // Pulled in by `-s`, only pacman's own dry run sees it: it stops at its question.
    refused(&[app], &pulled_in, "{\"removal_refused\":\"held\"}");
}

#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn a_held_lock_is_database_locked_and_the_lock_is_untouched() {
    start();
    let journal = FakeJournal::start();
    let app = "tidewise-dummy-rm47";
    install_dummies("--asexplicit", &[pkg(app)]);
    let (request, summary) = remove_request(&[app], &listed(&[app]));
    fs::write(LOCK, b"").unwrap();
    let before = fs::metadata(LOCK).unwrap().modified().unwrap();

    let ran = run(&summary, request.as_bytes());

    assert_eq!(
        ran.lines().last(),
        Some(&"{\"finished\":{\"error\":\"database_locked\"}}"),
        "{}",
        ran.stdout
    );
    assert_eq!(fs::metadata(LOCK).unwrap().modified().unwrap(), before);
    assert!(installed_version(app).is_some());
    drop(journal);
    fs::remove_file(LOCK).unwrap();
}

/// A link of this test's own where the display manager's unit is, taken away when dropped.
struct DisplayManager;

impl DisplayManager {
    const LINK: &str = "/etc/systemd/system/display-manager.service";

    fn is(unit: &str) -> DisplayManager {
        fs::create_dir_all("/etc/systemd/system").unwrap();
        assert!(fs::symlink_metadata(Self::LINK).is_err(), "a real link");
        symlink(unit, Self::LINK).unwrap();
        DisplayManager
    }
}

impl Drop for DisplayManager {
    fn drop(&mut self) {
        let _ = fs::remove_file(Self::LINK);
    }
}

/// A display manager no list names: the helper finds it through the unit on this machine (review 7.4 R-06).
#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn the_package_behind_the_display_manager_unit_is_refused() {
    start();
    let greeter = "tidewise-dummy-rm49-greeter";
    install_dummies(
        "--asexplicit",
        &[Dummy {
            name: greeter,
            files: &[(
                "usr/lib/systemd/system/tidewise-rm49.service",
                "[Unit]\nDescription=test\n",
            )],
            ..Dummy::default()
        }],
    );
    let _link = DisplayManager::is("/usr/lib/systemd/system/tidewise-rm49.service");

    refused(
        &[greeter],
        &listed(&[greeter]),
        &protected(greeter, "desktop"),
    );
}

// ---- the after-check --------------------------------------------------------------------------------------

/// A pacman hook of this test's own, taken away when dropped.
struct Hook(&'static str);

impl Drop for Hook {
    fn drop(&mut self) {
        let _ = fs::remove_file(self.0);
    }
}

/// Question 20 (WBS 7.7): the removal happened, and afterwards `pacman -Q` cannot be read. The hook moves the
/// database's version file away once the package is gone.
#[test]
#[ignore = "runs real pacman as root: only inside the test container (tests/container/run.sh)"]
fn a_removal_whose_after_check_cannot_run_says_so() {
    start();
    let journal = FakeJournal::start();
    let app = "tidewise-dummy-rm48";
    install_dummies("--asexplicit", &[pkg(app)]);
    let (request, summary) = remove_request(&[app], &listed(&[app]));
    let kept = "/tmp/tidewise-rm48-db-version";
    fs::create_dir_all("/etc/pacman.d/hooks").unwrap();
    let hook = Hook("/etc/pacman.d/hooks/tidewise-rm48.hook");
    fs::write(
        hook.0,
        format!(
            "[Trigger]\nOperation = Remove\nType = Package\nTarget = {app}\n\n\
             [Action]\nWhen = PostTransaction\nExec = /usr/bin/mv {DB_VERSION} {kept}\n"
        ),
    )
    .unwrap();

    let ran = run(&summary, request.as_bytes());
    // The test puts the file back before anything else needs pacman.
    fs::rename(kept, DB_VERSION).unwrap();

    assert_eq!(ran.status.code(), Some(0), "{}\n{}", ran.stdout, ran.stderr);
    let lines = ran.lines();
    assert_eq!(
        lines[lines.len() - 2..],
        ["{\"notice\":\"removal_check_skipped\"}", OK_LINE],
        "{}",
        ran.stdout
    );
    assert_eq!(installed_version(app), None);
    let entries = journal.datagrams();
    assert_eq!(entries.len(), 2);
    assert_fields(
        &entries[1],
        &[
            ("PRIORITY", "4"),
            ("TIDEWISE_OUTCOME", "ok_with_notices"),
            ("TIDEWISE_REMOVAL_CHECK", "skipped"),
        ],
    );
}
