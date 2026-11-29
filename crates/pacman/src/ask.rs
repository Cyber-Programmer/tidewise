//! Asking pacman itself before the password (WBS 6.20b, decision 0011): the download-only run the helper makes, made
//! by the app as the normal user. With stdin at its end and no `--noconfirm` or `--ask`, pacman prints every provider
//! question it has, answers "no" to "Proceed with download?" and fetches nothing. It runs in a private database
//! folder, so the real `db.lck` is never taken (golden rule 9).

use std::io;
use std::process::Output;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use crate::private_lists::PrivateFolder;
use crate::{CheckVerdict, PacmanError};

/// What asking pacman gave.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Asked {
    /// pacman could not be asked here (no usable runtime folder, no `fakeroot`, something planted in the folder). Not
    /// an error: the helper asks pacman itself before it changes anything.
    NotAsked,
    Answered(CheckVerdict),
}

/// The arguments for `setpriv` of the install check. `targets` are `repo/name`: what was chosen, then the providers.
pub(crate) fn install_check_args(folder: &str, targets: &[String]) -> Vec<String> {
    let _ = (folder, targets);
    Vec::new()
}

/// The arguments for `setpriv` of the update check, on the app's refreshed private lists.
pub(crate) fn update_check_args(folder: &str) -> Vec<String> {
    let _ = folder;
    Vec::new()
}

