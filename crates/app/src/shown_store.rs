//! Which ended job the app has already shown (WBS 6.25b): one line in `$XDG_STATE_HOME/tidewise/reattach-shown`
//! (`~/.local/state/tidewise/` by default). It is the app's only write in the user's home.
//!
//! Losing it costs little (an ended job is shown once more), so every doubt means "not shown": nothing is repaired.

use std::ffi::OsString;
use std::io;
use std::path::PathBuf;

use crate::reattach::ShownKey;

const FILE: &str = "reattach-shown";
const STAGED: &str = "reattach-shown.new";

/// The state folder the XDG base directory rules give. A relative path is ignored, as they say.
pub fn state_home(_xdg_state_home: Option<OsString>, _home: Option<OsString>) -> Option<PathBuf> {
    None
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShownStore {
    /// `None`: there is no state folder to use.
    state: Option<PathBuf>,
    uid: u32,
}

impl ShownStore {
    pub fn new(state: Option<PathBuf>, uid: u32) -> Self {
        Self { state, uid }
    }

    pub fn read(&self) -> Option<ShownKey> {
        None
    }

    pub fn write(&self, _key: &ShownKey) -> io::Result<()> {
        Err(io::Error::other("not yet"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TempDir;
    use std::fs;
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};

    fn key(pid: u32) -> ShownKey {
        ShownKey {
            boot_id: "0b9f".to_string(),
            helper_pid: pid,
            started_at: 5,
        }
    }

    struct Home {
        folder: TempDir,
    }

    impl Home {
        fn new() -> Self {
            Self {
                folder: TempDir::new("state"),
            }
        }

        fn state(&self) -> PathBuf {
            self.folder.path().join(".local/state")
        }

        fn store(&self) -> ShownStore {
            let uid = fs::metadata(self.folder.path()).unwrap().uid();
            ShownStore::new(Some(self.state()), uid)
        }

        fn tidewise(&self) -> PathBuf {
            self.state().join("tidewise")
        }
    }

    fn mode(path: PathBuf) -> u32 {
        fs::symlink_metadata(path).unwrap().mode() & 0o7777
    }

    #[test]
    fn the_state_folder_follows_the_xdg_rules() {
        let some = |text: &str| Some(OsString::from(text));
        assert_eq!(
            state_home(some("/x/state"), some("/home/u")),
            Some(PathBuf::from("/x/state"))
        );
        for unset in [None, some(""), some("relative/state")] {
            assert_eq!(
                state_home(unset.clone(), some("/home/u")),
                Some(PathBuf::from("/home/u/.local/state")),
                "{unset:?}"
            );
        }
        assert_eq!(state_home(None, None), None);
        assert_eq!(state_home(None, some("relative")), None);
    }

    #[test]
    fn a_key_is_written_private_and_whole_and_read_back() {
        let home = Home::new();
        let store = home.store();
        assert_eq!(store.read(), None, "nothing there yet");
        store.write(&key(1)).unwrap();
        assert_eq!(store.read(), Some(key(1)));
        assert_eq!(mode(home.tidewise()), 0o700);
        assert_eq!(mode(home.tidewise().join(FILE)), 0o600);
        // A left-over staged file, longer than the new line, does not show through.
        fs::write(home.tidewise().join(STAGED), "x".repeat(200)).unwrap();
        store.write(&key(2)).unwrap();
        assert_eq!(store.read(), Some(key(2)));
        assert!(!home.tidewise().join(STAGED).exists());
        assert_eq!(mode(home.tidewise().join(FILE)), 0o600);
    }

    #[test]
    fn a_folder_that_is_not_ours_alone_is_not_used_or_repaired() {
        let home = Home::new();
        home.store().write(&key(1)).unwrap();
        fs::set_permissions(home.tidewise(), fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(home.store().read(), None);
        assert!(home.store().write(&key(2)).is_err());
        assert_eq!(mode(home.tidewise()), 0o755);

        let other = ShownStore::new(Some(home.state()), home.store().uid + 1);
        fs::set_permissions(home.tidewise(), fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(other.read(), None);
        assert!(other.write(&key(2)).is_err());
    }

    #[test]
    fn a_link_in_the_way_is_refused_and_what_it_points_to_is_untouched() {
        // The folder.
        let home = Home::new();
        let elsewhere = home.folder.path().join("elsewhere");
        fs::create_dir_all(&elsewhere).unwrap();
        fs::set_permissions(&elsewhere, fs::Permissions::from_mode(0o700)).unwrap();
        fs::create_dir_all(home.state()).unwrap();
        symlink(&elsewhere, home.tidewise()).unwrap();
        assert!(home.store().write(&key(1)).is_err());
        assert_eq!(fs::read_dir(&elsewhere).unwrap().count(), 0);

        // The staged file, and the file itself.
        let home = Home::new();
        home.store().write(&key(1)).unwrap();
        let victim = home.folder.path().join("victim");
        fs::write(&victim, "keep me").unwrap();
        symlink(&victim, home.tidewise().join(STAGED)).unwrap();
        assert!(home.store().write(&key(2)).is_err());
        assert_eq!(fs::read_to_string(&victim).unwrap(), "keep me");

        let home = Home::new();
        home.store().write(&key(1)).unwrap();
        let real = home.tidewise().join(FILE);
        let moved = home.folder.path().join("moved");
        fs::copy(&real, &moved).unwrap();
        let linked = Home::new();
        fs::create_dir_all(linked.state()).unwrap();
        fs::create_dir(linked.tidewise()).unwrap();
        fs::set_permissions(linked.tidewise(), fs::Permissions::from_mode(0o700)).unwrap();
        symlink(&moved, linked.tidewise().join(FILE)).unwrap();
        assert_eq!(linked.store().read(), None, "a link is not read");
    }

    #[test]
    fn a_broken_or_oversized_file_means_not_shown() {
        let home = Home::new();
        home.store().write(&key(1)).unwrap();
        for text in ["", "garbage", &"a".repeat(10_000)] {
            fs::write(home.tidewise().join(FILE), text).unwrap();
            assert_eq!(home.store().read(), None);
        }
    }

    #[test]
    fn without_a_state_folder_nothing_is_read_or_written() {
        let store = ShownStore::new(None, 0);
        assert_eq!(store.read(), None);
        assert!(store.write(&key(1)).is_err());
    }
}
