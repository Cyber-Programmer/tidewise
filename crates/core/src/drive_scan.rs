//! One call that runs a whole drive on a worker thread, with progress, Stop and a result (decision 0023, items 2, 4,
//! 5 and 7). The plan says which mounts are scanned and what each leaves out; the known folders (home, `~/.cache`,
//! the Trash, `/var/cache`, `/var/log`) are watched where they really are on this drive; the groups come out of
//! `drive_groups`; and after every mount `drive_check` looks again, by path, whether the drive is still there.
//!
//! - **Handles:** every folder opened here is closed before the result is delivered, after a Stop, an error or a lost
//!   drive too: the result is the worker's own return value, so it only exists once the worker has ended. An open
//!   handle would make ejecting the drive fail as "busy".
//! - **A drive that does not answer** holds nothing up: the caller asks `is_finished` and only then `finish`; the
//!   thread of a stuck drive is left to itself.
//! - **Gone:** a drive whose mount or block device vanished gives no sizes at all.
//! - A known folder that does not exist, is a link, or is on another drive is not part of this drive's groups.
//!
//! Library code must not panic, so no indexing or `unwrap` outside the tests.

use std::ffi::OsStr;
use std::fs;
use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::JoinHandle;
use std::time::{SystemTime, UNIX_EPOCH};

use rustix::fs::{Mode, OFlags, ResolveFlags, openat2};
use tidewise_scan::{
    Ask, BigFile, Coverage, Ended, KEPT_LEVELS, LargestAsk, Limits, Progress, Refused, Scan,
    merge_largest, scan,
};

use crate::block_device::DevNumber;
use crate::drive_check::{Machine, Presence, device_present, is_the_listed_mount, presence};
use crate::drive_groups::{Counted, DriveGroups, FolderKind, WatchedFolder, group_drive};
use crate::drives::{Drive, Role};
use crate::largest_files::{DriveLargest, LargestPlace, MountPart, absolute, plan_largest};
use crate::mountinfo::{MountDetails, mount_points_below};
use crate::scan_plan::{PlannedMount, SameFiles, ScanPlan, Skip};
use crate::trash::home_trash;

/// What to run.
pub struct DriveScanRequest {
    pub drive: Drive,
    pub plan: ScanPlan,
    /// Every reachable mount of the machine: what holds a known folder.
    pub table: Vec<MountDetails>,
    /// The known folders, resolved once by the caller (see [`known_folders`]).
    pub known: Vec<(FolderKind, PathBuf)>,
    pub limits: Limits,
    /// Entries between two progress readings.
    pub progress_every: u64,
    pub machine: Arc<dyn Machine>,
    /// Now, for the age of a file. The caller reads the clock; nothing here does.
    pub now: SystemTime,
    /// The person's user ID: `.Trash-<uid>` and `.Trash/<uid>` at the top of a drive are left out of Largest files.
    pub uid: u32,
}

/// One scanned mount: what the scanner said, or why it would not start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountReport {
    pub mount: MountDetails,
    pub scan: Result<Scan, Refused>,
    /// This mount vanished while the drive's device and its main mount are still there: its sizes were thrown away
    /// and its scan is marked cut (`scan` is then an error, `NotFound`).
    pub gone: bool,
}

/// The mount whose loss makes the drive gone: `/` for the system disk, the home mount for Home, the first planned
/// mount for any other drive (and for a drive that has no such mount).
pub fn main_point<'a>(
    role: Role,
    scans: &'a [PlannedMount],
    home_mount: Option<&Path>,
) -> Option<&'a Path> {
    let at = |point: &Path| {
        scans
            .iter()
            .find(|planned| planned.mount.mount.point == point)
    };
    let found = match role {
        Role::System => at(Path::new("/")),
        Role::Home => home_mount.and_then(at),
        Role::Other => None,
    };
    found
        .or(scans.first())
        .map(|planned| planned.mount.mount.point.as_path())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriveReport {
    pub groups: DriveGroups,
    /// The mounts that were scanned, in the plan's order.
    pub mounts: Vec<MountReport>,
    /// The mounts that were not, with where their files are counted.
    pub same: Vec<SameFiles>,
    /// The folders left out inside a scanned mount because another mount counts them, with where they are counted.
    /// Browsing marks them "Same files as <path>".
    pub skips: Vec<Skip>,
    /// Stop was asked: the mounts after the stop were not scanned.
    pub stopped: bool,
    /// The largest files of the drive, one list.
    pub largest: DriveLargest,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DriveResult {
    Done(DriveReport),
    /// The mount or the block device vanished: every size is thrown away.
    Gone,
    /// The worker could not start or ended badly.
    Failed,
}

/// What the worker has counted so far, read by the screen.
#[derive(Default)]
struct Counters {
    entries: AtomicU64,
    bytes: AtomicU64,
    /// One more before every step that can block: the scanner's own steps and the looks around a mount.
    beats: AtomicU64,
}

impl Counters {
    fn beat(&self) {
        self.beats.fetch_add(1, Ordering::Relaxed);
    }
}

/// A running scan of one drive.
pub struct DriveScan {
    worker: Option<JoinHandle<DriveResult>>,
    stop: Arc<AtomicBool>,
    counters: Arc<Counters>,
}

impl DriveScan {
    /// Asks the scan to stop at the next entry.
    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }

    /// Entries looked at and bytes counted so far, all mounts together.
    pub fn progress(&self) -> Progress {
        Progress {
            entries: self.counters.entries.load(Ordering::Relaxed),
            bytes: self.counters.bytes.load(Ordering::Relaxed),
        }
    }

    /// How many steps the worker has taken: it stands still while the drive does not answer.
    pub fn beats(&self) -> u64 {
        self.counters.beats.load(Ordering::Relaxed)
    }

    /// Has the worker ended? Only then does [`finish`](Self::finish) return at once.
    pub fn is_finished(&self) -> bool {
        self.worker.as_ref().is_none_or(JoinHandle::is_finished)
    }

    /// The result, once the worker has ended; `None` while it still runs (and after the result was taken).
    pub fn try_finish(&mut self) -> Option<DriveResult> {
        if !self.worker.as_ref().is_some_and(JoinHandle::is_finished) {
            return None;
        }
        let worker = self.worker.take()?;
        Some(worker.join().unwrap_or(DriveResult::Failed))
    }

    /// Waits for the worker and gives its result.
    pub fn finish(mut self) -> DriveResult {
        self.worker.take().map_or(DriveResult::Failed, |worker| {
            worker.join().unwrap_or(DriveResult::Failed)
        })
    }
}

