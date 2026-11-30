//! The job lock and the status file, `/run/tidewise-job/` (decision 0013, WBS 6.25a, threat T-27).
//!
//! A reopened app may watch a job, never control it. So the helper that runs a job holds a kernel `flock` for as long as
//! the job lasts (dropped by the kernel if the helper dies: nothing can go stale) and writes what it knows into
//! `status.json`, which anyone may read. The helper never reads that file back and nothing here deletes anything.
//!
//! Writing is done by a thread of its own: [`StatusWriter::event`] only changes memory, so the loop that supervises
//! pacman never waits for a write. A write that fails never touches the job.

use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use tidewise_helper_protocol::{Event, JobStatus, Notice, Outcome};

/// The folder the real helper uses.
pub const JOB_DIR: &str = "/run/tidewise-job";
/// The lock, `root 0600`: only root can open it, so no user can take it.
pub const LOCK_FILE: &str = "lock";
/// The status, `root 0644`.
pub const STATUS_FILE: &str = "status.json";
/// The next status, before it is renamed over `STATUS_FILE`. One fixed name: only the lock's holder writes.
pub const STAGED_FILE: &str = "status.json.new";
/// The least time between two periodic writes.
pub const WRITE_INTERVAL: Duration = Duration::from_secs(1);

/// Why there is no job lock. A code only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobError {
    /// Another helper holds it.
    Busy,
    /// The folder or the lock file is not what it must be, or could not be made.
    Unusable,
}

/// A verified job folder. In production only `/run/tidewise-job` (`open_default`).
#[derive(Debug)]
pub struct JobDir {
    path: PathBuf,
    owner: u32,
}

/// The held lock. Dropping it (or the process ending, however it ends) releases it.
#[derive(Debug)]
pub struct JobLock {
    _file: File,
}

impl JobDir {
    /// `/run/tidewise-job`, which must be root's.
    pub fn open_default() -> Result<JobDir, JobError> {
        JobDir::open_verified(Path::new(JOB_DIR), 0)
    }

