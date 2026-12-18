//! Reading one folder for the browsing screen (decision 0023, amendment 9.2b), on a worker thread of its own, with
//! Stop. The list comes at once (names, file sizes, last changed); a folder's size comes from the finished scan where
//! it kept it, and is otherwise measured by the scanner while the list is already on screen.
//!
//! - **Safe opening:** from the mount's own folder, no link followed, no mount crossed, checked to be the expected
//!   mount. A link is shown with where it points and is never followed.
//! - **Handles:** every folder opened here is closed before the last message is sent, after Stop or an error too: an
//!   open handle would make ejecting the drive fail as "busy".
//! - **Memory:** only this folder's entries are held, at most [`MOST_HELD`]; the screen gets at most `SHOWN_MOST`.
//!
//! Library code must not panic, so no indexing or `unwrap` outside the tests.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use crate::drive_check::Machine;
use crate::drives::{Drive, DriveKey, LeftOut};
use crate::folder_entries::Chosen;
use crate::folder_known::KnownSize;
use crate::mountinfo::MountDetails;
use crate::scan_plan::{SameFiles, Skip};

/// The most entries of one folder held at a time. A folder with more says so ("and more items").
pub const MOST_HELD: usize = 500_000;

/// The name of the selected entry, shared with the worker so a later list keeps it.
pub type Pin = Arc<Mutex<Option<Vec<u8>>>>;

/// What to read.
pub struct ReadRequest {
    pub drive: Drive,
    /// The folder, as a path the person sees.
    pub folder: PathBuf,
    /// Every reachable mount of the machine.
    pub table: Vec<MountDetails>,
    /// Every listed drive and the points of its mounts.
    pub drives: Vec<(DriveKey, Vec<PathBuf>)>,
    pub same: Vec<SameFiles>,
    /// Folders left out of a scanned mount (they are also left out when a folder is measured).
    pub skips: Vec<Skip>,
    pub left_out: Vec<LeftOut>,
    /// The sizes of the subfolders from the finished scan, when it has them for this folder.
    pub known: Option<HashMap<Vec<u8>, KnownSize>>,
    /// The whole size of each scanned mount of this drive, by point.
    pub mount_sizes: Vec<(PathBuf, KnownSize)>,
    pub machine: Arc<dyn Machine>,
    pub pin: Pin,
}

