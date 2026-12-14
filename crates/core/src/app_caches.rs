//! The app caches the Cleaner shows: one row per top-level folder of the cache folder (decision 0022). Read-only.
//! Library code must not panic, so no indexing or `unwrap` outside the tests.

use std::ffi::OsString;
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::cache_tiers::{Tier, Why, tier_of};
use crate::in_use::folders_in_use;
use crate::processes::read_processes;
use crate::walk::{Counted, Limits, Measured, Place, measure};

/// Why the cache folder is not looked into.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheHomeRefusal {
    IsALink,
    NotAFolder,
    NotYours,
    Unreadable(io::ErrorKind),
}

/// One top-level folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppCache {
    pub name: OsString,
    pub tier: Tier,
    pub why: Why,
    pub measured: Measured,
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
        self.offered() && self.in_use.is_empty()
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
    /// By name.
    pub rows: Vec<AppCache>,
    /// Left out: files directly in the folder, and links there.
    pub loose_files: u64,
    pub links: u64,
    /// See `Processes`: only `own_unreadable` is ever shown.
    pub other_users_or_setuid: u64,
    pub own_unreadable: u64,
}

/// Reads `cache_home`. Who is using what is asked first, so call it again right before deleting.
pub fn scan(
    cache_home: &Path,
    proc_root: &Path,
    uid: u32,
    limits: &Limits,
    elapsed: &dyn Fn() -> Duration,
) -> Result<AppCaches, CacheHomeRefusal> {
    let unreadable = |error: io::Error| CacheHomeRefusal::Unreadable(error.kind());
    // Without its trailing slash: `lstat` of `link/` looks at what the link points at.
    let cache_home: PathBuf = cache_home.components().collect();
    let metadata = fs::symlink_metadata(&cache_home).map_err(unreadable)?;
    if metadata.is_symlink() {
        return Err(CacheHomeRefusal::IsALink);
    }
    if !metadata.is_dir() {
        return Err(CacheHomeRefusal::NotAFolder);
    }
    if metadata.uid() != uid {
        return Err(CacheHomeRefusal::NotYours);
    }
    let place = Place {
        device: metadata.dev(),
        owner: uid,
    };
    // The kernel writes paths without links, so a linked parent (`/home`) must be resolved to match them.
    let folder = fs::canonicalize(&cache_home).map_err(unreadable)?;

    let processes = read_processes(proc_root, uid);
    let used = folders_in_use(&folder, &processes.views);
    let mut caches = AppCaches {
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
        }
    }
    // By name, so that which rows a time limit cuts short does not depend on the file system's order.
    folders.sort();
    for name in folders {
        let (tier, why) = name
            .to_str()
            .map_or((Tier::Unknown, Why::NotKnown), tier_of);
        caches.rows.push(AppCache {
            measured: measure(&folder.join(&name), place, limits, elapsed),
            in_use: used
                .get(&name)
                .map(|names| names.iter().cloned().collect())
                .unwrap_or_default(),
            name,
            tier,
            why,
        });
    }
    caches.folder = folder;
    Ok(caches)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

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

        fn scan(&self, cache_home: &Path) -> Result<AppCaches, CacheHomeRefusal> {
            scan(
                cache_home,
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
        let folder = crate::cache_home::cache_home(
            std::env::var_os("XDG_CACHE_HOME").as_deref(),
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
        let caches = scan(&cache, home.proc_root.path(), home.uid(), &limits, &|| {
            Duration::ZERO
        })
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
            &home.cache(),
            home.proc_root.path(),
            other,
            &Limits::default(),
            &|| Duration::ZERO,
        );
        assert_eq!(result, Err(CacheHomeRefusal::NotYours));
    }
}
