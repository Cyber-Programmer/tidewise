//! The walk itself. One list of open folders (`stack`) instead of recursion, so no depth of tree can overflow the call
//! stack. A folder is taken off the list while one of its entries is looked at, and put back after.

use std::collections::{HashMap, HashSet};
use std::ffi::CStr;
use std::io;
use std::os::fd::BorrowedFd;
use std::sync::atomic::{AtomicBool, Ordering};

use rustix::fs::{
    AtFlags, Dir, DirEntry, FileType, Mode, OFlags, RawMode, ResolveFlags, Statx, StatxFlags,
    openat2, statx,
};
use rustix::io::Errno;

use crate::largest::Buckets;
use crate::{
    Age, Ask, BigFile, Cause, Coverage, Ended, Folder, Group, Limit, Moment, MountId, Progress,
    Refused, STATX_MNT_ID_UNIQUE, Scan, Size, Unreadable, Watched, Why, cause, kind_of, mount_id,
    root_id,
};

/// What `statx` told about one entry.
struct Look {
    /// Device and inode. The device is major and minor as the kernel gives them, the same way for every call.
    id: (u64, u64),
    kind: FileType,
    nlink: u32,
    /// `blocks × 512`.
    bytes: u64,
    /// Last change, seconds since 1970.
    changed: i64,
    mount: Option<MountId>,
}

impl Look {
    fn of(found: &Statx) -> Self {
        Self {
            id: (
                u64::from(found.stx_dev_major) << 32 | u64::from(found.stx_dev_minor),
                found.stx_ino,
            ),
            kind: FileType::from_raw_mode(RawMode::from(found.stx_mode)),
            nlink: found.stx_nlink,
            bytes: found.stx_blocks.saturating_mul(512),
            changed: found.stx_mtime.tv_sec,
            mount: mount_id(found.stx_mask, found.stx_mnt_id),
        }
    }
}

/// A folder that is open and being listed.
struct Frame {
    dir: Dir,
    /// 0 for the start.
    level: usize,
    /// Its name in the folder above (empty for the start).
    name: Vec<u8>,
    /// Itself, and what has been found below it so far.
    size: Size,
    /// Its index in `Scan::folders`, if it is kept.
    kept: Option<usize>,
    /// The places in `Scan::watched` that are this folder (the caller may name it more than once).
    watched: Vec<usize>,
    /// Something below it failed, so its total is a lower bound.
    trouble: bool,
    /// The mount points still below this folder, relative to it (see `Ask::mount_points`). Usually none.
    mounts: Vec<Vec<u8>>,
    /// Below the folder the caller wants Largest files from (or no such folder was asked for).
    inside: bool,
    /// Inside a folder whose files are not listed (a Trash).
    left_out: bool,
}

/// What to do with the folder after one of its entries.
enum Step {
    /// Put it back and read its next entry.
    Go,
    /// Put it back, then go into this folder.
    Enter(Frame),
    /// It is done.
    Finish,
    /// The whole scan ends here: it goes back on the list, to be added up with the others.
    Abort,
}

/// Why a folder could not be entered.
enum Failed {
    /// `EXDEV`: a mount is in the way, a race with the look at it.
    OtherMount,
    /// It is no longer the folder that was looked at.
    Changed,
    Error(Errno),
}

struct Walker<'a, 'b> {
    ask: &'a Ask<'b>,
    stop: &'a AtomicBool,
    progress: &'a mut dyn FnMut(Progress),
    hook: &'a mut dyn FnMut(Moment, &[u8]) -> Option<Errno>,
    root: MountId,
    stack: Vec<Frame>,
    /// The folders the caller watches and the ones it skips, by device and inode.
    watch_ids: HashMap<(u64, u64), Vec<usize>>,
    skip_ids: HashSet<(u64, u64)>,
    /// Files with more than one name that have been sized, by device and inode. Lives as long as the call.
    linked: HashSet<(u64, u64)>,
    /// What cut the walk (Stop, or the entry limit).
    aborted: Option<Ended>,
    /// The first limit that did not cut the walk (depth, kept folders).
    limit: Option<Limit>,
    found: Scan,
    /// The lists of Largest files, when asked for, and what decides which files may enter them.
    largest: Option<Largest>,
}

struct Largest {
    now: i64,
    within: Option<usize>,
    leave_out: HashSet<(u64, u64)>,
    buckets: Buckets,
}

