use std::cell::{Cell, RefCell};
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::os::unix::fs::{MetadataExt, symlink};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use super::*;
use crate::drive_check::RealMachine;
use crate::trash::{self, Scan, empty_trash, scan_trash};
use crate::trash_check::tests::{Pulled, World};
use crate::trash_check::{CheckRequest, Checking, start_check};
use crate::trashinfo::parse_trashinfo;
use crate::walk::Limits;

const WHEN: Deleted = Deleted {
    year: 2026,
    month: 12,
    day: 28,
    hour: 9,
    minute: 30,
    second: 5,
};

const SOURCE: &str = "/dev/tidewise-drive";

/// Moves what was checked; the hook may act at a moment, the table is read through `table`.
fn move_with(
    checked: &Checked,
    table: &dyn Fn() -> io::Result<Vec<MountDetails>>,
    stop: &AtomicBool,
    hook: &mut dyn FnMut(Moment) -> Option<Errno>,
) -> Outcome {
    move_watched(checked, WHEN, table, stop, &AtomicU64::new(0), hook)
}

fn move_at(
    world: &World,
    checked: &Checked,
    hook: &mut dyn FnMut(Moment) -> Option<Errno>,
) -> Outcome {
    let table = world.table(SOURCE);
    move_with(
        checked,
        &move || Ok(table.clone()),
        &AtomicBool::new(false),
        hook,
    )
}

fn move_it(world: &World, checked: &Checked) -> Outcome {
    move_at(world, checked, &mut |_| None)
}

/// Runs `act` at `moment`.
fn at(moment: Moment, mut act: impl FnMut()) -> impl FnMut(Moment) -> Option<Errno> {
    move |now| {
        if now == moment {
            act();
        }
        None
    }
}

#[expect(
    clippy::disallowed_methods,
    reason = "the tests swap entries of their own temporary folders"
)]
fn rename(world: &World, from: &str, to: &str) {
    fs::rename(world.path(from), world.path(to)).unwrap();
}

fn gone(world: &World, below: &str) -> bool {
    fs::symlink_metadata(world.path(below)).is_err()
}

