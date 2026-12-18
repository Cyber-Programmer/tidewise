//! The walk itself. One list of open folders (`stack`) instead of recursion, so no depth of tree can overflow the call
//! stack. A folder is taken off the list while one of its entries is looked at, and put back after.

use std::collections::HashSet;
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
    Ask, Coverage, Ended, Folder, Moment, MountId, Progress, Refused, STATX_MNT_ID_UNIQUE, Scan,
    Size, mount_id, root_id,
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
    let mut walker = Walker {
        ask,
        root,
        stack: vec![Frame {
            dir,
            level: 0,
            name: Vec::new(),
            size,
            kept: Some(0),
            trouble: false,
        }],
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
        if look.mount != Some(self.root) {
            self.found.other_mounts += 1;
            return Step::Go;
        }
        let is_folder = look.kind == FileType::Directory;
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
            Some(dir) => Step::Enter(Frame {
                dir,
                level: frame.level + 1,
                name: name.to_bytes().to_vec(),
                size: Size { bytes, items: 0 },
                kept: None,
                trouble: false,
            }),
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

    /// A folder has been read to its end: its total goes into the folder above it.
    fn finish(&mut self, frame: Frame) {
        if let Some(folder) = frame
            .kept
            .and_then(|index| self.found.folders.get_mut(index))
        {
            folder.size = frame.size;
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
