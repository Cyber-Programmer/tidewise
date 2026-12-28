use std::fs;
use std::io;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::sync::atomic::Ordering;

use rustix::fs::{AtFlags, CWD, StatxFlags, statx};

use super::*;
use crate::block_device::DevNumber;
use crate::drive_check::{Machine, RealMachine};
use crate::mountinfo::parse_mount_details;
use crate::testing::TempDir;
use crate::trash::BadTrash;

/// A temporary folder that stands for a drive, with a home folder on it. Its mount table says `/` is another drive.
pub(crate) struct World {
    pub temp: TempDir,
}

impl World {
    pub fn new() -> Self {
        let world = Self {
            temp: TempDir::new("trash-world"),
        };
        world.folder("home");
        world
    }

    pub fn root(&self) -> PathBuf {
        fs::canonicalize(self.temp.path()).unwrap()
    }

    pub fn path(&self, below: &str) -> PathBuf {
        self.root().join(below)
    }

    pub fn uid(&self) -> u32 {
        fs::metadata(self.temp.path()).unwrap().uid()
    }

    pub fn folder(&self, below: &str) {
        fs::create_dir_all(self.path(below)).unwrap();
    }

    pub fn file(&self, below: &str, text: &str) {
        fs::create_dir_all(self.path(below).parent().unwrap()).unwrap();
        fs::write(self.path(below), text).unwrap();
    }

    pub fn mode(&self, below: &str, mode: u32) {
        fs::set_permissions(self.path(below), fs::Permissions::from_mode(mode)).unwrap();
    }

    /// The drive's mount has the source `source`; `/` has `/dev/tidewise-root`. No such devices exist.
    pub fn table(&self, source: &str) -> Vec<MountDetails> {
        let id = statx(CWD, self.root(), AtFlags::empty(), StatxFlags::MNT_ID)
            .unwrap()
            .stx_mnt_id;
        let line = format!(
            "1 0 0:2 / / rw - ext4 /dev/tidewise-root rw\n{id} 1 0:99 / {} rw - ext4 {source} rw\n",
            self.root().display()
        );
        parse_mount_details(line.as_bytes())
    }

    /// What a list would show of the item.
    pub fn shown(&self, below: &str) -> Shown {
        let found = fs::symlink_metadata(self.path(below)).unwrap();
        let kind = if found.is_dir() {
            ItemKind::Folder
        } else if found.is_symlink() {
            ItemKind::Link
        } else if found.is_file() {
            ItemKind::File
        } else {
            ItemKind::Other
        };
        Shown {
            kind,
            changed: found.mtime(),
            bytes: found.is_file().then(|| found.blocks() * 512),
        }
    }

    pub fn request(&self, below: &str) -> CheckRequest {
        CheckRequest {
            item: self.path(below),
            shown: self.shown(below),
            home: self.path("home"),
            home_trash: Some(self.path("home/.local/share/Trash")),
            user_dirs: self.path("home/.config/user-dirs.dirs"),
            uid: self.uid(),
            table: self.table("/dev/tidewise-drive"),
            machine: Arc::new(RealMachine {
                sys: "/nonexistent-sys".into(),
            }),
        }
    }

    pub fn check(&self, below: &str) -> Checking {
        run(&self.request(below))
    }

    pub fn ready(&self, below: &str) -> Checked {
        match self.check(below) {
            Checking::Ready(checked) => *checked,
            _ => panic!("{below} should be ready"),
        }
    }
}

/// The real machine, until the test pulls the drive.
pub(crate) struct Pulled {
    pub real: RealMachine,
    pub gone: Arc<AtomicBool>,
}

impl Machine for Pulled {
    fn open_folder(&self, point: &Path) -> io::Result<OwnedFd> {
        self.real.open_folder(point)
    }

    fn mount_ids(&self, point: &Path) -> Option<(u64, Option<u64>)> {
        if self.gone.load(Ordering::SeqCst) {
            return None;
        }
        self.real.mount_ids(point)
    }

    fn device_at(&self, source: &Path) -> Option<DevNumber> {
        self.real.device_at(source)
    }