/// [`start_drive_scan`] for a request that is itself made by looking at the file system (the home folder is
/// resolved): `build` runs on the scan's thread, so a drive that does not answer cannot stop the caller.
pub fn start_drive_scan_with(
    build: Box<dyn FnOnce() -> DriveScanRequest + Send>,
    stop: Arc<AtomicBool>,
) -> DriveScan {
    let counters = Arc::new(Counters::default());
    let (worker_stop, worker_counters) = (Arc::clone(&stop), Arc::clone(&counters));
    let worker = std::thread::Builder::new()
        .name("drive-scan".to_string())
        .spawn(move || {
            worker_counters.beat();
            run(&build(), &worker_stop, &worker_counters)
        })
        .ok();
    DriveScan {
        worker,
        stop,
        counters,
    }
}

/// Starts the scan on a thread of its own. `stop` is the flag [`DriveScan::stop`] sets; the caller may hold it too.
pub fn start_drive_scan(request: DriveScanRequest, stop: Arc<AtomicBool>) -> DriveScan {
    start_drive_scan_with(Box::new(move || request), stop)
}

/// The drive is gone: its mount or its block device vanished.
struct Gone;

/// What one mount gave.
struct Outcome {
    report: MountReport,
    counted: Counted,
    watched: Vec<WatchedFolder>,
    /// This mount's part of Largest files, with absolute paths.
    files: Vec<BigFile>,
    /// The mount was to list the home folder and could not open it.
    home_missing: bool,
}

fn run(request: &DriveScanRequest, stop: &AtomicBool, counters: &Counters) -> DriveResult {
    let machine = &*request.machine;
    let disks = request
        .drive
        .device
        .map(|device| machine.disks_below(device))
        .unwrap_or_default();
    let (mut reports, mut counted, mut watched) = (Vec::new(), Vec::new(), Vec::new());
    let mut stopped = false;
    let (mut entries_before, mut bytes_before) = (0_u64, 0_u64);
    let planned = request.plan.scans.len();
    let home_mount = request
        .known
        .iter()
        .find(|(kind, _)| *kind == FolderKind::Home)
        .and_then(|(_, home)| holder(&request.table, home))
        .map(|found| found.mount.point.as_path());
    let main = main_point(request.drive.role, &request.plan.scans, home_mount);
    let home = request
        .known
        .iter()
        .find(|(kind, _)| *kind == FolderKind::Home)
        .map(|(_, home)| home.as_path());
    let (mut place, parts) = plan_largest(
        request.drive.role,
        home,
        &request.table,
        &request.plan.scans,
    );
    let (mut lists, mut cut, mut home_missing) = (Vec::new(), false, false);
    for (index, mount) in request.plan.scans.iter().enumerate() {
        let part = parts.get(index).copied().unwrap_or(MountPart::None);
        if stop.load(Ordering::SeqCst) {
            // What was not scanned is not known: the groups say "at least".
            stopped = true;
            counted.extend((index..planned).map(|_| Counted {
                bytes: 0,
                cut: true,
            }));
            cut |= parts
                .get(index..)
                .is_some_and(|left| left.iter().any(|part| *part != MountPart::None));
            break;
        }
        let before = (entries_before, bytes_before);
        let is_main = main == Some(mount.mount.mount.point.as_path());
        let Ok(found) = scan_mount(
            request,
            mount,
            index,
            (&disks, is_main, part),
            stop,
            counters,
            before,
        ) else {
            return DriveResult::Gone;
        };
        if let Ok(scan) = &found.report.scan {
            entries_before = entries_before.saturating_add(scan.looked);
            bytes_before = bytes_before.saturating_add(scan.counted.bytes);
            stopped |= scan.ended == Ended::Stopped;
        }
        if part != MountPart::None {
            cut |= found
                .report
                .scan
                .as_ref()
                .map_or(true, |scan| !scan.complete());
        }
        home_missing |= found.home_missing;
        lists.push(found.files);
        counted.push(found.counted);
        watched.extend(found.watched);
        reports.push(found.report);
    }
    if home_missing {
        place = LargestPlace::HomeUnavailable;
        lists.clear();
    }
    DriveResult::Done(DriveReport {
        groups: group_drive(
            request.drive.role,
            request.drive.space.map(|space| space.used),
            &counted,
            &watched,
        ),
        mounts: reports,
        same: request.plan.same.clone(),
        skips: request
            .plan
            .scans
            .iter()
            .flat_map(|planned| planned.skips.iter().cloned())
            .collect(),
        stopped,
        largest: DriveLargest {
            files: merge_largest(lists),
            place,
            cut: cut && place != LargestPlace::HomeUnavailable,
        },
    })
}

/// The deepest mount that holds a path: what a person sees there.
pub(crate) fn holder<'a>(table: &'a [MountDetails], path: &Path) -> Option<&'a MountDetails> {
    table
        .iter()
        .filter(|mount| path.starts_with(&mount.mount.point))
        .max_by_key(|mount| mount.mount.point.as_os_str().len())
}

/// A folder below the mount's open folder, as a handle that only names it: no link followed on the way, no mount
/// crossed, nothing leaves the mount. `None` when it is not there, is a link, or is not a folder.
fn open_below(start: &OwnedFd, point: &Path, path: &Path) -> Option<OwnedFd> {
    let inside = path.strip_prefix(point).ok()?;
    let inside = if inside.as_os_str().is_empty() {
        Path::new(".")
    } else {
        inside
    };
    openat2(
        start,
        inside,
        OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::BENEATH
            | ResolveFlags::NO_XDEV
            | ResolveFlags::NO_SYMLINKS
            | ResolveFlags::NO_MAGICLINKS,
    )
    .ok()
}

/// A mount that vanished while the drive is still there: nothing of it is kept, and what is counted is a lower bound.
fn lost(mount: &MountDetails) -> Outcome {
    Outcome {
        report: MountReport {
            mount: mount.clone(),
            scan: Err(Refused::Unreadable(io::ErrorKind::NotFound)),
            gone: true,
        },
        counted: Counted {
            bytes: 0,
            cut: true,
        },
        watched: Vec::new(),
        files: Vec::new(),
        home_missing: false,
    }
}

fn refused(mount: &MountDetails, why: Refused) -> Outcome {
    Outcome {
        report: MountReport {
            mount: mount.clone(),
            scan: Err(why),
            gone: false,
        },
        // A mount the person may not open is like a folder they may not read: Not counted covers it. Any other
        // refusal means the mount is not known, so what is counted is a lower bound.
        counted: Counted {
            bytes: 0,
            cut: !matches!(why, Refused::Unreadable(io::ErrorKind::PermissionDenied)),
        },
        watched: Vec::new(),
        files: Vec::new(),
        home_missing: false,
    }
}

