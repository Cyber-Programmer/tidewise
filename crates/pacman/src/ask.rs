//! Asking pacman itself before the password (WBS 6.20b, decision 0011): the download-only run the helper makes, made
//! by the app as the normal user. With stdin at its end and no `--noconfirm` or `--ask`, pacman prints every provider
//! question it has, answers "no" to "Proceed with download?" and fetches nothing. It runs in a private database
//! folder, so the real `db.lck` is never taken (golden rule 9).

use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::private_lists::{FAKEROOT, PACMAN, PrivateFolder, SETPRIV, WAIT_FOR_ANOTHER};
use crate::run;
use crate::{CheckVerdict, PacmanError, judge_check};

/// What asking pacman gave.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Asked {
    /// pacman could not be asked here (no usable runtime folder, no `fakeroot`, something planted in the folder). Not
    /// an error: the helper asks pacman itself before it changes anything.
    NotAsked,
    /// pacman's judgment, and what it printed (stderr then stdout), for Technical details.
    Answered { verdict: CheckVerdict, said: String },
}

/// `setpriv --no-new-privs fakeroot -- pacman <operation> ...` in `folder` (ends with `/`), with the folder's own
/// cache. Without `--no-new-privs` first, pacman cannot apply its sandbox as a normal user (decision 0008).
fn check_args(operation: &str, folder: &str) -> Vec<String> {
    let cache = format!("{folder}cache/");
    [
        "--no-new-privs",
        FAKEROOT,
        "--",
        PACMAN,
        operation,
        "--dbpath",
        folder,
        "--cachedir",
        &cache,
        "--logfile",
        "/dev/null",
    ]
    .map(str::to_string)
    .to_vec()
}

/// The arguments for `setpriv` of the install check. `targets` are `repo/name`: what was chosen, then the providers.
pub(crate) fn install_check_args(folder: &str, targets: &[String]) -> Vec<String> {
    let mut args = check_args("-Sw", folder);
    args.push("--".to_string());
    args.extend(targets.iter().cloned());
    args
}

/// The arguments for `setpriv` of the update check, on the app's refreshed private lists.
pub(crate) fn update_check_args(folder: &str) -> Vec<String> {
    check_args("-Suw", folder)
}

/// One check in `folder`: lock it (waiting at most `wait`), remove the `db.lck` a killed check left, make sure the
/// cache is empty, run, make sure it still is. `run` gets the arguments for `setpriv`.
///
/// The flock is this process's, not pacman's: the child's stdin must be `/dev/null` (pacman would read answers from
/// anything else), so it cannot be handed down as the refresh does (decision 0011).
pub(crate) fn check_in(
    folder: &PrivateFolder,
    args: &[String],
    wait: Duration,
    cancel: &AtomicBool,
    run: impl FnOnce(&[String]) -> io::Result<Output>,
) -> Result<Asked, PacmanError> {
    let failed = |reason| Err(PacmanError::Check { reason });
    let stopped = || cancel.load(Ordering::Relaxed);
    let lock = match folder.lock_unless(wait, cancel) {
        Ok(Some(lock)) => lock,
        Ok(None) if stopped() => return failed("it was stopped"),
        Ok(None) => return failed("another check still holds the folder"),
        Err(_) => return Ok(Asked::NotAsked),
    };
    if stopped() {
        return failed("it was stopped");
    }
    if lock
        .remove_stale_lock(&folder.path().join("db.lck"))
        .is_err()
        || lock.empty_cache().is_err()
    {
        return Ok(Asked::NotAsked);
    }
    let output = run(args).map_err(|source| PacmanError::Spawn {
        program: PathBuf::from(SETPRIV),
        source,
    })?;
    if stopped() {
        return failed("it was stopped");
    }
    if lock.empty_cache().is_err() {
        return failed("it left something in its cache folder");
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    Ok(Asked::Answered {
        verdict: judge_check(&stdout, &stderr, output.status.code(), false, false),
        said: format!("{stderr}\n{stdout}"),
    })
}

/// The install check as this session can make it: in `<XDG_RUNTIME_DIR>/tidewise/check`.
pub(crate) fn ask_about_install(
    targets: &[String],
    cancel: &AtomicBool,
) -> Result<Asked, PacmanError> {
    // The links go to the standard database: the caller has made sure `pacman.conf` names it.
    let folder = session().and_then(|(runtime, uid)| {
        PrivateFolder::prepare_check(&runtime, Path::new("/var/lib/pacman"), uid).ok()
    });
    match folder {
        Some(folder) => {
            let args = install_check_args(&folder.dbpath(), targets);
            ask_in(&folder, &args, cancel)
        }
        None => Ok(Asked::NotAsked),
    }
}

/// The update check, on the app's refreshed private lists. Only that folder: `dbpath` is what the review was read
/// from, and anything else is not asked about.
pub(crate) fn ask_about_update(dbpath: &Path, cancel: &AtomicBool) -> Result<Asked, PacmanError> {
    let folder = session().and_then(|(runtime, uid)| {
        PrivateFolder::prepare(&runtime, Path::new("/var/lib/pacman/local"), uid).ok()
    });
    match folder.filter(|folder| Path::new(&folder.dbpath()) == dbpath) {
        Some(folder) => {
            let args = update_check_args(&folder.dbpath());
            ask_in(&folder, &args, cancel)
        }
        None => Ok(Asked::NotAsked),
    }
}

/// `XDG_RUNTIME_DIR` and this user, when the programs a check needs are there.
fn session() -> Option<(PathBuf, u32)> {
    if ![SETPRIV, FAKEROOT].iter().all(|p| Path::new(p).is_file()) {
        return None;
    }
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from)?;
    // `/proc/self` belongs to the user this process runs as (std has no `getuid`).
    let uid = std::fs::metadata("/proc/self").ok()?.uid();
    Some((runtime, uid))
}

fn ask_in(
    folder: &PrivateFolder,
    args: &[String],
    cancel: &AtomicBool,
) -> Result<Asked, PacmanError> {
    check_in(folder, args, WAIT_FOR_ANOTHER, cancel, |args| {
        run::run_watched(Path::new(SETPRIV), args, &|| cancel.load(Ordering::Relaxed))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TempDir;
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::os::unix::process::ExitStatusExt;
    use std::process::ExitStatus;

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
            matches!(
                &answer,
                Ok(Asked::Answered { verdict: CheckVerdict::Questions(q), .. }) if q.len() == 1
            ),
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
    fn a_check_that_cannot_start_is_an_error_of_the_check() {
        let world = world("nostart");
        let answer = check(&world, |_| Err(io::Error::from(io::ErrorKind::NotFound)));
        assert!(
            matches!(answer, Err(PacmanError::Check { .. })),
            "{answer:?}"
        );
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