    fn device_known(&self, device: DevNumber) -> bool {
        self.real.device_known(device)
    }

    fn disks_below(&self, device: DevNumber) -> Vec<DevNumber> {
        self.real.disks_below(device)
    }
}

fn run(request: &CheckRequest) -> Checking {
    check_watched(
        request,
        &AtomicBool::new(false),
        &AtomicU64::new(0),
        &mut |_| {},
    )
}

fn why(found: Checking) -> (Why, PathBuf) {
    match found {
        Checking::Refused(refusal) => (refusal.why, refusal.path),
        Checking::Ready(_) => panic!("ready"),
        Checking::Changed => panic!("changed"),
        Checking::Stopped => panic!("stopped"),
        Checking::DriveGone => panic!("drive gone"),
    }
}

fn is_root() -> bool {
    fs::metadata("/proc/self").unwrap().uid() == 0
}

#[test]
fn a_folder_is_ready_with_its_size_on_disk_and_its_item_count() {
    let world = World::new();
    world.file("home/work/a", &"x".repeat(10_000));
    world.file("home/work/sub/b", "y");
    fs::hard_link(world.path("home/work/a"), world.path("home/work/a-again")).unwrap();
    symlink("a", world.path("home/work/link")).unwrap();
    let disk = |below: &str| fs::symlink_metadata(world.path(below)).unwrap().blocks() * 512;
    let expected: u64 = ["", "/a", "/sub", "/sub/b", "/link"]
        .iter()
        .map(|part| disk(&format!("home/work{part}")))
        .sum();
    let checked = world.ready("home/work");
    assert_eq!((checked.bytes(), checked.items()), (expected, 5));
    assert_eq!(checked.kind(), ItemKind::Folder);
    assert_eq!(checked.item(), world.path("home/work"));
}

#[test]
fn a_file_and_a_link_are_ready_and_a_link_is_not_followed() {
    let world = World::new();
    world.file("home/file", "text");
    world.file("home/target/big", &"x".repeat(100_000));
    symlink(world.path("home/target"), world.path("home/link")).unwrap();
    assert_eq!(world.ready("home/file").items(), 0);
    let link = world.ready("home/link");
    assert_eq!((link.kind(), link.items()), (ItemKind::Link, 0));
    assert!(link.bytes() < 100_000);
}

#[test]
fn a_quick_rule_refuses_before_anything_is_looked_at() {
    let world = World::new();
    world.file("home/.hidden", "");
    let (reason, path) = why(world.check("home/.hidden"));
    assert_eq!((reason, path), (Why::Hidden, world.path("home/.hidden")));
}

#[test]
fn what_differs_from_the_list_is_changed() {
    let world = World::new();
    world.file("home/file", "text");
    for change in [
        |shown: &mut Shown| shown.changed += 1,
        |shown: &mut Shown| shown.kind = ItemKind::Folder,
        |shown: &mut Shown| shown.bytes = Some(shown.bytes.unwrap() + 512),
    ] {
        let mut request = world.request("home/file");
        change(&mut request.shown);
        assert!(matches!(run(&request), Checking::Changed));
    }
    let mut request = world.request("home/file");
    request.item = world.path("home/gone");
    assert!(matches!(run(&request), Checking::Changed));
}

#[test]
fn a_parent_that_is_a_link_is_changed() {
    let world = World::new();
    world.file("home/real/file", "text");
    symlink(world.path("home/real"), world.path("home/via")).unwrap();
    let mut request = world.request("home/real/file");
    request.item = world.path("home/via/file");
    assert!(matches!(run(&request), Checking::Changed));
}

#[test]
fn a_drive_with_windows_system32_at_its_top_is_refused() {
    let world = World::new();
    world.file("home/file", "");
    world.folder("WINDOWS/system32");
    let (reason, path) = why(world.check("home/file"));
    assert_eq!((reason, path), (Why::WindowsDrive, world.root()));
}

#[test]
fn a_windows_folder_without_system32_is_no_windows() {
    let world = World::new();
    world.file("home/file", "");
    world.folder("Windows/other");
    world.ready("home/file");
}