/// What the screen is given of a folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listing {
    pub chosen: Chosen,
    /// Every entry of the folder, shown or not.
    pub entries: usize,
    /// The known sizes of all of them added up.
    pub bytes: u64,
    /// Some folder is still being measured.
    pub measuring: bool,
    /// Some size comes from the finished scan and not from a look made now.
    pub from_scan: bool,
    /// The folder has more entries than are held.
    pub cut: bool,
    /// The selected name is no longer in the folder.
    pub pinned_gone: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadEnd {
    Done,
    Stopped,
    /// The folder is not there (any more), the drive is.
    NotThere,
    /// The folder is there and cannot be read.
    CantRead,
    /// The mount or its block device vanished: nothing of it is shown.
    DriveGone,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadEvent {
    /// The list, at once.
    Listed(Listing),
    /// The list again, with the folders measured.
    Measured(Listing),
    /// The last event, always sent, after every handle was closed.
    Ended(ReadEnd),
}

/// A folder being read.
pub struct FolderRead {
    worker: Option<JoinHandle<()>>,
    stop: Arc<AtomicBool>,
    events: Receiver<ReadEvent>,
}

impl FolderRead {
    pub fn stop(&self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// What has arrived since the last call.
    pub fn events(&self) -> Vec<ReadEvent> {
        self.events.try_iter().collect()
    }

    /// Waits for the worker and gives every event not yet taken.
    pub fn finish(mut self) -> Vec<ReadEvent> {
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        self.events()
    }
}

impl Drop for FolderRead {
    /// Closing the screen stops the read; nothing is waited for.
    fn drop(&mut self) {
        self.stop();
    }
}

/// Starts the read on a thread of its own. `wake` is called after every event.
pub fn start_folder_read(
    _request: ReadRequest,
    stop: Arc<AtomicBool>,
    wake: Box<dyn Fn() + Send>,
) -> FolderRead {
    let (sender, events) = channel();
    let worker = std::thread::Builder::new()
        .name("folder-read".to_string())
        .spawn(move || {
            let _ = sender.send(ReadEvent::Ended(ReadEnd::DriveGone));
            wake();
        })
        .ok();
    FolderRead {
        worker,
        stop,
        events,
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;
    use std::fs;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::Path;

    use tidewise_scan::MountId;

    use super::*;
    use crate::drive_check::RealMachine;
    use crate::drives::{Role, Space};
    use crate::folder_entries::{Access, Kind, SHOWN_MOST, Size};
    use crate::folder_places::Place;
    use crate::mountinfo::Mount;
    use crate::testing::TempDir;

    fn put(path: &Path, bytes: usize) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, vec![b'x'; bytes]).unwrap();
    }

    fn is_root() -> bool {
        std::os::unix::fs::MetadataExt::uid(&fs::metadata("/proc/self").unwrap()) == 0
    }

    fn machine() -> RealMachine {
        RealMachine {
            sys: "/nonexistent-sys".into(),
        }
    }

    fn here() -> DriveKey {
        DriveKey::Source("/dev/sdz1".into())
    }

    /// A real folder as a mount: the ID is the one the kernel gives its file system.
    fn mount_at(point: &Path, fstype: &str, id: Option<u64>) -> MountDetails {
        MountDetails {
            mount: Mount {
                point: point.to_path_buf(),
                fstype: fstype.into(),
                source: "/dev/sdz1".into(),
            },
            id: id.unwrap_or_else(|| machine().mount_ids(point).unwrap().0),
            parent_id: 1,
            device: (8, 17),
            root: "/".into(),
        }
    }

    struct Setup {
        _temp: TempDir,
        root: PathBuf,
        request: ReadRequest,
    }

    /// An empty folder that is a whole drive; the request reads it.
    fn setup() -> Setup {
        let temp = TempDir::new("folder-read");
        let root = fs::canonicalize(temp.path()).unwrap();
        let mount = mount_at(&root, "ext4", None);
        let request = ReadRequest {
            drive: Drive {
                key: here(),
                role: Role::Other,
                name: "Drive".into(),
                usb: false,
                btrfs: false,
                unverified: false,
                device: None,
                mounts: vec![mount.clone()],
                space: Some(Space::default()),
                answered: true,
            },
            folder: root.clone(),
            table: vec![mount],
            drives: vec![(here(), vec![root.clone()])],
            same: Vec::new(),
            skips: Vec::new(),
            left_out: Vec::new(),
            known: None,
            mount_sizes: Vec::new(),
            machine: Arc::new(machine()),
            pin: Arc::default(),
        };
        Setup {
            _temp: temp,
            root,
            request,
        }
    }

    fn read(request: ReadRequest) -> Vec<ReadEvent> {
        start_folder_read(request, Arc::new(AtomicBool::new(false)), Box::new(|| {})).finish()
    }

    fn listed(events: &[ReadEvent]) -> &Listing {
        match events.first() {
            Some(ReadEvent::Listed(listing)) => listing,
            other => panic!("expected the list first, got {other:?}"),
        }
    }

    fn measured(events: &[ReadEvent]) -> &Listing {
        events
            .iter()
            .find_map(|event| match event {
                ReadEvent::Measured(listing) => Some(listing),
                _ => None,
            })
            .expect("a measured list")
    }

    fn ended(events: &[ReadEvent]) -> ReadEnd {
        match events.last() {
            Some(ReadEvent::Ended(end)) => *end,
            other => panic!("expected the end last, got {other:?}"),
        }
    }

    fn entry<'a>(listing: &'a Listing, name: &[u8]) -> &'a crate::folder_entries::Entry {
        listing
            .chosen
            .entries
            .iter()
            .find(|entry| entry.name == name)
            .unwrap_or_else(|| panic!("no entry {}", String::from_utf8_lossy(name)))
    }

    /// Open handles of this process that point at or below `folder`.
    fn handles_under(folder: &Path) -> usize {
        fs::read_dir("/proc/self/fd")
            .unwrap()
            .flatten()
            .filter(|found| fs::read_link(found.path()).is_ok_and(|to| to.starts_with(folder)))
            .count()
    }

    #[test]
    fn a_folder_lists_names_kinds_sizes_and_dates_at_once() {
        let setup = setup();
        put(&setup.root.join("big.bin"), 20_000);
        put(&setup.root.join("small.txt"), 10);
        put(&setup.root.join("Sub/inner"), 100);
        let events = read(setup.request);
        let first = listed(&events);
        assert_eq!(ended(&events), ReadEnd::Done);
        let names: Vec<_> = first
            .chosen
            .entries
            .iter()
            .map(|entry| String::from_utf8_lossy(&entry.name).into_owned())
            .collect();
        assert_eq!(names[0], "big.bin");
        let big = entry(first, b"big.bin");
        assert_eq!(big.kind, Kind::File);
        assert!(matches!(big.size, Size::Known { bytes, at_least: false } if bytes >= 20_000));
        assert!(big.changed.is_some());
        assert_eq!(entry(first, b"Sub").kind, Kind::Folder);
        assert_eq!(first.entries, 3);
        assert!(first.chosen.more.is_none());
    }

    #[test]
    fn folders_the_scan_did_not_size_are_measured_after_the_list() {
        let setup = setup();
        put(&setup.root.join("a/one"), 30_000);
        put(&setup.root.join("a/deeper/two"), 30_000);
        put(&setup.root.join("b/three"), 100);
        let events = read(setup.request);
        let first = listed(&events);
        assert_eq!(entry(first, b"a").size, Size::Measuring);
        assert!(first.measuring && !first.from_scan);
        let after = measured(&events);
        assert!(!after.measuring);
        let Size::Known { bytes: a, at_least } = entry(after, b"a").size else {
            panic!("a should be sized");
        };
        assert!(a >= 60_000 && !at_least);
        let Size::Known { bytes: b, .. } = entry(after, b"b").size else {
            panic!("b should be sized");
        };
        assert!(b < a);
        // Largest first once the sizes are in.
        assert_eq!(after.chosen.entries[0].name, b"a");
        assert_eq!(ended(&events), ReadEnd::Done);
    }

    #[test]
    fn sizes_from_the_scan_are_used_and_nothing_is_measured() {
        let mut setup = setup();
        put(&setup.root.join("a/one"), 100);
        let size = KnownSize {
            bytes: 12_345,
            items: 7,
            at_least: false,
        };
        setup.request.known = Some(HashMap::from([(b"a".to_vec(), size)]));
        let events = read(setup.request);
        assert_eq!(events.len(), 2, "{events:?}");
        let first = listed(&events);
        let a = entry(first, b"a");
        assert_eq!(
            a.size,
            Size::Known {
                bytes: 12_345,
                at_least: false
            }
        );
        assert_eq!(a.items, Some(7));
        assert!(a.from_scan && first.from_scan && !first.measuring);
    }

    #[test]
    fn names_with_newlines_and_bad_utf8_are_kept_byte_for_byte() {
        let setup = setup();
        let odd = [
            OsStr::from_bytes(b"a\nb"),
            OsStr::from_bytes(b"bad\xff\xfe"),
        ];
        for name in odd {
            put(&setup.root.join(name), 10);
        }
        let events = read(setup.request);
        let first = listed(&events);
        for name in odd {
            assert_eq!(entry(first, name.as_bytes()).kind, Kind::File);
        }
    }

    #[test]
    fn a_link_shows_where_it_points_and_is_never_followed() {
        let setup = setup();
        put(&setup.root.join("target/huge"), 100_000);
        symlink(setup.root.join("target"), setup.root.join("shortcut")).unwrap();
        symlink("/does/not/exist", setup.root.join("dangling")).unwrap();
        let events = read(setup.request);
        let first = listed(&events);
        let link = entry(first, b"shortcut");
        assert_eq!(
            link.kind,
            Kind::Link(setup.root.join("target").as_os_str().as_bytes().to_vec())
        );
        assert_eq!(link.size, Size::Unknown);
        assert_eq!(
            entry(first, b"dangling").kind,
            Kind::Link(b"/does/not/exist".to_vec())
        );
    }

    #[test]
    fn a_folder_reached_through_a_link_is_not_read() {
        let mut setup = setup();
        put(&setup.root.join("real/file"), 10);
        symlink(setup.root.join("real"), setup.root.join("via")).unwrap();
        setup.request.folder = setup.root.join("via");
        let events = read(setup.request);
        assert_eq!(events, [ReadEvent::Ended(ReadEnd::NotThere)]);
    }

    #[test]
    fn a_folder_that_is_not_there_while_the_drive_is_says_so() {
        let mut setup = setup();
        setup.request.folder = setup.root.join("gone");
        assert_eq!(read(setup.request), [ReadEvent::Ended(ReadEnd::NotThere)]);
    }

    #[test]
    fn a_folder_the_person_may_not_open_is_locked_and_not_sized() {
        if is_root() {
            return;
        }
        let setup = setup();
        put(&setup.root.join("secret/inside"), 10);
        fs::set_permissions(setup.root.join("secret"), fs::Permissions::from_mode(0o000)).unwrap();
        let events = read(setup.request);
        fs::set_permissions(setup.root.join("secret"), fs::Permissions::from_mode(0o755)).unwrap();
        let secret = entry(listed(&events), b"secret");
        assert_eq!(secret.access, Access::Owner);
        assert_eq!(secret.size, Size::Unknown);
    }

    #[test]
    fn a_folder_that_cannot_be_read_ends_as_cant_read() {
        if is_root() {
            return;
        }
        let mut setup = setup();
        put(&setup.root.join("secret/inside"), 10);
        fs::set_permissions(setup.root.join("secret"), fs::Permissions::from_mode(0o000)).unwrap();
        setup.request.folder = setup.root.join("secret");
        let events = read(setup.request);
        fs::set_permissions(setup.root.join("secret"), fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(events, [ReadEvent::Ended(ReadEnd::CantRead)]);
    }

    #[test]
    fn a_mount_that_is_not_the_listed_one_is_the_drive_gone() {
        let mut setup = setup();
        let wrong = mount_at(&setup.root, "ext4", Some(999_999_999));
        setup.request.table = vec![wrong];
        assert_eq!(read(setup.request), [ReadEvent::Ended(ReadEnd::DriveGone)]);
    }

    #[test]
    fn stop_before_the_start_lists_nothing() {
        let setup = setup();
        put(&setup.root.join("a/one"), 10);
        let events = start_folder_read(
            setup.request,
            Arc::new(AtomicBool::new(true)),
            Box::new(|| {}),
        )
        .finish();
        assert_eq!(events, [ReadEvent::Ended(ReadEnd::Stopped)]);
    }

    #[test]
    fn more_than_the_most_entries_gives_the_largest_and_counts_the_rest() {
        let setup = setup();
        for number in 0..SHOWN_MOST + 500 {
            put(&setup.root.join(format!("f{number:05}")), number % 7);
        }
        let events = read(setup.request);
        let first = listed(&events);
        assert_eq!(first.entries, SHOWN_MOST + 500);
        assert_eq!(first.chosen.entries.len(), SHOWN_MOST);
        let more = first.chosen.more.unwrap();
        assert_eq!(more.count, 500);
        assert!(more.smaller);
    }

    #[test]
    fn what_is_not_on_a_disk_or_on_another_drive_is_marked_and_not_sized() {
        let mut setup = setup();
        put(&setup.root.join("proc/x"), 10);
        put(&setup.root.join("backup/x"), 10);
        setup
            .request
            .table
            .push(mount_at(&setup.root.join("proc"), "proc", None));
        let other = DriveKey::Source("/dev/sdy1".into());
        let mut backup = mount_at(&setup.root.join("backup"), "ext4", None);
        backup.mount.source = "/dev/sdy1".into();
        setup.request.table.push(backup);
        setup
            .request
            .drives
            .push((other.clone(), vec![setup.root.join("backup")]));
        let events = read(setup.request);
        let first = listed(&events);
        assert_eq!(entry(first, b"proc").place, Place::NotOnDisk);
        assert_eq!(entry(first, b"proc").size, Size::Unknown);
        assert_eq!(entry(first, b"backup").place, Place::AnotherDrive(other));
        assert_eq!(entry(first, b"backup").size, Size::Unknown);
    }

    #[test]
    fn another_mount_of_this_drive_takes_its_size_from_its_own_scan() {
        let mut setup = setup();
        put(&setup.root.join("data/x"), 10);
        let point = setup.root.join("data");
        setup.request.table.push(mount_at(&point, "ext4", None));
        setup
            .request
            .drives
            .iter_mut()
            .for_each(|(_, points)| points.push(point.clone()));
        setup.request.mount_sizes = vec![(
            point,
            KnownSize {
                bytes: 777,
                items: 3,
                at_least: true,
            },
        )];
        let events = read(setup.request);
        let first = listed(&events);
        let data = entry(first, b"data");
        assert_eq!(data.place, Place::Plain);
        assert_eq!(
            data.size,
            Size::Known {
                bytes: 777,
                at_least: true
            }
        );
        assert!(data.from_scan);
    }

    #[test]
    fn measuring_leaves_out_what_another_mount_counts() {
        let mut setup = setup();
        put(&setup.root.join("a/own"), 4_096);
        put(&setup.root.join("a/twin/big"), 200_000);
        setup.request.skips = vec![Skip {
            path: setup.root.join("a/twin"),
            same_as: "/elsewhere".into(),
        }];
        let events = read(setup.request);
        let Size::Known { bytes, .. } = entry(measured(&events), b"a").size else {
            panic!("a should be sized");
        };
        assert!(bytes < 200_000, "{bytes}");
    }

    #[test]
    fn the_selected_name_that_is_gone_is_reported() {
        let setup = setup();
        put(&setup.root.join("here"), 10);
        *setup.request.pin.lock().unwrap() = Some(b"vanished".to_vec());
        let events = read(setup.request);
        assert!(listed(&events).pinned_gone);
        let setup = self::setup();
        put(&setup.root.join("here"), 10);
        *setup.request.pin.lock().unwrap() = Some(b"here".to_vec());
        assert!(!listed(&read(setup.request)).pinned_gone);
    }

    #[test]
    fn no_handle_stays_open_after_any_ending() {
        let setup = setup();
        put(&setup.root.join("a/one"), 10);
        put(&setup.root.join("b"), 10);
        let root = setup.root.clone();
        let _ = read(setup.request);
        assert_eq!(handles_under(&root), 0);
        let mut again = self::setup();
        again.request.folder = again.root.join("gone");
        let root = again.root.clone();
        let _ = read(again.request);
        assert_eq!(handles_under(&root), 0);
        let _ = MountId::Plain(0);
    }
}
