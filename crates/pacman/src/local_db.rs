//! "Did what is installed change?": one look at pacman's local database folder (WBS 6.31).
//!
//! pacman keeps one folder per installed package in `<DBPath>/local`. Installing creates one, removing deletes one,
//! upgrading does both, so the folder's own modification time moves. Reading it is one `stat`: no process, no write.
//! What it does not see: a change inside an entry, such as `pacman -D --asdeps` (see the container test
//! `pacman_local_stamp.rs`).

use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::PacmanError;

/// When the local database folder last changed, or unknown (it could not be looked at). Compare two for equality.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DbStamp(Option<SystemTime>);

/// pacman's local database folder, from `pacman-conf DBPath`. Blocks until `pacman-conf` finishes.
pub fn local_db_dir() -> Result<PathBuf, PacmanError> {
    crate::run::dbpath().map(|dbpath| local_dir(&dbpath))
}

fn local_dir(dbpath: &Path) -> PathBuf {
    dbpath.join("local")
}

/// The folder's stamp now.
pub fn db_stamp(dir: &Path) -> DbStamp {
    DbStamp(fs::metadata(dir).and_then(|meta| meta.modified()).ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TempDir;
    use std::fs::File;
    use std::time::Duration;

    fn set_modified(dir: &Path, seconds: u64) {
        File::open(dir)
            .unwrap()
            .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(seconds))
            .unwrap();
    }

    #[test]
    fn the_local_database_is_the_local_folder_of_the_database_path() {
        assert_eq!(
            local_dir(Path::new("/srv/db/")),
            PathBuf::from("/srv/db/local")
        );
    }

    #[test]
    fn a_folder_that_did_not_change_keeps_its_stamp() {
        let temp = TempDir::new("stamp-same");
        set_modified(temp.path(), 1_000);
        let before = db_stamp(temp.path());
        assert_eq!(db_stamp(temp.path()), before);
        assert_ne!(before, db_stamp(&temp.path().join("not-there")));
    }

    #[test]
    fn a_new_entry_changes_the_stamp() {
        let temp = TempDir::new("stamp-entry");
        set_modified(temp.path(), 1_000);
        let before = db_stamp(temp.path());
        std::fs::create_dir(temp.path().join("vlc-1.0-1")).unwrap();
        assert_ne!(db_stamp(temp.path()), before);
    }

    #[test]
    fn a_later_modification_time_changes_the_stamp() {
        let temp = TempDir::new("stamp-time");
        set_modified(temp.path(), 1_000);
        let before = db_stamp(temp.path());
        set_modified(temp.path(), 2_000);
        assert_ne!(db_stamp(temp.path()), before);
    }

    #[test]
    fn a_folder_that_cannot_be_looked_at_is_equally_unknown_both_times() {
        let temp = TempDir::new("stamp-missing");
        let missing = temp.path().join("local");
        assert_eq!(db_stamp(&missing), db_stamp(&missing));
    }
}