#[test]
fn another_owner_is_refused() {
    let world = World::new();
    world.file("home/work/a", "");
    let mut request = world.request("home/work");
    request.uid += 1;
    assert_eq!(why(run(&request)).0, Why::NotYours);
}

#[test]
fn a_folder_that_others_can_write_to_is_refused_and_named() {
    for mode in [0o775, 0o757] {
        let world = World::new();
        world.folder("home/work/open");
        world.mode("home/work/open", mode);
        assert_eq!(
            why(world.check("home/work")),
            (Why::OthersCanWrite, world.path("home/work/open"))
        );
    }
}

#[test]
fn a_folder_its_owner_cannot_write_to_or_enter_is_refused() {
    for mode in [0o500, 0o600, 0o000] {
        let world = World::new();
        world.file("home/work/shut/a", "");
        world.mode("home/work/shut", mode);
        let found = world.check("home/work");
        world.mode("home/work/shut", 0o700);
        assert_eq!(
            why(found),
            (Why::OwnerCannotWrite, world.path("home/work/shut")),
            "{mode:o}"
        );
    }
}

#[test]
fn a_folder_that_cannot_be_listed_is_refused() {
    if is_root() {
        return;
    }
    let world = World::new();
    world.folder("home/work/blind");
    world.mode("home/work/blind", 0o300);
    let found = world.check("home/work");
    world.mode("home/work/blind", 0o700);
    assert_eq!(why(found), (Why::Unreadable, world.path("home/work/blind")));
}

#[test]
fn deeper_than_clean_up_can_empty_is_refused() {
    let world = World::new();
    let deepest = format!("home/work{}", "/d".repeat(crate::delete::MAX_DEPTH - 1));
    world.folder(&deepest);
    world.ready("home/work");
    world.folder(&format!("{deepest}/d"));
    assert_eq!(why(world.check("home/work")).0, Why::TooDeep);
}

#[test]
fn a_main_folder_is_known_by_identity_through_a_link() {
    let world = World::new();
    world.folder("home/kept/inner");
    symlink(world.path("home/kept/inner"), world.path("home/Documents")).unwrap();
    assert_eq!(why(world.check("home/kept/inner")).0, Why::MainFolder);
    // And one that holds it, found by the walk.
    assert_eq!(
        why(world.check("home/kept")),
        (Why::HoldsMainFolder, world.path("home/kept/inner"))
    );
}

#[test]
fn a_main_folder_named_by_user_dirs_is_known_by_identity() {
    let world = World::new();
    world.folder("home/Papers");
    world.folder("home/.config");
    fs::write(
        world.path("home/.config/user-dirs.dirs"),
        format!(
            "XDG_DOCUMENTS_DIR=\"{}\"\n",
            world.path("home/link").display()
        ),
    )
    .unwrap();
    symlink("Papers", world.path("home/link")).unwrap();
    assert_eq!(why(world.check("home/Papers")).0, Why::MainFolder);
}

#[test]
fn user_dirs_that_cannot_be_read_refuse() {
    let world = World::new();
    world.file("home/file", "");
    world.folder("home/.config/user-dirs.dirs");
    assert_eq!(why(world.check("home/file")).0, Why::UnknownMainFolders);
}

#[test]
fn a_bad_trash_is_refused_before_the_confirm_screen_and_nothing_is_made() {
    let world = World::new();
    world.file("home/file", "");
    world.folder("home/.local/share/elsewhere");
    symlink("elsewhere", world.path("home/.local/share/Trash")).unwrap();
    assert_eq!(
        why(world.check("home/file")).0,
        Why::BadTrash(BadTrash::IsALink)
    );
}

#[test]
fn where_no_trash_can_be_made_the_check_refuses() {
    if is_root() {
        return;
    }
    let world = World::new();
    world.file("home/file", "");
    world.mode("", 0o500);
    let mut request = world.request("home/file");
    request.home_trash = None;
    let found = run(&request);
    world.mode("", 0o700);
    assert_eq!(why(found).0, Why::NoTrash);
}

