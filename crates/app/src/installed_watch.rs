//! Has what is installed changed since a screen last read it? (WBS 6.31)
//!
//! A worker takes the stamp of pacman's local database just before it reads the installed packages. Later, when the
//! user looks at that screen again, one `stat` says whether reading them again is worth it. No timer, no polling.

use std::path::PathBuf;

use tidewise_pacman::{DbStamp, db_stamp, local_db_dir};

/// The local database folder and its stamp, taken before a read.
pub type Stamped = (PathBuf, DbStamp);

/// For a worker thread, before it asks pacman what is installed, so a change during the read is seen next time.
/// `None`: pacman did not say where its database is (then the read itself fails too, and says why).
pub fn stamp_before_reading() -> Option<Stamped> {
    let dir = local_db_dir().ok()?;
    let stamp = db_stamp(&dir);
    Some((dir, stamp))
}

/// What one screen's list of installed packages was read from.
#[derive(Debug, Default)]
pub struct InstalledWatch {
    read: Option<Stamped>,
}

impl InstalledWatch {
    /// The list on screen is now the one read after this stamp.
    pub fn recorded(&mut self, stamped: Option<Stamped>) {
        self.read = stamped;
    }

    /// Calls `reread` only if pacman's local database changed since the recorded read.
    pub fn if_changed(&self, reread: impl FnOnce()) {
        if let Some((dir, stamp)) = &self.read
            && db_stamp(dir) != *stamp
        {
            reread();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TempDir;
    use std::fs::File;
    use std::path::Path;
    use std::time::{Duration, SystemTime};

    fn set_modified(dir: &Path, seconds: u64) {
        File::open(dir)
            .unwrap()
            .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(seconds))
            .unwrap();
    }

    /// A watch that read `dir` as it is now.
    fn watching(dir: &Path) -> InstalledWatch {
        let mut watch = InstalledWatch::default();
        watch.recorded(Some((dir.to_path_buf(), db_stamp(dir))));
        watch
    }

    fn rereads(watch: &InstalledWatch) -> u32 {
        let mut count = 0;
        watch.if_changed(|| count += 1);
        count
    }

    #[test]
    fn an_unchanged_database_is_not_read_again() {
        let temp = TempDir::new("watch-same");
        set_modified(temp.path(), 1_000);
        let watch = watching(temp.path());
        assert_eq!(rereads(&watch), 0);
        assert_eq!(rereads(&watch), 0);
    }

    #[test]
    fn a_changed_database_is_read_again() {
        let temp = TempDir::new("watch-changed");
        set_modified(temp.path(), 1_000);
        let watch = watching(temp.path());
        set_modified(temp.path(), 2_000);
        assert_eq!(rereads(&watch), 1);
    }

    #[test]
    fn once_the_new_state_is_recorded_it_is_not_read_again() {
        let temp = TempDir::new("watch-recorded");
        set_modified(temp.path(), 1_000);
        let mut watch = watching(temp.path());
        set_modified(temp.path(), 2_000);
        watch.recorded(Some((temp.path().to_path_buf(), db_stamp(temp.path()))));
        assert_eq!(rereads(&watch), 0);
    }

    #[test]
    fn before_the_first_read_there_is_nothing_to_read_again() {
        assert_eq!(rereads(&InstalledWatch::default()), 0);
    }

    #[test]
    fn a_folder_that_never_could_be_looked_at_is_not_read_again_and_again() {
        let temp = TempDir::new("watch-unknown");
        let watch = watching(&temp.path().join("local"));
        assert_eq!(rereads(&watch), 0);
    }

    #[test]
    fn a_folder_that_can_no_longer_be_looked_at_counts_as_changed() {
        let temp = TempDir::new("watch-gone");
        let mut watch = InstalledWatch::default();
        watch.recorded(Some((temp.path().join("local"), db_stamp(temp.path()))));
        assert_eq!(rereads(&watch), 1);
    }
}
