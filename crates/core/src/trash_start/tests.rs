use std::os::unix::fs::symlink;
use std::sync::Mutex;
use std::thread::ThreadId;

use super::*;
use crate::drive_check::RealMachine;
use crate::trash::ItemKind;
use crate::trash_check::tests::World;
use crate::trash_refusal::Why;

fn machine() -> Arc<dyn Machine> {
    Arc::new(RealMachine {
        sys: "/nonexistent-sys".into(),
    })
}

fn around(world: &World) -> Surroundings {
    Surroundings {
        home: Some(world.path("home").into()),
        xdg_data_home: None,
        xdg_config_home: None,
        uid: world.uid(),
    }
}

fn table_of(world: &World) -> Box<dyn Fn() -> io::Result<Vec<u8>> + Send> {
    let lines = format!(
        "1 0 0:2 / / rw - ext4 /dev/tidewise-root rw\n{} 1 0:99 / {} rw - ext4 /dev/tidewise-drive rw\n",
        mount_id(world),
        world.root().display()
    );
    Box::new(move || Ok(lines.clone().into_bytes()))
}

fn mount_id(world: &World) -> u64 {
    use rustix::fs::{AtFlags, CWD, StatxFlags, statx};
    statx(CWD, world.root(), AtFlags::empty(), StatxFlags::MNT_ID)
        .unwrap()
        .stx_mnt_id
}

#[test]
fn the_request_follows_the_home_link_and_places_the_trash_and_user_dirs_below_it() {
    let world = World::new();
    world.file("home/work", "x");
    symlink(world.path("home"), world.path("home-link")).unwrap();
    let mut session = around(&world);
    session.home = Some(world.path("home-link").into());
    let request = build_request(
        world.path("home/work"),
        world.shown("home/work"),
        &session,
        &*table_of(&world),
        machine(),
    )
    .unwrap();
    assert_eq!(request.home, world.path("home"));
    assert_eq!(
        request.home_trash,
        Some(world.path("home/.local/share/Trash"))
    );
    assert_eq!(request.user_dirs, world.path("home/.config/user-dirs.dirs"));
    assert_eq!(request.table.len(), 2);
    assert_eq!(request.uid, world.uid());
}

#[test]
fn xdg_folders_that_are_absolute_are_used_and_relative_ones_are_not() {
    let world = World::new();
    world.file("home/work", "x");
    let mut session = around(&world);
    session.xdg_data_home = Some(world.path("data").into());
    session.xdg_config_home = Some(world.path("config").into());
    let request = build_request(
        world.path("home/work"),
        world.shown("home/work"),
        &session,
        &*table_of(&world),
        machine(),
    )
    .unwrap();
    assert_eq!(request.home_trash, Some(world.path("data/Trash")));
    assert_eq!(request.user_dirs, world.path("config/user-dirs.dirs"));
    session.xdg_config_home = Some("relative".into());
    let request = build_request(
        world.path("home/work"),
        world.shown("home/work"),
        &session,
        &*table_of(&world),
        machine(),
    )
    .unwrap();
    assert_eq!(request.user_dirs, world.path("home/.config/user-dirs.dirs"));
}

#[test]
fn a_home_that_cannot_be_resolved_or_a_table_that_cannot_be_read_gives_no_request() {
    let world = World::new();
    world.file("home/work", "x");
    let item = || (world.path("home/work"), world.shown("home/work"));
    let mut session = around(&world);
    session.home = Some("relative".into());
    let (path, shown) = item();
    let error = build_request(path, shown, &session, &*table_of(&world), machine());
    assert_eq!(error.err(), Some(io::ErrorKind::NotFound));
    session.home = None;
    let (path, shown) = item();
    let error = build_request(path, shown, &session, &*table_of(&world), machine());
    assert_eq!(error.err(), Some(io::ErrorKind::NotFound));
    let (path, shown) = item();
    let unreadable: Box<dyn Fn() -> io::Result<Vec<u8>> + Send> =
        Box::new(|| Err(io::Error::from(io::ErrorKind::PermissionDenied)));
    let error = build_request(path, shown, &around(&world), &*unreadable, machine());
    assert_eq!(error.err(), Some(io::ErrorKind::PermissionDenied));
}

#[test]
fn everything_is_built_on_the_thread_of_the_check_and_not_on_the_callers() {
    let world = World::new();
    world.file("home/work", "x");
    let seen: Arc<Mutex<Option<ThreadId>>> = Arc::new(Mutex::new(None));
    let record = Arc::clone(&seen);
    let lines = table_of(&world);
    let table: Box<dyn Fn() -> io::Result<Vec<u8>> + Send> = Box::new(move || {
        *record.lock().unwrap() = Some(std::thread::current().id());
        lines()
    });
    let task = start_check_for(
        world.path("home/work"),
        world.shown("home/work"),
        around(&world),
        table,
        machine(),
    );
    assert!(matches!(
        task.finish(),
        Some(Checking::Ready(ready)) if ready.kind() == ItemKind::File
    ));
    let read_on = seen.lock().unwrap().unwrap();
    assert_ne!(read_on, std::thread::current().id());
}

#[test]
fn a_request_that_cannot_be_built_is_a_refusal_that_says_the_item_was_not_checked() {
    let world = World::new();
    world.file("home/work", "x");
    let mut session = around(&world);
    session.home = None;
    let task = start_check_for(
        world.path("home/work"),
        world.shown("home/work"),
        session,
        table_of(&world),
        machine(),
    );
    let Some(Checking::Refused(refusal)) = task.finish() else {
        panic!("not refused");
    };
    assert_eq!(refusal.why, Why::Failed(io::ErrorKind::NotFound));
    assert_eq!(refusal.path, world.path("home/work"));
}