#[test]
fn the_check_writes_nothing() {
    let world = World::new();
    world.file("home/file", "");
    world.ready("home/file");
    assert!(!world.path("home/.local").exists());
}

#[test]
fn a_mount_that_is_not_the_listed_one_is_the_drive_gone() {
    let world = World::new();
    world.file("home/file", "");
    let mut request = world.request("home/file");
    request.table[1].id = 999_999_999;
    assert!(matches!(run(&request), Checking::DriveGone));
}

#[test]
fn stop_ends_the_check_before_it_starts_and_in_the_walk() {
    let world = World::new();
    for number in 0..20 {
        world.file(&format!("home/work/f{number}"), "");
    }
    let request = world.request("home/work");
    let stopped = check_watched(
        &request,
        &AtomicBool::new(true),
        &AtomicU64::new(0),
        &mut |_| panic!("looked at something"),
    );
    assert!(matches!(stopped, Checking::Stopped));
    let stop = AtomicBool::new(false);
    let mut looked = 0;
    let stopped = check_watched(&request, &stop, &AtomicU64::new(0), &mut |_| {
        looked += 1;
        stop.store(true, Ordering::SeqCst);
    });
    assert!(matches!(stopped, Checking::Stopped));
    assert_eq!(looked, 1);
}

#[test]
fn the_heartbeat_moves_for_every_entry() {
    let world = World::new();
    for number in 0..20 {
        world.file(&format!("home/work/f{number}"), "");
    }
    let beat = AtomicU64::new(0);
    let found = check_watched(
        &world.request("home/work"),
        &AtomicBool::new(false),
        &beat,
        &mut |_| {},
    );
    assert!(matches!(found, Checking::Ready(_)));
    assert!(beat.load(Ordering::SeqCst) >= 20);
}

#[test]
fn what_changes_at_the_item_during_the_walk_is_changed() {
    let world = World::new();
    world.file("home/work/a", "");
    let mut added = false;
    let found = check_watched(
        &world.request("home/work"),
        &AtomicBool::new(false),
        &AtomicU64::new(0),
        &mut |_| {
            if !added {
                added = true;
                std::thread::sleep(std::time::Duration::from_millis(30));
                world.file("home/work/new", "");
            }
        },
    );
    assert!(matches!(found, Checking::Changed));
}

#[test]
fn no_handle_stays_open_after_a_check() {
    let world = World::new();
    world.file("home/work/sub/a", "");
    let ready = world.ready("home/work");
    let open = fs::read_dir("/proc/self/fd")
        .unwrap()
        .flatten()
        .filter(|found| fs::read_link(found.path()).is_ok_and(|to| to.starts_with(world.root())))
        .count();
    assert_eq!(open, 0);
    drop(ready);
}

#[test]
fn the_check_runs_on_a_thread_of_its_own() {
    let world = World::new();
    world.file("home/file", "");
    let found = start_check(world.request("home/file")).finish();
    assert!(matches!(found, Some(Checking::Ready(_))));
}

fn look() -> Look {
    Look {
        folder: true,
        uid: 1000,
        mode: 0o700,
        mount_id: 7,
        device: 64,
        inode: 100,
        bytes: 4096,
        names: 2,
    }
}

#[test]
fn a_mount_or_another_device_inside_is_refused() {
    let place = Expect {
        uid: 1000,
        mount_id: 7,
        device: 64,
    };
    assert_eq!(judge(&look(), &place), Ok(()));
    let mounted = Look {
        mount_id: 8,
        ..look()
    };
    assert_eq!(judge(&mounted, &place), Err(Why::HoldsMount));
    // A btrfs subvolume: the same mount, another device number.
    let subvolume = Look {
        device: 65,
        ..look()
    };
    assert_eq!(judge(&subvolume, &place), Err(Why::OtherDevice));
    let file = Look {
        folder: false,
        mode: 0o444,
        ..look()
    };
    assert_eq!(judge(&file, &place), Ok(()));
}