fn mask(prefer_unique: bool) -> StatxFlags {
    let wanted = StatxFlags::TYPE
        | StatxFlags::MODE
        | StatxFlags::NLINK
        | StatxFlags::INO
        | StatxFlags::BLOCKS
        | StatxFlags::MTIME
        | StatxFlags::MNT_ID;
    if prefer_unique {
        wanted | StatxFlags::from_bits_retain(STATX_MNT_ID_UNIQUE)
    } else {
        wanted
    }
}

/// `Ask::mount_points` as the walk compares them: parts joined by one `/`, no empty or `.` part. A path with a `..`
/// part names nothing below the start and is left out.
fn cleaned(paths: &[Vec<u8>]) -> Vec<Vec<u8>> {
    paths
        .iter()
        .filter_map(|path| {
            let parts: Vec<&[u8]> = path
                .split(|byte| *byte == b'/')
                .filter(|part| !part.is_empty() && *part != b".")
                .collect();
            let goes_up = parts.contains(&b"..".as_slice());
            (!goes_up && !parts.is_empty()).then(|| parts.join(&b'/'))
        })
        .collect()
}

/// The mount points below the entry `name`, relative to it, out of those below the folder that holds it.
fn below(mounts: &[Vec<u8>], name: &[u8]) -> Vec<Vec<u8>> {
    mounts
        .iter()
        .filter_map(|path| path.strip_prefix(name)?.strip_prefix(b"/"))
        .map(<[u8]>::to_vec)
        .collect()
}

/// Who a handle is, by device and inode; `None` when it cannot be looked at.
fn identity(handle: BorrowedFd<'_>, prefer_unique: bool) -> Option<(u64, u64)> {
    let found = statx(handle, c"", AtFlags::EMPTY_PATH, mask(prefer_unique)).ok()?;
    Some(Look::of(&found).id)
}

pub(crate) fn run(
    start: BorrowedFd<'_>,
    ask: &Ask<'_>,
    stop: &AtomicBool,
    progress: &mut dyn FnMut(Progress),
    hook: &mut dyn FnMut(Moment, &[u8]) -> Option<Errno>,
) -> Result<Scan, Refused> {
    let refuse = |error: Errno| Refused::Unreadable(io::Error::from(error).kind());
    let first = statx(start, c"", AtFlags::EMPTY_PATH, mask(ask.prefer_unique)).map_err(refuse)?;
    let look = Look::of(&first);
    if look.kind != FileType::Directory {
        return Err(Refused::NotAFolder);
    }
    let root = root_id(first.stx_mask, first.stx_mnt_id)?;
    let dir = Dir::read_from(start).map_err(refuse)?;
    let size = Size {
        bytes: look.bytes,
        items: 0,
    };
    let found = Scan {
        mount_id: root,
        folders: vec![Folder {
            name: Vec::new(),
            parent: None,
            level: 0,
            size,
            coverage: Coverage::Full,
        }],
        watched: Vec::new(),
        counted: size,
        looked: 0,
        ended: Ended::Whole,
        other_mounts: 0,
        skipped: 0,
        changed: 0,
        vanished_folders: 0,
        vanished_files: 0,
        io_errors: 0,
        other_errors: 0,
        unreadable: 0,
        unreadable_list: Vec::new(),
        largest: Default::default(),
    };
    let mut watch_ids: HashMap<(u64, u64), Vec<usize>> = HashMap::new();
    for (index, handle) in ask.watch.iter().enumerate() {
        if let Some(id) = identity(*handle, ask.prefer_unique) {
            watch_ids.entry(id).or_default().push(index);
        }
    }
    let skip_ids = ask
        .skip
        .iter()
        .filter_map(|handle| identity(*handle, ask.prefer_unique))
        .collect();
    let mut found = found;
    found.watched = vec![
        Watched {
            size: Size::default(),
            coverage: Coverage::NeverReached,
        };
        ask.watch.len()
    ];
    let largest = ask.largest.as_ref().map(|asked| Largest {
        now: asked.now,
        within: asked.within,
        leave_out: asked
            .leave_out
            .iter()
            .filter_map(|handle| identity(*handle, ask.prefer_unique))
            .collect(),
        buckets: Buckets::new(),
    });
    let start_watched = watch_ids.get(&look.id).cloned().unwrap_or_default();
    let start_inside = largest.as_ref().is_none_or(|asked| {
        asked
            .within
            .is_none_or(|index| start_watched.contains(&index))
    });
    let start_left_out = largest
        .as_ref()
        .is_some_and(|asked| asked.leave_out.contains(&look.id));
    let mut walker = Walker {
        largest,
        ask,
        stop,
        progress,
        hook,
        aborted: None,
        limit: None,
        root,
        stack: vec![Frame {
            dir,
            level: 0,
            name: Vec::new(),
            size,
            kept: Some(0),
            watched: start_watched,
            trouble: false,
            mounts: cleaned(&ask.mount_points),
            inside: start_inside,
            left_out: start_left_out,
        }],
        watch_ids,
        skip_ids,
        linked: HashSet::new(),
        found,
    };
    walker.walk();
    if let Some(asked) = walker.largest.take() {
        walker.found.largest.files = asked.buckets.into_files();
    }
    walker.found.ended = walker
        .aborted
        .or(walker.limit.map(Ended::Limit))
        .unwrap_or(Ended::Whole);
    Ok(walker.found)
}

