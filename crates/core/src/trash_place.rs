//! The Trash an item on one mount goes to (WBS 9.6, decision 0023): the home Trash when it is on that mount, else
//! `.Trash/<uid>` when `.Trash` passes the specification's checks, else `.Trash-<uid>`. Every Trash folder is checked as
//! `trash.rs` checks it, on open handles. It can be asked without making anything.
//! Library code must not panic, so no indexing or `unwrap` outside the tests.

use std::ffi::OsString;
use std::fs;
use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::path::{Component, Path, PathBuf};

use rustix::fs::{
    Access, AtFlags, CWD, FileType, Mode, OFlags, ResolveFlags, Stat, StatVfsMountFlags,
    StatxFlags, accessat, fstat, fstatvfs, mkdirat, openat2, statat, statx,
};
use rustix::io::Errno;

use crate::delete::{OTHERS_CAN_WRITE, failed as delete_failed};
use crate::drive_scan::holder;
use crate::mountinfo::{MountDetails, MountKind, mount_kind, reachable};
use crate::trash::BadTrash;
use crate::trash_refusal::{Refusal, Why};

/// What the system said, as a reason.
pub(crate) fn failed(error: Errno) -> Why {
    match delete_failed(error) {
        crate::delete::Why::Failed(kind) => Why::Failed(kind),
        _ => Why::Failed(io::ErrorKind::Other),
    }
}

/// Where the item is.
pub(crate) struct Ground<'a> {
    /// The open folder of the item's mount.
    pub top: &'a OwnedFd,
    pub point: &'a Path,
    /// The plain mount ID of the item's mount.
    pub mount_id: u64,
    /// The home Trash, its parent with every link followed (`resolve`).
    pub home_trash: Option<PathBuf>,
    pub uid: u32,
}

/// A Trash that can be moved into.
#[derive(Debug)]
pub(crate) struct TrashDir {
    pub path: PathBuf,
    pub files: OwnedFd,
    pub info: OwnedFd,
    /// What `Path=` is relative to; `None` in the home Trash, where it is absolute.
    pub top: Option<PathBuf>,
}

/// A Trash, or a folder of one, that is there, or can be made.
#[derive(Debug)]
pub(crate) enum Place<T = TrashDir> {
    Open(T),
    /// Not there; it can be made, on this device.
    ToMake(u64),
}

impl<T> Place<T> {
    pub(crate) fn open(self) -> Option<T> {
        match self {
            Place::Open(open) => Some(open),
            Place::ToMake(_) => None,
        }
    }
}

impl Place {
    /// The device an item would be renamed to.
    pub(crate) fn device(&self) -> Result<u64, Errno> {
        match self {
            Place::Open(trash) => device_of(trash.files.as_fd()),
            Place::ToMake(device) => Ok(*device),
        }
    }
}

fn device_of(folder: BorrowedFd<'_>) -> Result<u64, Errno> {
    Ok(fstat(folder)?.st_dev)
}

/// The Trash for `ground`. With `make` it is made where missing and always open; without, nothing is written and
/// `ToMake` says that one can be made.
pub(crate) fn find_trash(ground: &Ground<'_>, make: bool) -> Result<Place, Refusal> {
    let refused = |why, path: &Path| Refusal {
        why,
        path: path.to_path_buf(),
    };
    let flags = fstatvfs(ground.top)
        .map_err(|error| refused(failed(error), ground.point))?
        .f_flag;
    if flags.contains(StatVfsMountFlags::RDONLY) {
        return Err(refused(Why::ReadOnly, ground.point));
    }
    if let Some(home) = &ground.home_trash
        && let Some((there, missing)) = existing(home)
        && mount_id(&there) == Some(ground.mount_id)
    {
        return open_home(ground, home, &there, &missing, make).map_err(|why| refused(why, home));
    }
    let uid = ground.uid;
    // The specification: `.Trash` must be a real folder with the sticky bit, else it is not used.
    let shared = Path::new(".Trash");
    let sticky = statat(ground.top, shared, AtFlags::SYMLINK_NOFOLLOW).is_ok_and(|stat| {
        FileType::from_raw_mode(stat.st_mode) == FileType::Directory && stat.st_mode & 0o1000 != 0
    });
    if sticky
        && let Ok(handle) = open_below(ground.top.as_fd(), shared)
        // Anything wrong with the person's folder in it: `.Trash-<uid>` is used instead.
        && let Ok(found) = open_trash(
            handle.as_fd(),
            Path::new(&uid.to_string()),
            &ground.point.join(shared).join(uid.to_string()),
            Some(ground.point),
            uid,
            make,
        )
    {
        return Ok(found);
    }
    let own = format!(".Trash-{uid}");
    let path = ground.point.join(&own);
    open_trash(
        ground.top.as_fd(),
        Path::new(&own),
        &path,
        Some(ground.point),
        uid,
        make,
    )
    .map_err(|why| refused(why, &path))
}