/// The drive of the world mounted as udisks does it, below a tmpfs that stands for `/run`, with home on `/`.
fn stick_table(world: &World) -> Vec<MountDetails> {
    let id = world.table("/dev/tidewise-drive")[1].id;
    let root = world.root();
    let root = root.display();
    let text = format!(
        "1 0 0:2 / / rw - ext4 /dev/tidewise-root rw\n\
         900001 1 0:50 / {root}/run rw - tmpfs tmpfs rw\n\
         {id} 900001 0:99 / {root}/run/media/u/DATA rw - ext4 /dev/tidewise-drive rw\n"
    );
    parse_mount_details(text.as_bytes())
}

const STICK: &str = "run/media/u/DATA";

fn on_stick(world: &World, below: &str) -> Checking {
    let mut request = world.request(&format!("{STICK}/{below}"));
    request.table = stick_table(world);
    run(&request)
}

#[test]
fn a_main_folder_on_a_stick_below_run_is_protected() {
    let world = World::new();
    world.folder(&format!("{STICK}/stuff/Documents"));
    world.file(&format!("{STICK}/stuff/beside"), "");
    symlink(
        world.path(&format!("{STICK}/stuff/Documents")),
        world.path("home/Documents"),
    )
    .unwrap();
    assert_eq!(why(on_stick(&world, "stuff/Documents")).0, Why::MainFolder);
    assert_eq!(why(on_stick(&world, "stuff")).0, Why::HoldsMainFolder);
    assert!(matches!(
        on_stick(&world, "stuff/beside"),
        Checking::Ready(_)
    ));
}

#[test]
fn a_main_folder_that_cannot_be_told_refuses() {
    if is_root() {
        return;
    }
    let world = World::new();
    world.file("home/file", "");
    world.folder("home/shut/Documents");
    symlink("shut/Documents", world.path("home/Documents")).unwrap();
    world.mode("home/shut", 0o000);
    let found = world.check("home/file");
    world.mode("home/shut", 0o700);
    assert_eq!(why(found).0, Why::UnknownMainFolders);
}

/// A mount line for a network share at `share` in the world.
fn with_share(world: &World) -> Vec<MountDetails> {
    let mut table = world.table("/dev/tidewise-drive");
    let mut share = table[1].clone();
    share.mount.point = world.path("share");
    share.mount.fstype = "nfs4".into();
    share.mount.source = "server:/share".into();
    share.id = 900_002;
    share.parent_id = table[1].id;
    share.device = (0, 77);
    table.push(share);
    table
}

#[test]
fn a_main_folder_on_the_network_or_missing_does_not_refuse() {
    let world = World::new();
    world.file("home/file", "");
    symlink(world.path("share/Documents"), world.path("home/Documents")).unwrap();
    symlink("nothing-there", world.path("home/Music")).unwrap();
    let mut request = world.request("home/file");
    request.table = with_share(&world);
    assert!(matches!(run(&request), Checking::Ready(_)));
}

#[test]
fn user_dirs_on_the_network_refuses() {
    let world = World::new();
    world.file("home/file", "");
    world.folder("home/.config");
    symlink(
        world.path("share/user-dirs.dirs"),
        world.path("home/.config/user-dirs.dirs"),
    )
    .unwrap();
    let mut request = world.request("home/file");
    request.table = with_share(&world);
    assert_eq!(why(run(&request)).0, Why::UnknownMainFolders);
}

#[test]
fn a_home_trash_that_cannot_be_told_refuses() {
    if is_root() {
        return;
    }
    let world = World::new();
    world.file("home/file", "");
    world.folder("home/.local/share");
    world.mode("home/.local", 0o000);
    let found = world.check("home/file");
    world.mode("home/.local", 0o700);
    assert_eq!(why(found).0, Why::BadTrash(BadTrash::Unreadable));
}

/// The world's drive mounted only in part, with a mount of the whole drive at `whole`.
fn part_of_a_drive(world: &World) -> CheckRequest {
    let mut request = world.request("home/file");
    request.table[1].root = "/users".into();
    let mut whole = request.table[1].clone();
    whole.mount.point = world.path("whole");
    whole.root = "/".into();
    whole.id = 900_003;
    whole.parent_id = 1;
    request.table.push(whole);
    request
}