    /// Creates `path` (mode 0755) if it is missing, then verifies it: a real folder, owned by `owner`, mode exactly
    /// 0755. Anything else is refused, never repaired. For `open_default` and the unit tests (a temporary folder).
    pub(crate) fn open_verified(_path: &Path, _owner: u32) -> Result<JobDir, JobError> {
        Err(JobError::Unusable)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Takes the job lock without waiting.
    pub fn lock(&self) -> Result<JobLock, JobError> {
        let _ = self.owner;
        Err(JobError::Unusable)
    }

    /// Replaces `status.json` with `status`, whole: a reader sees one old file or one new file.
    pub fn write(&self, _status: &JobStatus) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

/// Where a status goes. Production: [`JobDir::write`].
pub type Sink = Box<dyn FnMut(&JobStatus) -> io::Result<()> + Send>;

/// Keeps the status of one job and writes it: once at the start, then at most once per interval while it changes, and
/// once with the result. After a failed write there are no more periodic writes; the result is still tried once.
pub struct StatusWriter {}

impl StatusWriter {
    /// Writes `first` before returning, then starts the thread.
    pub fn start(_first: JobStatus, _interval: Duration, _sink: Sink) -> StatusWriter {
        StatusWriter {}
    }

    /// Takes in one event of the job. Never waits for a write.
    pub fn event(&self, _event: &Event) {}

    /// Writes the result and ends the thread. `false` if any write of this job failed.
    pub fn finish(self, _outcome: &Outcome, _notice: Option<Notice>, _finished_at: u64) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TempDir;
    use std::fs;
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
    use std::sync::mpsc::{self, Receiver};
    use std::sync::{Arc, Mutex};
    use tidewise_helper_protocol::{
        Action, Activity, Details, ErrorKind, MAX_OUTPUT_BYTES, MAX_STATUS_BYTES, MAX_STATUS_LINES,
        MAX_STATUS_NOTICES, MAX_TRANSACTION, OutputLine, Phase, Progress, STATUS_FORMAT, Step,
        TransactionItem, UpdateSystem, parse_status, status_json,
    };

    /// Nothing below should take this long; it only turns a hang into a failure.
    const PATIENCE: Duration = Duration::from_secs(10);
    const NEVER: Duration = Duration::from_secs(3600);

    fn me() -> u32 {
        fs::metadata("/proc/self").unwrap().uid()
    }

    fn mode_of(path: &Path) -> u32 {
        fs::symlink_metadata(path).unwrap().mode() & 0o7777
    }

    fn dir(temp: &TempDir) -> JobDir {
        JobDir::open_verified(&temp.join("job"), me()).unwrap()
    }

    fn item(name: &str, version: &str) -> TransactionItem {
        TransactionItem {
            repo: "extra".to_string(),
            name: name.to_string(),
            version: version.to_string(),
        }
    }

    fn first() -> JobStatus {
        JobStatus {
            format: STATUS_FORMAT,
            helper_pid: 70,
            caller_uid: Some(1000),
            started_at: 100,
            finished_at: None,
            action: Action::UpdateSystem(UpdateSystem {
                transaction: vec![item("zsh", "5.9-5")],
            }),
            progress: None,
            step: None,
            activity: None,
            notices: Vec::new(),
            lines: Vec::new(),
            outcome: None,
        }
    }

    fn line(text: &str) -> Event {
        Event::Output(OutputLine::from_raw(text))
    }

    /// A sink that sends every status it is given, and answers with `result(number of the write, from 0)`.
    fn recording(
        result: impl Fn(usize) -> io::Result<()> + Send + 'static,
    ) -> (Sink, Receiver<JobStatus>) {
        let (sender, receiver) = mpsc::channel();
        let mut count = 0;
        let sink: Sink = Box::new(move |status| {
            let _ = sender.send(status.clone());
            count += 1;
            result(count - 1)
        });
        (sink, receiver)
    }

    fn texts(status: &JobStatus) -> Vec<(u64, String)> {
        status
            .lines
            .iter()
            .map(|l| (l.number, l.text.as_str().to_string()))
            .collect()
    }

    // ---- the folder ---------------------------------------------------------------------------------------

    #[test]
    fn a_missing_folder_is_made_0755_and_an_existing_good_one_is_used() {
        let temp = TempDir::new("job-create");
        let made = dir(&temp);
        assert_eq!(mode_of(made.path()), 0o755);
        assert_eq!(dir(&temp).path(), made.path());
    }

    #[test]
    fn a_folder_that_is_not_what_it_must_be_is_refused_and_not_repaired() {
        let temp = TempDir::new("job-refuse");
        for (index, mode) in [0o700, 0o711, 0o775, 0o777, 0o1755].into_iter().enumerate() {
            let path = temp.join(&format!("mode-{index}"));
            fs::create_dir(&path).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
            assert_eq!(
                JobDir::open_verified(&path, me()).unwrap_err(),
                JobError::Unusable
            );
            assert_eq!(mode_of(&path), mode, "not repaired");
        }

        let real = temp.join("real");
        dir_at(&real);
        let link = temp.join("link");
        symlink(&real, &link).unwrap();
        assert_eq!(
            JobDir::open_verified(&link, me()).unwrap_err(),
            JobError::Unusable
        );
        let file = temp.join("file");
        fs::write(&file, b"x").unwrap();
        assert_eq!(
            JobDir::open_verified(&file, me()).unwrap_err(),
            JobError::Unusable
        );
        assert_eq!(
            JobDir::open_verified(&real, me() + 1).unwrap_err(),
            JobError::Unusable
        );
    }

    fn dir_at(path: &Path) -> JobDir {
        JobDir::open_verified(path, me()).unwrap()
    }

    // ---- the lock -----------------------------------------------------------------------------------------

    #[test]
    fn one_holder_at_a_time_and_free_again_when_dropped() {
        let temp = TempDir::new("job-lock");
        let job = dir(&temp);
        let held = job.lock().unwrap();
        assert_eq!(mode_of(&job.path().join(LOCK_FILE)), 0o600);
        assert_eq!(job.lock().unwrap_err(), JobError::Busy);
        assert_eq!(dir(&temp).lock().unwrap_err(), JobError::Busy);
        drop(held);
        job.lock().unwrap();
    }

    #[test]
    fn a_lock_file_that_is_not_what_it_must_be_is_refused() {
        let temp = TempDir::new("job-lock-odd");
        let job = dir(&temp);
        let lock = job.path().join(LOCK_FILE);
        fs::write(&lock, b"").unwrap();
        fs::set_permissions(&lock, fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(job.lock().unwrap_err(), JobError::Unusable);
        assert_eq!(mode_of(&lock), 0o644, "not repaired");

        let other = dir_at(&temp.join("linked"));
        let target = temp.join("target");
        fs::write(&target, b"").unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o600)).unwrap();
        symlink(&target, other.path().join(LOCK_FILE)).unwrap();
        assert_eq!(other.lock().unwrap_err(), JobError::Unusable);
    }

    // ---- the file -----------------------------------------------------------------------------------------

    #[test]
    fn a_write_replaces_the_status_whole_and_anyone_may_read_it() {
        let temp = TempDir::new("job-write");
        let job = dir(&temp);
        let path = job.path().join(STATUS_FILE);
        let mut status = first();
        job.write(&status).unwrap();
        assert_eq!(mode_of(&path), 0o644);
        let inode = fs::metadata(&path).unwrap().ino();

        status.outcome = Some(Outcome::Ok);
        job.write(&status).unwrap();
        assert_eq!(parse_status(&fs::read(&path).unwrap()), Ok(status));
        assert_ne!(
            fs::metadata(&path).unwrap().ino(),
            inode,
            "replaced, not rewritten"
        );
        assert!(!job.path().join(STAGED_FILE).exists());
        assert_eq!(mode_of(&path), 0o644);
    }

    #[test]
    fn a_staged_name_that_is_a_link_is_not_followed() {
        let temp = TempDir::new("job-write-link");
        let job = dir(&temp);
        let target = temp.join("target");
        fs::write(&target, b"keep").unwrap();
        symlink(&target, job.path().join(STAGED_FILE)).unwrap();
        assert!(job.write(&first()).is_err());
        assert_eq!(fs::read(&target).unwrap(), b"keep");
        assert!(!job.path().join(STATUS_FILE).exists());
    }

    /// The reader refuses anything bigger than `MAX_STATUS_BYTES`, so the biggest status the helper can build must fit.
    #[test]
    fn the_biggest_status_fits_the_readers_cap() {
        let mut status = first();
        let longest = item(&"n".repeat(128), &"1".repeat(64));
        status.action = Action::UpdateSystem(UpdateSystem {
            transaction: vec![longest; MAX_TRANSACTION],
        });
        // A quote is written as two bytes: the worst a cleaned line can be.
        let text = OutputLine::from_raw(&"\"".repeat(MAX_OUTPUT_BYTES));
        status.lines = (0..MAX_STATUS_LINES as u64)
            .map(|at| tidewise_helper_protocol::StatusLine {
                number: u64::MAX - at,
                text: text.clone(),
            })
            .collect();
        status.notices = vec![Notice::PackagesRemoved(u32::MAX); MAX_STATUS_NOTICES];
        status.outcome = Some(Outcome::Error(ErrorKind::PacmanFailed(Details::from_raw(
            &"\"".repeat(8192),
        ))));
        assert!(status_json(&status).len() <= MAX_STATUS_BYTES);
    }

    // ---- what is kept -------------------------------------------------------------------------------------

    #[test]
    fn the_first_write_is_done_before_start_returns() {
        let (sink, writes) = recording(|_| Ok(()));
        let writer = StatusWriter::start(first(), NEVER, sink);
        assert_eq!(writes.try_recv(), Ok(first()));
        assert!(writer.finish(&Outcome::Ok, None, 200));
    }

    #[test]
    fn the_latest_of_everything_is_kept_and_written_with_the_result() {
        let (sink, writes) = recording(|_| Ok(()));
        let writer = StatusWriter::start(first(), NEVER, sink);
        let progress = |current| Progress {
            phase: Phase::Installing,
            current,
            total: 2,
        };
        for event in [
            Event::Step(Step::GettingLists),
            Event::Step(Step::CheckingAgain),
            Event::Activity(Activity::Unknown),
            line("one"),
            Event::Progress(progress(1)),
            line("two"),
            Event::Progress(progress(2)),
            Event::Notice(Notice::PackagesNotInstalled(1)),
            // The result comes through `finish`, never as an event.
            Event::Finished(Outcome::Ok),
        ] {
            writer.event(&event);
        }
        let failed = Outcome::Error(ErrorKind::TransactionChanged);
        assert!(writer.finish(&failed, Some(Notice::AuditEntryNotWritten), 200));

        let all: Vec<JobStatus> = writes.try_iter().collect();
        assert_eq!(all.len(), 2, "the first and the last, nothing in between");
        let last = &all[1];
        assert_eq!(last.step, Some(Step::CheckingAgain));
        assert_eq!(last.activity, Some(Activity::Unknown));
        assert_eq!(last.progress, Some(progress(2)));
        assert_eq!(
            texts(last),
            [(1, "one".to_string()), (2, "two".to_string())]
        );
        assert_eq!(
            last.notices,
            [
                Notice::PackagesNotInstalled(1),
                Notice::AuditEntryNotWritten
            ]
        );
        assert_eq!(last.outcome, Some(failed));
        assert_eq!(last.finished_at, Some(200));
    }

    #[test]
    fn only_the_latest_lines_are_kept_with_their_numbers() {
        let (sink, writes) = recording(|_| Ok(()));
        let writer = StatusWriter::start(first(), NEVER, sink);
        for number in 1..=MAX_STATUS_LINES + 5 {
            writer.event(&line(&format!("line {number}")));
        }
        assert!(writer.finish(&Outcome::Ok, None, 200));
        let last = writes.try_iter().last().unwrap();
        assert_eq!(last.lines.len(), MAX_STATUS_LINES);
        assert_eq!(texts(&last)[0], (6, "line 6".to_string()));
        assert_eq!(
            texts(&last)[MAX_STATUS_LINES - 1],
            (305, "line 305".to_string())
        );
    }

    #[test]
    fn a_change_is_written_while_the_job_runs() {
        let (sink, writes) = recording(|_| Ok(()));
        let writer = StatusWriter::start(first(), Duration::from_millis(1), sink);
        writer.event(&line("working"));
        writes.recv_timeout(PATIENCE).unwrap();
        let periodic = writes.recv_timeout(PATIENCE).unwrap();
        assert_eq!(periodic.outcome, None);
        assert_eq!(texts(&periodic), [(1, "working".to_string())]);
        assert!(writer.finish(&Outcome::Ok, None, 200));
    }

    #[test]
    fn a_write_that_hangs_does_not_hold_up_the_events() {
        let (release, held) = mpsc::channel::<()>();
        let (entered, inside) = mpsc::channel::<()>();
        let count = Arc::new(Mutex::new(0));
        let sink: Sink = Box::new(move |_| {
            let mut count = count.lock().unwrap();
            *count += 1;
            // The second write (the first periodic one) hangs until released.
            if *count == 2 {
                entered.send(()).unwrap();
                held.recv_timeout(PATIENCE).unwrap();
            }
            Ok(())
        });
        let writer = StatusWriter::start(first(), Duration::from_millis(1), sink);
        writer.event(&line("one"));
        inside.recv_timeout(PATIENCE).unwrap();
        for _ in 0..1000 {
            writer.event(&line("more"));
        }
        release.send(()).unwrap();
        assert!(writer.finish(&Outcome::Ok, None, 200));
    }

    #[test]
    fn after_a_failed_write_only_the_result_is_tried_once_more() {
        // The first write fails (a full /run): no periodic writes, one try with the result.
        let (sink, writes) = recording(|_| Err(io::ErrorKind::StorageFull.into()));
        let writer = StatusWriter::start(first(), Duration::ZERO, sink);
        for _ in 0..50 {
            writer.event(&line("x"));
        }
        assert!(!writer.finish(&Outcome::Ok, None, 200));
        let all: Vec<JobStatus> = writes.try_iter().collect();
        assert_eq!(all.len(), 2, "{all:?}");
        assert_eq!(all[1].outcome, Some(Outcome::Ok));

        // A periodic write fails: the same, and the job is reported as not fully written even if the last one works.
        let (sink, writes) = recording(|number| {
            if number == 1 {
                Err(io::ErrorKind::StorageFull.into())
            } else {
                Ok(())
            }
        });
        let writer = StatusWriter::start(first(), Duration::from_millis(1), sink);
        writer.event(&line("x"));
        writes.recv_timeout(PATIENCE).unwrap();
        writes.recv_timeout(PATIENCE).unwrap();
        for _ in 0..50 {
            writer.event(&line("y"));
        }
        assert!(!writer.finish(&Outcome::Ok, None, 200));
        let rest: Vec<JobStatus> = writes.try_iter().collect();
        assert_eq!(rest.len(), 1, "{rest:?}");
        assert_eq!(rest[0].outcome, Some(Outcome::Ok));
    }
}