/// The home Trash. The folders above it are made where missing; they are ordinary folders and not checked as a Trash.
fn open_home(
    ground: &Ground<'_>,
    home: &Path,
    there: &Path,
    missing: &[OsString],
    make: bool,
) -> Result<Place, Why> {
    let (Some(parent), Some(name)) = (home.parent(), home.file_name()) else {
        return Err(Why::NoTrash);
    };
    // What is missing above the Trash folder itself.
    let above = missing.len().saturating_sub(1);
    let start = if missing.is_empty() { parent } else { there };
    let mut holder = openat2(
        CWD,
        start,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS,
    )
    .map_err(failed)?;
    for folder in missing.iter().take(above) {
        if !make {
            may_write(holder.as_fd())?;
            return device_of(holder.as_fd()).map(Place::ToMake).map_err(failed);
        }
        make_folder(holder.as_fd(), Path::new(folder))?;
        holder = open_below(holder.as_fd(), Path::new(folder)).map_err(failed)?;
    }
    open_trash(
        holder.as_fd(),
        Path::new(name),
        home,
        None,
        ground.uid,
        make,
    )
}

/// The Trash folder `name` of `holder` with its `files/` and `info/`, each checked.
fn open_trash(
    holder: BorrowedFd<'_>,
    name: &Path,
    path: &Path,
    top: Option<&Path>,
    uid: u32,
    make: bool,
) -> Result<Place, Why> {
    let trash = match checked_folder(holder, name, uid, make)? {
        Place::Open(trash) => trash,
        Place::ToMake(device) => return Ok(Place::ToMake(device)),
    };
    let files = checked_folder(trash.as_fd(), Path::new("files"), uid, make)?;
    let info = checked_folder(trash.as_fd(), Path::new("info"), uid, make)?;
    Ok(match (files, info) {
        (Place::Open(files), Place::Open(info)) => Place::Open(TrashDir {
            path: path.to_path_buf(),
            files,
            info,
            top: top.map(Path::to_path_buf),
        }),
        (Place::Open(files), Place::ToMake(_)) => {
            Place::ToMake(device_of(files.as_fd()).map_err(failed)?)
        }
        (Place::ToMake(device), _) => Place::ToMake(device),
    })
}

/// A folder of the Trash, as `trash.rs` accepts one: a real folder, the person's own, nobody else may write to it, and
/// no mount on it. Made with mode 700 when missing and `make` is set.
fn checked_folder(
    holder: BorrowedFd<'_>,
    name: &Path,
    uid: u32,
    make: bool,
) -> Result<Place<OwnedFd>, Why> {
    match statat(holder, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => check(&stat, uid)?,
        Err(Errno::NOENT) if make => make_folder(holder, name)?,
        Err(Errno::NOENT) => {
            may_write(holder)?;
            return device_of(holder).map(Place::ToMake).map_err(failed);
        }
        Err(Errno::ACCESS | Errno::PERM) => return Err(Why::BadTrash(BadTrash::Unreadable)),
        Err(error) => return Err(failed(error)),
    }
    let handle = open_below(holder, name).map_err(|error| match error {
        Errno::ACCESS | Errno::PERM => Why::BadTrash(BadTrash::Unreadable),
        Errno::LOOP => Why::BadTrash(BadTrash::IsALink),
        other => failed(other),
    })?;
    // What was opened is what is judged.
    check(&fstat(&handle).map_err(failed)?, uid)?;
    may_write(handle.as_fd())?;
    Ok(Place::Open(handle))
}