#[test]
fn part_of_a_windows_drive_is_refused() {
    let world = World::new();
    world.file("home/file", "");
    world.folder("whole/Windows/System32");
    let (reason, path) = why(run(&part_of_a_drive(&world)));
    assert_eq!((reason, path), (Why::WindowsDrive, world.path("whole")));
}

#[test]
fn part_of_a_drive_without_windows_is_ready() {
    let world = World::new();
    world.file("home/file", "");
    world.folder("whole/other");
    assert!(matches!(run(&part_of_a_drive(&world)), Checking::Ready(_)));
    // And with no mount of the whole drive, as btrfs usually is, there is nothing more to look at.
    let mut request = world.request("home/file");
    request.table[1].root = "/@home".into();
    assert!(matches!(run(&request), Checking::Ready(_)));
}

#[test]
fn what_is_inside_the_home_trash_is_refused_by_its_real_path() {
    let world = World::new();
    world.file("home/data/Trash/files/old", "");
    world.folder("home/data/Trash/info");
    symlink("data", world.path("home/link")).unwrap();
    for below in [
        "home/data/Trash/files/old",
        "home/data/Trash/files",
        "home/data/Trash/info",
        "home/data/Trash",
    ] {
        let mut request = world.request(below);
        request.home_trash = Some(world.path("home/link/Trash"));
        assert_eq!(
            why(run(&request)),
            (Why::Trash, world.path(below)),
            "{below}"
        );
    }
}

#[test]
fn an_item_in_a_folder_that_cannot_be_written_to_is_refused() {
    if is_root() {
        return;
    }
    let world = World::new();
    world.file("home/work/file", "");
    world.mode("home/work", 0o500);
    let found = world.check("home/work/file");
    world.mode("home/work", 0o700);
    assert_eq!(
        why(found),
        (Why::ParentNotWritable, world.path("home/work"))
    );
}

#[test]
fn a_trash_on_another_device_than_the_parent_is_refused() {
    let world = World::new();
    let parent: OwnedFd = File::open(world.path("home")).unwrap().into();
    assert_eq!(may_leave(&parent, 64, 64), Ok(()));
    assert_eq!(may_leave(&parent, 64, 65), Err(Why::TrashOnOtherDevice));
}

#[test]
fn a_full_top_folder_beats_and_stops_while_windows_is_looked_for() {
    let world = World::new();
    for number in 0..200 {
        world.file(&format!("f{number}"), "");
    }
    let top: OwnedFd = File::open(world.root()).unwrap().into();
    let beat = AtomicU64::new(0);
    let found = has_windows(&top, &world.root(), &AtomicBool::new(false), &beat);
    assert!(matches!(found, Ok(false)));
    assert!(beat.load(Ordering::SeqCst) >= 200);
    let found = has_windows(&top, &world.root(), &AtomicBool::new(true), &beat);
    assert!(matches!(found, Err(Checking::Stopped)));
}

/// Adds a mount of another local drive at `below` to the request's table.
fn add_drive(world: &World, request: &mut CheckRequest, below: &str, source: &str) {
    let mut drive = request.table[1].clone();
    drive.mount.point = world.path(below);
    drive.mount.source = source.into();
    drive.id = 900_004;
    drive.parent_id = request.table[1].id;
    drive.device = (0, 98);
    request.table.push(drive);
}

#[test]
fn a_protected_folder_on_another_drive_is_not_matched_by_identity() {
    // Inode numbers mean something on one drive only. The table puts Documents on home's drive and the item on another;
    // one file under two names stands for two entries with the same number.
    let world = World::new();
    world.file("home/Documents", "");
    world.folder("data/work");
    fs::hard_link(world.path("home/Documents"), world.path("data/work/twin")).unwrap();
    let mut request = world.request("data/work");
    add_drive(&world, &mut request, "home", "/dev/tidewise-home");
    assert!(matches!(run(&request), Checking::Ready(_)));
}

