//! One look at what is going on with the helper's job (WBS 6.25b, decision 0013). The app only looks: it takes no
//! lock, writes nothing in `/run`, and never opens, locks or deletes pacman's `db.lck` (golden rule 9).

use std::fs::{self, File, Metadata};
use std::io::{self, Read};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use tidewise_core::proc_locks::{dev_numbers, parse_locks};
use tidewise_core::proc_stat::parse_boot_time;
use tidewise_helper_protocol::{ErrorKind, JobStatus, MAX_STATUS_BYTES, Outcome, parse_status};

use crate::helper_run::JobEnd;
use crate::reattach::{Lock, LockAge, Seen};

/// Most of `/proc/locks` read. Over this the lock state is unknown.
const MAX_LOCKS_BYTES: u64 = 1024 * 1024;

/// Where to look. `owner` is who the helper's files must belong to: root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Places {
    pub proc_locks: PathBuf,
    /// `/proc/stat`, for the boot time (WBS 6.22).
    pub proc_stat: PathBuf,
    pub job_lock: PathBuf,
    pub status: PathBuf,
    pub db_lock: PathBuf,
    pub owner: u32,
}

impl Places {
    /// The real ones.
    pub fn system() -> Self {
        Self {
            proc_locks: PathBuf::from("/proc/locks"),
            proc_stat: PathBuf::from("/proc/stat"),
            job_lock: PathBuf::from("/run/tidewise-job/lock"),
            status: PathBuf::from("/run/tidewise-job/status.json"),
            db_lock: PathBuf::from("/var/lib/pacman/db.lck"),
            owner: 0,
        }
    }
}

/// Reads the lock state, pacman's lock and the status file. Blocks on file reads only: call it off the UI thread.
pub fn look(places: &Places) -> Seen {
    let (lock, (db_lock, db_lock_newer, db_lock_left, status)) = settled(
        || lock_state(places),
        || {
            // `lstat` only (golden rule 9): that it is there, and when it was made.
            let db_lock = fs::symlink_metadata(&places.db_lock).ok();
            let status = read_status(&places.status, places.owner);
            let newer = match (&db_lock, &status) {
                (Some(db_lock), Some((_, written))) => made_after(db_lock, *written),
                _ => false,
            };
            let left = age_of(db_lock.as_ref(), boot_time(places)) == LockAge::LeftBehind;
            (
                db_lock.is_some(),
                newer,
                left,
                status.map(|(status, _)| status),
            )
        },
    );
    Seen {
        lock,
        db_lock,
        db_lock_newer,
        db_lock_left,
        status,
    }
}

/// How much older than the boot pacman's lock must be to count as left behind: the kernel's boot time moves by about a
/// second as the clock is corrected.
const BOOT_MARGIN: Duration = Duration::from_secs(10);

/// The age of pacman's `db.lck` by its own time (`lstat`, never opened or followed: golden rule 9) against the boot.
/// Nothing survives a boot, so a lock made more than the margin before it was left behind. A boot time that cannot be
/// read, or a time that cannot be compared, claims nothing: the lock may be in use.
pub fn lock_age(places: &Places) -> LockAge {
    age_of(
        fs::symlink_metadata(&places.db_lock).ok().as_ref(),
        boot_time(places),
    )
}

/// What the cards say about pacman's lock after a job ended with `end`: looked at only when the helper said
/// `DatabaseLocked` (the one refusal the lock explains), so every other end costs no read.
pub fn lock_age_after(end: &JobEnd, places: &Places) -> LockAge {
    match end {
        JobEnd::Finished(Outcome::Error(ErrorKind::DatabaseLocked)) => lock_age(places),
        _ => LockAge::Absent,
    }
}

/// The boot time from `/proc/stat`, or `None` if it cannot be read.
fn boot_time(places: &Places) -> Option<u64> {
    let text = read_capped(&places.proc_stat, MAX_STAT_BYTES)?;
    parse_boot_time(&String::from_utf8_lossy(&text))
}