/// One check in `folder`: lock it (waiting at most `wait`), remove the `db.lck` a killed check left, make sure the
/// cache is empty, run, make sure it still is. `run` gets the arguments for `setpriv`.
pub(crate) fn check_in(
    folder: &PrivateFolder,
    args: &[String],
    wait: Duration,
    cancel: &AtomicBool,
    run: impl FnOnce(&[String]) -> io::Result<Output>,
) -> Result<Asked, PacmanError> {
    let _ = (folder, args, wait, cancel, run);
    Ok(Asked::NotAsked)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TempDir;
    use std::fs;
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
    use std::os::unix::process::ExitStatusExt;
    use std::path::PathBuf;
    use std::process::ExitStatus;
    use std::sync::atomic::Ordering;

    const FOLDER: &str = "/run/user/1000/tidewise/check/";

    fn strings(words: &[&str]) -> Vec<String> {
        words.iter().map(|w| w.to_string()).collect()
    }

    #[test]
    fn the_install_check_command_is_exactly_this() {
        assert_eq!(
            install_check_args(FOLDER, &strings(&["extra/firefox", "extra/jack2"])),
            strings(&[
                "--no-new-privs",
                "/usr/bin/fakeroot",
                "--",
                "/usr/bin/pacman",
                "-Sw",
                "--dbpath",
                FOLDER,
                "--cachedir",
                "/run/user/1000/tidewise/check/cache/",
                "--logfile",
                "/dev/null",
                "--",
                "extra/firefox",
                "extra/jack2",
            ])
        );
    }

    #[test]
    fn the_update_check_command_is_exactly_this_and_names_nothing() {
        assert_eq!(
            update_check_args("/run/user/1000/tidewise/lists/"),
            strings(&[
                "--no-new-privs",
                "/usr/bin/fakeroot",
                "--",
                "/usr/bin/pacman",
                "-Suw",
                "--dbpath",
                "/run/user/1000/tidewise/lists/",
                "--cachedir",
                "/run/user/1000/tidewise/lists/cache/",
                "--logfile",
                "/dev/null",
            ])
        );
    }

    /// With `--ask`, end of input answers yes and installs (measured, decision 0011). A check never carries it, and
    /// never refreshes lists.
    #[test]
    fn no_check_can_answer_yes_or_refresh_anything() {
        for args in [
            install_check_args(FOLDER, &strings(&["extra/firefox"])),
            update_check_args(FOLDER),
        ] {
            assert!(!args.is_empty());
            for arg in &args {
                assert!(
                    !arg.starts_with("--ask")
                        && !arg.starts_with("--noconfirm")
                        && !arg.starts_with("--overwrite")
                        && !arg.starts_with("--disable-sandbox")
                        && !["-S", "-Syw", "-Sy", "-Syu", "-Syuw", "-d", "-dd"]
                            .contains(&arg.as_str()),
                    "{arg}"
                );
            }
        }
    }

    // ---- the sequence ----------------------------------------------------------------------------------------

    struct World {
        _tmp: TempDir,
        folder: PrivateFolder,
        path: PathBuf,
    }

    fn world(name: &str) -> World {
        let tmp = TempDir::new(name);
        let runtime = tmp.path().join("run");
        fs::create_dir(&runtime).unwrap();
        fs::set_permissions(&runtime, fs::Permissions::from_mode(0o700)).unwrap();
        let uid = fs::metadata(&runtime).unwrap().uid();
        let folder = PrivateFolder::prepare_check(&runtime, &tmp.path().join("db"), uid).unwrap();
        let path = runtime.join("tidewise/check");
        World {
            _tmp: tmp,
            folder,
            path,
        }
    }

    const JACK_OUT: &str = "resolving dependencies...\n:: There are 2 providers available for jack:\n\
        :: Repository extra\n   1) jack2  2) pipewire-jack\n\nPackages (1) a-1-1\n\n\n";
    const JACK_ERR: &str = "Enter a number (default=1): \n:: Proceed with download? [Y/n] ";

    fn ran(code: i32, stdout: &str, stderr: &str) -> io::Result<Output> {
        Ok(Output {
            status: ExitStatus::from_raw(code << 8),
            stdout: stdout.as_bytes().to_vec(),
            stderr: stderr.as_bytes().to_vec(),
        })
    }

    fn check(
        world: &World,
        run: impl FnOnce(&[String]) -> io::Result<Output>,
    ) -> Result<Asked, PacmanError> {
        check_in(
            &world.folder,
            &strings(&["x"]),
            Duration::from_millis(50),
            &AtomicBool::new(false),
            run,
        )
    }

    #[test]
    fn a_stale_lock_goes_and_the_cache_is_there_before_pacman_starts() {
        let world = world("order");
        let stale = world.path.join("db.lck");
        fs::write(&stale, b"").unwrap();
        let mut seen = Vec::new();
        let answer = check(&world, |args| {
            assert!(!stale.exists());
            assert!(world.path.join("cache").is_dir());
            seen = args.to_vec();
            ran(1, JACK_OUT, JACK_ERR)
        });
        assert_eq!(seen, strings(&["x"]));
        assert!(
            matches!(&answer, Ok(Asked::Answered(CheckVerdict::Questions(q))) if q.len() == 1),
            "{answer:?}"
        );
    }

    #[test]
    fn a_busy_folder_starts_nothing_and_keeps_that_pacmans_lock() {
        let world = world("busy");
        let other = fs::File::open(&world.path).unwrap();
        other.lock().unwrap();
        let running = world.path.join("db.lck");
        fs::write(&running, b"").unwrap();
        let answer = check(&world, |_| panic!("pacman must not be started"));
        assert!(
            matches!(answer, Err(PacmanError::Check { .. })),
            "{answer:?}"
        );
        assert!(running.exists());
    }

    #[test]
    fn a_cancelled_check_starts_nothing() {
        let world = world("cancel");
        let cancelled = AtomicBool::new(false);
        cancelled.store(true, Ordering::Relaxed);
        let answer = check_in(
            &world.folder,
            &strings(&["x"]),
            Duration::ZERO,
            &cancelled,
            |_| panic!("pacman must not be started"),
        );
        assert!(
            matches!(answer, Err(PacmanError::Check { .. })),
            "{answer:?}"
        );
    }

    #[test]
    fn something_planted_means_pacman_is_not_asked_and_nothing_is_removed() {
        let world = world("planted");
        fs::create_dir(world.path.join("cache")).unwrap();
        fs::set_permissions(world.path.join("cache"), fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(world.path.join("cache/x"), b"keep").unwrap();
        assert_eq!(
            check(&world, |_| panic!("not started")).ok(),
            Some(Asked::NotAsked)
        );
        assert_eq!(fs::read(world.path.join("cache/x")).unwrap(), b"keep");

        let other = world_with_link("plantedlock");
        assert_eq!(
            check(&other, |_| panic!("not started")).ok(),
            Some(Asked::NotAsked)
        );
        assert!(fs::symlink_metadata(other.path.join("db.lck")).is_ok());
    }

    fn world_with_link(name: &str) -> World {
        let world = world(name);
        symlink("/nonexistent-tidewise", world.path.join("db.lck")).unwrap();
        world
    }

    #[test]
    fn a_check_that_left_something_in_its_cache_is_an_error() {
        let world = world("downloaded");
        let answer = check(&world, |_| {
            fs::write(world.path.join("cache/x.pkg.tar.zst"), b"").unwrap();
            ran(1, "", "")
        });
        assert!(
            matches!(answer, Err(PacmanError::Check { .. })),
            "{answer:?}"
        );
    }
}