#[test]
fn a_link_to_a_drive_that_is_not_in_use_is_not_followed() {
    let world = World::new();
    world.folder("home/Papers");
    world.folder("home/.config");
    world.file("other/dirs", "XDG_DOCUMENTS_DIR=\"$HOME/Papers\"\n");
    symlink(
        world.path("other/dirs"),
        world.path("home/.config/user-dirs.dirs"),
    )
    .unwrap();
    let mut request = world.request("home/Papers");
    add_drive(&world, &mut request, "other", "/dev/tidewise-other");
    // Read, the file would name the item as a main folder; not read, it cannot be told what is protected.
    assert_eq!(why(run(&request)).0, Why::UnknownMainFolders);
}

#[test]
fn a_drive_that_goes_during_the_walk_is_drive_gone() {
    let world = World::new();
    world.file("home/work/a", "");
    let gone = Arc::new(AtomicBool::new(false));
    let mut request = world.request("home/work");
    request.machine = Arc::new(Pulled {
        real: RealMachine {
            sys: "/nonexistent-sys".into(),
        },
        gone: Arc::clone(&gone),
    });
    let found = check_watched(
        &request,
        &AtomicBool::new(false),
        &AtomicU64::new(0),
        &mut |_| gone.store(true, Ordering::SeqCst),
    );
    assert!(matches!(found, Checking::DriveGone));
}

#[test]
fn a_folder_swapped_between_the_look_and_the_opening_is_changed() {
    let world = World::new();
    world.folder("home/work");
    world.folder("home/other");
    let holder: OwnedFd = File::open(world.path("home")).unwrap().into();
    let seen = look_at(&holder, OsStr::new("work")).unwrap();
    let path = world.path("home/work");
    assert!(open_seen(&holder, OsStr::new("work"), &seen, &path).is_ok());
    let other = look_at(&holder, OsStr::new("other")).unwrap();
    let found = open_seen(&holder, OsStr::new("work"), &other, &path);
    assert!(matches!(found, Err(Checking::Changed)));
}

/// Adds a mount line to the request's table.
fn add_mount(world: &World, request: &mut CheckRequest, below: &str, source: &str, root: &str) {
    let mut mount = request.table[1].clone();
    mount.mount.point = world.path(below);
    mount.mount.source = source.into();
    mount.root = root.into();
    mount.id = 900_100 + u64::try_from(request.table.len()).unwrap();
    mount.parent_id = 1;
    mount.device = (0, 200 + u32::try_from(request.table.len()).unwrap());
    request.table.push(mount);
}

#[test]
fn a_main_folder_on_a_drive_inside_another_drive_is_protected() {
    let world = World::new();
    world.folder("mnt/data/stick/stuff/Documents");
    world.file("mnt/data/stick/stuff/beside", "");
    symlink(
        world.path("mnt/data/stick/stuff/Documents"),
        world.path("home/Documents"),
    )
    .unwrap();
    let on = |below: &str| {
        let mut request = world.request(&format!("mnt/data/stick/{below}"));
        let id = request.table[1].id;
        let root = world.root();
        let root = root.display();
        request.table = parse_mount_details(
            format!(
                "1 0 0:2 / / rw - ext4 /dev/tidewise-root rw\n\
                 900001 1 0:50 / {root}/mnt/data rw - ext4 /dev/tidewise-data rw\n\
                 {id} 900001 0:99 / {root}/mnt/data/stick rw - ext4 /dev/tidewise-drive rw\n"
            )
            .as_bytes(),
        );
        run(&request)
    };
    assert_eq!(why(on("stuff/Documents")).0, Why::MainFolder);
    assert_eq!(why(on("stuff")).0, Why::HoldsMainFolder);
    assert!(matches!(on("stuff/beside"), Checking::Ready(_)));
}

