//! The job lock and the status file, `/run/tidewise-job/` (decision 0013, WBS 6.25a, threat T-27).
//!
//! A reopened app may watch a job, never control it. So the helper that runs a job holds a kernel `flock` for as long as
//! the job lasts (dropped by the kernel if the helper dies: nothing can go stale) and writes what it knows into
//! `status.json`, which anyone may read. The helper never reads that file back and nothing here deletes anything.
//!
//! Writing is done by a thread of its own: [`StatusWriter::event`] only changes memory, so the loop that supervises
//! pacman never waits for a write. A write that fails never touches the job.

use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use rustix::fs::{FlockOperation, OFlags, flock};
use rustix::io::Errno;
use tidewise_helper_protocol::{
    Event, JobStatus, MAX_STATUS_LINES, MAX_STATUS_NOTICES, Notice, Outcome, StatusLine,
    status_json,
};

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
    file: File,
}

impl Drop for JobLock {
    /// Unlocks, rather than only closing: a `flock` lasts as long as any copy of the descriptor, and a child that is
    /// between `fork` and `exec` has one. A failure changes nothing: closing follows.
    fn drop(&mut self) {
        let _ = flock(&self.file, FlockOperation::Unlock);
    }
}

impl JobDir {
    /// `/run/tidewise-job`, which must be root's.
    pub fn open_default() -> Result<JobDir, JobError> {
        JobDir::open_verified(Path::new(JOB_DIR), 0)
    }