/// Most of `/proc/stat` read (it is a few KiB). Over this the boot time is unknown.
const MAX_STAT_BYTES: u64 = 1024 * 1024;

fn age_of(lock: Option<&Metadata>, boot: Option<u64>) -> LockAge {
    let Some(lock) = lock else {
        return LockAge::Absent;
    };
    let before_the_boot = || {
        let boot = SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(boot?))?;
        let made = lock.modified().ok()?.checked_add(BOOT_MARGIN)?;
        Some(made < boot)
    };
    if before_the_boot() == Some(true) {
        LockAge::LeftBehind
    } else {
        LockAge::MaybeInUse
    }
}

/// How much newer than the status pacman's lock may be and still be the job's own: the helper writes the status at
/// most once a second, so it may have been killed before the write that would have followed the lock.
const OWN_LOCK_GRACE: Duration = Duration::from_secs(2);

/// Whether `lock` changed more than the grace after `written`. A time that cannot be read counts as not after.
fn made_after(lock: &Metadata, written: SystemTime) -> bool {
    lock.modified().is_ok_and(|made| {
        made.duration_since(written)
            .is_ok_and(|later| later > OWN_LOCK_GRACE)
    })
}

/// How often a look starts over when the lock changes while the files are read.
const TRIES: u32 = 3;

/// The lock before and after `rest` must agree, so that what was read belongs to what the lock said. A job that starts
/// or ends in between is read again; one that keeps changing is "unknown".
fn settled<T>(mut lock: impl FnMut() -> Lock, mut rest: impl FnMut() -> T) -> (Lock, T) {
    let mut before = lock();
    for _ in 0..TRIES {
        let read = rest();
        let after = lock();
        if after == before {
            return (before, read);
        }
        before = after;
    }
    (Lock::Unknown, rest())
}

/// Who holds the job lock, from `/proc/locks`: the lock file itself is never opened.
fn lock_state(places: &Places) -> Lock {
    let file = match fs::symlink_metadata(&places.job_lock) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Lock::Free,
        Err(_) => return Lock::Unknown,
    };
    // Not the helper's file: nobody holds a lock of ours.
    if !file.is_file() || file.uid() != places.owner {
        return Lock::Free;
    }
    let Some(text) = read_capped(&places.proc_locks, MAX_LOCKS_BYTES) else {
        return Lock::Unknown;
    };
    let (major, minor) = dev_numbers(file.dev());
    parse_locks(&String::from_utf8_lossy(&text))
        .iter()
        .find(|held| (held.major, held.minor, held.inode) == (major, minor, file.ino()))
        .map_or(Lock::Free, |held| Lock::Held(held.pid))
}

/// The whole file, if it is at most `cap` bytes.
fn read_capped(path: &Path, cap: u64) -> Option<Vec<u8>> {
    take_at_most(File::open(path).ok()?, cap)
}

fn take_at_most(file: File, cap: u64) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    // One more than the cap, to tell "at the cap" from "over it".
    file.take(cap.saturating_add(1))
        .read_to_end(&mut bytes)
        .ok()?;
    (u64::try_from(bytes.len()).ok()? <= cap).then_some(bytes)
}

fn status_cap() -> u64 {
    u64::try_from(MAX_STATUS_BYTES).unwrap_or(u64::MAX)
}

/// The status and when it was written, only from the helper's own plain file. std cannot open without following a link, so the file is looked
/// at first, then opened, and the opened one must be the one looked at. Only root can change that folder.
fn read_status(path: &Path, owner: u32) -> Option<(JobStatus, SystemTime)> {
    let seen = fs::symlink_metadata(path).ok()?;
    let ours = seen.is_file()
        && seen.uid() == owner
        && seen.mode() & 0o7777 == 0o644
        && seen.len() <= status_cap();
    if !ours {
        return None;
    }
    let bytes = read_same(File::open(path).ok()?, &seen)?;
    // An empty file is "no status" (decision 0013): the parser refuses it like any broken one.
    Some((parse_status(&bytes).ok()?, seen.modified().ok()?))
}