fn check(stat: &Stat, uid: u32) -> Result<(), Why> {
    let bad = match FileType::from_raw_mode(stat.st_mode) {
        FileType::Symlink => BadTrash::IsALink,
        FileType::Directory if stat.st_uid != uid => BadTrash::NotYours,
        FileType::Directory if stat.st_mode & OTHERS_CAN_WRITE != 0 => BadTrash::OthersCanWrite,
        FileType::Directory => return Ok(()),
        _ => BadTrash::NotAFolder,
    };
    Err(Why::BadTrash(bad))
}

fn open_below(holder: BorrowedFd<'_>, name: &Path) -> Result<OwnedFd, Errno> {
    openat2(
        holder,
        name,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::NO_XDEV | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS,
    )
}

fn make_folder(holder: BorrowedFd<'_>, name: &Path) -> Result<(), Why> {
    match mkdirat(holder, name, Mode::RWXU) {
        // Another program made it a moment ago: it is checked like any other.
        Ok(()) | Err(Errno::EXIST) => Ok(()),
        Err(Errno::ACCESS | Errno::PERM) => Err(Why::NoTrash),
        Err(Errno::ROFS) => Err(Why::ReadOnly),
        Err(error) => Err(failed(error)),
    }
}

/// Whether the person may make and rename things in `folder`.
fn may_write(folder: BorrowedFd<'_>) -> Result<(), Why> {
    accessat(
        folder,
        ".",
        Access::WRITE_OK | Access::EXEC_OK,
        AtFlags::EACCESS,
    )
    .map_err(|error| match error {
        Errno::ROFS => Why::ReadOnly,
        _ => Why::NoTrash,
    })
}

/// The nearest part of `path` that exists, and the names still missing below it, the outermost first.
fn existing(path: &Path) -> Option<(PathBuf, Vec<OsString>)> {
    let mut missing = Vec::new();
    let mut there = path;
    loop {
        match fs::symlink_metadata(there) {
            Ok(_) => break,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                missing.push(there.file_name()?.to_os_string());
                there = there.parent()?;
            }
            Err(_) => return None,
        }
    }
    missing.reverse();
    Some((there.to_path_buf(), missing))
}

fn mount_id(path: &Path) -> Option<u64> {
    let found = statx(CWD, path, AtFlags::SYMLINK_NOFOLLOW, StatxFlags::MNT_ID).ok()?;
    Some(found.stx_mnt_id)
}

/// How many links one path may pass through, as the kernel's own limit.
const MOST_LINKS: usize = 40;

/// Where a path leads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Resolved {
    Found(PathBuf),
    /// The kernel would say there is nothing there.
    NotThere,
    /// To a network or FUSE mount, or a drive that may not be touched: decided from the mount table, without a look.
    Elsewhere,
    CantTell,
}

/// `path` with every link followed, looking only at local mounts `may_touch` allows and at folders of an in-memory file
/// system (udisks mounts drives below `/run`, a tmpfs). A link that leads anywhere else gives `Elsewhere` before that is
/// touched. What does not exist is added as it is.
pub(crate) fn resolve(
    table: &[MountDetails],
    path: &Path,
    may_touch: &dyn Fn(&MountDetails) -> bool,
) -> Resolved {
    let table = reachable(table.to_vec());
    let mut done = PathBuf::from("/");
    let mut left: Vec<OsString> = names_of(path);
    let mut links = 0;
    let mut gone = false;
    while let Some(name) = left.pop() {
        if name == ".." {
            done.pop();
            continue;
        }
        done.push(&name);
        if gone {
            continue;
        }
        // Decided from the table, before the look.
        let Some(mount) = holder(&table, &done) else {
            return Resolved::CantTell;
        };
        // A look in memory never waits for a drive or a server.
        let in_memory = matches!(mount.mount.fstype.as_str(), "tmpfs" | "ramfs");
        if !in_memory && (mount_kind(&mount.mount) != MountKind::Local || !may_touch(mount)) {
            return Resolved::Elsewhere;
        }
        match fs::symlink_metadata(&done) {
            Ok(found) if found.is_symlink() => {
                links += 1;
                if links > MOST_LINKS {
                    return Resolved::CantTell;
                }
                let Ok(target) = fs::read_link(&done) else {
                    return Resolved::CantTell;
                };
                done.pop();
                if target.is_absolute() {
                    done = PathBuf::from("/");
                }
                left.extend(names_of(&target));
            }
            Ok(_) => {}
            Err(error) if is_missing(&error) => {
                // The kernel stops at a missing name; going back out of it here would skip the table.
                if left.iter().any(|name| name == "..") {
                    return Resolved::NotThere;
                }
                gone = true;
            }
            Err(_) => return Resolved::CantTell,
        }
    }
    Resolved::Found(done)
}

