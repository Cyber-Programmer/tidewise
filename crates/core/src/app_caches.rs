//! The app caches the Cleaner shows: one row per top-level folder of the cache folder (decision 0022). Read-only.
//! Library code must not panic, so no indexing or `unwrap` outside the tests.

use std::ffi::OsString;
use std::fs;
use std::io;
use std::os::fd::AsFd;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rustix::fs::CWD;

use crate::cache_home::CacheHome;
use crate::cache_tiers::{Tier, Why, tier_of};
use crate::delete::{self, Deleted, Stamp, delete_entry, is_plain_name, open_own_folder};
use crate::in_use::folders_in_use;
use crate::processes::read_processes;
use crate::walk::{Counted, Limits, Measured, Place, measure};

/// Why the cache folder is not looked into.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheHomeRefusal {
    IsALink,
    NotAFolder,
    NotYours,
    /// Group or others may write to it, so nothing in it is deleted.
    OthersCanWrite,
    /// No longer the folder that was scanned.
    Changed,
    /// It is, holds or is inside a folder of the person's own files or settings.
    HoldsYourFiles,
    /// `/proc` could not be listed, so what is in use can't be told.
    ProcessesUnknown,
    Unreadable(io::ErrorKind),
}

/// One top-level folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppCache {
    pub name: OsString,
    /// Its device and inode when scanned: deleting takes only that folder. Its times change while apps run.
    pub identity: (u64, u64),
    pub tier: Tier,
    pub why: Why,
    pub measured: Measured,
    /// Group or others may write to it: it is not entered, so it cannot be deleted.
    pub others_can_write: bool,
    /// Names of the processes using it.
    pub in_use: Vec<String>,
}

impl AppCache {
    /// Whether it is offered for cleaning at all.
    pub fn offered(&self) -> bool {
        self.tier != Tier::Sensitive
    }

    /// Its size for the screen: "at least" when a limit stopped the walk.
    pub fn size(&self) -> Counted {
        let bytes = self.measured.disk_bytes;
        match self.measured.partial {
            None => Counted::Whole(bytes),
            Some(_) => Counted::AtLeast(bytes),
        }
    }

    /// Whether the person may tick it: offered and nothing using it. A partly measured folder too: the limits
    /// protect the scan, and deleting checks every entry itself.
    pub fn can_tick(&self) -> bool {
        self.offered() && self.in_use.is_empty() && !self.others_can_write
    }