/// The bytes of the opened `file`, if it is still the one `seen` describes.
fn read_same(file: File, seen: &Metadata) -> Option<Vec<u8>> {
    let opened = file.metadata().ok()?;
    if (opened.dev(), opened.ino()) != (seen.dev(), seen.ino()) {
        return None;
    }
    take_at_most(file, status_cap())
}

/// This computer's boot, for the shown key. `0` if it cannot be read: the start time still tells jobs apart.
pub fn boot_id() -> String {
    boot_id_in(Path::new("/proc/sys/kernel/random/boot_id"))
}

fn boot_id_in(path: &Path) -> String {
    read_capped(path, 64)
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .map(|text| text.trim().to_string())
        .filter(|id| !id.is_empty())
        .unwrap_or_else(|| "0".to_string())
}

/// The user this process runs as: `/proc/self` belongs to them (std has no `getuid`).
pub fn this_user() -> Option<u32> {
    fs::metadata("/proc/self").ok().map(|it| it.uid())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TempDir;
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
    use std::os::unix::net::UnixListener;
    use tidewise_core::proc_locks::dev_numbers;
    use tidewise_helper_protocol::{MAX_STATUS_BYTES, parse_status};

    const RUNNING: &str = include_str!("../../../tests/fixtures/helper-status/running.json");

    /// A folder shaped like the real places, owned by whoever runs the tests.
    struct World {
        folder: TempDir,
    }

    impl World {
        fn new() -> Self {
            let world = Self {
                folder: TempDir::new("look"),
            };
            world.write("lock", "", 0o600);
            world.write("proc_locks", "", 0o644);
            // Booted at 1000 s after 1970 (WBS 6.22); the tests set when db.lck was made against it.
            world.write(
                "proc_stat",
                "cpu  1 2 3\nbtime 1000\nprocs_running 1\n",
                0o644,
            );
            world
        }

        fn path(&self, name: &str) -> PathBuf {
            self.folder.path().join(name)
        }

        fn write(&self, name: &str, text: &str, mode: u32) {
            fs::write(self.path(name), text).unwrap();
            fs::set_permissions(self.path(name), fs::Permissions::from_mode(mode)).unwrap();
        }

        fn places(&self) -> Places {
            Places {
                proc_locks: self.path("proc_locks"),
                proc_stat: self.path("proc_stat"),
                job_lock: self.path("lock"),
                status: self.path("status.json"),
                db_lock: self.path("db.lck"),
                owner: fs::metadata(self.folder.path()).unwrap().uid(),
            }
        }

        /// Sets when the file was last changed, in milliseconds since 1970.
        fn changed_at(&self, name: &str, millis: u64) {
            let time = SystemTime::UNIX_EPOCH + Duration::from_millis(millis);
            File::options()
                .write(true)
                .open(self.path(name))
                .unwrap()
                .set_modified(time)
                .unwrap();
        }

        /// A `/proc/locks` line saying `pid` holds the lock file.
        fn held_by(&self, pid: u32) {
            let lock = fs::metadata(self.path("lock")).unwrap();
            let (major, minor) = dev_numbers(lock.dev());
            let line = format!(
                "1: FLOCK  ADVISORY  WRITE {pid} {major:02x}:{minor:02x}:{} 0 EOF\n",
                lock.ino()
            );
            self.write("proc_locks", &line, 0o644);
        }

        fn look(&self) -> Seen {
            look(&self.places())
        }
    }

    #[test]
    fn nothing_there_is_a_free_lock_no_status_and_no_db_lock() {
        let folder = TempDir::new("empty");
        let places = Places {
            job_lock: folder.path().join("lock"),
            status: folder.path().join("status.json"),
            db_lock: folder.path().join("db.lck"),
            proc_stat: folder.path().join("proc_stat"),
            ..Places::system()
        };
        assert_eq!(
            look(&places),
            Seen {
                lock: Lock::Free,
                db_lock: false,
                db_lock_newer: false,
                db_lock_left: false,
                status: None
            }
        );
    }

    #[test]
    fn a_held_lock_is_seen_with_its_holder_and_the_status() {
        let world = World::new();
        world.held_by(4321);
        world.write("status.json", RUNNING, 0o644);
        // Made after the status, and not readable: only its time is looked at.
        world.write("db.lck", "", 0o644);
        world.changed_at("status.json", 100_000);
        world.changed_at("db.lck", 103_000);
        fs::set_permissions(world.path("db.lck"), fs::Permissions::from_mode(0o000)).unwrap();
        assert_eq!(
            world.look(),
            Seen {
                lock: Lock::Held(4321),
                db_lock: true,
                db_lock_newer: true,
                // Made at 103 s, long before this world's boot at 1000 s.
                db_lock_left: true,
                status: Some(parse_status(RUNNING.as_bytes()).unwrap()),
            }
        );
    }

    /// The helper writes the status at most once a second, so the job's own lock can be a little newer.
    #[test]
    fn pacmans_lock_is_newer_only_more_than_2_seconds_after_the_status() {
        let world = World::new();
        world.write("status.json", RUNNING, 0o644);
        world.write("db.lck", "", 0o644);
        world.changed_at("status.json", 100_000);
        for (db_lock, newer) in [
            (99_000, false),
            (100_000, false),
            (101_900, false),
            (102_000, false),
            (102_100, true),
        ] {
            world.changed_at("db.lck", db_lock);
            let seen = world.look();
            assert_eq!(
                (seen.db_lock, seen.db_lock_newer),
                (true, newer),
                "{db_lock} ms"
            );
        }
        // A link is judged by its own time, not by what it points to.
        world.write("elsewhere", "", 0o644);
        world.changed_at("elsewhere", 1);
        symlink(world.path("elsewhere"), world.path("link")).unwrap();
        let places = Places {
            db_lock: world.path("link"),
            ..world.places()
        };
        assert!(look(&places).db_lock_newer);
    }

    /// WBS 6.22: `mtime + 10 s < boot`, by the lock's own time (`lstat`), and only then.
    #[test]
    fn a_lock_is_left_behind_only_when_it_is_older_than_the_boot_by_the_margin() {
        let world = World::new();
        // No lock at all.
        assert_eq!(lock_age(&world.places()), LockAge::Absent);
        assert!(!world.look().db_lock_left);
        world.write("db.lck", "", 0o644);
        for (millis, age) in [
            (1, LockAge::LeftBehind),
            (500_000, LockAge::LeftBehind),
            (989_999, LockAge::LeftBehind),
            // 990 s + 10 s is the boot itself: not older.
            (990_000, LockAge::MaybeInUse),
            (995_000, LockAge::MaybeInUse),
            (1_000_000, LockAge::MaybeInUse),
            (1_000_001, LockAge::MaybeInUse),
            (5_000_000, LockAge::MaybeInUse),
        ] {
            world.changed_at("db.lck", millis);
            assert_eq!(lock_age(&world.places()), age, "{millis} ms");
            let seen = world.look();
            assert_eq!(
                (seen.db_lock, seen.db_lock_left),
                (true, age == LockAge::LeftBehind),
                "{millis} ms"
            );
        }
    }

    /// Without a boot time nothing is claimed: the lock may be in use.
    #[test]
    fn a_boot_time_that_cannot_be_read_means_the_lock_may_be_in_use() {
        let world = World::new();
        world.write("db.lck", "", 0o644);
        world.changed_at("db.lck", 1);
        assert_eq!(lock_age(&world.places()), LockAge::LeftBehind);
        for (name, text) in [
            ("none", None),
            ("no line", Some("cpu 1 2 3\n")),
            ("two lines", Some("btime 1000\nbtime 1000\n")),
            ("broken", Some("btime -1000\n")),
            ("cut short", Some("btime 1000")),
        ] {
            let places = match text {
                Some(text) => {
                    world.write("stat", text, 0o644);
                    Places {
                        proc_stat: world.path("stat"),
                        ..world.places()
                    }
                }
                None => Places {
                    proc_stat: world.path("no-such-file"),
                    ..world.places()
                },
            };
            assert_eq!(lock_age(&places), LockAge::MaybeInUse, "{name}");
            assert!(!look(&places).db_lock_left, "{name}");
        }
        // Over the cap: not read at all.
        let big = format!(
            "btime 1000\n{}",
            " ".repeat(usize::try_from(MAX_STAT_BYTES).unwrap())
        );
        world.write("stat", &big, 0o644);
        let places = Places {
            proc_stat: world.path("stat"),
            ..world.places()
        };
        assert_eq!(lock_age(&places), LockAge::MaybeInUse);
    }

    /// golden rule 9: only `lstat`. A link is judged by its own time (made now, so after the boot at 1000 s), never by
    /// the old file it points to, and a link to nothing is still a lock that is there.
    #[test]
    fn a_link_is_judged_by_its_own_time_and_never_followed() {
        let world = World::new();
        world.write("elsewhere", "", 0o644);
        world.changed_at("elsewhere", 1);
        symlink(world.path("elsewhere"), world.path("link")).unwrap();
        symlink(world.path("nowhere"), world.path("dangling")).unwrap();
        for name in ["link", "dangling"] {
            let places = Places {
                db_lock: world.path(name),
                ..world.places()
            };
            assert_eq!(lock_age(&places), LockAge::MaybeInUse, "{name}");
        }
        // Booted in the far future, the same links were made before it.
        world.write("stat", "btime 99999999999\n", 0o644);
        for name in ["link", "dangling"] {
            let places = Places {
                db_lock: world.path(name),
                proc_stat: world.path("stat"),
                ..world.places()
            };
            assert_eq!(lock_age(&places), LockAge::LeftBehind, "{name}");
        }
        assert!(world.path("elsewhere").exists());
    }

    /// Only a `DatabaseLocked` end looks at the lock: any other end says nothing about it.
    #[test]
    fn the_lock_is_looked_at_only_after_a_database_locked_end() {
        let world = World::new();
        world.write("db.lck", "", 0o644);
        world.changed_at("db.lck", 1);
        let locked = JobEnd::Finished(Outcome::Error(ErrorKind::DatabaseLocked));
        assert_eq!(
            lock_age_after(&locked, &world.places()),
            LockAge::LeftBehind
        );
        for end in [
            JobEnd::Finished(Outcome::Ok),
            JobEnd::Finished(Outcome::Error(ErrorKind::TransactionChanged)),
            JobEnd::PromptClosed,
            JobEnd::HelperMissing,
        ] {
            assert_eq!(lock_age_after(&end, &world.places()), LockAge::Absent);
        }
    }

    #[test]
    fn a_lock_on_another_file_does_not_count() {
        let world = World::new();
        world.write(
            "proc_locks",
            "1: FLOCK  ADVISORY  WRITE 9 00:01:1 0 EOF\n",
            0o644,
        );
        assert_eq!(world.look().lock, Lock::Free);
    }

    #[test]
    fn a_lock_file_that_is_not_the_helpers_counts_as_free() {
        let world = World::new();
        world.held_by(4321);
        let mut places = world.places();
        places.owner += 1;
        assert_eq!(look(&places).lock, Lock::Free);
        // A link where the lock should be.
        symlink(world.path("lock"), world.path("link")).unwrap();
        let places = Places {
            job_lock: world.path("link"),
            ..world.places()
        };
        assert_eq!(look(&places).lock, Lock::Free);
    }

    #[test]
    fn locks_that_cannot_be_read_or_are_too_big_are_unknown() {
        let world = World::new();
        let places = Places {
            proc_locks: world.path("no-such-file"),
            ..world.places()
        };
        assert_eq!(look(&places).lock, Lock::Unknown);
        world.write(
            "proc_locks",
            &" ".repeat(usize::try_from(MAX_LOCKS_BYTES).unwrap() + 1),
            0o644,
        );
        assert_eq!(world.look().lock, Lock::Unknown);
    }

    #[test]
    fn only_the_helpers_plain_0644_file_is_read_as_status() {
        let world = World::new();
        world.write("status.json", RUNNING, 0o644);
        assert!(world.look().status.is_some());
        for mode in [0o600, 0o664, 0o646, 0o755] {
            world.write("status.json", RUNNING, mode);
            assert_eq!(world.look().status, None, "{mode:o}");
        }
        world.write("status.json", RUNNING, 0o644);
        let mut places = world.places();
        places.owner += 1;
        assert_eq!(look(&places).status, None, "owner");
    }

    #[test]
    fn a_link_or_a_socket_is_never_read_as_status() {
        let world = World::new();
        world.write("elsewhere", RUNNING, 0o644);
        symlink(world.path("elsewhere"), world.path("status.json")).unwrap();
        assert_eq!(world.look().status, None);
        let _socket = UnixListener::bind(world.path("socket")).unwrap();
        let places = Places {
            status: world.path("socket"),
            ..world.places()
        };
        assert_eq!(look(&places).status, None);
    }

    #[test]
    fn an_empty_broken_or_oversized_file_is_no_status() {
        let world = World::new();
        let long = " ".repeat(MAX_STATUS_BYTES + 1);
        for text in ["", "{", &long] {
            world.write("status.json", text, 0o644);
            assert_eq!(world.look().status, None, "{} bytes", text.len());
        }
    }

    #[test]
    fn a_file_swapped_between_the_check_and_the_open_is_not_read() {
        let world = World::new();
        world.write("status.json", RUNNING, 0o644);
        world.write("other", RUNNING, 0o644);
        let seen = fs::symlink_metadata(world.path("status.json")).unwrap();
        let same = File::open(world.path("status.json")).unwrap();
        assert_eq!(read_same(same, &seen), Some(RUNNING.as_bytes().to_vec()));
        let other = File::open(world.path("other")).unwrap();
        assert_eq!(read_same(other, &seen), None);
    }

    #[test]
    fn what_was_read_is_kept_only_when_the_lock_did_not_change_meanwhile() {
        let sequence = |locks: Vec<Lock>| {
            let mut locks = locks.into_iter();
            let mut reads = 0;
            let (lock, read) = settled(
                move || locks.next().unwrap_or(Lock::Free),
                || {
                    reads += 1;
                    reads
                },
            );
            (lock, read)
        };
        assert_eq!(sequence(vec![Lock::Free, Lock::Free]), (Lock::Free, 1));
        // A job started while the files were read: they are read again.
        assert_eq!(
            sequence(vec![Lock::Free, Lock::Held(7), Lock::Held(7)]),
            (Lock::Held(7), 2)
        );
        let changing = (0..9).map(Lock::Held).collect();
        assert_eq!(sequence(changing).0, Lock::Unknown);
    }

    #[test]
    fn the_boot_id_is_one_trimmed_line_or_zero() {
        let folder = TempDir::new("boot");
        let path = folder.path().join("boot_id");
        fs::write(&path, "0b9f4c1e-7c55\n").unwrap();
        assert_eq!(boot_id_in(&path), "0b9f4c1e-7c55");
        assert_eq!(boot_id_in(&folder.path().join("none")), "0");
    }
}
