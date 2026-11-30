//! Which ended job the app has already shown (WBS 6.25b): one line in `$XDG_STATE_HOME/tidewise/reattach-shown`
//! (`~/.local/state/tidewise/` by default). It is the app's only write in the user's home.
//!
//! Losing it costs little (an ended job is shown once more), so every doubt means "not shown": nothing is repaired.

use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use crate::reattach::{MAX_KEY_BYTES, ShownKey};

const FOLDER: &str = "tidewise";
const FILE: &str = "reattach-shown";
const STAGED: &str = "reattach-shown.new";

/// The state folder the XDG base directory rules give. A relative path is ignored, as they say.
pub fn state_home(xdg_state_home: Option<OsString>, home: Option<OsString>) -> Option<PathBuf> {
    let absolute = |text: OsString| Some(PathBuf::from(text)).filter(|path| path.is_absolute());
    xdg_state_home.and_then(absolute).or_else(|| {
        home.and_then(absolute)
            .map(|home| home.join(".local/state"))
    })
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

    /// `None`: nothing usable there, so no job counts as shown.
    pub fn read(&self) -> Option<ShownKey> {
        let path = self.folder().ok()?.join(FILE);
        let details = fs::symlink_metadata(&path).ok()?;
        if !details.is_file() || details.uid() != self.uid {
            return None;
        }
        let mut bytes = Vec::new();
        // One more than a key can be, so a longer file does not pass as a shorter one.
        let cap = u64::try_from(MAX_KEY_BYTES).ok()? + 1;
        File::open(&path)
            .ok()?
            .take(cap)
            .read_to_end(&mut bytes)
            .ok()?;
        ShownKey::parse(std::str::from_utf8(&bytes).ok()?)
    }

    /// Writes the key whole: a staged file, then one rename over the old one.
    pub fn write(&self, key: &ShownKey) -> io::Result<()> {
        let state = self
            .state
            .as_ref()
            .ok_or_else(|| refused("no state folder"))?;
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(state)?;
        if let Err(error) = fs::DirBuilder::new().mode(0o700).create(state.join(FOLDER))
            && error.kind() != io::ErrorKind::AlreadyExists
        {
            return Err(error);
        }
        let folder = self.folder()?;
        let staged = folder.join(STAGED);
        write_private(&staged, key.to_text().as_bytes())?;
        replace_shown_file(&staged, &folder.join(FILE))
    }

    /// `<state>/tidewise`, only if it is a real folder of this user that nobody else can write to. One we make is
    /// 0700; one already there keeps its mode (the old v1 app left it 0755).
    fn folder(&self) -> io::Result<PathBuf> {
        let state = self
            .state
            .as_ref()
            .ok_or_else(|| refused("no state folder"))?;
        let folder = state.join(FOLDER);
        let details = fs::symlink_metadata(&folder)?;
        if !details.is_dir() || details.uid() != self.uid || details.mode() & 0o022 != 0 {
            return Err(refused(
                "tidewise's state folder is not this user's alone to write",
            ));
        }
        Ok(folder)
    }
}

fn refused(why: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, why)
}

/// A new 0600 file with exactly `bytes`, or the same over a plain file left there. A link is refused, not followed.
fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(details) if !details.is_file() => return Err(refused("not a plain file")),
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    file.set_permissions(fs::Permissions::from_mode(0o600))?;
    file.write_all(bytes)?;
    file.sync_data()
}

#[expect(
    clippy::disallowed_methods,
    reason = "the app's one rename: the staged shown key over the old one, in its own 0700 state folder (WBS 6.25b)"
)]
fn replace_shown_file(staged: &Path, file: &Path) -> io::Result<()> {
    fs::rename(staged, file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TempDir;
    use std::os::unix::fs::symlink;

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

    /// The old v1 app left `tidewise/` at 0755.
    #[test]
    fn an_existing_folder_that_only_its_owner_can_write_is_used_as_it_is() {
        for kept in [0o755, 0o750, 0o700] {
            let home = Home::new();
            fs::create_dir_all(home.tidewise()).unwrap();
            fs::set_permissions(home.tidewise(), fs::Permissions::from_mode(kept)).unwrap();
            home.store().write(&key(1)).unwrap();
            assert_eq!(home.store().read(), Some(key(1)), "{kept:o}");
            assert_eq!(mode(home.tidewise()), kept, "not repaired");
            assert_eq!(mode(home.tidewise().join(FILE)), 0o600);
        }
    }

    #[test]
    fn a_folder_others_can_write_or_of_someone_else_is_not_used_or_repaired() {
        let home = Home::new();
        home.store().write(&key(1)).unwrap();
        for open in [0o775, 0o757, 0o720, 0o702, 0o777] {
            fs::set_permissions(home.tidewise(), fs::Permissions::from_mode(open)).unwrap();
            assert_eq!(home.store().read(), None, "{open:o}");
            assert!(home.store().write(&key(2)).is_err(), "{open:o}");
            assert_eq!(mode(home.tidewise()), open);
        }
        fs::set_permissions(home.tidewise(), fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(
            home.store().read(),
            Some(key(1)),
            "nothing was written meanwhile"
        );

        let other = ShownStore::new(Some(home.state()), home.store().uid + 1);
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