    /// Whether it starts ticked: it rebuilds itself, may be ticked, and the person has seen its whole size.
    pub fn ticked_by_default(&self) -> bool {
        self.tier == Tier::Rebuilds && self.measured.partial.is_none() && self.can_tick()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AppCaches {
    /// The folder that was read, as the kernel writes it.
    pub folder: PathBuf,
    /// Its device and inode, so that deleting can tell it is still the folder that was read.
    pub identity: (u64, u64),
    /// By name.
    pub rows: Vec<AppCache>,
    /// Left out: files directly in the folder, and links there.
    pub loose_files: u64,
    /// The space those loose files take.
    pub loose_bytes: u64,
    pub links: u64,
    /// See `Processes`: only `own_unreadable` is ever shown.
    pub other_users_or_setuid: u64,
    pub own_unreadable: u64,
}

/// Reads `cache_home`. Who is using what is asked first, so call it again right before deleting.
pub fn scan(
    cache_home: &CacheHome,
    proc_root: &Path,
    uid: u32,
    limits: &Limits,
    elapsed: &dyn Fn() -> Duration,
) -> Result<AppCaches, CacheHomeRefusal> {
    let unreadable = |error: io::Error| CacheHomeRefusal::Unreadable(error.kind());
    // Without its trailing slash: `lstat` of `link/` looks at what the link points at.
    let kept = cache_home;
    let cache_home: PathBuf = cache_home.path.components().collect();
    let metadata = fs::symlink_metadata(&cache_home).map_err(unreadable)?;
    if metadata.is_symlink() {
        return Err(CacheHomeRefusal::IsALink);
    }
    if !metadata.is_dir() {
        return Err(CacheHomeRefusal::NotAFolder);
    }
    // The kernel writes paths without links, so a linked parent (`/home`) must be resolved to match them.
    let folder = fs::canonicalize(&cache_home).map_err(unreadable)?;
    if kept.holds_your_files(&folder) {
        return Err(CacheHomeRefusal::HoldsYourFiles);
    }
    if metadata.uid() != uid {
        return Err(CacheHomeRefusal::NotYours);
    }
    if metadata.mode() & 0o022 != 0 {
        return Err(CacheHomeRefusal::OthersCanWrite);
    }
    let place = Place {
        device: metadata.dev(),
        owner: uid,
    };

    let processes =
        read_processes(proc_root, uid).map_err(|_| CacheHomeRefusal::ProcessesUnknown)?;
    let used = folders_in_use(&folder, &processes.views);
    let mut caches = AppCaches {
        identity: (metadata.dev(), metadata.ino()),
        other_users_or_setuid: processes.other_users_or_setuid,
        own_unreadable: processes.own_unreadable,
        ..AppCaches::default()
    };

    let mut folders = Vec::new();
    for entry in fs::read_dir(&folder).map_err(unreadable)? {
        let entry = entry.map_err(unreadable)?;
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            folders.push(entry.file_name());
        } else if kind.is_symlink() {
            caches.links += 1;
        } else {
            caches.loose_files += 1;
            // Its blocks, as `du` counts. One that went away meanwhile counts as nothing.
            caches.loose_bytes += entry
                .metadata()
                .map_or(0, |found| found.blocks().saturating_mul(512));
        }
    }
    // By name, so that which rows a time limit cuts short does not depend on the file system's order.
    folders.sort();
    for name in folders {
        // Gone since the listing: there is nothing to offer.
        let Ok(found) = fs::symlink_metadata(folder.join(&name)) else {
            continue;
        };
        let (tier, why) = name
            .to_str()
            .map_or((Tier::Unknown, Why::NotKnown), tier_of);
        caches.rows.push(AppCache {
            measured: measure(&folder.join(&name), place, limits, elapsed),
            in_use: used
                .get(&name)
                .map(|names| names.iter().cloned().collect())
                .unwrap_or_default(),
            identity: (found.dev(), found.ino()),
            others_can_write: found.mode() & delete::OTHERS_CAN_WRITE != 0,
            name,
            tier,
            why,
        });
    }
    caches.folder = folder;
    Ok(caches)
}

/// What happened to one ticked folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheDeleted {
    pub name: OsString,
    /// The processes found using it right before: it was then left alone.
    pub in_use: Vec<String>,
    pub deleted: Deleted,
}

/// Where a deletion of several folders is: the folder's place in the list, and the files removed so far in all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CacheProgress {
    pub folder: usize,
    pub files: u64,
}

