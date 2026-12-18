//! The walk itself. One list of open folders (`stack`) instead of recursion, so no depth of tree can overflow the call
//! stack. A folder is taken off the list while one of its entries is looked at, and put back after.

use std::collections::{HashMap, HashSet};
use std::ffi::CStr;
use std::io;
use std::os::fd::BorrowedFd;
use std::sync::atomic::AtomicBool;

use rustix::fs::{
    AtFlags, Dir, DirEntry, FileType, Mode, OFlags, RawMode, ResolveFlags, Statx, StatxFlags,
    openat2, statx,
};
use rustix::io::Errno;

use crate::{
    Ask, Coverage, Ended, Folder, KEPT_LEVELS, Moment, MountId, Progress, Refused,
    STATX_MNT_ID_UNIQUE, Scan, Size, Watched, mount_id, root_id,
};

/// What `statx` told about one entry.
struct Look {
    /// Device and inode. The device is major and minor as the kernel gives them, the same way for every call.
    id: (u64, u64),
    kind: FileType,
    nlink: u32,
    /// `blocks × 512`.
    bytes: u64,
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
}

/// What to do with the folder after one of its entries.
enum Step {
    /// Put it back and read its next entry.
    Go,
    /// Put it back, then go into this folder.
    Enter(Frame),
    /// It is done.
    Finish,
}

struct Walker<'a, 'b> {
    ask: &'a Ask<'b>,
    root: MountId,
    stack: Vec<Frame>,
    /// The folders the caller watches and the ones it skips, by device and inode.
    watch_ids: HashMap<(u64, u64), Vec<usize>>,
    skip_ids: HashSet<(u64, u64)>,
    /// Files with more than one name that have been sized, by device and inode. Lives as long as the call.
    linked: HashSet<(u64, u64)>,
    found: Scan,
}

fn mask(prefer_unique: bool) -> StatxFlags {
    let wanted = StatxFlags::TYPE
        | StatxFlags::MODE
        | StatxFlags::NLINK
        | StatxFlags::INO
        | StatxFlags::BLOCKS
        | StatxFlags::MNT_ID;
    if prefer_unique {
        wanted | StatxFlags::from_bits_retain(STATX_MNT_ID_UNIQUE)
    } else {
        wanted
    }
}

/// Who a handle is, by device and inode; `None` when it cannot be looked at.
fn identity(handle: BorrowedFd<'_>, prefer_unique: bool) -> Option<(u64, u64)> {
    let found = statx(handle, c"", AtFlags::EMPTY_PATH, mask(prefer_unique)).ok()?;
    Some(Look::of(&found).id)
}

pub(crate) fn run(
    start: BorrowedFd<'_>,
    ask: &Ask<'_>,
    _stop: &AtomicBool,
    _progress: &mut dyn FnMut(Progress),
    _hook: &mut dyn FnMut(Moment, &[u8]) -> Option<Errno>,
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
    let mut walker = Walker {
        ask,
        root,
        stack: vec![Frame {
            dir,
            level: 0,
            name: Vec::new(),
            size,
            kept: Some(0),
            watched: watch_ids.get(&look.id).cloned().unwrap_or_default(),
            trouble: false,
        }],
        watch_ids,
        skip_ids,
        linked: HashSet::new(),
        found,
    };
    walker.walk();
    Ok(walker.found)
}

impl Walker<'_, '_> {
    fn walk(&mut self) {
        while let Some(mut frame) = self.stack.pop() {
            match frame.dir.read() {
                None | Some(Err(_)) => self.finish(frame),
                Some(Ok(entry)) => match self.entry(&mut frame, &entry) {
                    Step::Go => self.stack.push(frame),
                    Step::Enter(child) => {
                        self.stack.push(frame);
                        self.stack.push(child);
                    }
                    Step::Finish => self.finish(frame),
                },
            }
        }
    }

    /// Looks at one entry of `frame` and counts it.
    fn entry(&mut self, frame: &mut Frame, entry: &DirEntry) -> Step {
        let name = entry.file_name();
        if matches!(name.to_bytes(), b"." | b"..") {
            return Step::Go;
        }
        self.found.looked += 1;
        let Ok(holder) = frame.dir.fd() else {
            return Step::Finish;
        };
        let flags = AtFlags::SYMLINK_NOFOLLOW | AtFlags::NO_AUTOMOUNT;
        let Ok(found) = statx(holder, name, flags, mask(self.ask.prefer_unique)) else {
            return Step::Go;
        };
        let look = Look::of(&found);
        let is_folder = look.kind == FileType::Directory;
        // A skipped folder is left out whatever else is true of it, a watched one too.
        if is_folder && self.skip_ids.contains(&look.id) {
            self.found.skipped += 1;
            return Step::Go;
        }
        if look.mount != Some(self.root) {
            self.found.other_mounts += 1;
            return Step::Go;
        }
        // A file with several names is sized at the first name reached.
        let bytes = if !is_folder && look.nlink > 1 && !self.linked.insert(look.id) {
            0
        } else {
            look.bytes
        };
        self.found.counted.bytes = self.found.counted.bytes.saturating_add(bytes);
        self.found.counted.items += 1;
        if !is_folder {
            frame.size.bytes = frame.size.bytes.saturating_add(bytes);
            frame.size.items += 1;
            return Step::Go;
        }
        match self.open_child(holder, name, &look) {
            Some(dir) => {
                let size = Size { bytes, items: 0 };
                let level = frame.level + 1;
                let kept = self.keep(frame.kept, level, name.to_bytes(), size);
                Step::Enter(Frame {
                    dir,
                    level,
                    name: name.to_bytes().to_vec(),
                    size,
                    kept,
                    watched: self.watch_ids.get(&look.id).cloned().unwrap_or_default(),
                    trouble: false,
                })
            }
            None => {
                frame.size.bytes = frame.size.bytes.saturating_add(bytes);
                frame.size.items += 1;
                Step::Go
            }
        }
    }

    /// Opens the folder `name` of `holder`: no link followed, no mount crossed, and it must be the folder that was
    /// looked at.
    fn open_child(&mut self, holder: BorrowedFd<'_>, name: &CStr, look: &Look) -> Option<Dir> {
        let handle = openat2(
            holder,
            name,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
            ResolveFlags::NO_XDEV | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS,
        )
        .ok()?;
        let now = statx(
            &handle,
            c"",
            AtFlags::EMPTY_PATH,
            mask(self.ask.prefer_unique),
        )
        .ok()?;
        let now = Look::of(&now);
        if now.id != look.id || now.mount != Some(self.root) {
            return None;
        }
        Dir::new(handle).ok()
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
        if level > KEPT_LEVELS {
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

    /// A folder has been read to its end: its total goes into the folder above it.
    fn finish(&mut self, frame: Frame) {
        let coverage = if frame.trouble {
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
        }
    }
}