fn names(world: &World, folder: &str) -> Vec<String> {
    let Ok(entries) = fs::read_dir(world.path(folder)) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

const HOME_TRASH: &str = "home/.local/share/Trash";

/// Nothing in the home Trash, and the item where it was.
fn untouched(world: &World, item: &str) {
    assert!(!gone(world, item), "{item}");
    assert_eq!(
        names(world, &format!("{HOME_TRASH}/files")),
        Vec::<String>::new()
    );
    assert_eq!(
        names(world, &format!("{HOME_TRASH}/info")),
        Vec::<String>::new()
    );
}

fn a_file() -> (World, Checked) {
    let world = World::new();
    world.file("home/work/file", "text");
    let checked = world.ready("home/work/file");
    (world, checked)
}

#[test]
fn a_file_moves_to_the_home_trash_with_its_info() {
    let (world, checked) = a_file();
    let outcome = move_it(&world, &checked);
    assert_eq!(
        outcome,
        Outcome::Moved {
            trash: world.path(HOME_TRASH),
            name: "file".into()
        }
    );
    assert!(gone(&world, "home/work/file"));
    assert_eq!(
        fs::read_to_string(world.path(&format!("{HOME_TRASH}/files/file"))).unwrap(),
        "text"
    );
    let info = fs::read(world.path(&format!("{HOME_TRASH}/info/file.trashinfo"))).unwrap();
    let info = parse_trashinfo(&info).unwrap();
    assert_eq!(info.path, world.path("home/work/file"));
    assert_eq!(info.deleted, Some(WHEN));
    assert!(!world.path(&format!("{HOME_TRASH}/directorysizes")).exists());
}

#[test]
fn a_folder_and_a_link_move_and_a_links_target_stays() {
    let world = World::new();
    world.file("home/work/project/a", "a");
    world.file("home/target/precious", "keep");
    symlink(world.path("home/target"), world.path("home/work/link")).unwrap();
    for item in ["home/work/project", "home/work/link"] {
        let checked = world.ready(item);
        assert!(
            matches!(move_it(&world, &checked), Outcome::Moved { .. }),
            "{item}"
        );
    }
    assert_eq!(
        names(&world, &format!("{HOME_TRASH}/files")),
        ["link", "project"]
    );
    assert!(
        fs::symlink_metadata(world.path(&format!("{HOME_TRASH}/files/link")))
            .unwrap()
            .is_symlink()
    );
    assert_eq!(
        fs::read_to_string(world.path("home/target/precious")).unwrap(),
        "keep"
    );
}

#[test]
fn on_a_drive_without_the_home_trash_the_path_is_relative() {
    let world = World::new();
    world.file("photos/a b", "x");
    let mut request = world.request("photos/a b");
    request.home_trash = None;
    let Some(Checking::Ready(checked)) = start_check(request).finish() else {
        panic!("not ready");
    };
    let own = format!(".Trash-{}", world.uid());
    assert_eq!(
        move_it(&world, &checked),
        Outcome::Moved {
            trash: world.path(&own),
            name: "a b".into()
        }
    );
    let info = fs::read(world.path(&format!("{own}/info/a b.trashinfo"))).unwrap();
    assert_eq!(
        parse_trashinfo(&info).unwrap().path,
        Path::new("photos/a b")
    );
}

#[test]
fn the_trash_that_clean_up_reads_lists_and_empties_what_was_moved() {
    let (world, checked) = a_file();
    move_it(&world, &checked);
    let uid = world.uid();
    let found = scan_trash(
        &Scan {
            home_trash: Some(world.path(HOME_TRASH)),
            mounts: Vec::new(),
            uid,
            limits: Limits::default(),
            look_limit: trash::LOOK_LIMIT,
        },
        Arc::new(|| Duration::ZERO),
    );
    assert_eq!(found.items.len(), 1);
    assert_eq!(found.items[0].original, Some(world.path("home/work/file")));
    let emptied = empty_trash(&found, uid, &mut |_| {});
    assert!(emptied.items[0].gone);
}

#[test]
fn a_name_taken_in_info_gets_the_next_number() {
    let (world, checked) = a_file();
    world.file(&format!("{HOME_TRASH}/info/file.trashinfo"), "other");
    assert!(matches!(
        move_it(&world, &checked),
        Outcome::Moved { name, .. } if name == "file.2"
    ));
    assert_eq!(
        fs::read_to_string(world.path(&format!("{HOME_TRASH}/info/file.trashinfo"))).unwrap(),
        "other"
    );
}

#[test]
fn a_name_taken_in_files_gets_the_next_number_and_leaves_no_info_behind() {
    let (world, checked) = a_file();
    world.file(&format!("{HOME_TRASH}/files/file"), "other");
    assert!(matches!(
        move_it(&world, &checked),
        Outcome::Moved { name, .. } if name == "file.2"
    ));
    assert_eq!(
        fs::read_to_string(world.path(&format!("{HOME_TRASH}/files/file"))).unwrap(),
        "other"
    );
    assert_eq!(
        names(&world, &format!("{HOME_TRASH}/info")),
        ["file.2.trashinfo"]
    );
}

#[test]
fn a_long_name_that_clashes_still_fits() {
    let world = World::new();
    let long = "n".repeat(250);
    for folder in ["a", "b"] {
        world.file(&format!("home/{folder}/{long}"), folder);
        let checked = world.ready(&format!("home/{folder}/{long}"));
        assert!(
            matches!(move_it(&world, &checked), Outcome::Moved { .. }),
            "{folder}"
        );
    }
    let files = names(&world, &format!("{HOME_TRASH}/files"));
    assert_eq!(files.len(), 2);
    assert!(files.iter().any(|name| name.ends_with(".2")), "{files:?}");
    for info in names(&world, &format!("{HOME_TRASH}/info")) {
        assert!(info.len() <= 255);
        let text = fs::read(world.path(&format!("{HOME_TRASH}/info/{info}"))).unwrap();
        let kept = parse_trashinfo(&text).unwrap().path;
        assert_eq!(kept.file_name(), Some(OsStr::new(&long)));
    }
}

#[test]
fn another_file_under_the_name_is_changed() {
    let (world, checked) = a_file();
    rename(&world, "home/work/file", "home/work/kept");
    world.file("home/work/file", "text");
    assert_eq!(move_it(&world, &checked), Outcome::Changed);
    untouched(&world, "home/work/file");
}

#[test]
fn an_item_written_to_after_the_check_is_changed() {
    let (world, checked) = a_file();
    std::thread::sleep(Duration::from_millis(30));
    world.file("home/work/file", "more text than before");
    assert_eq!(move_it(&world, &checked), Outcome::Changed);
    untouched(&world, "home/work/file");
}

#[test]
fn an_item_that_is_gone_is_changed() {
    let (world, checked) = a_file();
    rename(&world, "home/work/file", "home/work/kept");
    assert_eq!(move_it(&world, &checked), Outcome::Changed);
}

#[test]
fn a_swapped_parent_is_changed() {
    for swap_for_a_link in [false, true] {
        let (world, checked) = a_file();
        rename(&world, "home/work", "home/kept");
        if swap_for_a_link {
            symlink(world.path("home/kept"), world.path("home/work")).unwrap();
        } else {
            world.file("home/work/file", "text");
        }
        assert_eq!(
            move_it(&world, &checked),
            Outcome::Changed,
            "{swap_for_a_link}"
        );
        assert!(!gone(&world, "home/kept/file"));
    }
}

#[test]
fn a_new_file_in_the_parent_does_not_stop_the_move() {
    let (world, checked) = a_file();
    world.file("home/work/newcomer", "");
    assert!(matches!(move_it(&world, &checked), Outcome::Moved { .. }));
}

#[test]
fn what_changes_while_the_info_is_written_stops_the_move_and_takes_the_info_back() {
    // The item, its parent, and a new mount inside: each differs from what was checked.
    let (world, checked) = a_file();
    let outcome = move_at(
        &world,
        &checked,
        &mut at(Moment::InfoWritten, || {
            rename(&world, "home/work/file", "home/work/kept");
            world.file("home/work/file", "text");
        }),
    );
    assert_eq!(outcome, Outcome::Changed);
    untouched(&world, "home/work/file");

    let (world, checked) = a_file();
    let outcome = move_at(
        &world,
        &checked,
        &mut at(Moment::InfoWritten, || {
            rename(&world, "home/work", "home/kept");
            world.file("home/work/file", "text");
        }),
    );
    assert_eq!(outcome, Outcome::Changed);
    untouched(&world, "home/kept/file");

    let (world, checked) = a_file();
    let table = RefCell::new(world.table(SOURCE));
    let outcome = move_with(
        &checked,
        &|| Ok(table.borrow().clone()),
        &AtomicBool::new(false),
        &mut at(Moment::InfoWritten, || {
            // The drive's own mount line now has another number.
            table.borrow_mut()[1].id += 1;
        }),
    );
    assert_eq!(outcome, Outcome::Changed);
    untouched(&world, "home/work/file");
}

#[test]
fn a_mount_that_appears_inside_the_item_is_refused() {
    let world = World::new();
    world.folder("home/work/project/sub");
    let checked = world.ready("home/work/project");
    let mut table = world.table(SOURCE);
    let mut mounted = table[1].clone();
    mounted.mount.point = world.path("home/work/project/sub");
    mounted.id += 1000;
    table.push(mounted);
    let outcome = move_with(
        &checked,
        &move || Ok(table.clone()),
        &AtomicBool::new(false),
        &mut |_| None,
    );
    assert!(
        matches!(&outcome, Outcome::Refused(refusal) if refusal.why == Why::HoldsMount),
        "{outcome:?}"
    );
    untouched(&world, "home/work/project");
}

#[test]
fn a_mount_table_that_cannot_be_read_moves_nothing() {
    let (world, checked) = a_file();
    let outcome = move_with(
        &checked,
        &|| Err(io::ErrorKind::PermissionDenied.into()),
        &AtomicBool::new(false),
        &mut |_| None,
    );
    assert_eq!(
        outcome,
        Outcome::Failed(Why::Failed(io::ErrorKind::PermissionDenied))
    );
    untouched(&world, "home/work/file");
}

#[test]
fn a_trash_that_went_bad_after_the_check_is_refused() {
    let (world, checked) = a_file();
    world.folder("home/.local/share/elsewhere");
    symlink("elsewhere", world.path(HOME_TRASH)).unwrap();
    let outcome = move_it(&world, &checked);
    assert!(
        matches!(&outcome, Outcome::Refused(refusal)
            if refusal.why == Why::BadTrash(trash::BadTrash::IsALink)),
        "{outcome:?}"
    );
    assert!(!gone(&world, "home/work/file"));
}

#[test]
fn an_error_of_the_rename_leaves_the_item_and_no_info() {
    for (error, kind) in [
        (Errno::XDEV, io::ErrorKind::CrossesDevices),
        (Errno::ACCESS, io::ErrorKind::PermissionDenied),
        (Errno::ROFS, io::ErrorKind::ReadOnlyFilesystem),
    ] {
        let (world, checked) = a_file();
        let outcome = move_at(&world, &checked, &mut |now| {
            (now == Moment::Renaming).then_some(error)
        });
        assert_eq!(outcome, Outcome::Failed(Why::Failed(kind)));
        untouched(&world, "home/work/file");
    }
}

#[test]
fn an_error_after_which_the_item_is_not_in_its_place_is_cant_tell_and_keeps_the_info() {
    let (world, checked) = a_file();
    let outcome = move_at(&world, &checked, &mut |now| {
        (now == Moment::Renaming).then(|| {
            // The drive moved it and then reported an error.
            rename(&world, "home/work/file", "home/kept");
            Errno::IO
        })
    });
    assert_eq!(outcome, Outcome::CantTell(Unsure::InNeitherPlace));
    assert_eq!(
        names(&world, &format!("{HOME_TRASH}/info")),
        ["file.trashinfo"]
    );
}

#[test]
fn another_item_that_took_the_name_at_the_last_moment_is_said() {
    let (world, checked) = a_file();
    let outcome = move_at(
        &world,
        &checked,
        &mut at(Moment::Renaming, || {
            rename(&world, "home/work/file", "home/work/kept");
            world.file("home/work/file", "newer");
        }),
    );
    assert_eq!(
        outcome,
        Outcome::CantTell(Unsure::AnotherItemMoved {
            trash: world.path(HOME_TRASH),
            name: "file".into()
        })
    );
    assert!(!gone(&world, "home/work/kept"));
    assert_eq!(
        names(&world, &format!("{HOME_TRASH}/info")),
        ["file.trashinfo"]
    );
}

#[test]
fn a_look_after_the_rename_that_fails_is_cant_tell() {
    let (world, checked) = a_file();
    let outcome = move_at(&world, &checked, &mut |now| {
        (now == Moment::Renamed).then_some(Errno::IO)
    });
    assert_eq!(outcome, Outcome::CantTell(Unsure::NoAnswer));
}

#[test]
fn stop_at_each_point_before_the_rename_moves_nothing_and_leaves_no_info() {
    for moment in [Moment::Start, Moment::TrashFound, Moment::InfoWritten] {
        let (world, checked) = a_file();
        let stop = AtomicBool::new(false);
        let table = world.table(SOURCE);
        let outcome = move_with(
            &checked,
            &move || Ok(table.clone()),
            &stop,
            &mut at(moment, || stop.store(true, Ordering::SeqCst)),
        );
        assert_eq!(outcome, Outcome::Stopped, "{moment:?}");
        untouched(&world, "home/work/file");
    }
}

#[test]
fn a_drive_that_goes_before_the_rename_moves_nothing() {
    for moment in [Moment::Start, Moment::TrashFound, Moment::InfoWritten] {
        let world = World::new();
        world.file("home/work/file", "text");
        let gone_flag = Arc::new(AtomicBool::new(false));
        let mut request: CheckRequest = world.request("home/work/file");
        request.machine = Arc::new(Pulled {
            real: RealMachine {
                sys: "/nonexistent-sys".into(),
            },
            gone: Arc::clone(&gone_flag),
        });
        let Some(Checking::Ready(checked)) = start_check(request).finish() else {
            panic!("not ready");
        };
        let pulled = Cell::new(false);
        let outcome = move_at(
            &world,
            &checked,
            &mut at(moment, || {
                pulled.set(true);
                gone_flag.store(true, Ordering::SeqCst);
            }),
        );
        assert!(pulled.get());
        assert_eq!(outcome, Outcome::DriveGone, "{moment:?}");
        untouched(&world, "home/work/file");
    }
}

#[test]
fn the_move_runs_on_a_thread_of_its_own_and_leaves_no_handle() {
    let (world, checked) = a_file();
    let table = world.table(SOURCE);
    let task = start_move(checked, WHEN, Box::new(move || Ok(table.clone())));
    assert!(matches!(task.finish(), Some(Outcome::Moved { .. })));
    let open = fs::read_dir("/proc/self/fd")
        .unwrap()
        .flatten()
        .filter(|found| fs::read_link(found.path()).is_ok_and(|to| to.starts_with(world.root())))
        .count();
    assert_eq!(open, 0);
}

/// A checked file on a drive that the flag pulls.
fn a_file_on_a_drive_to_pull() -> (World, Checked, Arc<AtomicBool>) {
    let world = World::new();
    world.file("home/work/file", "text");
    let gone_flag = Arc::new(AtomicBool::new(false));
    let mut request: CheckRequest = world.request("home/work/file");
    request.machine = Arc::new(Pulled {
        real: RealMachine {
            sys: "/nonexistent-sys".into(),
        },
        gone: Arc::clone(&gone_flag),
    });
    let Some(Checking::Ready(checked)) = start_check(request).finish() else {
        panic!("not ready");
    };
    (world, *checked, gone_flag)
}

#[test]
fn a_drive_that_goes_while_the_trash_is_looked_for_moves_nothing() {
    let (world, checked, gone_flag) = a_file_on_a_drive_to_pull();
    world.folder("home/.local/share/elsewhere");
    symlink("elsewhere", world.path(HOME_TRASH)).unwrap();
    let table = world.table(SOURCE);
    // The table is read after the drive was looked for, so the Trash is what notices.
    let outcome = move_with(
        &checked,
        &|| {
            gone_flag.store(true, Ordering::SeqCst);
            Ok(table.clone())
        },
        &AtomicBool::new(false),
        &mut |_| None,
    );
    assert_eq!(outcome, Outcome::DriveGone);
    assert!(!gone(&world, "home/work/file"));
}

#[test]
fn a_drive_that_goes_as_the_rename_fails_is_cant_tell() {
    let (world, checked, gone_flag) = a_file_on_a_drive_to_pull();
    let outcome = move_at(&world, &checked, &mut |now| {
        (now == Moment::Renaming).then(|| {
            gone_flag.store(true, Ordering::SeqCst);
            Errno::IO
        })
    });
    assert_eq!(outcome, Outcome::CantTell(Unsure::DriveGone));
    assert_eq!(
        names(&world, &format!("{HOME_TRASH}/info")),
        ["file.trashinfo"]
    );
}

#[test]
fn an_item_renamed_away_at_the_last_moment_is_changed() {
    let (world, checked) = a_file();
    let outcome = move_at(
        &world,
        &checked,
        &mut at(Moment::Renaming, || {
            rename(&world, "home/work/file", "home/work/kept");
        }),
    );
    assert_eq!(outcome, Outcome::Changed);
    assert_eq!(
        names(&world, &format!("{HOME_TRASH}/info")),
        Vec::<String>::new()
    );
}

#[test]
fn an_error_after_which_the_item_is_in_the_trash_is_moved() {
    let (world, checked) = a_file();
    let outcome = move_at(&world, &checked, &mut |now| {
        (now == Moment::Renaming).then(|| {
            let files = format!("{HOME_TRASH}/files/file");
            rename(&world, "home/work/file", &files);
            Errno::IO
        })
    });
    assert_eq!(
        outcome,
        Outcome::Moved {
            trash: world.path(HOME_TRASH),
            name: "file".into()
        }
    );
    assert_eq!(
        names(&world, &format!("{HOME_TRASH}/info")),
        ["file.trashinfo"]
    );
}

#[test]
fn an_old_place_that_cannot_be_looked_at_is_cant_tell() {
    if fs::metadata("/proc/self").unwrap().uid() == 0 {
        return;
    }
    let (world, checked) = a_file();
    let outcome = move_at(&world, &checked, &mut |now| {
        (now == Moment::Renaming).then(|| {
            world.mode("home/work", 0o000);
            Errno::NOENT
        })
    });
    world.mode("home/work", 0o700);
    assert_eq!(outcome, Outcome::CantTell(Unsure::NoAnswer));
    assert_eq!(
        names(&world, &format!("{HOME_TRASH}/info")),
        ["file.trashinfo"]
    );
}

#[test]
fn a_swapped_parent_that_holds_the_very_same_item_is_changed() {
    let world = World::new();
    world.file("home/work/file", "text");
    // A second name for the same file, made before the check, so that the swap changes nothing about the item.
    world.folder("home/twin");
    fs::hard_link(world.path("home/work/file"), world.path("home/twin/file")).unwrap();
    let checked = world.ready("home/work/file");
    rename(&world, "home/work", "home/kept");
    rename(&world, "home/twin", "home/work");
    assert_eq!(move_it(&world, &checked), Outcome::Changed);
    untouched(&world, "home/work/file");
}

/// The test binary, run again in a user and mount namespace of its own, where the drive can be made read-only.
#[test]
#[ignore = "needs unprivileged user namespaces; run with: cargo test -p tidewise-core a_read_only_drive -- --ignored"]
#[expect(
    clippy::disallowed_methods,
    reason = "a test starts unshare and mount inside its own namespace to make a read-only mount"
)]
fn a_read_only_drive_is_refused_by_the_check_and_by_the_move() {
    const INSIDE: &str = "TIDEWISE_READ_ONLY_TEST";
    let name = "trash_move::tests::a_read_only_drive_is_refused_by_the_check_and_by_the_move";
    if std::env::var_os(INSIDE).is_none() {
        let status = std::process::Command::new("/usr/bin/unshare")
            .args(["--user", "--map-root-user", "--mount"])
            .arg(std::env::current_exe().unwrap())
            .args([name, "--exact", "--ignored", "--nocapture"])
            .env(INSIDE, "1")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    let mount = |options: &str, from: &Path, to: &Path| {
        let done = std::process::Command::new("/usr/bin/mount")
            .args(["-o", options])
            .arg(from)
            .arg(to)
            .status()
            .unwrap();
        assert!(done.success(), "{options}");
    };
    let world = World::new();
    world.file("home/file", "text");
    let root = world.root();
    mount("bind", &root, &root);
    assert_eq!(fs::metadata(&root).unwrap().uid(), world.uid());
    let checked = world.ready("home/file");
    mount("remount,bind,ro", &root, &root);
    let outcome = move_it(&world, &checked);
    assert!(
        matches!(&outcome, Outcome::Refused(refusal) if refusal.why == Why::ReadOnly),
        "{outcome:?}"
    );
    assert!(matches!(
        world.check("home/file"),
        Checking::Refused(refusal) if refusal.why == Why::ReadOnly
    ));
    assert!(!gone(&world, "home/file"));
}

#[test]
fn the_time_is_read_on_the_thread_of_the_move_and_not_on_the_callers() {
    let (world, checked) = a_file();
    let table = world.table(SOURCE);
    let read_on = Arc::new(std::sync::Mutex::new(None));
    let record = Arc::clone(&read_on);
    let task = start_move_with(
        checked,
        Box::new(move || {
            *record.lock().unwrap() = Some(std::thread::current().id());
            WHEN
        }),
        Box::new(move || Ok(table.clone())),
    );
    assert!(matches!(task.finish(), Some(Outcome::Moved { .. })));
    let seen = read_on.lock().unwrap().unwrap();
    assert_ne!(seen, std::thread::current().id());
}
