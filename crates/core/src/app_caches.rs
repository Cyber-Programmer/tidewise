//! The app caches the Cleaner shows: one row per top-level folder of the cache folder (decision 0022). Read-only.
//! Library code must not panic, so no indexing or `unwrap` outside the tests.

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::cache_tiers::{Tier, Why};
use crate::walk::{Limits, Measured};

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
        false
    }

    /// Whether the person may tick it: offered, nothing using it, and measured completely.
    pub fn can_tick(&self) -> bool {
        false
    }

    /// Whether it starts ticked.
    pub fn ticked_by_default(&self) -> bool {
        false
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
    pub unreadable_processes: u64,
}

/// Reads `cache_home`. Who is using what is asked first, so call it again right before deleting.
pub fn scan(
    _cache_home: &Path,
    _proc_root: &Path,
    _uid: u32,
    _limits: &Limits,
    _elapsed: &dyn Fn() -> Duration,
) -> Result<AppCaches, CacheHomeRefusal> {
    Ok(AppCaches::default())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::{MetadataExt, symlink};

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
    fn a_partly_measured_folder_is_never_ticked() {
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
        assert!(row.offered() && !row.can_tick() && !row.ticked_by_default());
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