#[test]
fn every_local_mount_on_the_way_is_in_use() {
    let table = parse_mount_details(
        b"1 0 8:2 / / rw - ext4 /dev/sda2 rw\n\
          2 1 8:17 / /mnt/data rw - ext4 /dev/sdb1 rw\n\
          3 2 8:33 / /mnt/data/stick rw - ext4 /dev/sdc1 rw\n\
          4 1 0:60 / /net rw - nfs4 server:/share rw\n\
          5 4 8:49 / /net/disk rw - ext4 /dev/sdd1 rw\n\
          6 1 8:65 / /mnt/other rw - ext4 /dev/sde1 rw\n",
    );
    let used = drives_in_use(
        &table,
        [
            Path::new("/"),
            Path::new("/mnt/data/stick/a"),
            Path::new("/net/disk/b"),
        ],
    );
    let mut ids: Vec<u64> = used.iter().map(|mount| mount.id).collect();
    ids.sort_unstable();
    assert_eq!(ids, [1, 2, 3, 5]);
}

#[test]
fn the_first_mount_of_the_whole_drive_that_opens_is_looked_at() {
    if is_root() {
        return;
    }
    let world = World::new();
    world.file("home/file", "");
    world.folder("shut/whole");
    world.folder("open/Windows/System32");
    let mut request = world.request("home/file");
    request.table[1].root = "/users".into();
    add_mount(
        &world,
        &mut request,
        "shut/whole",
        "/dev/tidewise-drive",
        "/",
    );
    add_mount(&world, &mut request, "open", "/dev/tidewise-drive", "/");
    world.mode("shut", 0o000);
    let found = run(&request);
    // With only the one that does not open, there is none, and the item passes.
    request.table.pop();
    let alone = run(&request);
    world.mode("shut", 0o700);
    assert_eq!(why(found), (Why::WindowsDrive, world.path("open")));
    assert!(matches!(alone, Checking::Ready(_)));
}

#[test]
fn a_mount_of_the_whole_drive_behind_the_network_or_another_drive_is_not_touched() {
    for (fstype, source) in [("nfs4", "server:/share"), ("ext4", "/dev/tidewise-other")] {
        let world = World::new();
        world.file("home/file", "");
        world.folder("above/whole/Windows/System32");
        let mut request = world.request("home/file");
        request.table[1].root = "/users".into();
        add_mount(&world, &mut request, "above", source, "/");
        request.table.last_mut().unwrap().mount.fstype = fstype.into();
        add_mount(
            &world,
            &mut request,
            "above/whole",
            "/dev/tidewise-drive",
            "/",
        );
        assert!(matches!(run(&request), Checking::Ready(_)), "{fstype}");
    }
}

#[test]
fn the_check_asks_which_device_the_trash_is_on() {
    let world = World::new();
    world.file("home/work/file", "");
    let found = check(
        &world.request("home/work/file"),
        &AtomicBool::new(false),
        &AtomicU64::new(0),
        &mut |_| {},
        &|trash| trash.device().map(|device| device + 1),
    );
    let Err(end) = found else {
        panic!("ready");
    };
    assert_eq!(why(end), (Why::TrashOnOtherDevice, world.path("home/work")));
}

#[test]
fn a_user_dirs_that_cannot_be_told_refuses() {
    let world = World::new();
    world.file("home/file", "");
    world.folder("home/.config");
    symlink("user-dirs.dirs", world.path("home/.config/user-dirs.dirs")).unwrap();
    assert_eq!(why(world.check("home/file")).0, Why::UnknownMainFolders);
}

#[test]
fn a_file_with_a_name_outside_the_item_says_so() {
    let world = World::new();
    world.file("home/plain", "x");
    assert!(!world.ready("home/plain").other_names());
    // Both names inside the item: emptying the Trash frees the space, so nothing is said.
    world.file("home/work/one", "y");
    fs::hard_link(world.path("home/work/one"), world.path("home/work/two")).unwrap();
    assert!(!world.ready("home/work").other_names());
    // A name outside: the space stays in use after the Trash is emptied.
    world.file("home/solo", "s");
    fs::hard_link(world.path("home/solo"), world.path("home/solo-too")).unwrap();
    assert!(world.ready("home/solo").other_names());
    world.file("home/box/inside", "i");
    fs::hard_link(world.path("home/box/inside"), world.path("home/outside")).unwrap();
    assert!(world.ready("home/box").other_names());
}