impl Walker<'_, '_> {
    fn walk(&mut self) {
        loop {
            if self.stop.load(Ordering::Relaxed) {
                self.aborted = Some(Ended::Stopped);
                break;
            }
            let Some(mut frame) = self.stack.pop() else {
                break;
            };
            // Before the listing, the look or the open below: whatever blocks, the heartbeat stops moving.
            if let Some(beat) = self.ask.beat {
                beat.fetch_add(1, Ordering::Relaxed);
            }
            match frame.dir.read() {
                None => self.finish(frame, false),
                Some(Err(error)) => {
                    self.cannot_list(&mut frame, error);
                    self.finish(frame, false);
                }
                Some(Ok(entry)) => match self.entry(&mut frame, &entry) {
                    Step::Go => self.stack.push(frame),
                    Step::Enter(child) => {
                        self.stack.push(frame);
                        self.stack.push(child);
                    }
                    Step::Finish => self.finish(frame, false),
                    Step::Abort => {
                        self.stack.push(frame);
                        break;
                    }
                },
            }
        }
        // A scan that was cut leaves folders open. Each one is added to the one above it, so that the start, the kept
        // folders and the watched ones hold everything that was counted. None of them was read to its end.
        while let Some(frame) = self.stack.pop() {
            self.finish(frame, true);
        }
    }

    /// Looks at one entry of `frame` and counts it.
    fn entry(&mut self, frame: &mut Frame, entry: &DirEntry) -> Step {
        let name = entry.file_name();
        if matches!(name.to_bytes(), b"." | b"..") {
            return Step::Go;
        }
        if self.found.looked >= self.ask.limits.entries {
            self.aborted = Some(Ended::Limit(Limit::Entries));
            return Step::Abort;
        }
        self.found.looked += 1;
        if self
            .found
            .looked
            .is_multiple_of(self.ask.progress_every.max(1))
        {
            (self.progress)(Progress {
                entries: self.found.looked,
                bytes: self.found.counted.bytes,
            });
        }
        // A known mount point is left alone before anything touches it: a dead one would block the look for ever.
        // This is the only place that decides it, so it stays above the `statx`.
        if frame.mounts.iter().any(|path| path == name.to_bytes()) {
            self.found.other_mounts += 1;
            return Step::Go;
        }
        let listed_as_folder = entry.file_type() == FileType::Directory;
        let holder = match frame.dir.fd() {
            Ok(holder) => holder,
            Err(error) => {
                self.cannot_list(frame, error);
                return Step::Finish;
            }
        };
        let flags = AtFlags::SYMLINK_NOFOLLOW | AtFlags::NO_AUTOMOUNT;
        let looked = match (self.hook)(Moment::Listed, name.to_bytes()) {
            Some(error) => Err(error),
            None => statx(holder, name, flags, mask(self.ask.prefer_unique)),
        };
        let found = match looked {
            Ok(found) => found,
            Err(error) => return self.cannot_look(frame, error, listed_as_folder),
        };
        let look = Look::of(&found);
        let is_folder = look.kind == FileType::Directory;
        // A skipped folder is left out whatever else is true of it, a watched one too.
        if is_folder && self.skip_ids.contains(&look.id) {
            self.found.skipped += 1;
            return Step::Go;
        }
        match look.mount {
            Some(mount) if mount == self.root => {}
            Some(_) => {
                self.found.other_mounts += 1;
                return Step::Go;
            }
            None => {
                self.found.other_errors += 1;
                frame.trouble = true;
                return Step::Go;
            }
        }
        // A file with several names is sized at the first name reached.
        let bytes = if !is_folder && look.nlink > 1 && !self.linked.insert(look.id) {
            0
        } else {
            look.bytes
        };
        self.found.counted.bytes = self.found.counted.bytes.saturating_add(bytes);
        self.found.counted.items += 1;
        let size = Size { bytes, items: 0 };
        if !is_folder {
            frame.size.bytes = frame.size.bytes.saturating_add(bytes);
            frame.size.items += 1;
            if look.kind == FileType::RegularFile {
                self.offer(frame, name.to_bytes(), &look, bytes);
            }
            return Step::Go;
        }

        let level = frame.level + 1;
        let watched = self.watch_ids.get(&look.id).cloned().unwrap_or_default();
        let (inside, left_out) = self.largest.as_ref().map_or((true, false), |asked| {
            (
                frame.inside || asked.within.is_some_and(|index| watched.contains(&index)),
                frame.left_out || asked.leave_out.contains(&look.id),
            )
        });
        let kept = self.keep(frame.kept, level, name.to_bytes(), size);
        if level > self.ask.limits.depth {
            self.note_limit(Limit::Depth);
            frame.trouble = true;
            self.leaf(frame, size, kept, &watched);
            return Step::Go;
        }
        match self.open_child(holder, name, &look) {
            Ok(dir) => Step::Enter(Frame {
                mounts: below(&frame.mounts, name.to_bytes()),
                dir,
                level,
                name: name.to_bytes().to_vec(),
                size,
                kept,
                watched,
                trouble: false,
                inside,
                left_out,
            }),
            Err(failed) => {
                match failed {
                    Failed::OtherMount => self.found.other_mounts += 1,
                    Failed::Changed => {
                        self.found.changed += 1;
                        frame.trouble = true;
                    }
                    Failed::Error(error) => {
                        frame.trouble |= self.cannot_open(frame, name.to_bytes(), error);
                    }
                }
                self.leaf(frame, size, kept, &watched);
                Step::Go
            }
        }
    }