fn scan_mount(
    request: &DriveScanRequest,
    planned: &PlannedMount,
    index: usize,
    (disks, is_main, part): (&[DevNumber], bool, MountPart),
    stop: &AtomicBool,
    counters: &Counters,
    (entries_before, bytes_before): (u64, u64),
) -> Result<Outcome, Gone> {
    let machine = &*request.machine;
    let mount = &planned.mount;
    let point = &mount.mount.point;
    let vanished = || {
        if is_main || !device_present(machine, mount, request.drive.device, disks) {
            Err(Gone)
        } else {
            Ok(lost(mount))
        }
    };
    counters.beat();
    let start = match machine.open_folder(point) {
        Ok(start) => start,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return vanished(),
        Err(error) => return Ok(refused(mount, Refused::Unreadable(error.kind()))),
    };
    counters.beat();
    if !is_the_listed_mount(machine, mount) {
        return vanished();
    }
    let skips: Vec<OwnedFd> = planned
        .skips
        .iter()
        .filter_map(|skip| {
            counters.beat();
            open_below(&start, point, &skip.path)
        })
        .collect();
    // The known folders that this mount shows, and that nothing else is mounted over.
    let (mut kinds, mut paths, mut watch) = (Vec::new(), Vec::new(), Vec::new());
    for (kind, path) in &request.known {
        counters.beat();
        if holder(&request.table, path).is_some_and(|found| found.mount.point == *point)
            && let Some(handle) = open_below(&start, point, path)
        {
            kinds.push(*kind);
            paths.push(path);
            watch.push(handle);
        }
    }
    // Largest files: which part of this mount is listed, and the Trash folders that are left out (they still count).
    let home_at = kinds.iter().position(|kind| *kind == FolderKind::Home);
    let home_missing = part == MountPart::Home && home_at.is_none();
    let mut trash: Vec<OwnedFd> = kinds
        .iter()
        .zip(&paths)
        .filter(|(kind, _)| **kind == FolderKind::Trash)
        .filter_map(|(_, path)| open_below(&start, point, path))
        .collect();
    if part != MountPart::None {
        let own = [
            point.join(format!(".Trash-{}", request.uid)),
            point.join(".Trash").join(request.uid.to_string()),
        ];
        trash.extend(
            own.iter()
                .filter_map(|path| open_below(&start, point, path)),
        );
    }
    let largest = (part != MountPart::None && !home_missing).then(|| LargestAsk {
        now: unix_seconds(request.now),
        within: if part == MountPart::Home {
            home_at
        } else {
            None
        },
        leave_out: trash.iter().map(AsFd::as_fd).collect(),
    });
    let ask = Ask {
        watch: watch.iter().map(AsFd::as_fd).collect(),
        skip: skips.iter().map(AsFd::as_fd).collect(),
        mount_points: mount_points_below(&request.table, point),
        beat: Some(&counters.beats),
        limits: request.limits,
        keep_levels: KEPT_LEVELS,
        progress_every: request.progress_every,
        prefer_unique: true,
        largest,
    };
    let found = scan(start.as_fd(), &ask, stop, &mut |seen| {
        counters.entries.store(
            entries_before.saturating_add(seen.entries),
            Ordering::Relaxed,
        );
        counters
            .bytes
            .store(bytes_before.saturating_add(seen.bytes), Ordering::Relaxed);
    });
    // Every handle is closed before the drive is looked at again, and before anything is returned.
    drop(ask);
    drop((watch, skips, trash, start));
    let mut scan = match found {
        Ok(scan) => scan,
        Err(why) => return Ok(refused(mount, why)),
    };
    counters.entries.store(
        entries_before.saturating_add(scan.looked),
        Ordering::Relaxed,
    );
    counters.bytes.store(
        bytes_before.saturating_add(scan.counted.bytes),
        Ordering::Relaxed,
    );
    let files = std::mem::take(&mut scan.largest.files)
        .into_iter()
        .map(|file| BigFile {
            path: absolute(point, &file.path),
            ..file
        })
        .collect();
    counters.beat();
    match presence(machine, mount, request.drive.device, disks, &scan) {
        Presence::There => {}
        Presence::DeviceGone => return Err(Gone),
        Presence::MountGone => return vanished(),
    }
    let watched = kinds
        .into_iter()
        .zip(paths)
        .zip(&scan.watched)
        .filter(|(_, result)| result.coverage != Coverage::NeverReached)
        .map(|((kind, path), result)| WatchedFolder {
            kind,
            path: path.clone(),
            mount: index,
            bytes: result.size.bytes,
        })
        .collect();
    Ok(Outcome {
        counted: Counted {
            bytes: scan.counted.bytes,
            cut: !scan.complete(),
        },
        report: MountReport {
            mount: mount.clone(),
            scan: Ok(scan),
            gone: false,
        },
        watched,
        files,
        home_missing,
    })
}

/// Seconds since 1970 (0 for a clock before it).
fn unix_seconds(time: SystemTime) -> i64 {
    time.duration_since(UNIX_EPOCH).map_or(0, |since| {
        i64::try_from(since.as_secs()).unwrap_or(i64::MAX)
    })
}

/// The home folder, resolved once: links followed, so every later comparison is between real paths.
pub fn resolve_home(home: Option<&OsStr>) -> Option<PathBuf> {
    let home = PathBuf::from(home?);
    if !home.is_absolute() {
        return None;
    }
    fs::canonicalize(home).ok()
}