    /// Creates `path` (mode 0755) if it is missing, then verifies it: a real folder, owned by `owner`, mode exactly
    /// 0755. Anything else is refused, never repaired. For `open_default` and the unit tests (a temporary folder).
    pub(crate) fn open_verified(path: &Path, owner: u32) -> Result<JobDir, JobError> {
        match DirBuilder::new().mode(0o755).create(path) {
            Ok(()) => {}
            // Already there, or made by someone else just now: judged below like any other.
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(_) => return Err(JobError::Unusable),
        }
        // symlink_metadata does not follow a symlink, so a symlink is not a directory here.
        let meta = fs::symlink_metadata(path).map_err(|_| JobError::Unusable)?;
        if !meta.is_dir() || meta.uid() != owner || meta.mode() & 0o7777 != 0o755 {
            return Err(JobError::Unusable);
        }
        Ok(JobDir {
            path: path.to_path_buf(),
            owner,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Takes the job lock without waiting.
    pub fn lock(&self) -> Result<JobLock, JobError> {
        // std opens with O_CLOEXEC, so pacman and what its hooks leave behind never hold the lock.
        let file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(OFlags::NOFOLLOW.bits() as i32)
            .open(self.path.join(LOCK_FILE))
            .map_err(|_| JobError::Unusable)?;
        let meta = file.metadata().map_err(|_| JobError::Unusable)?;
        if !meta.is_file() || meta.uid() != self.owner || meta.mode() & 0o7777 != 0o600 {
            return Err(JobError::Unusable);
        }
        match flock(&file, FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => Ok(JobLock { file }),
            Err(Errno::WOULDBLOCK) => Err(JobError::Busy),
            Err(_) => Err(JobError::Unusable),
        }
    }

    /// Replaces `status.json` with `status`, whole: a reader sees one old file or one new file.
    pub fn write(&self, status: &JobStatus) -> io::Result<()> {
        let mut staged = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o644)
            .custom_flags(OFlags::NOFOLLOW.bits() as i32)
            .open(self.path.join(STAGED_FILE))?;
        staged.set_permissions(fs::Permissions::from_mode(0o644))?;
        staged.write_all(&status_json(status))?;
        replace_status_file(&self.path)
    }

    /// Empties an earlier job's `status.json` in place, so that it cannot pass for the current job's (review 6.25a
    /// R-01). It needs no new block or inode, so it works on a full `/run`, and nothing is deleted. Only the helper's
    /// own file is touched: opened without following a link, then judged (a regular file, the owner's, mode 0644) before
    /// anything changes. With no file there, nothing is made.
    fn empty_status(&self) -> io::Result<()> {
        let old = OpenOptions::new()
            .write(true)
            .custom_flags(OFlags::NOFOLLOW.bits() as i32)
            .open(self.path.join(STATUS_FILE))?;
        let meta = old.metadata()?;
        if !meta.is_file() || meta.uid() != self.owner || meta.mode() & 0o7777 != 0o644 {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        old.set_len(0)
    }

    /// The sink of one job: `write` (in production [`JobDir::write`]) into this folder. If the job's first write fails,
    /// the earlier job's status is emptied.
    pub fn sink(
        self,
        mut write: impl FnMut(&JobDir, &JobStatus) -> io::Result<()> + Send + 'static,
    ) -> Sink {
        let mut first = true;
        Box::new(move |status| {
            let written = write(&self, status);
            if first && written.is_err() {
                // Nothing to do if even this fails: the journal already says the status was not written.
                let _ = self.empty_status();
            }
            first = false;
            written
        })
    }
}

/// The one rename of the job status (decision 0013, approved by name): the staged file over the status file, both fixed
/// names inside the job folder. It deletes nothing but the previous status, which the helper itself wrote.
#[expect(
    clippy::disallowed_methods,
    reason = "decision 0013: status.json.new renamed over status.json in the job folder, so a reader sees one whole file; both are the helper's own"
)]
fn replace_status_file(dir: &Path) -> io::Result<()> {
    fs::rename(dir.join(STAGED_FILE), dir.join(STATUS_FILE))
}

/// Where a status goes. Production: [`JobDir::sink`].
pub type Sink = Box<dyn FnMut(&JobStatus) -> io::Result<()> + Send>;

/// The writer thread's body.
type Body = Box<dyn FnOnce() -> bool + Send>;
/// Starts the writer thread.
type Spawn = fn(Body) -> io::Result<JoinHandle<bool>>;

fn spawn_writer(body: Body) -> io::Result<JoinHandle<bool>> {
    thread::Builder::new()
        .name("job-status".to_string())
        .spawn(body)
}

/// Keeps the status of one job and writes it: once at the start, then at most once per interval while it changes, and
/// once with the result. After a failed write there are no more periodic writes; the result is still tried once.
pub struct StatusWriter {
    shared: Arc<Shared>,
    /// Shared with the thread, so that `finish` can still write if there is no thread.
    sink: Arc<Mutex<Sink>>,
    /// Whether the first write worked.
    first_written: bool,
    /// `None` if the thread could not be started: then there are no periodic writes. Returns whether every write
    /// worked.
    thread: Option<JoinHandle<bool>>,
}

struct Shared {
    state: Mutex<State>,
    changed: Condvar,
}

struct State {
    status: JobStatus,
    /// The number of the latest output line.
    lines_seen: u64,
    dirty: bool,
    done: bool,
}

impl Shared {
    /// A panic elsewhere must not become a second one here, so a poisoned lock is used as it is.
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl State {
    fn take(&mut self, event: &Event) {
        match event {
            Event::Progress(progress) => self.status.progress = Some(*progress),
            Event::Step(step) => self.status.step = Some(*step),
            Event::Activity(activity) => self.status.activity = Some(activity.clone()),
            Event::Notice(notice) => self.notice(*notice),
            Event::Output(text) => {
                self.lines_seen += 1;
                if self.status.lines.len() >= MAX_STATUS_LINES {
                    self.status.lines.remove(0);
                }
                self.status.lines.push(StatusLine {
                    number: self.lines_seen,
                    text: text.clone(),
                });
            }
            Event::Freed(freed) => self.status.freed = Some(*freed),
            // Both bounded by the helper itself: a name per confirmed file, and at most 16 folders.
            Event::RemovedFiles(removed) => {
                self.status
                    .removed_files
                    .extend(removed.names.iter().cloned());
            }
            Event::FolderSkipped(folder) => self.status.skipped_folders.push(folder.clone()),
            // The result comes through `finish`, once the helper has decided it.
            Event::Finished(_) => return,
        }
        self.dirty = true;
    }

    fn notice(&mut self, notice: Notice) {
        if self.status.notices.len() < MAX_STATUS_NOTICES {
            self.status.notices.push(notice);
        }
    }
}

impl StatusWriter {
    /// Writes `first` before returning, then starts the thread.
    pub fn start(first: JobStatus, interval: Duration, sink: Sink) -> StatusWriter {
        StatusWriter::start_with(first, interval, sink, spawn_writer)
    }