    /// A regular file of `bytes` (0 for a second name of a file already sized) that may go into a list. The path is
    /// built only when it does.
    fn offer(&mut self, frame: &Frame, name: &[u8], look: &Look, bytes: u64) {
        let Some(asked) = self.largest.as_mut() else {
            return;
        };
        if !frame.inside || frame.left_out {
            return;
        }
        let group = Group::of(kind_of(name));
        let age = Age::of(look.changed, asked.now);
        if !asked.buckets.would_enter(group, age, bytes) {
            return;
        }
        let path = self.path(frame, Some(name));
        self.found.largest.paths_built = self.found.largest.paths_built.saturating_add(1);
        if let Some(asked) = self.largest.as_mut() {
            asked.buckets.enter(BigFile {
                path,
                bytes,
                changed: look.changed,
                other_names: look.nlink > 1,
                group,
                age,
            });
        }
    }

    /// Opens the folder `name` of `holder`: no link followed, no mount crossed, and it must be the folder that was
    /// looked at.
    fn open_child(
        &mut self,
        holder: BorrowedFd<'_>,
        name: &CStr,
        look: &Look,
    ) -> Result<Dir, Failed> {
        let opened = match (self.hook)(Moment::Opening, name.to_bytes()) {
            Some(error) => Err(error),
            None => openat2(
                holder,
                name,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
                ResolveFlags::NO_XDEV | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS,
            ),
        };
        let handle = match opened {
            Ok(handle) => handle,
            Err(Errno::XDEV) => return Err(Failed::OtherMount),
            Err(Errno::LOOP | Errno::NOTDIR) => return Err(Failed::Changed),
            Err(error) => return Err(Failed::Error(error)),
        };
        let now = statx(
            &handle,
            c"",
            AtFlags::EMPTY_PATH,
            mask(self.ask.prefer_unique),
        )
        .map_err(Failed::Error)?;
        let now = Look::of(&now);
        if now.id != look.id || now.mount != Some(self.root) {
            return Err(Failed::Changed);
        }
        Dir::new(handle).map_err(Failed::Error)
    }

    /// Keeps a folder of the first levels, below a folder that is kept. Returns its index.
    fn keep(
        &mut self,
        parent: Option<usize>,
        level: usize,
        name: &[u8],
        size: Size,
    ) -> Option<usize> {
        parent?;
        if level > self.ask.keep_levels {
            return None;
        }
        if self.found.folders.len() >= self.ask.limits.kept_folders {
            self.note_limit(Limit::KeptFolders);
            return None;
        }
        self.found.folders.push(Folder {
            name: name.to_vec(),
            parent,
            level,
            size,
            coverage: Coverage::Full,
        });
        Some(self.found.folders.len() - 1)
    }

    fn note_limit(&mut self, limit: Limit) {
        self.limit.get_or_insert(limit);
    }