/// The folders the groups are made of, with the Trash where `$XDG_DATA_HOME` or `$HOME` puts it.
pub fn known_folders(home: &Path, xdg_data_home: Option<&OsStr>) -> Vec<(FolderKind, PathBuf)> {
    let mut known = vec![
        (FolderKind::Home, home.to_path_buf()),
        (FolderKind::Cache, home.join(".cache")),
    ];
    if let Some(trash) = home_trash(xdg_data_home, Some(home.as_os_str())) {
        known.push((FolderKind::Trash, trash));
    }
    known.push((FolderKind::VarCache, PathBuf::from("/var/cache")));
    known.push((FolderKind::VarLog, PathBuf::from("/var/log")));
    known
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io;
    use std::os::fd::OwnedFd;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;
    use std::time::Duration;

    use tidewise_scan::Ended;

    use super::*;
    use crate::block_device::DevNumber;
    use crate::drive_check::RealMachine;
    use crate::drive_groups::GroupKind;
    use crate::drives::{DriveKey, Role, Space, plan_drives};
    use crate::largest_files::LargestPlace;
    use crate::mountinfo::{Mount, parse_mount_details, reachable};
    use crate::scan_plan::{PlannedMount, Skip, plan_scan};
    use crate::testing::TempDir;

    /// The real machine, with the answers a test wants to change.
    struct Tweaked {
        real: RealMachine,
        /// How many times `mount_ids` was asked.
        calls: AtomicUsize,
        /// From this call on (1 is the first) the plain mount ID is not the one that was listed.
        another_from_call: Option<usize>,
        /// From this call on (1 is the first), a look at this mount point finds another mount there.
        another_for: Option<(PathBuf, usize)>,
        /// The block device the machine finds behind every source (and the kernel knows).
        device: Option<DevNumber>,
        /// Called with the number of each `mount_ids` call.
        on_call: Option<Box<dyn Fn(usize) + Send + Sync>>,
        /// `open_folder` waits here until something is sent.
        gate: Mutex<Option<mpsc::Receiver<()>>>,
        /// The `open_folder` call that waits (1 is the first), and who is told it is about to.
        gate_on: usize,
        entered: Option<mpsc::Sender<()>>,
        opens: AtomicUsize,
    }

    impl Tweaked {
        fn new() -> Self {
            Self {
                real: RealMachine {
                    sys: "/nonexistent-sys".into(),
                },
                calls: AtomicUsize::new(0),
                another_from_call: None,
                another_for: None,
                device: None,
                on_call: None,
                gate: Mutex::new(None),
                gate_on: 1,
                entered: None,
                opens: AtomicUsize::new(0),
            }
        }
    }

    impl Machine for Tweaked {
        fn open_folder(&self, point: &Path) -> io::Result<OwnedFd> {
            let open = self.opens.fetch_add(1, Ordering::SeqCst) + 1;
            let gate = (open == self.gate_on)
                .then(|| self.gate.lock().unwrap().take())
                .flatten();
            if let Some(gate) = gate {
                if let Some(entered) = &self.entered {
                    let _ = entered.send(());
                }
                let _ = gate.recv();
            }
            self.real.open_folder(point)
        }

        fn mount_ids(&self, point: &Path) -> Option<(u64, Option<u64>)> {
            let call = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
            if let Some(hook) = &self.on_call {
                hook(call);
            }
            let (plain, unique) = self.real.mount_ids(point)?;
            let moved = self.another_from_call.is_some_and(|from| call >= from)
                || self
                    .another_for
                    .as_ref()
                    .is_some_and(|(at, from)| at == point && call >= *from);
            Some((if moved { plain + 1000 } else { plain }, unique))
        }

        fn device_at(&self, source: &Path) -> Option<DevNumber> {
            self.device.or_else(|| self.real.device_at(source))
        }

        fn device_known(&self, device: DevNumber) -> bool {
            self.device == Some(device) || self.real.device_known(device)
        }

        fn disks_below(&self, device: DevNumber) -> Vec<DevNumber> {
            self.real.disks_below(device)
        }
    }

    fn put(path: &Path, bytes: usize) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, vec![b'x'; bytes]).unwrap();
    }

    /// A real folder as a mount: the ID is the one the kernel gives its file system.
    fn mount_at(point: &Path, id: Option<u64>) -> MountDetails {
        let real = RealMachine {
            sys: "/nonexistent-sys".into(),
        };
        MountDetails {
            mount: Mount {
                point: point.to_path_buf(),
                fstype: "ext4".into(),
                source: "/dev/sdz1".into(),
            },
            id: id.unwrap_or_else(|| real.mount_ids(point).unwrap().0),
            parent_id: 1,
            device: (8, 17),
            root: "/".into(),
        }
    }

    fn drive_of(mounts: Vec<MountDetails>, role: Role) -> Drive {
        Drive {
            key: DriveKey::Source("/dev/sdz1".into()),
            role,
            name: "Drive".into(),
            usb: false,
            btrfs: false,
            unverified: false,
            device: None,
            mounts,
            space: Some(Space {
                used: 1 << 30,
                available: 1 << 30,
                reserved: 0,
            }),
            answered: true,
        }
    }

    struct Setup {
        _temp: TempDir,
        root: PathBuf,
        request: DriveScanRequest,
    }

    /// A folder with a home (a cache and files), another folder and the planned mount over all of it.
    fn setup(machine: Tweaked) -> Setup {
        let temp = TempDir::new("drive-scan");
        let root = fs::canonicalize(temp.path()).unwrap();
        put(&root.join("home/.cache/c1"), 16384);
        put(&root.join("home/docs/d1"), 32768);
        put(&root.join("other/o1"), 8192);
        // Outside `other`, which some tests make a mount of its own: the first mount still has other files then.
        put(&root.join("spare/s1"), 8192);
        let mount = mount_at(&root, None);
        let request = DriveScanRequest {
            drive: drive_of(vec![mount.clone()], Role::Other),
            plan: ScanPlan {
                scans: vec![PlannedMount {
                    mount: mount.clone(),
                    skips: Vec::new(),
                }],
                same: Vec::new(),
            },
            table: vec![mount],
            known: vec![
                (FolderKind::Home, root.join("home")),
                (FolderKind::Cache, root.join("home/.cache")),
                (FolderKind::Trash, root.join("home/.local/share/Trash")),
                (FolderKind::VarCache, PathBuf::from("/var/cache")),
            ],
            limits: Limits::default(),
            progress_every: 1,
            machine: Arc::new(machine),
            now: SystemTime::now(),
            uid: 4242,
        };
        Setup {
            _temp: temp,
            root,
            request,
        }
    }

    fn run(request: DriveScanRequest) -> DriveResult {
        start_drive_scan(request, Arc::new(AtomicBool::new(false))).finish()
    }

    fn done(result: DriveResult) -> DriveReport {
        match result {
            DriveResult::Done(report) => report,
            other => panic!("expected a report, got {other:?}"),
        }
    }

    fn group(report: &DriveReport, kind: GroupKind) -> Option<(u64, bool)> {
        report
            .groups
            .groups
            .iter()
            .find(|g| g.kind == kind)
            .map(|g| (g.bytes, g.at_least))
    }

    /// Open handles of this process that point at or below `folder`.
    fn handles_under(folder: &Path) -> usize {
        fs::read_dir("/proc/self/fd")
            .unwrap()
            .flatten()
            .filter(|entry| fs::read_link(entry.path()).is_ok_and(|to| to.starts_with(folder)))
            .count()
    }

    #[test]
    fn a_whole_drive_is_counted_and_every_byte_is_in_one_group() {
        let setup = setup(Tweaked::new());
        let report = done(run(setup.request));
        let scan = report.mounts[0].scan.as_ref().unwrap();
        assert_eq!(scan.ended, Ended::Whole);
        let (caches, cut) = group(&report, GroupKind::CachesLogsTrash).unwrap();
        assert!(caches >= 16384 && !cut);
        let (yours, _) = group(&report, GroupKind::YourFiles).unwrap();
        assert!(yours >= 32768);
        let (others, _) = group(&report, GroupKind::OtherFiles).unwrap();
        assert!(others >= 8192);
        let sum: u64 = report.groups.groups.iter().map(|g| g.bytes).sum();
        assert_eq!(
            (sum, report.groups.counted),
            (scan.counted.bytes, scan.counted.bytes)
        );
        assert_eq!(
            report.groups.not_counted,
            Some((1 << 30) - scan.counted.bytes)
        );
        assert!(!report.stopped && !report.groups.partial);
    }

    #[test]
    fn a_known_folder_that_is_missing_a_link_or_on_another_drive_is_not_part_of_the_groups() {
        let mut setup = setup(Tweaked::new());
        let root = setup.root.clone();
        // ~/.cache is a link to the other folder; the Trash is not there; the log is on another drive.
        setup
            .request
            .known
            .retain(|(kind, _)| *kind != FolderKind::Cache);
        symlink(root.join("other"), root.join("home/linked-cache")).unwrap();
        setup
            .request
            .known
            .push((FolderKind::Cache, root.join("home/linked-cache")));
        let other_drive = mount_at(&root.join("elsewhere"), Some(4242));
        setup.request.table.push(other_drive);
        setup
            .request
            .known
            .push((FolderKind::VarLog, root.join("elsewhere/log")));
        let report = done(run(setup.request));
        assert_eq!(group(&report, GroupKind::CachesLogsTrash), None);
        assert!(group(&report, GroupKind::YourFiles).is_some());
    }

    #[test]
    fn a_skipped_folder_is_not_counted() {
        let mut with = setup(Tweaked::new());
        put(&with.root.join("twin/big"), 65536);
        let counted_all = {
            let report = done(run(DriveScanRequest {
                known: Vec::new(),
                ..clone_request(&with.request)
            }));
            report.groups.counted
        };
        with.request.plan.scans[0].skips.push(Skip {
            path: with.root.join("twin"),
            same_as: PathBuf::from("/elsewhere"),
        });
        let report = done(run(with.request));
        assert!(
            report.groups.counted + 65536 <= counted_all,
            "{} {counted_all}",
            report.groups.counted
        );
    }

    #[test]
    fn the_report_names_what_each_scanned_mount_left_out() {
        let mut with = setup(Tweaked::new());
        put(&with.root.join("twin/big"), 4096);
        let skip = Skip {
            path: with.root.join("twin"),
            same_as: PathBuf::from("/elsewhere"),
        };
        with.request.plan.scans[0].skips.push(skip.clone());
        let report = done(run(with.request));
        assert_eq!(report.skips, [skip]);
    }

    // ---- Largest files (WBS 9.5) ----

    fn listed_paths(report: &DriveReport) -> Vec<PathBuf> {
        use std::os::unix::ffi::OsStrExt;
        let mut paths: Vec<PathBuf> = report
            .largest
            .files
            .iter()
            .map(|file| PathBuf::from(OsStr::from_bytes(&file.path)))
            .collect();
        paths.sort();
        paths
    }

    #[test]
    fn the_drive_that_holds_home_lists_only_home_with_absolute_paths() {
        let setup = setup(Tweaked::new());
        let root = setup.root.clone();
        let report = done(run(setup.request));
        assert_eq!(report.largest.place, LargestPlace::Home);
        assert!(!report.largest.cut);
        assert_eq!(
            listed_paths(&report),
            [root.join("home/.cache/c1"), root.join("home/docs/d1")]
        );
    }

    #[test]
    fn a_drive_without_home_lists_every_file() {
        let mut setup = setup(Tweaked::new());
        setup.request.known = vec![(FolderKind::Home, PathBuf::from("/nonexistent-home"))];
        let root = setup.root.clone();
        let report = done(run(setup.request));
        assert_eq!(report.largest.place, LargestPlace::Drive);
        let paths = listed_paths(&report);
        assert!(paths.contains(&root.join("other/o1")), "{paths:?}");
        assert!(paths.contains(&root.join("home/docs/d1")), "{paths:?}");
    }

    #[test]
    fn a_home_that_cannot_be_opened_gives_an_empty_list_and_never_the_whole_drive() {
        let mut setup = setup(Tweaked::new());
        setup.request.known = vec![(FolderKind::Home, setup.root.join("no-such-home"))];
        let report = done(run(setup.request));
        assert_eq!(report.largest.place, LargestPlace::HomeUnavailable);
        assert!(report.largest.files.is_empty());
    }

    #[test]
    fn a_system_disk_with_no_known_home_gives_an_empty_list_with_a_reason() {
        let mut setup = setup(Tweaked::new());
        setup.request.drive.role = Role::System;
        setup.request.known = Vec::new();
        let report = done(run(setup.request));
        assert_eq!(report.largest.place, LargestPlace::HomeUnavailable);
        assert!(report.largest.files.is_empty());
    }

    #[test]
    fn the_trash_is_left_out_but_still_counted() {
        let mut setup = setup(Tweaked::new());
        put(
            &setup.root.join("home/.local/share/Trash/files/old.iso"),
            65536,
        );
        let root = setup.root.clone();
        let with_trash = done(run(clone_request(&setup.request)));
        assert!(
            !listed_paths(&with_trash)
                .iter()
                .any(|path| path.starts_with(root.join("home/.local")))
        );
        let counted = with_trash.mounts[0].scan.as_ref().unwrap().counted.bytes;
        assert!(counted >= 65536);
        // At the top of the drive, for a drive that is listed whole: both Trash folders of the user.
        setup.request.known = vec![(FolderKind::Home, PathBuf::from("/nonexistent-home"))];
        put(&root.join(".Trash-4242/files/a.iso"), 65536);
        put(&root.join(".Trash/4242/files/b.iso"), 65536);
        put(&root.join(".Trash-7/files/c.iso"), 65536);
        let report = done(run(setup.request));
        let paths = listed_paths(&report);
        assert!(
            !paths
                .iter()
                .any(|path| path.starts_with(root.join(".Trash-4242"))),
            "{paths:?}"
        );
        assert!(
            !paths
                .iter()
                .any(|path| path.starts_with(root.join(".Trash"))
                    && !path.starts_with(root.join(".Trash-7"))),
            "{paths:?}"
        );
        // Someone else's Trash is not the person's to leave out: it is only a folder of the drive.
        assert!(
            paths.contains(&root.join(".Trash-7/files/c.iso")),
            "{paths:?}"
        );
    }

    #[test]
    fn a_mount_below_home_belongs_to_home_and_a_mount_beside_it_does_not() {
        let mut setup = setup(Tweaked::new());
        put(&setup.root.join("home/games/g1.iso"), 8192);
        let (games, other) = (setup.root.join("home/games"), setup.root.join("other"));
        let (games_mount, other_mount) = (mount_at(&games, None), mount_at(&other, None));
        for extra in [&games_mount, &other_mount] {
            setup.request.table.push(extra.clone());
            setup.request.drive.mounts.push(extra.clone());
            setup.request.plan.scans.push(PlannedMount {
                mount: extra.clone(),
                skips: Vec::new(),
            });
        }
        let root = setup.root.clone();
        let report = done(run(setup.request));
        let paths = listed_paths(&report);
        assert!(paths.contains(&root.join("home/games/g1.iso")), "{paths:?}");
        assert!(!paths.contains(&root.join("other/o1")), "{paths:?}");
    }

    #[test]
    fn the_report_keeps_one_list_and_the_mounts_keep_none() {
        let setup = setup(Tweaked::new());
        let report = done(run(setup.request));
        assert!(!report.largest.files.is_empty());
        for mount in &report.mounts {
            assert!(mount.scan.as_ref().unwrap().largest.files.is_empty());
        }
    }

    #[test]
    fn a_stopped_scan_says_the_list_may_be_incomplete() {
        let setup = setup(Tweaked::new());
        let stop = Arc::new(AtomicBool::new(true));
        let report = done(start_drive_scan(setup.request, stop).finish());
        assert!(report.largest.cut);
    }

    /// A copy of a request (the machine is shared).
    fn clone_request(request: &DriveScanRequest) -> DriveScanRequest {
        DriveScanRequest {
            drive: request.drive.clone(),
            plan: request.plan.clone(),
            table: request.table.clone(),
            known: request.known.clone(),
            limits: request.limits,
            progress_every: request.progress_every,
            machine: Arc::clone(&request.machine),
            now: request.now,
            uid: request.uid,
        }
    }

    #[test]
    fn stop_before_the_start_scans_nothing_and_every_group_says_at_least() {
        let setup = setup(Tweaked::new());
        let stop = Arc::new(AtomicBool::new(true));
        let report = done(start_drive_scan(setup.request, stop).finish());
        assert!(report.stopped);
        assert_eq!(report.mounts.len(), 0);
        assert!(report.groups.groups.iter().all(|g| g.at_least));
        assert!(report.groups.partial);
    }

    #[test]
    fn stop_between_two_mounts_leaves_the_second_unscanned() {
        let stop = Arc::new(AtomicBool::new(false));
        let mut machine = Tweaked::new();
        let flag = Arc::clone(&stop);
        // Call 1 is the start check of the first mount, call 2 its check after the scan.
        machine.on_call = Some(Box::new(move |call| {
            if call == 2 {
                flag.store(true, Ordering::SeqCst);
            }
        }));
        let mut setup = setup(machine);
        let second = mount_at(&setup.root.join("other"), None);
        setup.request.plan.scans.push(PlannedMount {
            mount: second.clone(),
            skips: Vec::new(),
        });
        setup.request.table.push(second);
        let report = done(start_drive_scan(setup.request, stop).finish());
        assert!(report.stopped);
        assert_eq!(report.mounts.len(), 1);
        // The first mount was read to its end, so what it measured is exact; what is left over is not.
        assert_eq!(
            group(&report, GroupKind::YourFiles).map(|g| g.1),
            Some(false)
        );
        assert_eq!(
            group(&report, GroupKind::OtherFiles).map(|g| g.1),
            Some(true)
        );
        assert!(report.groups.partial);
    }

    #[test]
    fn a_mount_that_is_gone_after_its_scan_drops_every_size() {
        let mut machine = Tweaked::new();
        machine.another_from_call = Some(2);
        let setup = setup(machine);
        assert_eq!(run(setup.request), DriveResult::Gone);
    }

    #[test]
    fn a_mount_that_is_not_the_one_listed_is_gone_before_any_scan() {
        let mut machine = Tweaked::new();
        machine.another_from_call = Some(1);
        let setup = setup(machine);
        assert_eq!(run(setup.request), DriveResult::Gone);
    }

    #[test]
    fn a_mount_point_that_is_not_there_is_gone() {
        let mut setup = setup(Tweaked::new());
        let missing = mount_at(&setup.root.join("home"), None);
        let mut missing = missing;
        missing.mount.point = setup.root.join("no-such-folder");
        setup.request.plan.scans[0].mount = missing;
        assert_eq!(run(setup.request), DriveResult::Gone);
    }

    fn is_root() -> bool {
        std::os::unix::fs::MetadataExt::uid(&fs::metadata("/proc/self").unwrap()) == 0
    }

    #[test]
    fn a_mount_the_person_may_not_open_is_listed_with_its_reason_and_causes_no_at_least() {
        if is_root() {
            return;
        }
        let mut setup = setup(Tweaked::new());
        // `/` is readable, `/.snapshots` is not.
        let private = setup.root.join("private");
        fs::create_dir(&private).unwrap();
        let second = mount_at(&private, None);
        setup.request.plan.scans.push(PlannedMount {
            mount: second.clone(),
            skips: Vec::new(),
        });
        setup.request.table.push(second);
        fs::set_permissions(&private, fs::Permissions::from_mode(0o000)).unwrap();
        let report = done(run(setup.request));
        fs::set_permissions(&private, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(report.mounts.len(), 2);
        assert!(report.mounts[0].scan.is_ok());
        assert_eq!(
            report.mounts[1].scan,
            Err(Refused::Unreadable(io::ErrorKind::PermissionDenied))
        );
        // Like a folder that may not be read: nothing counted, no "at least", Not counted covers it.
        assert!(report.groups.groups.iter().all(|g| !g.at_least));
        assert!(!report.groups.partial);
        assert!(report.groups.not_counted.is_some());
    }

    #[test]
    fn any_other_refusal_still_says_at_least() {
        let mut setup = setup(Tweaked::new());
        // A mount point that is a file, not a folder.
        let file = setup.root.join("a-file");
        put(&file, 10);
        let mut refused = mount_at(&setup.root, None);
        refused.mount.point = file;
        setup.request.plan.scans[0].mount = refused;
        let report = done(run(setup.request));
        assert!(matches!(report.mounts[0].scan, Err(Refused::Unreadable(_))));
        assert!(report.groups.groups.iter().all(|g| g.at_least));
        assert!(report.groups.partial);
    }

    #[test]
    fn no_handle_stays_open_after_a_result_of_any_kind() {
        // Whole.
        let whole = setup(Tweaked::new());
        let root = whole.root.clone();
        done(run(whole.request));
        assert_eq!(handles_under(&root), 0);
        // Stopped before the start.
        let stopped = setup(Tweaked::new());
        let root = stopped.root.clone();
        done(start_drive_scan(stopped.request, Arc::new(AtomicBool::new(true))).finish());
        assert_eq!(handles_under(&root), 0);
        // Gone after the scan: everything was open when the check said so.
        let mut machine = Tweaked::new();
        machine.another_from_call = Some(2);
        let gone = setup(machine);
        let root = gone.root.clone();
        assert_eq!(run(gone.request), DriveResult::Gone);
        assert_eq!(handles_under(&root), 0);
        // Gone at the start.
        let mut machine = Tweaked::new();
        machine.another_from_call = Some(1);
        let early = setup(machine);
        let root = early.root.clone();
        assert_eq!(run(early.request), DriveResult::Gone);
        assert_eq!(handles_under(&root), 0);
    }

    /// Two mounts of one drive, both over real folders; the second one holds `other`.
    fn two_mounts(device: Option<DevNumber>) -> Setup {
        let mut setup = setup(Tweaked::new());
        let second = mount_at(&setup.root.join("other"), None);
        setup.request.plan.scans.push(PlannedMount {
            mount: second.clone(),
            skips: Vec::new(),
        });
        setup.request.table.push(second);
        setup.request.drive.device = device;
        setup
    }

    #[test]
    fn the_main_mount_is_root_for_the_system_disk_home_for_home_and_the_first_for_others() {
        let planned = |points: &[&str]| -> Vec<PlannedMount> {
            points
                .iter()
                .map(|point| PlannedMount {
                    mount: MountDetails {
                        mount: Mount {
                            point: (*point).into(),
                            fstype: "ext4".into(),
                            source: "/dev/sda2".into(),
                        },
                        id: 1,
                        parent_id: 0,
                        device: (8, 2),
                        root: "/".into(),
                    },
                    skips: Vec::new(),
                })
                .collect()
        };
        let scans = planned(&["/home", "/", "/mnt/top"]);
        assert_eq!(main_point(Role::System, &scans, None), Some(Path::new("/")));
        assert_eq!(
            main_point(Role::Home, &scans, Some(Path::new("/home"))),
            Some(Path::new("/home"))
        );
        assert_eq!(
            main_point(Role::Other, &scans, None),
            Some(Path::new("/home"))
        );
        // No such mount: the first one.
        assert_eq!(
            main_point(Role::Home, &scans, Some(Path::new("/elsewhere"))),
            Some(Path::new("/home"))
        );
        assert_eq!(
            main_point(Role::System, &planned(&["/a", "/b"]), None),
            Some(Path::new("/a"))
        );
        assert_eq!(main_point(Role::Other, &[], None), None);
    }

    #[test]
    fn another_mount_vanishing_with_the_device_still_there_drops_its_sizes_and_goes_on() {
        // Call 1 and 2 are the first mount, 3 the start check of the second, 4 its check after the scan.
        for from_call in [1, 4] {
            let mut setup = two_mounts(Some((8, 17)));
            let other = setup.root.join("other");
            setup.request.machine = Arc::new(Tweaked {
                another_for: Some((other, from_call)),
                device: Some((8, 17)),
                ..Tweaked::new()
            });
            let report = done(run(setup.request));
            assert_eq!(report.mounts.len(), 2, "from call {from_call}");
            assert!(
                !report.mounts[0].gone && report.mounts[1].gone,
                "from call {from_call}"
            );
            assert!(report.mounts[1].scan.is_err());
            // The first mount's groups are exact; the rest is a lower bound.
            assert_eq!(
                group(&report, GroupKind::YourFiles).map(|g| g.1),
                Some(false)
            );
            assert_eq!(
                group(&report, GroupKind::OtherFiles).map(|g| g.1),
                Some(true)
            );
            assert!(report.groups.partial);
        }
    }

    #[test]
    fn the_main_mount_vanishing_is_gone_even_with_the_device_there() {
        for from_call in [1, 2] {
            let mut setup = two_mounts(Some((8, 17)));
            let first = setup.request.plan.scans[0].mount.mount.point.clone();
            setup.request.machine = Arc::new(Tweaked {
                another_for: Some((first, from_call)),
                device: Some((8, 17)),
                ..Tweaked::new()
            });
            assert_eq!(
                run(setup.request),
                DriveResult::Gone,
                "from call {from_call}"
            );
        }
    }

    #[test]
    fn the_block_device_vanishing_is_gone_with_every_mount_fine() {
        // The machine finds no block device behind /dev/sdz1 (the real one has none).
        let setup = two_mounts(Some((8, 17)));
        assert_eq!(run(setup.request), DriveResult::Gone);
    }

    #[test]
    fn a_non_main_mount_vanishing_on_a_drive_with_no_block_device_goes_on() {
        let mut setup = two_mounts(None);
        let other = setup.root.join("other");
        setup.request.machine = Arc::new(Tweaked {
            another_for: Some((other, 3)),
            ..Tweaked::new()
        });
        let report = done(run(setup.request));
        assert!(report.mounts[1].gone);
    }

    #[test]
    fn progress_counts_entries_and_bytes_of_every_mount() {
        let mut setup = setup(Tweaked::new());
        let second = mount_at(&setup.root.join("other"), None);
        setup.request.plan.scans.push(PlannedMount {
            mount: second.clone(),
            skips: Vec::new(),
        });
        setup.request.table.push(second);
        let scan = start_drive_scan(setup.request, Arc::new(AtomicBool::new(false)));
        while !scan.is_finished() {
            std::thread::sleep(Duration::from_millis(5));
        }
        let seen = scan.progress();
        let report = done(scan.finish());
        let looked: u64 = report
            .mounts
            .iter()
            .map(|m| m.scan.as_ref().unwrap().looked)
            .sum();
        let bytes: u64 = report
            .mounts
            .iter()
            .map(|m| m.scan.as_ref().unwrap().counted.bytes)
            .sum();
        assert_eq!((seen.entries, seen.bytes), (looked, bytes));
        assert!(looked > 0);
    }

    #[test]
    fn a_drive_that_does_not_answer_holds_nothing_up() {
        let (release, gate) = mpsc::channel();
        let machine = Tweaked::new();
        *machine.gate.lock().unwrap() = Some(gate);
        let setup = setup(machine);
        let mut scan = start_drive_scan(setup.request, Arc::new(AtomicBool::new(false)));
        std::thread::sleep(Duration::from_millis(50));
        assert!(!scan.is_finished());
        assert_eq!(scan.try_finish(), None);
        let _ = release.send(());
        let result = loop {
            if let Some(result) = scan.try_finish() {
                break result;
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        assert!(matches!(result, DriveResult::Done(_)));
    }

    #[test]
    fn stop_through_the_scan_ends_it_and_says_so() {
        let machine = Tweaked::new();
        let (release, gate) = mpsc::channel();
        *machine.gate.lock().unwrap() = Some(gate);
        let setup = setup(machine);
        let scan = start_drive_scan(setup.request, Arc::new(AtomicBool::new(false)));
        scan.stop();
        let _ = release.send(());
        let report = done(scan.finish());
        assert!(report.stopped);
    }

    #[test]
    fn a_machine_with_no_drive_holding_root_scans_like_any_other() {
        let text = std::fs::read(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/fixtures/storage/mountinfo/container.txt"),
        )
        .unwrap();
        let table = reachable(parse_mount_details(&text));
        let listing = plan_drives(table.clone(), &|m| Some(m.device), Some(Path::new("/root")));
        assert!(listing.drives.iter().all(|d| d.role == Role::Other));
        for drive in &listing.drives {
            let plan = plan_scan(drive, &table, Some(Path::new("/root")));
            assert!(!plan.scans.is_empty());
        }
    }

    #[test]
    fn the_home_is_resolved_once_with_every_link_followed() {
        let temp = TempDir::new("home");
        let real = fs::canonicalize(temp.path()).unwrap().join("real");
        fs::create_dir(&real).unwrap();
        let link = real.parent().unwrap().join("link");
        symlink(&real, &link).unwrap();
        assert_eq!(resolve_home(Some(link.as_os_str())), Some(real));
        assert_eq!(resolve_home(Some(OsStr::new("relative"))), None);
        assert_eq!(resolve_home(Some(OsStr::new("/no/such/home"))), None);
        assert_eq!(resolve_home(None), None);
    }

    #[test]
    fn the_known_folders_follow_the_data_folder() {
        let home = Path::new("/home/u");
        let known: Vec<_> = known_folders(home, None)
            .into_iter()
            .map(|(kind, path)| (kind, path.display().to_string()))
            .collect();
        assert_eq!(
            known,
            [
                (FolderKind::Home, "/home/u".to_string()),
                (FolderKind::Cache, "/home/u/.cache".to_string()),
                (FolderKind::Trash, "/home/u/.local/share/Trash".to_string()),
                (FolderKind::VarCache, "/var/cache".to_string()),
                (FolderKind::VarLog, "/var/log".to_string()),
            ]
        );
        let moved = known_folders(home, Some(OsStr::new("/data/share")));
        assert!(moved.contains(&(FolderKind::Trash, PathBuf::from("/data/share/Trash"))));
    }

    /// Runs on this machine, as the person: lists the drives, plans, scans each one and prints only numbers (no names,
    /// no paths). `cargo test --release -p tidewise-core this_machines_drives -- --ignored --nocapture`
    #[test]
    #[ignore = "reads the whole machine; run by hand"]
    fn this_machines_drives_print_numbers_only() {
        use std::time::Instant;

        use crate::drive_check::RealMachine;
        use crate::drives::{device_behind, look_at_drives, system_look};
        use crate::trash::LOOK_LIMIT;

        let started = Instant::now();
        let home = resolve_home(std::env::var_os("HOME").as_deref());
        let text = fs::read("/proc/self/mountinfo").unwrap();
        let table = reachable(parse_mount_details(&text));
        let listing = plan_drives(table.clone(), &device_behind, home.as_deref());
        let listing = look_at_drives(
            listing,
            system_look("/sys".into(), "/run/udev/data".into()),
            LOOK_LIMIT,
        );
        println!(
            "drives {} left_out {} mounts {} list_ms {}",
            listing.drives.len(),
            listing.left_out.len(),
            table.len(),
            started.elapsed().as_millis()
        );
        let known = home
            .as_deref()
            .map(|home| known_folders(home, std::env::var_os("XDG_DATA_HOME").as_deref()));
        for (number, drive) in listing.drives.iter().enumerate() {
            let space = drive.space.unwrap_or_default();
            println!(
                "drive {number} role {:?} answered {} usb {} btrfs {} mounts {} used {} available {} reserved {}",
                drive.role,
                drive.answered,
                drive.usb,
                drive.btrfs,
                drive.mounts.len(),
                space.used,
                space.available,
                space.reserved
            );
            let plan = plan_scan(drive, &table, home.as_deref());
            println!(
                "  plan scans {} same_files {}",
                plan.scans.len(),
                plan.same.len()
            );
            let request = DriveScanRequest {
                drive: drive.clone(),
                plan,
                table: table.clone(),
                known: known.clone().unwrap_or_default(),
                limits: Limits::default(),
                progress_every: 16_384,
                machine: Arc::new(RealMachine { sys: "/sys".into() }),
                now: SystemTime::now(),
                uid: 0,
            };
            let begun = Instant::now();
            match start_drive_scan(request, Arc::new(AtomicBool::new(false))).finish() {
                DriveResult::Done(report) => {
                    let groups = &report.groups;
                    println!(
                        "  done ms {} counted {} not_counted {:?} over_used {:?} partial {} stopped {}",
                        begun.elapsed().as_millis(),
                        groups.counted,
                        groups.not_counted,
                        groups.counted_over_used,
                        groups.partial,
                        report.stopped
                    );
                    for group in &groups.groups {
                        println!(
                            "  group {:?} bytes {} at_least {}",
                            group.kind, group.bytes, group.at_least
                        );
                    }
                    for mount in &report.mounts {
                        if let Ok(scan) = &mount.scan {
                            println!(
                                "  mount entries {} unreadable {} other_mounts {} skipped {} io {} other_errors {} vanished {}",
                                scan.looked,
                                scan.unreadable,
                                scan.other_mounts,
                                scan.skipped,
                                scan.io_errors,
                                scan.other_errors,
                                scan.vanished_folders + scan.vanished_files
                            );
                        }
                    }
                    let sum: u64 = groups.groups.iter().map(|group| group.bytes).sum();
                    assert_eq!(sum, groups.counted);
                }
                other => println!("  result {other:?}"),
            }
        }
    }

    #[test]
    fn a_mount_point_in_the_table_is_never_entered() {
        let mut setup = setup(Tweaked::new());
        let point = setup.root.join("other");
        put(&point.join("big"), 200_000);
        // Made up: the folder is an ordinary one, so only the table can keep the scan out of it.
        setup.request.table.push(mount_at(&point, Some(4242)));
        let report = done(run(setup.request));
        let scan = report.mounts[0].scan.as_ref().unwrap();
        assert_eq!(scan.other_mounts, 1);
        assert!(scan.counted.bytes < 200_000, "{}", scan.counted.bytes);
    }

    #[test]
    fn the_request_is_made_on_the_scans_thread() {
        let setup = setup(Tweaked::new());
        let request = setup.request;
        let (named, name) = mpsc::channel();
        let scan = start_drive_scan_with(
            Box::new(move || {
                let _ = named.send(std::thread::current().name().map(str::to_string));
                request
            }),
            Arc::new(AtomicBool::new(false)),
        );
        assert!(matches!(scan.finish(), DriveResult::Done(_)));
        assert_eq!(name.recv().unwrap().as_deref(), Some("drive-scan"));
    }

    /// The heartbeat, with the scan held in the `open_folder` of the mount number `gate_on`.
    fn beats_around_a_drive_that_blocks(gate_on: usize) {
        let (release, gate) = mpsc::channel();
        let (entered, waiting) = mpsc::channel();
        let mut setup = two_mounts(None);
        setup.request.machine = Arc::new(Tweaked {
            gate: Mutex::new(Some(gate)),
            gate_on,
            entered: Some(entered),
            ..Tweaked::new()
        });
        let mut scan = start_drive_scan(setup.request, Arc::new(AtomicBool::new(false)));
        waiting.recv().unwrap();
        let held = scan.beats();
        let entries = scan.progress().entries;
        assert!(held > 0, "a beat before the look that blocks");
        assert_eq!(entries > 0, gate_on > 1);
        assert_eq!(
            scan.beats(),
            held,
            "nothing moves while the drive is silent"
        );
        release.send(()).unwrap();
        while !scan.is_finished() {
            std::thread::yield_now();
        }
        assert!(scan.beats() > held);
        assert!(matches!(scan.try_finish(), Some(DriveResult::Done(_))));
    }

    #[test]
    fn a_drive_that_blocks_before_the_first_entry_has_beaten_and_then_stands_still() {
        beats_around_a_drive_that_blocks(1);
    }

    #[test]
    fn a_drive_that_blocks_between_two_mounts_stands_still() {
        beats_around_a_drive_that_blocks(2);
    }
}