/// Deletes the named top-level folders of the scanned cache folder, one at a time, each only if it is a folder the
/// screen offers and nothing uses it at that moment.
pub fn delete_caches(
    caches: &AppCaches,
    names: &[OsString],
    proc_root: &Path,
    uid: u32,
    progress: &mut dyn FnMut(CacheProgress),
) -> Result<Vec<CacheDeleted>, CacheHomeRefusal> {
    let (home, stat) = open_own_folder(CWD, &caches.folder, uid).map_err(|why| match why {
        delete::Why::OtherOwner => CacheHomeRefusal::NotYours,
        delete::Why::OthersCanWrite => CacheHomeRefusal::OthersCanWrite,
        delete::Why::Failed(kind) => CacheHomeRefusal::Unreadable(kind),
        _ => CacheHomeRefusal::Changed,
    })?;
    if (stat.st_dev, stat.st_ino) != caches.identity {
        return Err(CacheHomeRefusal::Changed);
    }
    let place = Place {
        device: stat.st_dev,
        owner: uid,
    };
    // Before anything goes; asked again, per folder, below.
    read_processes(proc_root, uid).map_err(|_| CacheHomeRefusal::ProcessesUnknown)?;

    let mut files = 0;
    let mut done = Vec::new();
    for (folder, name) in names.iter().enumerate() {
        let mut in_use = Vec::new();
        let row = caches
            .rows
            .iter()
            .find(|row| row.name == *name && row.offered());
        let deleted = if !is_plain_name(name) {
            Deleted::refused(name.into(), delete::Why::BadName)
        } else if let Some(row) = row {
            let seen = Stamp {
                device: row.identity.0,
                inode: row.identity.1,
                changed: None,
            };
            // Asked again for each folder: an app may have been started since the screen was filled.
            match read_processes(proc_root, uid) {
                Err(error) => Deleted::refused(name.into(), delete::Why::Failed(error.kind())),
                Ok(processes) => {
                    let used = folders_in_use(&caches.folder, &processes.views);
                    match used.get(name) {
                        Some(users) => {
                            in_use = users.iter().cloned().collect();
                            Deleted::default()
                        }
                        None => delete_entry(home.as_fd(), name, place, Some(seen), &mut || {
                            files += 1;
                            progress(CacheProgress { folder, files });
                        }),
                    }
                }
            }
        } else {
            Deleted::refused(name.into(), delete::Why::NotOffered)
        };
        done.push(CacheDeleted {
            name: name.clone(),
            in_use,
            deleted,
        });
    }
    Ok(done)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::{PermissionsExt, symlink};

    use super::*;
    use crate::testing::TempDir;
    use crate::walk::Limit;

    /// A cache folder and an empty `/proc`.
    struct Home {
        home: TempDir,
        proc_root: TempDir,
    }

    impl Home {
        fn new() -> Self {
            let home = TempDir::new("home");
            fs::create_dir(home.path().join(".cache")).unwrap();
            Self {
                home,
                proc_root: TempDir::new("proc"),
            }
        }

        fn cache(&self) -> PathBuf {
            self.home.path().join(".cache")
        }

        fn uid(&self) -> u32 {
            fs::metadata(self.home.path()).unwrap().uid()
        }

        fn cache_home(&self, cache: &Path) -> CacheHome {
            let home = Some(self.home.path().as_os_str());
            CacheHome::new(Some(cache.as_os_str()), None, None, home).unwrap()
        }

        fn scan(&self, cache_home: &Path) -> Result<AppCaches, CacheHomeRefusal> {
            scan(
                &self.cache_home(cache_home),
                self.proc_root.path(),
                self.uid(),
                &Limits::default(),
                &|| Duration::ZERO,
            )
        }

        fn working_in(&self, pid: &str, name: &str, folder: &Path) {
            let process = self.proc_root.path().join(pid);
            fs::create_dir_all(process.join("fd")).unwrap();
            let uid = self.uid();
            fs::write(
                process.join("status"),
                format!("Uid:\t{uid}\t{uid}\t{uid}\t{uid}\n"),
            )
            .unwrap();
            fs::write(process.join("comm"), name).unwrap();
            symlink(folder, process.join("cwd")).unwrap();
        }
    }

    fn row<'a>(caches: &'a AppCaches, name: &str) -> &'a AppCache {
        caches.rows.iter().find(|row| row.name == name).unwrap()
    }

    /// Read-only, on this machine's own `~/.cache`: counts only, no folder names beyond the tier list's.
    #[test]
    #[ignore = "reads the real ~/.cache; run with: cargo test -p tidewise-core real_home -- --ignored --nocapture"]
    fn real_home_cache_is_scanned() {
        let folder = CacheHome::new(
            std::env::var_os("XDG_CACHE_HOME").as_deref(),
            std::env::var_os("XDG_DATA_HOME").as_deref(),
            std::env::var_os("XDG_CONFIG_HOME").as_deref(),
            std::env::var_os("HOME").as_deref(),
        )
        .unwrap();
        let uid = crate::processes::own_uid(Path::new("/proc")).unwrap();
        let started = std::time::Instant::now();
        let caches = scan(
            &folder,
            Path::new("/proc"),
            uid,
            &Limits::default(),
            &|| started.elapsed(),
        )
        .unwrap();
        let sum = |count: fn(&AppCache) -> u64| caches.rows.iter().map(count).sum::<u64>();
        println!(
            "scanned in {:?}: {} folders",
            started.elapsed(),
            caches.rows.len()
        );
        println!(
            "files {}, on disk {} MB, apparent {} MB",
            sum(|row| row.measured.files),
            sum(|row| row.measured.disk_bytes) / 1_000_000,
            sum(|row| row.measured.bytes) / 1_000_000,
        );
        println!(
            "partial {}, in use {}, links {}, other device {}, other owner {}, unreadable {}",
            caches
                .rows
                .iter()
                .filter(|row| row.measured.partial.is_some())
                .count(),
            caches
                .rows
                .iter()
                .filter(|row| !row.in_use.is_empty())
                .count(),
            sum(|row| row.measured.links),
            sum(|row| row.measured.other_device),
            sum(|row| row.measured.other_owner),
            sum(|row| row.measured.unreadable),
        );
        println!(
            "loose files {}, top links {}, processes of others {}, own closed {}",
            caches.loose_files, caches.links, caches.other_users_or_setuid, caches.own_unreadable
        );
    }

    #[test]
    fn each_top_level_folder_is_a_row_and_loose_things_are_left_out() {
        let home = Home::new();
        let cache = home.cache();
        for folder in ["thumbnails", "yay", "Proton", "something"] {
            fs::create_dir(cache.join(folder)).unwrap();
            fs::write(cache.join(folder).join("f"), vec![0; 10]).unwrap();
        }
        fs::write(cache.join("loose.kcache"), b"x").unwrap();
        symlink("/usr", cache.join("a-link")).unwrap();

        let caches = home.scan(&cache).unwrap();
        let names: Vec<_> = caches.rows.iter().map(|row| row.name.clone()).collect();
        assert_eq!(names, ["Proton", "something", "thumbnails", "yay"]);
        assert_eq!((caches.loose_files, caches.links), (1, 1));
        assert!(caches.loose_bytes > 0, "{}", caches.loose_bytes);
        let flags = |name: &str| {
            let row = row(&caches, name);
            (
                row.tier,
                row.offered(),
                row.can_tick(),
                row.ticked_by_default(),
            )
        };
        assert_eq!(flags("thumbnails"), (Tier::Rebuilds, true, true, true));
        assert_eq!(flags("yay"), (Tier::Costly, true, true, false));
        assert_eq!(flags("something"), (Tier::Unknown, true, true, false));
        assert_eq!(flags("Proton"), (Tier::Sensitive, false, false, false));
        assert_eq!(row(&caches, "yay").measured.bytes, 10);
    }

    #[test]
    fn a_folder_in_use_is_shown_and_cannot_be_ticked() {
        let home = Home::new();
        let cache = fs::canonicalize(home.cache()).unwrap();
        fs::create_dir(cache.join("mozilla")).unwrap();
        home.working_in("5", "browser", &cache.join("mozilla"));

        let caches = home.scan(&cache).unwrap();
        let row = row(&caches, "mozilla");
        assert_eq!(row.in_use, ["browser"]);
        assert!(row.offered() && !row.can_tick() && !row.ticked_by_default());
    }

    #[test]
    fn use_is_found_when_a_parent_of_the_cache_is_a_link() {
        let home = Home::new();
        let real = fs::canonicalize(home.cache()).unwrap();
        fs::create_dir(real.join("app")).unwrap();
        home.working_in("5", "p", &real.join("app"));
        let holder = TempDir::new("holder");
        symlink(home.home.path(), holder.path().join("home")).unwrap();

        let caches = home.scan(&holder.path().join("home/.cache")).unwrap();
        assert_eq!(caches.folder, real);
        assert_eq!(row(&caches, "app").in_use, ["p"]);
    }

    #[test]
    fn a_partly_measured_folder_starts_unticked_and_can_be_ticked() {
        let home = Home::new();
        let cache = home.cache();
        fs::create_dir(cache.join("thumbnails")).unwrap();
        for number in 0..5 {
            fs::write(cache.join("thumbnails").join(number.to_string()), b"x").unwrap();
        }
        let limits = Limits {
            entries: 2,
            ..Limits::default()
        };
        let caches = scan(
            &home.cache_home(&cache),
            home.proc_root.path(),
            home.uid(),
            &limits,
            &|| Duration::ZERO,
        )
        .unwrap();
        let row = row(&caches, "thumbnails");
        assert_eq!(row.measured.partial, Some(Limit::Entries));
        assert!(row.offered() && row.can_tick() && !row.ticked_by_default());
        assert_eq!(row.size(), Counted::AtLeast(row.measured.disk_bytes));
    }

    #[test]
    fn the_size_is_the_space_on_disk_and_a_sum_with_a_partial_one_is_at_least() {
        let home = Home::new();
        let cache = home.cache();
        fs::create_dir(cache.join("yay")).unwrap();
        fs::write(cache.join("yay/f"), vec![0; 10]).unwrap();
        let caches = home.scan(&cache).unwrap();
        let row = row(&caches, "yay");
        assert_eq!(row.size(), Counted::Whole(row.measured.disk_bytes));
        assert_eq!(
            Counted::total([Counted::Whole(1), Counted::Whole(2)]),
            Counted::Whole(3)
        );
        assert_eq!(
            Counted::total([Counted::Whole(1), Counted::AtLeast(2), Counted::Whole(4)]),
            Counted::AtLeast(7)
        );
        assert_eq!(Counted::total([]), Counted::Whole(0));
    }

    #[test]
    fn a_cache_folder_that_is_a_link_or_no_folder_is_refused() {
        let home = Home::new();
        let link = home.home.path().join("linked");
        symlink(home.cache(), &link).unwrap();
        assert_eq!(home.scan(&link), Err(CacheHomeRefusal::IsALink));
        let slashed = PathBuf::from(format!("{}/", link.display()));
        assert_eq!(home.scan(&slashed), Err(CacheHomeRefusal::IsALink));
        let file = home.home.path().join("file");
        fs::write(&file, b"").unwrap();
        assert_eq!(home.scan(&file), Err(CacheHomeRefusal::NotAFolder));
        assert_eq!(
            home.scan(&home.home.path().join("missing")),
            Err(CacheHomeRefusal::Unreadable(io::ErrorKind::NotFound))
        );
    }

    #[test]
    fn a_cache_folder_of_another_user_is_refused() {
        let home = Home::new();
        let other = home.uid() + 1;
        let result = scan(
            &home.cache_home(&home.cache()),
            home.proc_root.path(),
            other,
            &Limits::default(),
            &|| Duration::ZERO,
        );
        assert_eq!(result, Err(CacheHomeRefusal::NotYours));
    }

    fn delete(home: &Home, caches: &AppCaches, names: &[&str]) -> Vec<CacheDeleted> {
        let names: Vec<OsString> = names.iter().map(OsString::from).collect();
        delete_caches(
            caches,
            &names,
            home.proc_root.path(),
            home.uid(),
            &mut |_| {},
        )
        .unwrap()
    }

    fn put(home: &Home, below: &str) {
        let path = home.cache().join(below);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, below).unwrap();
    }

    #[test]
    fn the_named_folders_are_deleted_and_the_others_stay() {
        let home = Home::new();
        put(&home, "thumbnails/a");
        put(&home, "mozilla/deep/b");
        put(&home, "yay/c");
        put(&home, "loose");
        let caches = home.scan(&home.cache()).unwrap();
        let names: Vec<OsString> = ["mozilla", "thumbnails"].map(OsString::from).into();
        let mut progress = Vec::new();
        let done = delete_caches(
            &caches,
            &names,
            home.proc_root.path(),
            home.uid(),
            &mut |at| {
                progress.push((at.folder, at.files));
            },
        )
        .unwrap();
        assert!(!home.cache().join("mozilla").exists());
        assert!(!home.cache().join("thumbnails").exists());
        assert!(home.cache().join("yay/c").exists() && home.cache().join("loose").exists());
        assert!(
            done.iter()
                .all(|one| one.deleted.whole() && one.in_use.is_empty())
        );
        assert_eq!(progress, [(0, 1), (1, 2)]);
    }

    /// The scan is asked again right before each folder, not only when the screen was filled.
    #[test]
    fn a_folder_taken_into_use_after_the_scan_is_left() {
        let home = Home::new();
        put(&home, "mozilla/a");
        put(&home, "thumbnails/b");
        let caches = home.scan(&home.cache()).unwrap();
        home.working_in("7", "firefox", &caches.folder.join("mozilla"));
        let done = delete(&home, &caches, &["mozilla", "thumbnails"]);
        assert_eq!(done[0].in_use, ["firefox"]);
        assert_eq!(done[0].deleted, Deleted::default());
        assert!(home.cache().join("mozilla/a").exists());
        assert!(!home.cache().join("thumbnails").exists());
    }

    #[test]
    fn what_the_screen_does_not_offer_is_not_deleted() {
        let home = Home::new();
        put(&home, "Proton/keys");
        put(&home, "loose");
        put(&home, "thumbnails/a");
        let caches = home.scan(&home.cache()).unwrap();
        put(&home, "later/b");
        let done = delete(&home, &caches, &["Proton", "loose", "later", "..", ""]);
        let why: Vec<Option<delete::Why>> = done
            .iter()
            .map(|one| one.deleted.left.first().map(|left| left.why))
            .collect();
        assert_eq!(
            why,
            [
                Some(delete::Why::NotOffered),
                Some(delete::Why::NotOffered),
                Some(delete::Why::NotOffered),
                Some(delete::Why::BadName),
                Some(delete::Why::BadName),
            ]
        );
        assert!(home.cache().join("Proton/keys").exists());
        assert!(home.cache().join("later/b").exists());
        assert!(home.cache().join("thumbnails/a").exists());
    }

    #[test]
    fn a_row_that_became_a_file_or_a_link_is_left() {
        let home = Home::new();
        put(&home, "mozilla/a");
        put(&home, "thumbnails/b");
        let caches = home.scan(&home.cache()).unwrap();
        move_to(home.cache().join("mozilla"), home.home.path().join("aside"));
        fs::write(home.cache().join("mozilla"), "now a file").unwrap();
        move_to(
            home.cache().join("thumbnails"),
            home.home.path().join("aside2"),
        );
        symlink(
            home.home.path().join("aside2"),
            home.cache().join("thumbnails"),
        )
        .unwrap();
        let done = delete(&home, &caches, &["mozilla", "thumbnails"]);
        assert_eq!(done.len(), 2);
        for one in &done {
            assert_eq!(
                one.deleted.left[0].why,
                delete::Why::Changed,
                "{:?}",
                one.name
            );
        }
        assert!(home.cache().join("mozilla").exists());
        assert!(home.home.path().join("aside2/b").exists());
    }

    #[test]
    fn another_folder_in_the_cache_folders_place_refuses_everything() {
        let home = Home::new();
        put(&home, "thumbnails/a");
        let caches = home.scan(&home.cache()).unwrap();
        move_to(home.cache(), home.home.path().join("old"));
        put(&home, "thumbnails/new");
        let names = [OsString::from("thumbnails")];
        let done = delete_caches(
            &caches,
            &names,
            home.proc_root.path(),
            home.uid(),
            &mut |_| {},
        );
        assert_eq!(done, Err(CacheHomeRefusal::Changed));
        assert!(home.cache().join("thumbnails/new").exists());
    }

    #[test]
    fn a_cache_folder_others_can_write_to_is_refused_by_the_scan_and_the_deletion() {
        let home = Home::new();
        put(&home, "thumbnails/a");
        let caches = home.scan(&home.cache()).unwrap();
        fs::set_permissions(home.cache(), fs::Permissions::from_mode(0o777)).unwrap();
        let names = [OsString::from("thumbnails")];
        let done = delete_caches(
            &caches,
            &names,
            home.proc_root.path(),
            home.uid(),
            &mut |_| {},
        );
        assert_eq!(done, Err(CacheHomeRefusal::OthersCanWrite));
        assert_eq!(
            home.scan(&home.cache()),
            Err(CacheHomeRefusal::OthersCanWrite)
        );
        assert!(home.cache().join("thumbnails/a").exists());
    }

    /// The real `/proc`: an open file of this process, another's working folder and a program that runs from the cache.
    #[test]
    #[expect(
        clippy::disallowed_methods,
        reason = "a test starts copies of sleep to hold folders of its own temporary cache in use"
    )]
    fn real_processes_hold_their_folders() {
        use std::process::Command;
        let home = Home::new();
        put(&home, "open/file");
        put(&home, "cwd/file");
        put(&home, "exe/file");
        put(&home, "free/file");
        let program = home.cache().join("exe/sleep");
        fs::copy("/usr/bin/sleep", &program).unwrap();
        let _open = fs::File::open(home.cache().join("open/file")).unwrap();
        let mut working = Command::new("/usr/bin/sleep")
            .arg("30")
            .current_dir(home.cache().join("cwd"))
            .spawn()
            .unwrap();
        let mut running = Command::new(&program).arg("30").spawn().unwrap();

        let proc_root = Path::new("/proc");
        let caches = scan(
            &home.cache_home(&home.cache()),
            proc_root,
            home.uid(),
            &Limits::default(),
            &|| Duration::ZERO,
        )
        .unwrap();
        let names: Vec<OsString> = ["cwd", "exe", "free", "open"].map(OsString::from).into();
        let done = delete_caches(&caches, &names, proc_root, home.uid(), &mut |_| {});
        for child in [&mut working, &mut running] {
            child.kill().unwrap();
            child.wait().unwrap();
        }
        let done = done.unwrap();
        assert!(!done[0].in_use.is_empty() && !done[1].in_use.is_empty());
        assert!(!done[3].in_use.is_empty());
        assert!(done[2].in_use.is_empty());
        for kept in ["cwd/file", "exe/file", "open/file"] {
            assert!(home.cache().join(kept).exists(), "{kept}");
        }
        assert!(!home.cache().join("free").exists());
    }

    #[expect(
        clippy::disallowed_methods,
        reason = "the tests swap entries of their own temporary folders after a scan"
    )]
    fn move_to(from: PathBuf, to: PathBuf) {
        fs::rename(from, to).unwrap();
    }

    #[test]
    #[expect(
        clippy::disallowed_methods,
        reason = "the test moves a folder of its own temporary cache"
    )]
    fn another_folder_under_a_scanned_name_is_left() {
        let home = Home::new();
        fs::create_dir(home.cache().join("app")).unwrap();
        let caches = home.scan(&home.cache()).unwrap();
        // Kept under another name, so its inode is not handed out again.
        fs::rename(home.cache().join("app"), home.cache().join("aside")).unwrap();
        fs::create_dir(home.cache().join("app")).unwrap();
        fs::write(home.cache().join("app/new"), "new").unwrap();
        let done = delete_caches(
            &caches,
            &["app".into()],
            home.proc_root.path(),
            home.uid(),
            &mut |_| {},
        )
        .unwrap();
        assert_eq!(done[0].deleted.left[0].why, delete::Why::Changed);
        assert!(home.cache().join("app/new").exists());
    }

    #[test]
    fn a_scanned_folder_whose_contents_changed_is_still_deleted() {
        let home = Home::new();
        fs::create_dir(home.cache().join("app")).unwrap();
        let caches = home.scan(&home.cache()).unwrap();
        std::thread::sleep(Duration::from_millis(30));
        fs::write(home.cache().join("app/written-since"), "x").unwrap();
        let done = delete_caches(
            &caches,
            &["app".into()],
            home.proc_root.path(),
            home.uid(),
            &mut |_| {},
        )
        .unwrap();
        assert!(done[0].deleted.whole());
        assert!(!home.cache().join("app").exists());
    }

    /// Scans `cache` for a person whose home is this one, with data and settings folders of their own.
    fn scan_for(
        home: &Home,
        cache: &Path,
        data: Option<&Path>,
        config: Option<&Path>,
    ) -> Result<AppCaches, CacheHomeRefusal> {
        let of = CacheHome::new(
            Some(cache.as_os_str()),
            data.map(Path::as_os_str),
            config.map(Path::as_os_str),
            Some(home.home.path().as_os_str()),
        )
        .unwrap();
        scan(
            &of,
            home.proc_root.path(),
            home.uid(),
            &Limits::default(),
            &|| Duration::ZERO,
        )
    }

    #[test]
    fn a_cache_folder_that_holds_your_files_is_refused() {
        let home = Home::new();
        let at = |below: &str| home.home.path().join(below);
        let elsewhere = TempDir::new("elsewhere");
        for folder in [".config/app", ".local/share/app", "Documents"] {
            fs::create_dir_all(at(folder)).unwrap();
        }
        fs::create_dir_all(elsewhere.path().join("data/inside")).unwrap();
        fs::create_dir_all(elsewhere.path().join("config")).unwrap();
        symlink(at(".config"), elsewhere.path().join("linked")).unwrap();
        let data = elsewhere.path().join("data");
        let config = elsewhere.path().join("config");
        let above = home.home.path().parent().unwrap().to_path_buf();
        for cache in [
            PathBuf::from("/"),
            above,
            home.home.path().to_path_buf(),
            at("."),
            at(".config"),
            at(".config/app"),
            at(".local"),
            at(".local/share"),
            at(".local/share/app"),
            data.clone(),
            data.join("inside"),
            config.clone(),
            elsewhere.path().to_path_buf(),
            elsewhere.path().join("linked/app"),
        ] {
            let found = scan_for(&home, &cache, Some(&data), Some(&config));
            assert_eq!(
                found.err(),
                Some(CacheHomeRefusal::HoldsYourFiles),
                "{}",
                cache.display()
            );
        }
    }

    #[test]
    fn a_cache_folder_of_its_own_elsewhere_is_allowed() {
        let home = Home::new();
        let drive = TempDir::new("drive");
        fs::create_dir(drive.path().join("cache")).unwrap();
        for cache in [drive.path().join("cache"), home.cache()] {
            assert!(scan_for(&home, &cache, None, None).is_ok());
        }
    }

    #[test]
    fn a_folder_that_others_can_write_to_cannot_be_ticked() {
        let home = Home::new();
        let folder = home.cache().join("thumbnails");
        fs::create_dir(&folder).unwrap();
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o775)).unwrap();
        let caches = home.scan(&home.cache()).unwrap();
        let row = row(&caches, "thumbnails");
        assert!(row.others_can_write);
        assert!(!row.can_tick() && !row.ticked_by_default());
    }

    #[test]
    fn without_a_process_list_nothing_is_scanned_or_deleted() {
        let home = Home::new();
        fs::create_dir(home.cache().join("app")).unwrap();
        let cache = home.cache_home(&home.cache());
        let missing = home.proc_root.path().join("missing");
        let limits = Limits::default();
        let refused = scan(&cache, &missing, home.uid(), &limits, &|| Duration::ZERO);
        assert_eq!(refused, Err(CacheHomeRefusal::ProcessesUnknown));

        let caches = home.scan(&home.cache()).unwrap();
        let done = delete_caches(&caches, &["app".into()], &missing, home.uid(), &mut |_| {});
        assert_eq!(done, Err(CacheHomeRefusal::ProcessesUnknown));
        assert!(home.cache().join("app").exists());
    }
}