    /// `start`, with the way the thread is started as an argument, so that a start that fails can be tested.
    fn start_with(
        first: JobStatus,
        interval: Duration,
        mut sink: Sink,
        spawn: Spawn,
    ) -> StatusWriter {
        let written = sink(&first).is_ok();
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                status: first,
                lines_seen: 0,
                dirty: false,
                done: false,
            }),
            changed: Condvar::new(),
        });
        let sink = Arc::new(Mutex::new(sink));
        let (for_thread, its_sink) = (Arc::clone(&shared), Arc::clone(&sink));
        let thread = spawn(Box::new(move || {
            write_loop(&for_thread, interval, &its_sink, written)
        }))
        .ok();
        StatusWriter {
            shared,
            sink,
            first_written: written,
            thread,
        }
    }

    /// Takes in one event of the job. Never waits for a write.
    pub fn event(&self, event: &Event) {
        self.shared.lock().take(event);
        self.shared.changed.notify_one();
    }

    /// Writes the result and ends the thread. `false` if any write of this job failed.
    pub fn finish(self, outcome: &Outcome, notice: Option<Notice>, finished_at: u64) -> bool {
        {
            let mut state = self.shared.lock();
            if let Some(notice) = notice {
                state.notice(notice);
            }
            state.status.outcome = Some(outcome.clone());
            state.status.finished_at = Some(finished_at);
            state.done = true;
        }
        self.shared.changed.notify_one();
        match self.thread {
            Some(thread) => thread.join().unwrap_or(false),
            // No thread: the result is written here (review 6.25a R-04).
            None => {
                let result = self.shared.lock().status.clone();
                write(&self.sink, &result) && self.first_written
            }
        }
    }
}

/// One write. Returns whether it worked.
fn write(sink: &Mutex<Sink>, status: &JobStatus) -> bool {
    let mut sink = sink.lock().unwrap_or_else(PoisonError::into_inner);
    (*sink)(status).is_ok()
}