/// Whether a look says that there is nothing at the path.
pub(crate) fn is_missing(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    )
}

/// The names of a path, the last first, so that they can be taken off a stack. `.` and `/` are left out.
fn names_of(path: &Path) -> Vec<OsString> {
    path.components()
        .rev()
        .filter_map(|part| match part {
            Component::Normal(name) => Some(name.to_os_string()),
            Component::ParentDir => Some("..".into()),
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};

    use rustix::fs::{AtFlags, CWD, StatxFlags, statx};

    use super::*;
    use crate::mountinfo::{Mount, parse_mount_details};
    use crate::testing::TempDir;
    use crate::trash::BadTrash;

    /// A folder that stands for the top of a drive.
    struct Drive {
        temp: TempDir,
    }

    impl Drive {
        fn new() -> Self {
            Self {
                temp: TempDir::new("place"),
            }
        }

        fn root(&self) -> PathBuf {
            fs::canonicalize(self.temp.path()).unwrap()
        }

        fn path(&self, below: &str) -> PathBuf {
            self.root().join(below)
        }

        fn uid(&self) -> u32 {
            fs::metadata(self.temp.path()).unwrap().uid()
        }

        fn folder(&self, below: &str, mode: u32) {
            fs::create_dir_all(self.path(below)).unwrap();
            fs::set_permissions(self.path(below), fs::Permissions::from_mode(mode)).unwrap();
        }

        fn mount_id(&self) -> u64 {
            statx(CWD, self.root(), AtFlags::empty(), StatxFlags::MNT_ID)
                .unwrap()
                .stx_mnt_id
        }

        fn find(
            &self,
            home_trash: Option<&str>,
            uid: u32,
            make: bool,
        ) -> Result<Option<TrashDir>, Refusal> {
            let top: OwnedFd = fs::File::open(self.root()).unwrap().into();
            let point = self.root();
            find_trash(
                &Ground {
                    top: &top,
                    point: &point,
                    mount_id: self.mount_id(),
                    home_trash: home_trash.map(|below| self.path(below)),
                    uid,
                },
                make,
            )
            .map(Place::open)
        }

        fn made(&self, home_trash: Option<&str>) -> TrashDir {
            self.find(home_trash, self.uid(), true).unwrap().unwrap()
        }

        fn mode(&self, below: &str) -> u32 {
            fs::symlink_metadata(self.path(below)).unwrap().mode() & 0o7777
        }

        fn refused(&self, why: Why) {
            for make in [false, true] {
                let refusal = self.find(None, self.uid(), make).unwrap_err();
                assert_eq!(refusal.why, why, "make: {make}");
            }
        }

        fn names(&self) -> Vec<String> {
            let mut names: Vec<String> = fs::read_dir(self.root())
                .unwrap()
                .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            names.sort();
            names
        }

        fn own(&self) -> String {
            format!(".Trash-{}", self.uid())
        }
    }

    #[test]
    fn a_drive_trash_is_made_with_mode_700_when_none_is_there() {
        let drive = Drive::new();
        let own = drive.own();
        assert!(drive.find(None, drive.uid(), false).unwrap().is_none());
        assert_eq!(drive.names(), Vec::<String>::new(), "asking makes nothing");
        let made = drive.made(None);
        assert_eq!(made.path, drive.path(&own));
        assert_eq!(made.top, Some(drive.root()));
        for folder in ["", "/files", "/info"] {
            assert_eq!(drive.mode(&format!("{own}{folder}")), 0o700, "{folder}");
        }
        // The one made is found again.
        assert!(drive.find(None, drive.uid(), false).unwrap().is_some());
    }

    #[test]
    fn a_sticky_shared_trash_is_used() {
        let drive = Drive::new();
        drive.folder(".Trash", 0o1777);
        let made = drive.made(None);
        assert_eq!(made.path, drive.path(&format!(".Trash/{}", drive.uid())));
        assert_eq!(made.top, Some(drive.root()));
        assert_eq!(drive.names(), [".Trash"]);
    }

    #[test]
    fn a_shared_trash_that_fails_its_checks_is_not_used() {
        let not_sticky = Drive::new();
        not_sticky.folder(".Trash", 0o777);
        assert_eq!(
            not_sticky.made(None).path,
            not_sticky.path(&not_sticky.own())
        );

        let linked = Drive::new();
        linked.folder("elsewhere", 0o1777);
        symlink(linked.path("elsewhere"), linked.path(".Trash")).unwrap();
        assert_eq!(linked.made(None).path, linked.path(&linked.own()));
        assert_eq!(fs::read_dir(linked.path("elsewhere")).unwrap().count(), 0);

        // The person's own folder inside it is a link.
        let inside = Drive::new();
        inside.folder("elsewhere", 0o700);
        inside.folder(".Trash", 0o1777);
        symlink(
            inside.path("elsewhere"),
            inside.path(&format!(".Trash/{}", inside.uid())),
        )
        .unwrap();
        assert_eq!(inside.made(None).path, inside.path(&inside.own()));
        assert_eq!(fs::read_dir(inside.path("elsewhere")).unwrap().count(), 0);
    }

    #[test]
    fn a_bad_drive_trash_is_refused_and_never_replaced() {
        let link = Drive::new();
        link.folder("elsewhere", 0o700);
        symlink(link.path("elsewhere"), link.path(&link.own())).unwrap();
        link.refused(Why::BadTrash(BadTrash::IsALink));

        let file = Drive::new();
        fs::write(file.path(&file.own()), "").unwrap();
        file.refused(Why::BadTrash(BadTrash::NotAFolder));

        for part in ["", "/files", "/info"] {
            let open = Drive::new();
            open.folder(&open.own(), 0o700);
            open.folder(&format!("{}{part}", open.own()), 0o775);
            open.refused(Why::BadTrash(BadTrash::OthersCanWrite));

            if !part.is_empty() {
                let link = Drive::new();
                link.folder("elsewhere", 0o700);
                link.folder(&link.own(), 0o700);
                symlink(
                    link.path("elsewhere"),
                    link.path(&format!("{}{part}", link.own())),
                )
                .unwrap();
                link.refused(Why::BadTrash(BadTrash::IsALink));
            }
        }
    }

    #[test]
    fn a_trash_of_someone_else_is_refused() {
        let drive = Drive::new();
        let theirs = drive.uid() + 1;
        drive.folder(&format!(".Trash-{theirs}"), 0o700);
        let refusal = drive.find(None, theirs, true).unwrap_err();
        assert_eq!(refusal.why, Why::BadTrash(BadTrash::NotYours));
    }

    #[test]
    fn a_top_folder_the_person_may_not_write_to_has_no_trash() {
        if fs::metadata("/proc/self").unwrap().uid() == 0 {
            return;
        }
        let drive = Drive::new();
        drive.folder("", 0o500);
        drive.refused(Why::NoTrash);
        assert_eq!(drive.names(), Vec::<String>::new());
        drive.folder("", 0o700);
    }

    #[test]
    fn the_home_trash_is_used_on_its_mount_and_made_with_its_parents() {
        let drive = Drive::new();
        let trash = Some("u/.local/share/Trash");
        drive.folder("u", 0o755);
        assert!(drive.find(trash, drive.uid(), false).unwrap().is_none());
        assert_eq!(fs::read_dir(drive.path("u")).unwrap().count(), 0);
        let made = drive.made(trash);
        assert_eq!(made.path, drive.path("u/.local/share/Trash"));
        assert_eq!(made.top, None);
        assert_eq!(drive.mode("u/.local/share/Trash"), 0o700);
        assert_eq!(drive.mode("u/.local/share/Trash/files"), 0o700);
        assert_eq!(drive.names(), ["u"]);
    }

    #[test]
    fn the_home_trash_on_another_mount_is_not_used() {
        let drive = Drive::new();
        // /proc is a mount of its own wherever these tests run.
        let top: OwnedFd = fs::File::open(drive.root()).unwrap().into();
        let point = drive.root();
        let found = find_trash(
            &Ground {
                top: &top,
                point: &point,
                mount_id: drive.mount_id(),
                home_trash: Some("/proc/self/Trash".into()),
                uid: drive.uid(),
            },
            true,
        )
        .unwrap()
        .open()
        .unwrap();
        assert_eq!(found.path, drive.path(&drive.own()));
    }

    #[test]
    fn a_home_trash_that_fails_its_checks_is_refused_and_no_other_is_made() {
        let drive = Drive::new();
        drive.folder("elsewhere", 0o700);
        symlink(drive.path("elsewhere"), drive.path("Trash")).unwrap();
        let refusal = drive.find(Some("Trash"), drive.uid(), true).unwrap_err();
        assert_eq!(refusal.why, Why::BadTrash(BadTrash::IsALink));
        assert_eq!(drive.names(), ["Trash", "elsewhere"]);
    }

    fn table(network: &Path) -> Vec<MountDetails> {
        let mut table = parse_mount_details(b"1 0 8:2 / / rw - ext4 /dev/sda2 rw\n");
        table.push(MountDetails {
            mount: Mount {
                point: network.to_path_buf(),
                fstype: "nfs4".into(),
                source: "server:/share".into(),
            },
            id: 2,
            parent_id: 1,
            device: (0, 50),
            root: "/".into(),
        });
        table
    }

    #[test]
    fn resolving_follows_links_and_keeps_what_is_not_there() {
        let drive = Drive::new();
        drive.folder("real/deep", 0o755);
        symlink("real", drive.path("short")).unwrap();
        symlink(drive.path("short/deep"), drive.path("long")).unwrap();
        let table = table(&drive.path("net"));
        for (from, to) in [
            ("short/deep", "real/deep"),
            ("long", "real/deep"),
            ("long/none/more", "real/deep/none/more"),
        ] {
            let found = resolve(&table, &drive.path(from), &|_| true);
            assert_eq!(found, Resolved::Found(drive.path(to)), "{from}");
        }
    }

    #[test]
    fn resolving_passes_through_folders_of_an_in_memory_file_system() {
        let table = parse_mount_details(
            b"1 0 8:2 / / rw - ext4 /dev/sda2 rw\n2 1 0:30 / /run rw - tmpfs tmpfs rw\n",
        );
        let path = Path::new("/run/tidewise-no-such-folder/x");
        let found = resolve(&table, path, &|mount| mount.id == 1);
        assert_eq!(found, Resolved::Found(path.to_path_buf()));
    }

    #[test]
    fn a_way_back_out_of_a_missing_name_is_not_there() {
        let drive = Drive::new();
        symlink("nothing/../net/share", drive.path("link")).unwrap();
        let table = table(&drive.path("net"));
        let found = resolve(&table, &drive.path("link"), &|_| true);
        assert_eq!(found, Resolved::NotThere);
    }

    #[test]
    fn resolving_stops_before_a_network_mount() {
        let drive = Drive::new();
        drive.folder("net/share", 0o755);
        symlink(drive.path("net/share"), drive.path("link")).unwrap();
        let table = table(&drive.path("net"));
        for below in ["link", "net", "net/share"] {
            let found = resolve(&table, &drive.path(below), &|_| true);
            assert_eq!(found, Resolved::Elsewhere, "{below}");
        }
    }

    #[test]
    fn resolving_touches_only_the_mounts_it_is_allowed_to() {
        let drive = Drive::new();
        let table = table(&drive.path("net"));
        assert_eq!(
            resolve(&table, &drive.path("x"), &|_| false),
            Resolved::Elsewhere
        );
    }

    #[test]
    fn resolving_a_loop_ends() {
        let drive = Drive::new();
        symlink(drive.path("b"), drive.path("a")).unwrap();
        symlink(drive.path("a"), drive.path("b")).unwrap();
        let table = table(&drive.path("net"));
        let found = resolve(&table, &drive.path("a/x"), &|_| true);
        assert_eq!(found, Resolved::CantTell);
    }
}