    /// A folder that was counted but not entered: it adds itself, with no items below it, and what was kept or
    /// watched about it is a lower bound.
    fn leaf(&mut self, frame: &mut Frame, size: Size, kept: Option<usize>, watched: &[usize]) {
        frame.size.bytes = frame.size.bytes.saturating_add(size.bytes);
        frame.size.items += 1;
        if let Some(folder) = kept.and_then(|index| self.found.folders.get_mut(index)) {
            folder.size = size;
            folder.coverage = Coverage::Partial;
        }
        for index in watched {
            if let Some(result) = self.found.watched.get_mut(*index) {
                *result = Watched {
                    size,
                    coverage: Coverage::Partial,
                };
            }
        }
    }

    /// An entry of `frame` could not be looked at.
    fn cannot_look(&mut self, frame: &mut Frame, error: Errno, listed_as_folder: bool) -> Step {
        match cause(error) {
            Cause::Gone => {
                if listed_as_folder {
                    self.found.vanished_folders += 1;
                } else {
                    self.found.vanished_files += 1;
                }
                Step::Go
            }
            // Listed but not looked into (read without search permission): nothing in this folder can be looked at,
            // so the folder is one that cannot be read and there is no use in asking again for each entry.
            Cause::Permission => {
                self.note_unreadable(frame, None, Why::Permission);
                frame.trouble = true;
                Step::Finish
            }
            Cause::Io => {
                self.found.io_errors += 1;
                frame.trouble = true;
                Step::Go
            }
            Cause::Other => {
                self.found.other_errors += 1;
                frame.trouble = true;
                Step::Go
            }
        }
    }

    /// `frame`'s folder could not be listed. After an error it is not read again.
    fn cannot_list(&mut self, frame: &mut Frame, error: Errno) {
        frame.trouble |= self.cannot_read(frame, None, error);
    }

    /// The folder `name` of `frame` could not be opened.
    fn cannot_open(&mut self, frame: &Frame, name: &[u8], error: Errno) -> bool {
        self.cannot_read(frame, Some(name), error)
    }

    /// Counts a folder that could not be opened or listed. Returns whether what is above it is now a lower bound.
    fn cannot_read(&mut self, frame: &Frame, child: Option<&[u8]>, error: Errno) -> bool {
        let why = match cause(error) {
            Cause::Gone => {
                self.found.vanished_folders += 1;
                return false;
            }
            Cause::Permission => Why::Permission,
            Cause::Io => {
                self.found.io_errors += 1;
                Why::Io
            }
            Cause::Other => {
                self.found.other_errors += 1;
                Why::Other
            }
        };
        self.note_unreadable(frame, child, why);
        true
    }

    /// One more folder that could not be read; its path is kept while there is room.
    fn note_unreadable(&mut self, frame: &Frame, child: Option<&[u8]>, why: Why) {
        self.found.unreadable += 1;
        if self.found.unreadable_list.len() < self.ask.limits.unreadable_paths {
            let path = self.path(frame, child);
            self.found.unreadable_list.push(Unreadable { path, why });
        }
    }

    /// The path from the start, as the names the file system gave, joined by `/`.
    fn path(&self, frame: &Frame, child: Option<&[u8]>) -> Vec<u8> {
        let mut path = Vec::new();
        let names = self.stack.iter().map(|above| above.name.as_slice());
        for name in names.chain([frame.name.as_slice()]).chain(child) {
            if name.is_empty() {
                continue;
            }
            if !path.is_empty() {
                path.push(b'/');
            }
            path.extend_from_slice(name);
        }
        path
    }

    /// A folder has been read to its end, or the scan was cut while it was open (`cut`). Its total goes into the
    /// folder above it, which is then a lower bound too if this one was.
    fn finish(&mut self, frame: Frame, cut: bool) {
        let partial = frame.trouble || cut;
        let coverage = if partial {
            Coverage::Partial
        } else {
            Coverage::Full
        };
        if let Some(folder) = frame
            .kept
            .and_then(|index| self.found.folders.get_mut(index))
        {
            folder.size = frame.size;
            folder.coverage = coverage;
        }
        for index in &frame.watched {
            if let Some(result) = self.found.watched.get_mut(*index) {
                *result = Watched {
                    size: frame.size,
                    coverage,
                };
            }
        }
        if let Some(parent) = self.stack.last_mut() {
            parent.size.bytes = parent.size.bytes.saturating_add(frame.size.bytes);
            parent.size.items = parent
                .size
                .items
                .saturating_add(frame.size.items)
                .saturating_add(1);
            parent.trouble |= partial;
        }
    }
}