/// The thread: waits for changes, writes at most one per `interval`, never while holding the lock. Returns whether
/// every write worked, the first one (`written`) included.
fn write_loop(shared: &Shared, interval: Duration, sink: &Mutex<Sink>, mut written: bool) -> bool {
    let mut last = Instant::now();
    let mut state = shared.lock();
    while !state.done {
        if !written || !state.dirty {
            state = shared
                .changed
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
            continue;
        }
        let since = last.elapsed();
        if since < interval {
            state = shared
                .changed
                .wait_timeout(state, interval - since)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
            continue;
        }
        let snapshot = state.status.clone();
        state.dirty = false;
        drop(state);
        written = write(sink, &snapshot);
        last = Instant::now();
        state = shared.lock();
    }
    let result = state.status.clone();
    drop(state);
    let result_written = write(sink, &result);
    written && result_written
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
        Action, Activity, Details, ErrorKind, ListBytes, MAX_LISTS, MAX_OUTPUT_BYTES,
        MAX_STATUS_BYTES, MAX_STATUS_LINES, MAX_STATUS_NOTICES, MAX_TRANSACTION, OutputLine, Phase,
        Progress, RepoName, STATUS_FORMAT, Step, TransactionItem, UpdateSystem, parse_status,
        status_json,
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
            freed: None,
            removed_files: Vec::new(),
            skipped_folders: Vec::new(),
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
    fn what_a_clean_removed_and_skipped_is_kept_in_the_status() {
        let (sink, writes) = recording(|_| Ok(()));
        let writer = StatusWriter::start(first(), NEVER, sink);
        let folder = tidewise_helper_protocol::SkippedFolder {
            path: "/srv/cache".to_string(),
            reason: tidewise_helper_protocol::FolderProblem::Linked,
        };
        writer.event(&Event::FolderSkipped(folder.clone()));
        for name in ["a-1-1-any.pkg.tar.zst", "b-1-1-any.pkg.tar.zst"] {
            writer.event(&Event::RemovedFiles(
                tidewise_helper_protocol::RemovedFiles {
                    names: vec![name.to_string()],
                },
            ));
        }
        writer.finish(&Outcome::Ok, None, 200);
        let last = writes.try_iter().last().unwrap();
        assert_eq!(
            last.removed_files,
            ["a-1-1-any.pkg.tar.zst", "b-1-1-any.pkg.tar.zst"]
        );
        assert_eq!(last.skipped_folders, [folder]);
    }

    #[test]
    fn what_a_clean_freed_is_kept_in_the_status() {
        let (sink, writes) = recording(|_| Ok(()));
        let writer = StatusWriter::start(first(), Duration::from_secs(60), sink);
        let freed = tidewise_helper_protocol::Freed {
            files: 2,
            bytes: 8192,
            linked_files: 1,
        };
        writer.event(&Event::Freed(freed));
        assert!(writer.finish(&Outcome::Ok, None, 200));
        let last = writes.try_iter().last().unwrap();
        assert_eq!(last.freed, Some(freed));
    }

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

    /// A copy of the descriptor (a child between `fork` and `exec` has one) must not keep a released lock held.
    #[test]
    fn dropping_the_lock_frees_it_even_while_a_copy_of_its_descriptor_lives() {
        let temp = TempDir::new("job-lock-copy");
        let job = dir(&temp);
        let held = job.lock().unwrap();
        let copy = held.file.try_clone().unwrap();
        drop(held);
        job.lock().unwrap();
        drop(copy);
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

    // ---- a first write that fails (review 6.25a R-01) -------------------------------------------------------

    /// An earlier job's status, as `write` leaves it.
    fn earlier(job: &JobDir) -> Vec<u8> {
        let mut status = first();
        status.outcome = Some(Outcome::Ok);
        status.finished_at = Some(150);
        job.write(&status).unwrap();
        fs::read(job.path().join(STATUS_FILE)).unwrap()
    }

    /// One job whose first write meets a full `/run`; later writes get `later`.
    fn job_with_a_failed_first_write(
        job: JobDir,
        later: fn(&JobDir, &JobStatus) -> io::Result<()>,
    ) {
        let mut writes = 0;
        let sink = job.sink(move |folder, status| {
            writes += 1;
            if writes == 1 {
                Err(io::ErrorKind::StorageFull.into())
            } else {
                later(folder, status)
            }
        });
        let writer = StatusWriter::start(first(), NEVER, sink);
        assert!(!writer.finish(&Outcome::Ok, None, 200));
    }

    fn full(_: &JobDir, _: &JobStatus) -> io::Result<()> {
        Err(io::ErrorKind::StorageFull.into())
    }

    #[test]
    fn a_failed_first_write_empties_the_earlier_status_in_place() {
        let temp = TempDir::new("job-stale");
        let job = dir(&temp);
        let path = job.path().join(STATUS_FILE);
        earlier(&job);
        let inode = fs::metadata(&path).unwrap().ino();
        job_with_a_failed_first_write(job, full);
        let meta = fs::metadata(&path).unwrap();
        assert_eq!(meta.len(), 0, "the old \"ok\" must not stand for this job");
        assert_eq!(
            (meta.ino(), mode_of(&path)),
            (inode, 0o644),
            "emptied, not replaced"
        );
    }

    #[test]
    fn a_later_write_that_works_replaces_the_emptied_status() {
        let temp = TempDir::new("job-stale-then-ok");
        let job = dir(&temp);
        let path = job.path().join(STATUS_FILE);
        earlier(&job);
        job_with_a_failed_first_write(job, JobDir::write);
        let status = parse_status(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(status.finished_at, Some(200));
    }

    #[test]
    fn only_a_failed_first_write_empties_anything() {
        let temp = TempDir::new("job-stale-later");
        let job = dir(&temp);
        let path = job.path().join(STATUS_FILE);
        let mut writes = 0;
        let sink = job.sink(move |folder, status| {
            writes += 1;
            if writes == 1 {
                folder.write(status)
            } else {
                Err(io::ErrorKind::StorageFull.into())
            }
        });
        let writer = StatusWriter::start(first(), NEVER, sink);
        assert!(!writer.finish(&Outcome::Ok, None, 200));
        // This job's own first status stays.
        assert_eq!(parse_status(&fs::read(&path).unwrap()), Ok(first()));
    }

    #[test]
    fn a_failed_first_write_creates_nothing_where_there_was_no_status() {
        let temp = TempDir::new("job-stale-none");
        let job = dir(&temp);
        let path = job.path().join(STATUS_FILE);
        job_with_a_failed_first_write(job, full);
        assert!(fs::symlink_metadata(&path).is_err());
    }

    /// Only the helper's own file is emptied: a regular file, the owner's, mode 0644.
    #[test]
    fn a_status_that_is_not_what_it_must_be_is_left_alone() {
        let temp = TempDir::new("job-stale-odd");

        let job = dir_at(&temp.join("mode"));
        let path = job.path().join(STATUS_FILE);
        earlier(&job);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        job_with_a_failed_first_write(job, full);
        assert!(fs::metadata(&path).unwrap().len() > 0);

        let job = dir_at(&temp.join("link"));
        let target = temp.join("target");
        fs::write(&target, b"keep").unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o644)).unwrap();
        symlink(&target, job.path().join(STATUS_FILE)).unwrap();
        job_with_a_failed_first_write(job, full);
        assert_eq!(fs::read(&target).unwrap(), b"keep");

        let job = dir_at(&temp.join("owner"));
        let path = job.path().join(STATUS_FILE);
        let old = earlier(&job);
        let elsewhere = JobDir {
            path: job.path().to_path_buf(),
            owner: me() + 1,
        };
        job_with_a_failed_first_write(elsewhere, full);
        assert_eq!(fs::read(&path).unwrap(), old);
    }

    /// The reader refuses anything bigger than `MAX_STATUS_BYTES`, so the biggest status the helper can build must fit.
    #[test]
    fn the_biggest_status_fits_the_readers_cap() {
        let mut status = first();
        let longest = TransactionItem {
            repo: "r".repeat(64),
            name: "n".repeat(128),
            version: "1".repeat(64),
        };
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
        status.progress = Some(Progress {
            phase: Phase::Downloading,
            current: u32::MAX,
            total: u32::MAX,
        });
        status.step = Some(Step::VerifyingDownloads);
        let list = ListBytes {
            repo: RepoName::new(&"r".repeat(64)).unwrap(),
            bytes: u64::MAX,
            done: false,
        };
        status.activity = Some(Activity::Lists(vec![list; MAX_LISTS]));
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

    /// Review 6.25a R-04: at the task limit there is no writer thread. The result must still reach the file.
    #[test]
    fn without_a_writer_thread_the_result_is_still_written() {
        let (sink, writes) = recording(|_| Ok(()));
        let writer = StatusWriter::start_with(first(), NEVER, sink, |_| {
            Err(io::ErrorKind::WouldBlock.into())
        });
        writer.event(&line("one"));
        assert!(writer.finish(&Outcome::Ok, None, 200));
        let all: Vec<JobStatus> = writes.try_iter().collect();
        assert_eq!(all.len(), 2, "{all:?}");
        assert_eq!(all[1].outcome, Some(Outcome::Ok));
        assert_eq!(texts(&all[1]), [(1, "one".to_string())]);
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
