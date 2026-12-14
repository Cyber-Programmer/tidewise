//! The whole start, in order (threats T-01, T-02, T-07, T-08, T-14, T-15).
//!
//! `run` takes everything it needs as arguments: the facts about the process (`Facts`, gathered by `main`), stdin,
//! stdout, stderr and a log function. Nothing here touches the real system, so every branch is a unit test.
//!
//! Order of the start checks, each one refusing before the next is looked at:
//! 1. the effective user id is 0 (`uid`)
//! 2. only the expected file descriptors are open (`fds`)
//! 3. SIGCHLD is not ignored (`signals`)
//! 4. the resource limits were reset (`env`, done by `main`; the result is passed in)
//! 5. the out-of-memory score is acceptable (`env`, done by `main`; the result is passed in)
//! 6. the working directory is `/` (done by `main`; the result is passed in, and moving to `/` is harmless even when
//!    a later check refuses)
//! 7. argv is exactly the program name and one summary (`args`)
//!
//! Then, before stdin is read, where the job runs (decision 0012, `protect`): in this process if it is already in its
//! job scope (or in a container without systemd); otherwise this helper starts the scope, waits, writes one `job_scope`
//! journal entry and exits with the code it got; or it refuses (`CannotProtectJob`).
//!
//! Only then is stdin read (`input`, capped, with a deadline for the whole request) and the request decided (`gate`). A
//! refused request gets one journal entry and one result line. An accepted one gets a journal entry (before any pacman
//! command), a runner (made only now), the job (`flows`) with its progress and notice lines on stdout, a second journal
//! entry with the outcome, and the final line. If either entry could not be written, one notice says so just before the
//! final line: a journal that is down never stops a job (pacman's own log still records every package change). A refusal
//! to start prints one fixed sentence on **stderr**, nothing on stdout, writes no journal entry, and never reads stdin.
//!
//! **stdin and stdout belong to the caller** (review 5.8 R-04, question 34), so neither is used by the thread that watches
//! pacman. stdin is read by a thread with a deadline (`input::read_within`); stdout is written by a thread behind a
//! bounded queue (`writer`): progress lines never wait and are dropped and counted when there is no room, notices and
//! the final line wait for room inside one 5 s budget. A caller that never reads or never writes costs the helper at
//! most those waits and changes no result.
//!
//! Exit codes:
//! - `0` the job finished: the final line is `{"finished":"ok"}`
//! - `1` the request was refused or the job stopped: the exit code is the outcome, whether or not the final line
//!   saying so could be delivered (a caller that does not read can make it undeliverable)
//! - `2` refused to start (see `StartRefusal`)
//! - `3` refused to start because the job could not be protected (`CannotProtectJob`, decision 0012); `pkexec` itself
//!   uses 126 and 127 (`pkexec(1)`)
//!
//! The outer helper passes on whatever its job scope returned (1 if that was killed by a signal).
//!
//! Output never goes through `println!` and friends: they panic when stdout or stderr is closed or full. `write_line`
//! returns the error, and its callers ignore it on purpose: the exit code and the journal entry must not depend on
//! whether anyone is still listening.

use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tidewise_helper_protocol::{
    ErrorKind, Event, JobStatus, Notice, Outcome, Request, STATUS_FORMAT, event_line,
};

use crate::args::{ArgsError, caller_uid, summary_arg};
use crate::fds::{FdEntry, check_fds};
use crate::flows::{RemovalCheck, job_folder_unusable, run_job};
use crate::gate::{Decision, decide};
use crate::input::read_within;
use crate::job_status::{JobDir, JobError, JobLock, StatusWriter, WRITE_INTERVAL};
use crate::journal::{Notes, Stage, record};
use crate::protect::{Placement, System, placement, unit_name};
use crate::runner::Runner;
use crate::signals::child_signal_ignored;
use crate::uid::is_root;
use crate::writer::{BoundedWriter, Limits};

/// The job finished.
pub const EXIT_OK: u8 = 0;
/// A result line with an error was printed.
pub const EXIT_ERROR_LINE: u8 = 1;
/// The helper refused to start.
pub const EXIT_REFUSED_TO_START: u8 = 2;
/// It refused to start because the job could not be protected from a logout or restart (`CannotProtectJob`, WBS 6.7b).
pub const EXIT_CANNOT_PROTECT_JOB: u8 = 3;

/// What `main` found out about the process before calling `run`.
#[derive(Debug)]
pub struct Facts {
    /// `/proc/self/fd`, as read by `fds::read_fd_entries`.
    pub fds: io::Result<Vec<FdEntry>>,
    /// Our own process id (to recognise our own directory listing among the descriptors).
    pub own_pid: u32,
    /// The text of `/proc/self/status`.
    pub status: io::Result<String>,
    /// The result of `chdir("/")`.
    pub chdir: io::Result<()>,
    /// The result of `env::reset_limits()` (review 5.8 R-03).
    pub limits: io::Result<()>,
    /// The result of `env::reset_oom_score()` (review 5.8, question 37).
    pub oom: io::Result<()>,
    /// argv, program name first.
    pub args: Vec<OsString>,
    /// The `PKEXEC_UID` variable.
    pub pkexec_uid: Option<OsString>,
    /// Where this process runs (decision 0012).
    pub system: System,
}

/// Why the helper did not start. Each has one fixed sentence; nothing from the caller is ever repeated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartRefusal {
    CannotCheckFds,
    UnexpectedFd,
    ChildSignalIgnored,
    CannotResetLimits,
    CannotResetOomScore,
    CannotCheckUser,
    NotRoot,
    CannotChangeDirectory,
    BadArguments,
    WrongProgramPath,
    /// The job could not be moved out of the caller's session (decision 0012).
    CannotProtectJob,
}

impl StartRefusal {
    /// The fixed code of this refusal, as it appears in the journal when one is written.
    pub fn code(self) -> &'static str {
        match self {
            Self::CannotCheckFds => "cannot_check_fds",
            Self::UnexpectedFd => "unexpected_fd",
            Self::ChildSignalIgnored => "child_signal_ignored",
            Self::CannotResetLimits => "cannot_reset_limits",
            Self::CannotResetOomScore => "cannot_reset_oom_score",
            Self::CannotCheckUser => "cannot_check_user",
            Self::NotRoot => "not_root",
            Self::CannotChangeDirectory => "cannot_change_directory",
            Self::BadArguments => "bad_arguments",
            Self::WrongProgramPath => "wrong_program_path",
            Self::CannotProtectJob => "cannot_protect_job",
        }
    }

    /// The exit code of this refusal: 2, except for the one the app has words of its own for.
    pub fn exit_code(self) -> u8 {
        match self {
            Self::CannotProtectJob => EXIT_CANNOT_PROTECT_JOB,
            _ => EXIT_REFUSED_TO_START,
        }
    }

    /// True if this refusal writes a journal entry: every one that comes after the root check. Before it (the user
    /// cannot be checked, or is not root) the helper stays silent, because anyone can start it by hand.
    pub fn is_journaled(self) -> bool {
        !matches!(self, Self::CannotCheckUser | Self::NotRoot)
    }

    /// The sentence printed on stderr.
    pub fn text(self) -> &'static str {
        match self {
            Self::CannotCheckFds => {
                "tidewise-helper: could not check the open files, so it did not start. Nothing was changed."
            }
            Self::UnexpectedFd => {
                "tidewise-helper: it was started with unexpected open files, so it did not start. Nothing was changed."
            }
            Self::ChildSignalIgnored => {
                "tidewise-helper: it was started with the child-exit signal ignored, or that could not be checked, so it did not start. Nothing was changed."
            }
            Self::CannotResetLimits => {
                "tidewise-helper: could not reset its resource limits, so it did not start. Nothing was changed."
            }
            Self::CannotResetOomScore => {
                "tidewise-helper: could not bring its out-of-memory score down to an acceptable value, so it did not start. Nothing was changed."
            }
            Self::CannotCheckUser => {
                "tidewise-helper: could not check which user it runs as, so it did not start. Nothing was changed."
            }
            Self::NotRoot => {
                "tidewise-helper: it must be started as root through pkexec, so it did not start. Nothing was changed."
            }
            Self::CannotChangeDirectory => {
                "tidewise-helper: could not move to the root folder, so it did not start. Nothing was changed."
            }
            Self::BadArguments => {
                "tidewise-helper: it must be started with exactly one argument, the summary, so it did not start. Nothing was changed."
            }
            Self::WrongProgramPath => {
                "tidewise-helper: it was not started under its own installed name, so it did not start. Nothing was changed."
            }
            Self::CannotProtectJob => {
                "tidewise-helper: could not protect this job from a logout or restart, so it did not start. Nothing was changed."
            }
        }
    }
}

/// Writes `line` and a new line in one call, then flushes. The error is returned, never a panic.
pub fn write_line(out: &mut impl Write, line: &str) -> io::Result<()> {
    let mut bytes = String::with_capacity(line.len() + 1);
    bytes.push_str(line);
    bytes.push('\n');
    out.write_all(bytes.as_bytes())?;
    out.flush()
}

/// What the start checks hand on: the raw summary argument, and what decides where the job runs.
struct Started {
    summary: Vec<u8>,
    system: System,
    own_pid: u32,
}

/// A refusal to start: the audit trail first, as for a refused request, then the fixed sentence on stderr. A refusal
/// before the root check stays silent in the journal: anyone can start the helper by hand. A failed write changes
/// nothing: the exit code is the answer.
fn refuse(
    refusal: StartRefusal,
    caller: Option<u32>,
    stderr: &mut impl Write,
    log: &mut dyn FnMut(&[u8]) -> bool,
) -> u8 {
    if refusal.is_journaled() {
        let _ = log(&record(caller, Stage::StartRefused(refusal.code()), None));
    }
    let _ = write_line(stderr, refusal.text());
    refusal.exit_code()
}

/// The seven start checks, in order. The first one that fails decides.
fn start(facts: Facts) -> Result<Started, StartRefusal> {
    // Root first: for someone who started the helper by hand, "must be started as root" is the useful message, and
    // a caller's extra descriptors (a CI runner hands out some) must not hide it. Both checks refuse before
    // anything is done, so the order does not change what the helper allows.
    let status = facts.status.map_err(|_| StartRefusal::CannotCheckUser)?;
    if !is_root(&status) {
        return Err(StartRefusal::NotRoot);
    }

    let entries = facts.fds.map_err(|_| StartRefusal::CannotCheckFds)?;
    check_fds(&entries, facts.own_pid).map_err(|_| StartRefusal::UnexpectedFd)?;

    // An ignored SIGCHLD survives pkexec and would make every wait for pacman fail (review 5.8 R-01). Unknown counts
    // as ignored: this is a look, and only a clear "no" lets the start go on.
    if child_signal_ignored(&status) != Some(false) {
        return Err(StartRefusal::ChildSignalIgnored);
    }

    // The caller's resource limits were reset by `main` (review 5.8 R-03); a reset that failed means the limits are
    // not ours, so the helper does not start. A low limit of the caller is not a reason to refuse: it was replaced.
    facts.limits.map_err(|_| StartRefusal::CannotResetLimits)?;

    // The caller's out-of-memory score survives pkexec too: raised to 1000 it would make the OOM killer pick root
    // pacman first. `main` wrote 0 and read it back; a value above the accepted one, or none, means the helper is not
    // a root that can lower it (question 37).
    facts.oom.map_err(|_| StartRefusal::CannotResetOomScore)?;

    facts
        .chdir
        .map_err(|_| StartRefusal::CannotChangeDirectory)?;

    let summary = summary_arg(facts.args).map_err(|error| match error {
        ArgsError::WrongCount => StartRefusal::BadArguments,
        ArgsError::WrongProgramPath => StartRefusal::WrongProgramPath,
    })?;
    Ok(Started {
        summary,
        system: facts.system,
        own_pid: facts.own_pid,
    })
}

/// Makes the runner for a job, only after a request was accepted (so a refused request never touches the work folder).
pub type MakeRunner<'a> = &'a mut dyn FnMut() -> Result<Box<dyn Runner>, ErrorKind>;

/// The job folder (`/run/tidewise-job`, decision 0013), asked for only once a request has been accepted.
pub type OpenJob<'a> = &'a mut dyn FnMut() -> Result<JobDir, JobError>;

/// Starts the job scope and waits for it: (this process id, the summary, the caller's id) to the exit code
/// (decision 0012). `Err` when `systemd-run` could not be started at all.
pub type StartJob<'a> = &'a mut dyn FnMut(u32, &[u8], Option<u32>) -> io::Result<u8>;

// ---- what the caller controls (review 5.8 R-04, question 34; decided 18 Nov 2026) ------------------------------------

/// How long the helper waits for the whole request on stdin. pkexec asks for the password *before* the helper starts, so
/// the app's request is already waiting in the pipe: a caller that needs longer than this is not the app.
pub const STDIN_DEADLINE: Duration = Duration::from_secs(10);
/// How long the notices and the final result line may wait, in all, for a reader that is not reading (`writer.rs`).
pub const FINAL_WRITE_DEADLINE: Duration = Duration::from_secs(5);
/// Most output lines queued for the writer.
pub const LINE_QUEUE: usize = 1024;
/// Most bytes queued for the writer (a line is at most `MAX_EVENT_LINE_BYTES`, 16 KiB: 1024 of them would be 16 MiB).
pub const QUEUE_BYTES: usize = 1024 * 1024;

/// The two waits the caller can make the helper do. `main` uses the default; tests use short ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Deadlines {
    pub stdin: Duration,
    pub final_write: Duration,
}

impl Default for Deadlines {
    fn default() -> Self {
        Deadlines {
            stdin: STDIN_DEADLINE,
            final_write: FINAL_WRITE_DEADLINE,
        }
    }
}

/// Runs the whole start and returns the exit code. `log` returns whether the entry was written.
///
/// stdin and stdout are handed over (`Send + 'static`): stdin to a thread that reads it with a deadline, stdout to the
/// writer thread. Neither is ever touched by the thread that supervises pacman. stderr is only used for a refusal to
/// start, before anything is held.
#[expect(
    clippy::too_many_arguments,
    reason = "each argument is one thing the unit tests replace with a fake; `main` is the only other caller"
)]
pub fn run(
    facts: Facts,
    stdin: impl Read + Send + 'static,
    stdout: impl Write + Send + 'static,
    stderr: &mut impl Write,
    log: &mut dyn FnMut(&[u8]) -> bool,
    make_runner: MakeRunner,
    open_job: OpenJob,
    start_job: StartJob,
    deadlines: Deadlines,
) -> u8 {
    // The caller's id is read first so that a refusal can carry it too (for the log only: it never decides anything).
    let caller = caller_uid(facts.pkexec_uid.clone());
    let started = match start(facts) {
        Ok(started) => started,
        Err(refusal) => return refuse(refusal, caller, stderr, log),
    };

    // Where the job runs (decision 0012). Before stdin is touched: the request is for the helper that runs the job.
    let protected = match placement(&started.system) {
        Placement::Protected => true,
        Placement::InPlace => false,
        Placement::Refuse => {
            return refuse(StartRefusal::CannotProtectJob, caller, stderr, log);
        }
        // The outer helper only starts the scope and waits: it reads nothing and prints nothing.
        Placement::Start => {
            return match start_job(started.own_pid, &started.summary, caller) {
                Ok(exit) => {
                    let unit = unit_name(started.own_pid);
                    let stage = Stage::JobScope { unit: &unit, exit };
                    let _ = log(&record(caller, stage, None));
                    exit
                }
                Err(_) => refuse(StartRefusal::CannotProtectJob, caller, stderr, log),
            };
        }
    };

    // A deadline for the whole request: a stdin that stays silent is a malformed request, and nothing is held yet.
    let input = read_within(stdin, deadlines.stdin);
    // From here on, stdout belongs to the writer thread. Made only after the start checks, which print nothing on stdout.
    let out = BoundedWriter::start(
        stdout,
        Limits {
            lines: LINE_QUEUE,
            bytes: QUEUE_BYTES,
            final_wait: deadlines.final_write,
        },
    );

    match decide(&started.summary, input) {
        Decision::Refused(verdict) => {
            let outcome = Outcome::Error(verdict.error);
            // The audit trail first, so it exists even if nobody is listening to stdout any more.
            let written = log(&record(
                caller,
                Stage::Finished(&outcome, Notes::default()),
                verdict.summary.as_deref(),
            ));
            finish(&out, &outcome, !written)
        }
        Decision::Accepted { request, summary } => {
            // Before any pacman command, so a helper that is killed later still left a trace that a job began.
            let stage = Stage::Accepted { protected };
            let accepted_written = log(&record(caller, stage, Some(&summary)));

            // The job lock first, before anything of the job exists (decision 0013, lock order). `job` is the writer of
            // the status file and the held lock.
            let (job, refused) = match take_job(open_job) {
                Ok((folder, lock)) => {
                    let first = first_status(&request, started.own_pid, caller);
                    let writer =
                        StatusWriter::start(first, WRITE_INTERVAL, folder.sink(JobDir::write));
                    (Some((writer, lock)), None)
                }
                Err(kind) => (None, Some(kind)),
            };

            let (outcome, notes) = match refused.map_or_else(&mut *make_runner, Err) {
                Err(kind) => (Outcome::Error(kind), Notes::default()),
                Ok(mut runner) => {
                    let result = run_job(&request, &mut *runner, &mut |event| {
                        // The status file gets every event, whether or not the app is there to read its line. Only
                        // memory is touched here: another thread writes the file.
                        if let Some((writer, _)) = &job {
                            writer.event(&event);
                        }
                        // This is called from the loop that supervises pacman, so it must never wait for the app:
                        // progress is offered to the queue and dropped (and counted) when there is no room. A notice,
                        // and what a clean freed, removed and left out, is something the user needs, so it is delivered: it
                        // waits for room, but only inside the shared 5 s budget, and never while pacman runs (flows.rs
                        // `compare_lists`; a clean starts no pacman while it removes). A delivery that fails takes the
                        // final line with it, so the app never reads "ok" with names missing (T-26 R-03).
                        let line = event_line(&event);
                        match event {
                            Event::Notice(_)
                            | Event::Freed(_)
                            | Event::RemovedFiles(_)
                            | Event::FolderSkipped(_) => {
                                out.deliver(&line);
                            }
                            _ => out.offer(&line),
                        }
                    });
                    // What the notices said goes to the journal too, and a check that did not run is said so there.
                    let notes = Notes {
                        not_installed: result.not_installed,
                        removed: result.removed,
                        removal_check_skipped: result.removal_check == RemovalCheck::Skipped,
                        incomplete: result.incomplete,
                        not_listed: result.not_listed,
                        removal_job: matches!(
                            request.action,
                            tidewise_helper_protocol::Action::Remove(_)
                        ),
                        events_dropped: u32::try_from(out.dropped()).unwrap_or(u32::MAX),
                        lines_not_shown: result.lines_not_shown,
                        lists: result.lists,
                        cache: result.cache,
                        journal: result.journal,
                    };
                    (result.outcome, notes)
                }
            };

            let finished_written = log(&record(
                caller,
                Stage::Finished(&outcome, notes),
                Some(&summary),
            ));
            let audit_failed = !(accepted_written && finished_written);

            // The status gets the result, and the lock is let go, before the app is told: whoever reads "finished"
            // finds the same in the file and can start the next job at once.
            if let Some((writer, lock)) = job {
                let notice = audit_failed.then_some(Notice::AuditEntryNotWritten);
                if !writer.finish(&outcome, notice, unix_now()) {
                    let _ = log(&record(caller, Stage::StatusNotWritten, Some(&summary)));
                }
                drop(lock);
            }
            finish(&out, &outcome, audit_failed)
        }
    }
}

/// The job folder and its lock. A lock that another helper holds means what pacman's own lock means: wait.
fn take_job(open_job: OpenJob) -> Result<(JobDir, JobLock), ErrorKind> {
    let failed = |error| match error {
        JobError::Busy => ErrorKind::DatabaseLocked,
        JobError::Unusable => job_folder_unusable(),
    };
    let folder = open_job().map_err(failed)?;
    let lock = folder.lock().map_err(failed)?;
    Ok((folder, lock))
}

/// What the status file says before anything has happened.
fn first_status(request: &Request, own_pid: u32, caller: Option<u32>) -> JobStatus {
    JobStatus {
        format: STATUS_FORMAT,
        helper_pid: own_pid,
        caller_uid: caller,
        started_at: unix_now(),
        finished_at: None,
        action: request.action.clone(),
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

/// Seconds since 1970; 0 if the clock is set before that.
fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// The last lines: a notice if an audit entry could not be written (a failed journal never stops a job, the app is
/// told instead), then the final line. Both wait for room, inside the writer's shared budget, and are never dropped
/// while the reader can still read; then it waits, inside the same budget, for the writer to be done. Returns the exit
/// code, which never depends on the reader.
fn finish(out: &BoundedWriter, outcome: &Outcome, audit_failed: bool) -> u8 {
    if audit_failed {
        out.deliver(&event_line(&Event::Notice(Notice::AuditEntryNotWritten)));
    }
    out.deliver(&event_line(&Event::Finished(outcome.clone())));
    out.finish();
    match outcome {
        Outcome::Ok => EXIT_OK,
        Outcome::Error(_) => EXIT_ERROR_LINE,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::job_status::{STAGED_FILE, STATUS_FILE};
    use crate::runner::{RunOutput, RunnerError};
    use crate::testing::{Fake, TempDir, ok, out};
    use std::io::Cursor;
    use std::os::unix::fs::MetadataExt;
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::sync::mpsc::{self, Receiver, Sender};
    use std::sync::{Arc, Mutex};
    use tidewise_helper_protocol::{
        Action, CleanPackageCache, JobStatus, MAX_REQUEST_BYTES, PROTOCOL_VERSION, StopReason,
        TransactionItem, parse_event, parse_request, parse_status, request_json, summary,
    };

    const UPDATE: &str = include_str!("../../../tests/fixtures/helper-protocol/update-system.json");
    const UPDATE_SUMMARY: &str = "update system (3 packages)";

    const INSTALL: &str = include_str!("../../../tests/fixtures/helper-protocol/install.json");
    const INSTALL_SUMMARY: &str = "install extra/dbeaver with extra/jre-openjdk (5 packages)";
    const REAL_INSTALL_OUT: &str =
        include_str!("../../../tests/fixtures/helper-jobs/real-install-two.out");

    fn std_fds() -> Vec<FdEntry> {
        vec![
            (0, "/dev/null".to_string()),
            (1, "pipe:[1]".to_string()),
            (2, "pipe:[2]".to_string()),
            (3, "/proc/77/fd".to_string()),
        ]
    }

    /// `/proc/self/status` of a root helper; `sig_ign` is the `SigIgn:` mask (Rust itself ignores SIGPIPE: 0x1000).
    fn root_status(sig_ign: &str) -> String {
        format!("Name:\thelper\nUid:\t0\t0\t0\t0\nSigIgn:\t{sig_ign}\n")
    }

    /// The inner helper, in its job scope.
    fn inside_system() -> System {
        System {
            cgroup: Ok("0::/system.slice/tidewise-job-70.scope\n".to_string()),
            marker: true,
            systemd: true,
            container: false,
        }
    }

    /// The helper `pkexec` started, still in the app's unit.
    fn outer_system() -> System {
        System {
            cgroup: Ok(
                "0::/user.slice/user-1000.slice/user@1000.service/app.slice/x\n".to_string(),
            ),
            marker: false,
            systemd: true,
            container: false,
        }
    }

    fn good_facts(summary: &str) -> Facts {
        Facts {
            fds: Ok(std_fds()),
            own_pid: 77,
            status: Ok(root_status("0000000000001000")),
            chdir: Ok(()),
            limits: Ok(()),
            oom: Ok(()),
            args: vec![
                OsString::from("/usr/lib/tidewise/tidewise-helper"),
                OsString::from(summary),
            ],
            pkexec_uid: Some(OsString::from("1000")),
            system: inside_system(),
        }
    }

    struct Outcome1 {
        code: u8,
        stdout: String,
        stderr: String,
        logged: Vec<Vec<u8>>,
        stdin_touched: bool,
        runners_made: u32,
        /// "journal", "runner" and "out" (one per line printed), in the order they happened.
        order: Vec<&'static str>,
        /// How often the job folder was asked for.
        jobs_opened: u32,
        /// The status file after the run, if there is one.
        status: Option<JobStatus>,
    }

    /// stdin that remembers whether anyone read from it. (It is read by a thread of `run`'s, so it is shared state.)
    struct Watched {
        inner: Cursor<Vec<u8>>,
        touched: Arc<AtomicBool>,
    }

    impl Read for Watched {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.touched.store(true, Ordering::SeqCst);
            self.inner.read(buf)
        }
    }

    /// stdout that keeps what was written and notes each write in the shared order. (The writer thread writes to it,
    /// so what it keeps is shared state; `run` returns only after the writer has written everything.)
    struct Recorder {
        order: Arc<Mutex<Vec<&'static str>>>,
        bytes: Arc<Mutex<Vec<u8>>>,
    }

    impl Write for Recorder {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.order.lock().unwrap().push("out");
            self.bytes.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    type Script = Vec<Result<RunOutput, RunnerError>>;

    /// A runner factory that hands out a fake with this script.
    fn fake(script: Script) -> impl FnMut() -> Result<Box<dyn Runner>, ErrorKind> {
        move || Ok(Box::new(Fake::new(script.clone())) as Box<dyn Runner>)
    }

    /// Everything wired with fakes. Journal entries from number `journal_fails_from` on report "not written".
    fn go_with(
        facts: Facts,
        stdin: &[u8],
        make: &mut dyn FnMut() -> Result<Box<dyn Runner>, ErrorKind>,
        journal_fails_from: usize,
    ) -> Outcome1 {
        go_placed(facts, stdin, make, journal_fails_from, &mut no_job)
    }

    /// For a helper that must run its job itself.
    fn no_job(_: u32, _: &[u8], _: Option<u32>) -> io::Result<u8> {
        panic!("no job scope was expected")
    }

    fn go_placed(
        facts: Facts,
        stdin: &[u8],
        make: &mut dyn FnMut() -> Result<Box<dyn Runner>, ErrorKind>,
        journal_fails_from: usize,
        start_job: StartJob,
    ) -> Outcome1 {
        let temp = TempDir::new("run-job");
        go_in(
            facts,
            stdin,
            make,
            journal_fails_from,
            start_job,
            &temp.join("job"),
        )
    }

    fn me() -> u32 {
        std::fs::metadata("/proc/self").unwrap().uid()
    }

    fn job_at(path: &Path) -> Result<JobDir, JobError> {
        JobDir::open_verified(path, me())
    }

    fn status_at(path: &Path) -> Option<JobStatus> {
        let bytes = std::fs::read(path.join(STATUS_FILE)).ok()?;
        // An empty file is "no status", as for the app.
        (!bytes.is_empty()).then(|| parse_status(&bytes).unwrap())
    }

    /// `go_placed` with the job folder at `job`.
    fn go_in(
        facts: Facts,
        stdin: &[u8],
        make: &mut dyn FnMut() -> Result<Box<dyn Runner>, ErrorKind>,
        journal_fails_from: usize,
        start_job: StartJob,
        job: &Path,
    ) -> Outcome1 {
        let touched = Arc::new(AtomicBool::new(false));
        let reader = Watched {
            inner: Cursor::new(stdin.to_vec()),
            touched: touched.clone(),
        };
        let order = Arc::new(Mutex::new(Vec::new()));
        let bytes = Arc::new(Mutex::new(Vec::new()));
        let stdout = Recorder {
            order: order.clone(),
            bytes: bytes.clone(),
        };
        let mut stderr = Vec::new();
        let mut logged: Vec<Vec<u8>> = Vec::new();
        let mut runners_made = 0u32;
        let mut jobs_opened = 0u32;
        let log_order = order.clone();
        let make_order = order.clone();
        let code = {
            let mut log = |datagram: &[u8]| -> bool {
                log_order.lock().unwrap().push("journal");
                logged.push(datagram.to_vec());
                logged.len() <= journal_fails_from
            };
            let mut counted = || {
                runners_made += 1;
                make_order.lock().unwrap().push("runner");
                make()
            };
            let mut open_job = || {
                jobs_opened += 1;
                job_at(job)
            };
            run(
                facts,
                reader,
                stdout,
                &mut stderr,
                &mut log,
                &mut counted,
                &mut open_job,
                start_job,
                Deadlines::default(),
            )
        };
        let order = order.lock().unwrap().clone();
        let stdout = bytes.lock().unwrap().clone();
        Outcome1 {
            code,
            stdout: String::from_utf8(stdout).unwrap(),
            stderr: String::from_utf8(stderr).unwrap(),
            logged,
            stdin_touched: touched.load(Ordering::SeqCst),
            runners_made,
            order,
            jobs_opened,
            status: status_at(job),
        }
    }

    /// For requests that must be refused: a runner is available but must never be asked for.
    fn go(facts: Facts, stdin: &[u8]) -> Outcome1 {
        go_with(facts, stdin, &mut fake(Vec::new()), usize::MAX)
    }

    /// For requests that run a job: the fake pacman answers with `script`.
    fn go_job(facts: Facts, stdin: &[u8], script: Script) -> Outcome1 {
        go_with(facts, stdin, &mut fake(script), usize::MAX)
    }

    fn only_log(outcome: &Outcome1) -> String {
        assert_eq!(outcome.logged.len(), 1, "exactly one journal entry");
        String::from_utf8(outcome.logged[0].clone()).unwrap()
    }

    fn log_text(outcome: &Outcome1, index: usize) -> String {
        String::from_utf8(outcome.logged[index].clone()).unwrap()
    }

    fn install_items() -> Vec<TransactionItem> {
        match parse_request(INSTALL.as_bytes()).unwrap().action {
            Action::Install(install) => install.transaction,
            _ => panic!("the fixture is an install"),
        }
    }

    /// `-Si` of a list with nothing to provide, need or replace (the update's list check).
    fn plain_si(items: &[TransactionItem]) -> String {
        items
            .iter()
            .map(|item| {
                format!(
                    "Repository      : {}\nName            : {}\nVersion         : {}\nDescription     : t\n\
                     Architecture    : any\nURL             : https://example.invalid\nLicenses        : GPL\n\
                     Groups          : None\nProvides        : None\nDepends On      : None\n\
                     Optional Deps   : None\nConflicts With  : None\nReplaces        : None\n\
                     Download Size   : 1.00 KiB\nInstalled Size  : 1.00 KiB\nPackager        : x\n\
                     Build Date      : x\nValidated By    : None\n\n",
                    item.repo, item.name, item.version
                )
            })
            .collect()
    }

    fn print_text(items: &[TransactionItem]) -> String {
        items
            .iter()
            .map(|i| format!("{}/{} {} 1024\n", i.repo, i.name, i.version))
            .collect()
    }

    fn installed_text(items: &[TransactionItem]) -> String {
        std::iter::once("pacman 7.1.0-1\n".to_string())
            .chain(items.iter().map(|i| format!("{} {}\n", i.name, i.version)))
            .collect()
    }

    /// A check that passes: nothing to ask, and exactly these packages.
    fn passes(items: &[TransactionItem]) -> Result<RunOutput, RunnerError> {
        let words: Vec<String> = items
            .iter()
            .map(|i| format!("{}-{}", i.name, i.version))
            .collect();
        let stdout = format!(
            "resolving dependencies...\n\nPackages ({}) {}\n\n",
            items.len(),
            words.join("  ")
        );
        out(1, &stdout, ":: Proceed with download? [Y/n] ")
    }

    /// What an install with chosen providers reads after the dry run: `-Si` of the confirmed list (the chosen
    /// `jre-openjdk` provides what `dbeaver` needs), then pacman's own check, which asks nothing.
    fn check_steps() -> [Result<RunOutput, RunnerError>; 3] {
        let si: String = install_items()
            .iter()
            .map(|item| {
                let (provides, depends) = match item.name.as_str() {
                    "jre-openjdk" => ("java-runtime=25", "None"),
                    "dbeaver" => ("None", "java-runtime>=21"),
                    _ => ("None", "None"),
                };
                format!(
                    "Repository      : {}\nName            : {}\nVersion         : {}\n\
                     Description     : test\nArchitecture    : any\nURL             : x\n\
                     Licenses        : GPL\nGroups          : None\nProvides        : {provides}\n\
                     Depends On      : {depends}\nOptional Deps   : None\nConflicts With  : None\n\
                     Replaces        : None\nDownload Size   : 1.00 KiB\nInstalled Size  : 1.00 KiB\n\
                     Packager        : x\nBuild Date      : x\nValidated By    : None\n\n",
                    item.repo, item.name, item.version
                )
            })
            .collect();
        [ok("pacman 7.1.0-1\n"), ok(&si), passes(&install_items())]
    }

    /// The answers of pacman to a clean install of the fixture: -Qu, dry run, check, real run, -D, -Q.
    fn clean_install_script() -> Script {
        let items = install_items();
        vec![
            out(1, "", ""),
            ok(&print_text(&items)),
            check_steps()[0].clone(),
            check_steps()[1].clone(),
            check_steps()[2].clone(),
            ok("pacman 7.1.0-1\n"), // the providers are not installed yet
            ok(REAL_INSTALL_OUT),
            ok(""),
            ok(&installed_text(&items)),
        ]
    }

    fn lines(outcome: &Outcome1) -> Vec<&str> {
        outcome
            .stdout
            .split_inclusive('\n')
            .map(|l| l.trim_end())
            .collect()
    }

    // ---- a request that gets through the start ----------------------------------------------------------

    #[test]
    fn a_valid_install_prints_progress_then_one_ok_line_and_logs_twice() {
        let outcome = go_job(
            good_facts(INSTALL_SUMMARY),
            INSTALL.as_bytes(),
            clean_install_script(),
        );
        assert_eq!(outcome.code, EXIT_OK);
        assert_eq!(outcome.stderr, "");
        let printed = lines(&outcome);
        assert!(printed.len() >= 3, "{printed:?}");
        assert!(printed[0].starts_with("{\"progress\":"), "{printed:?}");
        assert_eq!(printed.last(), Some(&"{\"finished\":\"ok\"}"));

        assert_eq!(outcome.logged.len(), 2);
        let accepted = log_text(&outcome, 0);
        assert!(accepted.contains("TIDEWISE_STAGE=accepted\n"), "{accepted}");
        assert!(
            accepted.contains("TIDEWISE_CALLER_UID=1000\n"),
            "{accepted}"
        );
        assert!(
            accepted.contains(&format!("TIDEWISE_SUMMARY={INSTALL_SUMMARY}\n")),
            "{accepted}"
        );
        let finished = log_text(&outcome, 1);
        assert!(
            finished.contains("TIDEWISE_STAGE=finished\nTIDEWISE_OUTCOME=ok\n"),
            "{finished}"
        );
        assert!(finished.contains("PRIORITY=6\n"), "{finished}");
    }

    #[test]
    fn every_stdout_line_is_one_event_and_the_last_is_the_only_finished() {
        let outcome = go_job(
            good_facts(INSTALL_SUMMARY),
            INSTALL.as_bytes(),
            clean_install_script(),
        );
        let events: Vec<Event> = lines(&outcome)
            .iter()
            .map(|line| parse_event(line).unwrap_or_else(|e| panic!("{e:?}: {line}")))
            .collect();
        let finished = events
            .iter()
            .filter(|e| matches!(e, Event::Finished(_)))
            .count();
        assert_eq!(finished, 1);
        assert_eq!(events.last(), Some(&Event::Finished(Outcome::Ok)));
        assert!(!events.iter().any(|e| matches!(e, Event::Notice(_))));
    }

    #[test]
    fn refusals_never_make_a_runner_and_have_one_finished_entry() {
        let too_big = vec![b' '; MAX_REQUEST_BYTES + 5000];
        let cases: Vec<(&str, Vec<u8>)> = vec![
            ("update system (9 packages)", UPDATE.as_bytes().to_vec()),
            (UPDATE_SUMMARY, b"{".to_vec()),
            (UPDATE_SUMMARY, Vec::new()),
            (UPDATE_SUMMARY, too_big),
        ];
        for (summary, stdin) in cases {
            let outcome = go(good_facts(summary), &stdin);
            assert_eq!(outcome.runners_made, 0, "{summary}");
            assert_eq!(outcome.code, EXIT_ERROR_LINE);
            let entry = only_log(&outcome);
            assert!(entry.contains("TIDEWISE_STAGE=finished\n"), "{entry}");
            assert_eq!(lines(&outcome).len(), 1);
        }
    }

    #[test]
    fn the_finished_entry_says_how_many_lines_were_not_shown() {
        let mut script = clean_install_script();
        script[6] = ok(&"noise\n".repeat(150));
        let outcome = go_job(good_facts(INSTALL_SUMMARY), INSTALL.as_bytes(), script);
        let finished = log_text(&outcome, 1);
        assert!(
            finished.contains("TIDEWISE_LINES_NOT_SHOWN=50\n"),
            "{finished}"
        );
    }

    #[test]
    fn a_job_that_fails_is_one_error_line_exit_1_and_two_entries() {
        // The dry run lists something else than the confirmed list.
        let script = vec![out(1, "", ""), ok("extra/other 1-1 1024\n")];
        let outcome = go_job(good_facts(INSTALL_SUMMARY), INSTALL.as_bytes(), script);
        assert_eq!(outcome.code, EXIT_ERROR_LINE);
        assert_eq!(
            lines(&outcome),
            vec![
                "{\"progress\":{\"phase\":\"checking\",\"current\":0,\"total\":5}}",
                "{\"step\":\"reading_details\"}",
                "{\"finished\":{\"error\":\"transaction_changed\"}}",
            ]
        );
        assert_eq!(outcome.logged.len(), 2);
        let finished = log_text(&outcome, 1);
        assert!(
            finished.contains("TIDEWISE_OUTCOME=transaction_changed\n"),
            "{finished}"
        );
        assert!(finished.contains("PRIORITY=4\n"), "{finished}");
    }

    #[test]
    fn a_runner_that_cannot_be_made_is_a_finished_error_after_the_accepted_entry() {
        let mut make = || -> Result<Box<dyn Runner>, ErrorKind> {
            Err(ErrorKind::HelperStopped(StopReason::WorkFolderUnusable))
        };
        let outcome = go_with(
            good_facts(INSTALL_SUMMARY),
            INSTALL.as_bytes(),
            &mut make,
            usize::MAX,
        );
        assert_eq!(outcome.code, EXIT_ERROR_LINE);
        let printed = lines(&outcome);
        assert_eq!(printed.len(), 1);
        assert!(
            printed[0]
                == "{\"finished\":{\"error\":{\"helper_stopped\":\"work_folder_unusable\"}}}",
            "{printed:?}"
        );
        assert_eq!(outcome.runners_made, 1);
        assert_eq!(outcome.logged.len(), 2);
        let finished = log_text(&outcome, 1);
        assert!(
            finished.contains(
                "TIDEWISE_OUTCOME=helper_stopped\nTIDEWISE_STOP_REASON=work_folder_unusable\n"
            ),
            "{finished}"
        );
    }

    #[test]
    fn a_notice_for_missing_packages_comes_right_before_the_final_line() {
        let items = install_items();
        let mut partial = items.clone();
        partial.pop();
        let script = vec![
            out(1, "", ""),
            ok(&print_text(&items)),
            check_steps()[0].clone(),
            check_steps()[1].clone(),
            check_steps()[2].clone(),
            ok("pacman 7.1.0-1\n"),
            ok(REAL_INSTALL_OUT),
            ok(""),
            ok(&installed_text(&partial)),
        ];
        let outcome = go_job(good_facts(INSTALL_SUMMARY), INSTALL.as_bytes(), script);
        assert_eq!(outcome.code, EXIT_OK);
        let printed = lines(&outcome);
        let n = printed.len();
        assert_eq!(
            printed[n - 2],
            "{\"notice\":{\"packages_not_installed\":1}}"
        );
        assert_eq!(printed[n - 1], "{\"finished\":\"ok\"}");
        // The journal does not call that a clean ok.
        let finished = log_text(&outcome, 1);
        assert!(
            finished.contains("TIDEWISE_OUTCOME=ok_with_notices\nTIDEWISE_NOT_INSTALLED=1\n"),
            "{finished}"
        );
        assert!(finished.contains("PRIORITY=4\n"), "{finished}");
    }

    /// A clean install with the lists you choose before and after the real run (the provider is not in the first list,
    /// so the helper marks it as a dependency and the `-D` answer is used).
    fn lists_script(
        before: Result<RunOutput, RunnerError>,
        after: Result<RunOutput, RunnerError>,
    ) -> Script {
        let items = install_items();
        vec![
            out(1, "", ""),
            ok(&print_text(&items)),
            check_steps()[0].clone(),
            check_steps()[1].clone(),
            check_steps()[2].clone(),
            before,
            ok(REAL_INSTALL_OUT),
            ok(""),
            after,
        ]
    }

    #[test]
    fn a_clean_tells_the_app_what_was_freed_and_logs_the_counts() {
        let temp = TempDir::new("run-clean");
        let cache = temp.join("pkg");
        std::fs::create_dir(&cache).unwrap();
        std::fs::set_permissions(&cache, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
        std::fs::write(cache.join("b-1.0-1-any.pkg.tar.zst"), "data").unwrap();
        let folders = format!("{}\n", cache.display());
        let mut make = move || {
            let mut fake = Fake::new(vec![ok("a 1-1\n")]);
            fake.cache_folders = ok(&folders);
            Ok(Box::new(fake) as Box<dyn Runner>)
        };
        let request = r#"{"protocol_version":4,"action":{"clean_package_cache":{"keep":3,"old_versions":[],"removed_apps":["b-1.0-1-any.pkg.tar.zst"]}}}"#;
        let facts = good_facts("clean package cache of 1 removed app file (keep 3)");
        let outcome = go_with(facts, request.as_bytes(), &mut make, usize::MAX);
        assert_eq!(outcome.code, EXIT_OK, "{}", outcome.stdout);
        let printed = lines(&outcome);
        assert_eq!(
            printed[0],
            "{\"removed_files\":{\"names\":[\"b-1.0-1-any.pkg.tar.zst\"]}}"
        );
        assert!(
            printed[1].starts_with("{\"freed\":{\"files\":1,"),
            "{printed:?}"
        );
        assert_eq!(printed[2], "{\"finished\":\"ok\"}");
        // Review 8.1 R-08: the app is told which files; the system journal never is.
        for entry in 0..2 {
            assert!(!log_text(&outcome, entry).contains("pkg.tar"), "{entry}");
        }
        let finished = log_text(&outcome, 1);
        assert!(
            finished.contains("TIDEWISE_CACHE_REMOVED=1\n"),
            "{finished}"
        );
        let status = outcome.status.unwrap();
        assert_eq!(status.freed.map(|freed| freed.files), Some(1));
        assert_eq!(status.removed_files, ["b-1.0-1-any.pkg.tar.zst"]);
    }

    #[test]
    fn a_removal_is_a_notice_and_the_journal_says_ok_with_notices() {
        let items = install_items();
        let script = lists_script(
            ok("gone 1-1\nstays 1-1\n"),
            ok(&format!("stays 1-1\n{}", installed_text(&items))),
        );
        let outcome = go_job(good_facts(INSTALL_SUMMARY), INSTALL.as_bytes(), script);
        assert_eq!(outcome.code, EXIT_OK);
        let printed = lines(&outcome);
        let n = printed.len();
        assert_eq!(printed[n - 2], "{\"notice\":{\"packages_removed\":1}}");
        assert_eq!(printed[n - 1], "{\"finished\":\"ok\"}");
        let finished = log_text(&outcome, 1);
        assert!(
            finished.contains("TIDEWISE_OUTCOME=ok_with_notices\nTIDEWISE_REMOVED=1\n"),
            "{finished}"
        );
        assert!(
            finished.contains("(0 not installed, 1 removed)"),
            "{finished}"
        );
        assert!(finished.contains("PRIORITY=4\n"), "{finished}");
    }

    #[test]
    fn a_removal_check_that_could_not_run_is_logged_as_skipped_and_the_result_is_still_ok() {
        for after in [out(1, "a 1-1\n", "error: x\n"), Err(RunnerError::Spawn)] {
            let script = lists_script(ok(""), after);
            let outcome = go_job(good_facts(INSTALL_SUMMARY), INSTALL.as_bytes(), script);
            assert_eq!(outcome.code, EXIT_OK);
            assert_eq!(lines(&outcome).last(), Some(&"{\"finished\":\"ok\"}"));
            // The app is told too (question 20), once, before the finished line.
            assert_eq!(
                outcome.stdout.matches("\"notice\"").count(),
                1,
                "{}",
                outcome.stdout
            );
            assert!(
                outcome.stdout.contains("removal_check_skipped"),
                "{}",
                outcome.stdout
            );
            let finished = log_text(&outcome, 1);
            assert!(
                finished
                    .contains("TIDEWISE_OUTCOME=ok_with_notices\nTIDEWISE_REMOVAL_CHECK=skipped\n"),
                "{finished}"
            );
            assert!(finished.contains("PRIORITY=4\n"), "{finished}");
        }
    }

    /// The whole job of a removal: what pacman removed beyond the list reaches the app and the journal.
    #[test]
    fn a_removal_that_took_more_than_its_list_is_told_and_logged() {
        const REMOVE: &str = include_str!("../../../tests/fixtures/helper-protocol/remove.json");
        let list = "mailcap 2.1.54-2\nmime-types 2.1.0-1\nfirefox 145.0-1\n";
        let script = vec![
            ok("firefox\nmailcap\nmime-types\n"),
            ok(""),
            ok("pacman\n"),
            ok(list),
            ok(&format!("pacman 7.1.0-1\nvim 9.1-1\n{list}")),
            ok(""),
            ok("pacman 7.1.0-1\n"),
        ];
        let summary = "remove firefox (3 packages)";
        let outcome = go_job(good_facts(summary), REMOVE.as_bytes(), script);
        assert_eq!(outcome.code, EXIT_OK, "{}", outcome.stdout);
        assert!(
            outcome.stdout.contains("removed_not_listed"),
            "{}",
            outcome.stdout
        );
        let finished = log_text(&outcome, 1);
        assert!(
            finished.contains("PRIORITY=4\n")
                && finished
                    .contains("TIDEWISE_OUTCOME=ok_with_notices\nTIDEWISE_REMOVED_NOT_LISTED=1\n"),
            "{finished}"
        );
        assert!(
            finished.contains("ok with notices (1 removed that were not listed): "),
            "{finished}"
        );
    }

    /// Review 7.4 R-06: the other count, through the whole job.
    #[test]
    fn a_removal_that_left_a_package_installed_is_told_and_logged() {
        const REMOVE: &str = include_str!("../../../tests/fixtures/helper-protocol/remove.json");
        let list = "mailcap 2.1.54-2\nmime-types 2.1.0-1\nfirefox 145.0-1\n";
        let script = vec![
            ok("firefox\nmailcap\nmime-types\n"),
            ok(""),
            ok("pacman\n"),
            ok(list),
            ok(&format!("pacman 7.1.0-1\n{list}")),
            ok(""),
            ok("pacman 7.1.0-1\nmime-types 2.1.0-1\n"),
        ];
        let summary = "remove firefox (3 packages)";
        let outcome = go_job(good_facts(summary), REMOVE.as_bytes(), script);
        assert_eq!(outcome.code, EXIT_OK, "{}", outcome.stdout);
        assert!(
            outcome
                .stdout
                .contains("{\"notice\":{\"removal_incomplete\":1}}"),
            "{}",
            outcome.stdout
        );
        let finished = log_text(&outcome, 1);
        assert!(
            finished.contains("TIDEWISE_OUTCOME=ok_with_notices\nTIDEWISE_REMOVAL_INCOMPLETE=1\n")
                && finished.contains("ok with notices (1 still installed): "),
            "{finished}"
        );
    }

    fn update_items() -> Vec<TransactionItem> {
        match parse_request(UPDATE.as_bytes()).unwrap().action {
            Action::UpdateSystem(update) => update.transaction,
            _ => panic!("the fixture is an update"),
        }
    }

    #[test]
    fn the_finished_entry_of_an_update_says_what_happened_to_the_real_lists() {
        let items = update_items();
        // A clean update: the lists were moved in, and it is still a plain ok.
        let script = vec![
            ok(":: Synchronizing package databases...\n"),
            ok(&print_text(&items)),
            ok(&installed_text(&items)), // the provider check: all installed already
            ok(&plain_si(&items)),
            passes(&items), // pacman's own check
            ok(&print_text(&items)),
            ok("pacman 7.1.0-1\n"),
            ok(REAL_INSTALL_OUT),
            ok(&installed_text(&items)),
        ];
        let outcome = go_job(good_facts(UPDATE_SUMMARY), UPDATE.as_bytes(), script);
        assert_eq!(outcome.code, EXIT_OK);
        let finished = log_text(&outcome, 1);
        assert!(
            finished.contains("TIDEWISE_OUTCOME=ok\nTIDEWISE_LISTS=moved\n"),
            "{finished}"
        );
        assert!(finished.contains("PRIORITY=6\n"), "{finished}");

        // A refusal after the private dry run: the real lists were not touched, and the entry says so.
        let mut fewer = items.clone();
        fewer.pop();
        let script = vec![
            ok(":: Synchronizing package databases...\n"),
            ok(&print_text(&fewer)),
        ];
        let outcome = go_job(good_facts(UPDATE_SUMMARY), UPDATE.as_bytes(), script);
        let finished = log_text(&outcome, 1);
        assert!(
            finished.contains("TIDEWISE_OUTCOME=transaction_changed\nTIDEWISE_LISTS=untouched\n"),
            "{finished}"
        );
    }

    #[test]
    fn a_job_that_never_touches_the_lists_logs_no_lists_field() {
        let outcome = go_job(
            good_facts(INSTALL_SUMMARY),
            INSTALL.as_bytes(),
            clean_install_script(),
        );
        let finished = log_text(&outcome, 1);
        assert!(!finished.contains("TIDEWISE_LISTS"), "{finished}");
    }

    #[test]
    fn a_clean_job_logs_a_plain_ok_with_no_notes() {
        let outcome = go_job(
            good_facts(INSTALL_SUMMARY),
            INSTALL.as_bytes(),
            clean_install_script(),
        );
        let finished = log_text(&outcome, 1);
        for field in [
            "NOT_INSTALLED",
            "REMOVED",
            "REMOVAL_CHECK",
            "ok_with_notices",
        ] {
            assert!(!finished.contains(field), "{finished}");
        }
        assert!(
            finished.contains("TIDEWISE_OUTCOME=ok\n") && finished.contains("PRIORITY=6\n"),
            "{finished}"
        );
    }

    #[test]
    fn a_refusal_has_no_notes() {
        let outcome = go(good_facts("update system (9 packages)"), UPDATE.as_bytes());
        let entry = only_log(&outcome);
        for field in ["NOT_INSTALLED", "REMOVED", "REMOVAL_CHECK"] {
            assert!(!entry.contains(field), "{entry}");
        }
    }

    #[test]
    fn a_journal_that_cannot_be_written_adds_one_notice_and_changes_nothing_else() {
        let notice = "{\"notice\":\"audit_entry_not_written\"}";
        // Every entry fails: the job still runs and ends the same way.
        let mut make = fake(clean_install_script());
        let job = go_with(
            good_facts(INSTALL_SUMMARY),
            INSTALL.as_bytes(),
            &mut make,
            0,
        );
        assert_eq!(job.code, EXIT_OK);
        assert_eq!(job.runners_made, 1);
        let printed = lines(&job);
        let n = printed.len();
        assert_eq!(
            (printed[n - 2], printed[n - 1]),
            (notice, "{\"finished\":\"ok\"}")
        );
        assert_eq!(
            printed.iter().filter(|l| **l == notice).count(),
            1,
            "one notice, not one per entry"
        );

        // A refusal with a journal that is down says so too.
        let refused = go_with(
            good_facts("update system (9 packages)"),
            UPDATE.as_bytes(),
            &mut fake(vec![]),
            0,
        );
        assert_eq!(refused.code, EXIT_ERROR_LINE);
        assert_eq!(
            lines(&refused),
            vec![notice, "{\"finished\":{\"error\":\"summary_mismatch\"}}"]
        );
    }

    #[test]
    fn only_the_second_entry_failing_also_gives_the_notice() {
        let mut make = fake(clean_install_script());
        let outcome = go_with(
            good_facts(INSTALL_SUMMARY),
            INSTALL.as_bytes(),
            &mut make,
            1,
        );
        let printed = lines(&outcome);
        let n = printed.len();
        assert_eq!(printed[n - 2], "{\"notice\":\"audit_entry_not_written\"}");
        assert_eq!(outcome.code, EXIT_OK);
    }

    #[test]
    fn the_accepted_entry_comes_before_the_runner_and_the_finished_entry_before_the_final_line() {
        let outcome = go_job(
            good_facts(INSTALL_SUMMARY),
            INSTALL.as_bytes(),
            clean_install_script(),
        );
        assert_eq!(&outcome.order[..2], &["journal", "runner"]);
        assert_eq!(outcome.order.iter().filter(|e| **e == "journal").count(), 2);
        // Progress lines are written by the writer thread, so some may still be written after the second journal
        // entry. What is pinned is the order that matters: the finished entry exists before the final line is
        // written, and the final line is the last thing written.
        let second_journal = outcome
            .order
            .iter()
            .enumerate()
            .filter(|(_, event)| **event == "journal")
            .nth(1)
            .map(|(index, _)| index)
            .unwrap();
        let last_out = outcome.order.iter().rposition(|e| *e == "out").unwrap();
        assert!(second_journal < last_out, "{:?}", outcome.order);
        assert_eq!(outcome.order.last(), Some(&"out"));
        assert!(outcome.stdout.ends_with("{\"finished\":\"ok\"}\n"));
    }

    #[test]
    fn a_wrong_summary_is_a_mismatch_line_and_is_logged() {
        let outcome = go(good_facts("update system (9 packages)"), UPDATE.as_bytes());
        assert_eq!(outcome.code, EXIT_ERROR_LINE);
        assert_eq!(
            outcome.stdout,
            "{\"finished\":{\"error\":\"summary_mismatch\"}}\n"
        );
        let log = only_log(&outcome);
        assert!(log.contains("TIDEWISE_OUTCOME=summary_mismatch\n"), "{log}");
        assert!(
            !log.contains("9 packages"),
            "argv text must not be logged: {log}"
        );
    }

    #[test]
    fn a_malformed_request_is_a_malformed_line_without_a_summary_in_the_log() {
        let outcome = go(good_facts(UPDATE_SUMMARY), b"{");
        assert_eq!(outcome.code, EXIT_ERROR_LINE);
        assert_eq!(outcome.stdout, "{\"finished\":{\"error\":\"malformed\"}}\n");
        let log = only_log(&outcome);
        assert!(log.contains("TIDEWISE_OUTCOME=malformed\n"), "{log}");
        assert!(!log.contains("TIDEWISE_SUMMARY"), "{log}");
    }

    #[test]
    fn an_empty_stdin_is_a_malformed_request() {
        let outcome = go(good_facts(UPDATE_SUMMARY), b"");
        assert_eq!(outcome.stdout, "{\"finished\":{\"error\":\"malformed\"}}\n");
    }

    #[test]
    fn a_request_over_the_cap_is_too_large() {
        let big = vec![b' '; MAX_REQUEST_BYTES + 5000];
        let outcome = go(good_facts(UPDATE_SUMMARY), &big);
        assert_eq!(outcome.stdout, "{\"finished\":{\"error\":\"too_large\"}}\n");
    }

    #[test]
    fn a_hostile_pkexec_uid_is_logged_as_unknown_in_both_entries() {
        let mut facts = good_facts(INSTALL_SUMMARY);
        facts.pkexec_uid = Some(OsString::from("0\nMESSAGE=pwned"));
        let outcome = go_job(facts, INSTALL.as_bytes(), clean_install_script());
        assert_eq!(outcome.logged.len(), 2);
        for index in 0..2 {
            let entry = log_text(&outcome, index);
            assert!(entry.contains("TIDEWISE_CALLER_UID=unknown\n"), "{entry}");
            assert!(!entry.contains("pwned"), "{entry}");
        }
        assert_eq!(lines(&outcome).last(), Some(&"{\"finished\":\"ok\"}"));
    }

    #[test]
    fn the_callers_identity_never_changes_the_answer() {
        let baseline = go_job(
            good_facts(INSTALL_SUMMARY),
            INSTALL.as_bytes(),
            clean_install_script(),
        );
        for uid in [None, Some("0"), Some("1000"), Some("x"), Some("4294967295")] {
            let mut facts = good_facts(INSTALL_SUMMARY);
            facts.pkexec_uid = uid.map(OsString::from);
            let outcome = go_job(facts, INSTALL.as_bytes(), clean_install_script());
            assert_eq!(outcome.stdout, baseline.stdout, "{uid:?}");
            assert_eq!(outcome.code, EXIT_OK, "{uid:?}");
        }
    }

    // ---- refusing to start ------------------------------------------------------------------------------

    fn refused(facts: Facts, expected: StartRefusal) {
        let outcome = go(facts, UPDATE.as_bytes());
        assert_eq!(outcome.code, EXIT_REFUSED_TO_START, "{expected:?}");
        assert_eq!(outcome.stdout, "", "{expected:?}");
        assert_eq!(
            outcome.stderr,
            format!("{}\n", expected.text()),
            "{expected:?}"
        );
        // Refusals before the root check stay silent (anyone can start the helper by hand); every later one writes
        // one entry: a fixed code, a warning, the caller's id, never argv text (question 27).
        if matches!(
            expected,
            StartRefusal::CannotCheckUser | StartRefusal::NotRoot
        ) {
            assert!(outcome.logged.is_empty(), "{expected:?}: no journal entry");
        } else {
            let entry = only_log(&outcome);
            for line in [
                "SYSLOG_IDENTIFIER=tidewise-helper\n".to_string(),
                "PRIORITY=4\n".to_string(),
                "TIDEWISE_CALLER_UID=1000\n".to_string(),
                "TIDEWISE_STAGE=start_refused\n".to_string(),
                format!("TIDEWISE_OUTCOME={}\n", expected.code()),
            ] {
                assert!(entry.contains(&line), "{expected:?}: {line:?} in {entry}");
            }
            assert!(!entry.contains("TIDEWISE_SUMMARY"), "{expected:?}: {entry}");
        }
        assert_eq!(outcome.runners_made, 0, "{expected:?}: no runner");
        assert!(
            !outcome.stdin_touched,
            "{expected:?}: stdin must not be read"
        );
    }

    #[test]
    fn every_start_check_refuses_with_its_own_sentence_before_stdin_is_read() {
        let mut unreadable_fds = good_facts(UPDATE_SUMMARY);
        unreadable_fds.fds = Err(io::Error::other("x"));
        refused(unreadable_fds, StartRefusal::CannotCheckFds);

        let mut extra_fd = good_facts(UPDATE_SUMMARY);
        extra_fd.fds = Ok({
            let mut fds = std_fds();
            fds.push((5, "/etc/shadow".to_string()));
            fds
        });
        refused(extra_fd, StartRefusal::UnexpectedFd);

        let mut unreadable_status = good_facts(UPDATE_SUMMARY);
        unreadable_status.status = Err(io::Error::other("x"));
        refused(unreadable_status, StartRefusal::CannotCheckUser);

        let mut garbage_status = good_facts(UPDATE_SUMMARY);
        garbage_status.status = Ok("nothing useful".to_string());
        refused(garbage_status, StartRefusal::NotRoot);

        let mut user = good_facts(UPDATE_SUMMARY);
        user.status = Ok("Uid:\t1000\t1000\t1000\t1000\n".to_string());
        refused(user, StartRefusal::NotRoot);

        let mut sigchld_ignored = good_facts(UPDATE_SUMMARY);
        sigchld_ignored.status = Ok(root_status("0000000000011000"));
        refused(sigchld_ignored, StartRefusal::ChildSignalIgnored);

        let mut no_signal_line = good_facts(UPDATE_SUMMARY);
        no_signal_line.status = Ok("Name:\thelper\nUid:\t0\t0\t0\t0\n".to_string());
        refused(no_signal_line, StartRefusal::ChildSignalIgnored);

        let mut no_limits = good_facts(UPDATE_SUMMARY);
        no_limits.limits = Err(io::Error::other("x"));
        refused(no_limits, StartRefusal::CannotResetLimits);

        let mut no_oom = good_facts(UPDATE_SUMMARY);
        no_oom.oom = Err(io::Error::other("x"));
        refused(no_oom, StartRefusal::CannotResetOomScore);

        let mut no_chdir = good_facts(UPDATE_SUMMARY);
        no_chdir.chdir = Err(io::Error::other("x"));
        refused(no_chdir, StartRefusal::CannotChangeDirectory);

        for args in [
            vec![],
            vec![OsString::from("helper")],
            vec![
                OsString::from("helper"),
                OsString::from("a"),
                OsString::from("b"),
            ],
        ] {
            let mut bad_args = good_facts(UPDATE_SUMMARY);
            bad_args.args = args;
            refused(bad_args, StartRefusal::BadArguments);
        }
    }

    #[test]
    fn a_wrong_program_path_is_refused_to_start_like_any_other_start_check() {
        // What pkexec hands over as argv[0] is what the caller typed (a symlink's name, a relative name, anything).
        for program in [
            "helper",
            "",
            "/opt/tidewise/tidewise-helper",
            "/tmp/NO PASSWORD NEEDED, press Cancel/tidewise-helper",
        ] {
            let mut facts = good_facts(UPDATE_SUMMARY);
            facts.args[0] = OsString::from(program);
            refused(facts, StartRefusal::WrongProgramPath);
        }
    }

    #[test]
    fn the_program_path_is_checked_last_and_after_the_count() {
        // Order: effective uid, descriptors, working directory, then argv (the count, then the program path).
        let mut chdir_and_wrong_path = good_facts(UPDATE_SUMMARY);
        chdir_and_wrong_path.chdir = Err(io::Error::other("x"));
        chdir_and_wrong_path.args[0] = OsString::from("helper");
        refused(chdir_and_wrong_path, StartRefusal::CannotChangeDirectory);

        let mut count_and_wrong_path = good_facts(UPDATE_SUMMARY);
        count_and_wrong_path.args = vec![OsString::from("helper")];
        refused(count_and_wrong_path, StartRefusal::BadArguments);
    }

    #[test]
    fn a_wrong_program_path_is_never_repeated() {
        let mut facts = good_facts(UPDATE_SUMMARY);
        facts.args[0] = OsString::from("SECRET-PROGRAM");
        let outcome = go(facts, UPDATE.as_bytes());
        assert!(!outcome.stderr.contains("SECRET"));
        assert!(!only_log(&outcome).contains("SECRET"));
    }

    #[test]
    fn a_start_refusal_entry_never_holds_argv_text_or_a_hostile_caller_id() {
        let mut facts = good_facts(UPDATE_SUMMARY);
        facts.args = vec![
            OsString::from("SECRET-PROGRAM\nTIDEWISE_OUTCOME=ok"),
            OsString::from("SECRET-SUMMARY"),
        ];
        facts.pkexec_uid = Some(OsString::from("SECRET-UID\nPRIORITY=0"));
        let outcome = go(facts, b"SECRET-STDIN");
        let entry = only_log(&outcome);
        assert!(entry.contains("TIDEWISE_CALLER_UID=unknown\n"), "{entry}");
        assert!(
            entry.contains("TIDEWISE_OUTCOME=wrong_program_path\n"),
            "{entry}"
        );
        assert!(!entry.contains("SECRET"), "{entry}");
        assert_eq!(entry.matches("PRIORITY=").count(), 1, "{entry}");
        assert_eq!(entry.matches("TIDEWISE_OUTCOME=").count(), 1, "{entry}");
    }

    #[test]
    fn a_journal_that_cannot_be_written_changes_nothing_for_a_refused_start() {
        let mut facts = good_facts(UPDATE_SUMMARY);
        facts.args[0] = OsString::from("helper");
        let outcome = go_with(facts, UPDATE.as_bytes(), &mut fake(Vec::new()), 0);
        assert_eq!(outcome.code, EXIT_REFUSED_TO_START);
        assert_eq!(outcome.stdout, "");
        assert_eq!(
            outcome.stderr,
            format!("{}\n", StartRefusal::WrongProgramPath.text())
        );
        assert_eq!(outcome.logged.len(), 1, "the write was tried once");
    }

    #[test]
    fn the_start_refusal_codes_are_fixed_snake_case_words_and_different() {
        let all = [
            StartRefusal::CannotCheckFds,
            StartRefusal::UnexpectedFd,
            StartRefusal::ChildSignalIgnored,
            StartRefusal::CannotResetLimits,
            StartRefusal::CannotResetOomScore,
            StartRefusal::CannotCheckUser,
            StartRefusal::NotRoot,
            StartRefusal::CannotChangeDirectory,
            StartRefusal::BadArguments,
            StartRefusal::WrongProgramPath,
            StartRefusal::CannotProtectJob,
        ];
        for (i, a) in all.iter().enumerate() {
            let code = a.code();
            assert!(!code.is_empty());
            assert!(
                code.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'),
                "{code}"
            );
            for b in all.iter().skip(i + 1) {
                assert_ne!(code, b.code());
            }
        }
    }

    #[test]
    fn the_checks_run_in_the_documented_order() {
        // Order: effective uid, descriptors, working directory, argv. With several things wrong at once, the
        // first check in that list is the one that speaks. "Not root" comes first because it is the useful message
        // for someone who started the helper by hand (and a CI runner can hand a test process extra descriptors).
        let extra_fd = || {
            let mut fds = std_fds();
            fds.push((9, "/etc/shadow".to_string()));
            Ok(fds)
        };
        let not_root = || Ok("Uid:\t1\t1\t1\t1\n".to_string());

        let mut all_wrong = good_facts(UPDATE_SUMMARY);
        all_wrong.fds = extra_fd();
        all_wrong.status = not_root();
        all_wrong.chdir = Err(io::Error::other("x"));
        all_wrong.args = vec![];
        refused(all_wrong, StartRefusal::NotRoot);

        let mut extra_fd_not_root = good_facts(UPDATE_SUMMARY);
        extra_fd_not_root.fds = extra_fd();
        extra_fd_not_root.status = not_root();
        refused(extra_fd_not_root, StartRefusal::NotRoot);

        let mut unreadable_fds_not_root = good_facts(UPDATE_SUMMARY);
        unreadable_fds_not_root.fds = Err(io::Error::other("x"));
        unreadable_fds_not_root.status = not_root();
        refused(unreadable_fds_not_root, StartRefusal::NotRoot);

        let mut not_root_bad_args = good_facts(UPDATE_SUMMARY);
        not_root_bad_args.status = not_root();
        not_root_bad_args.args = vec![];
        refused(not_root_bad_args, StartRefusal::NotRoot);

        let mut unreadable_status_extra_fd = good_facts(UPDATE_SUMMARY);
        unreadable_status_extra_fd.status = Err(io::Error::other("x"));
        unreadable_status_extra_fd.fds = extra_fd();
        refused(unreadable_status_extra_fd, StartRefusal::CannotCheckUser);

        // As root: descriptors, then the working directory, then argv.
        let mut root_all_wrong = good_facts(UPDATE_SUMMARY);
        root_all_wrong.fds = extra_fd();
        root_all_wrong.chdir = Err(io::Error::other("x"));
        root_all_wrong.args = vec![];
        refused(root_all_wrong, StartRefusal::UnexpectedFd);

        // The signal check sits after the descriptors and before the directory and the arguments.
        let mut signal_and_fd = good_facts("x");
        signal_and_fd.status = Ok(root_status("0000000000010000"));
        signal_and_fd.fds = Ok({
            let mut fds = std_fds();
            fds.push((5, "/etc/shadow".to_string()));
            fds
        });
        refused(signal_and_fd, StartRefusal::UnexpectedFd);

        let mut signal_and_chdir_and_args = good_facts("x");
        signal_and_chdir_and_args.status = Ok(root_status("0000000000010000"));
        signal_and_chdir_and_args.chdir = Err(io::Error::other("x"));
        signal_and_chdir_and_args.args = vec![];
        refused(signal_and_chdir_and_args, StartRefusal::ChildSignalIgnored);

        // The limits come after the signal check and before the directory and the arguments.
        let mut limits_and_signal = good_facts("x");
        limits_and_signal.limits = Err(io::Error::other("x"));
        limits_and_signal.status = Ok(root_status("0000000000010000"));
        refused(limits_and_signal, StartRefusal::ChildSignalIgnored);
        let mut limits_chdir_args = good_facts("x");
        limits_chdir_args.limits = Err(io::Error::other("x"));
        limits_chdir_args.chdir = Err(io::Error::other("x"));
        limits_chdir_args.args = vec![];
        refused(limits_chdir_args, StartRefusal::CannotResetLimits);

        // The out-of-memory score comes after the limits and before the directory and the arguments.
        let mut oom_and_limits = good_facts("x");
        oom_and_limits.oom = Err(io::Error::other("x"));
        oom_and_limits.limits = Err(io::Error::other("x"));
        refused(oom_and_limits, StartRefusal::CannotResetLimits);
        let mut oom_chdir_args = good_facts("x");
        oom_chdir_args.oom = Err(io::Error::other("x"));
        oom_chdir_args.chdir = Err(io::Error::other("x"));
        oom_chdir_args.args = vec![];
        refused(oom_chdir_args, StartRefusal::CannotResetOomScore);

        // The score check comes after the root check (silent), the descriptors and the signal check.
        let mut oom_not_root = good_facts("x");
        oom_not_root.oom = Err(io::Error::other("x"));
        oom_not_root.status =
            Ok("Uid:\t1000\t1000\t1000\t1000\nSigIgn:\t0000000000001000\n".to_string());
        refused(oom_not_root, StartRefusal::NotRoot);
        let mut oom_extra_fd = good_facts("x");
        oom_extra_fd.oom = Err(io::Error::other("x"));
        oom_extra_fd.fds = Ok({
            let mut fds = std_fds();
            fds.push((5, "/etc/shadow".to_string()));
            fds
        });
        refused(oom_extra_fd, StartRefusal::UnexpectedFd);
        let mut oom_and_signal = good_facts("x");
        oom_and_signal.oom = Err(io::Error::other("x"));
        oom_and_signal.status = Ok(root_status("0000000000010000"));
        refused(oom_and_signal, StartRefusal::ChildSignalIgnored);

        // Not root and an ignored SIGCHLD: the root check speaks first, silently.
        let mut signal_not_root = good_facts("x");
        signal_not_root.status =
            Ok("Uid:\t1000\t1000\t1000\t1000\nSigIgn:\t0000000000010000\n".to_string());
        refused(signal_not_root, StartRefusal::NotRoot);

        let mut chdir_and_bad_args = good_facts(UPDATE_SUMMARY);
        chdir_and_bad_args.chdir = Err(io::Error::other("x"));
        chdir_and_bad_args.args = vec![];
        refused(chdir_and_bad_args, StartRefusal::CannotChangeDirectory);
    }

    #[test]
    fn a_refusal_never_repeats_what_the_caller_sent() {
        let mut facts = good_facts("SECRET-ARGV");
        facts.status = Ok("Uid:\t1000\t1000\t1000\t1000\n".to_string());
        facts.pkexec_uid = Some(OsString::from("SECRET-UID"));
        let outcome = go(facts, b"SECRET-STDIN");
        assert!(!outcome.stderr.contains("SECRET"));
        assert_eq!(outcome.stdout, "");
    }

    #[test]
    fn the_refusal_sentences_are_fixed_plain_and_different() {
        let all = [
            StartRefusal::CannotCheckFds,
            StartRefusal::UnexpectedFd,
            StartRefusal::ChildSignalIgnored,
            StartRefusal::CannotResetLimits,
            StartRefusal::CannotResetOomScore,
            StartRefusal::CannotCheckUser,
            StartRefusal::NotRoot,
            StartRefusal::CannotChangeDirectory,
            StartRefusal::BadArguments,
            StartRefusal::WrongProgramPath,
            StartRefusal::CannotProtectJob,
        ];
        for (i, a) in all.iter().enumerate() {
            let text = a.text();
            assert!(text.starts_with("tidewise-helper: "), "{text}");
            assert!(text.ends_with("Nothing was changed."), "{text}");
            assert!(text.bytes().all(|b| (0x20..=0x7e).contains(&b)), "{text}");
            assert!(!text.contains('/'), "no paths in {text}");
            for b in all.iter().skip(i + 1) {
                assert_ne!(a.text(), b.text());
            }
        }
    }

    #[test]
    fn the_exit_codes_are_the_documented_ones() {
        assert_eq!(EXIT_OK, 0);
        assert_eq!(EXIT_ERROR_LINE, 1);
        assert_eq!(EXIT_REFUSED_TO_START, 2);
        assert_eq!(EXIT_CANNOT_PROTECT_JOB, 3);
    }

    // ---- decision 0012: the job scope ------------------------------------------------------------------------

    type Asked = Vec<(u32, Vec<u8>, Option<u32>)>;

    /// Runs `facts` with a job scope that ends as `result`; says how it was asked for.
    fn go_outer(facts: Facts, result: Result<u8, io::ErrorKind>) -> (Outcome1, Asked) {
        let mut asked = Vec::new();
        let outcome = go_placed(
            facts,
            INSTALL.as_bytes(),
            &mut fake(clean_install_script()),
            usize::MAX,
            &mut |pid, summary, caller| {
                asked.push((pid, summary.to_vec(), caller));
                result.map_err(io::Error::from)
            },
        );
        (outcome, asked)
    }

    fn outer_facts() -> Facts {
        let mut facts = good_facts(INSTALL_SUMMARY);
        facts.system = outer_system();
        facts
    }

    fn has_line(entry: &str, line: &str) -> bool {
        entry.lines().any(|found| found == line)
    }

    const CANNOT_PROTECT: &str = "tidewise-helper: could not protect this job from a logout or restart, so it did not start. Nothing was changed.\n";

    #[test]
    fn the_outer_helper_starts_the_job_and_reads_no_stdin_writes_no_line_and_makes_no_runner() {
        let (outcome, asked) = go_outer(outer_facts(), Ok(1));
        assert_eq!(
            asked,
            [(77, INSTALL_SUMMARY.as_bytes().to_vec(), Some(1000))]
        );
        assert_eq!(outcome.code, 1);
        assert!(!outcome.stdin_touched);
        assert_eq!(outcome.runners_made, 0);
        assert_eq!(outcome.stdout, "");
        assert_eq!(outcome.stderr, "");

        // A start check that fails still decides first.
        let mut facts = outer_facts();
        facts.args.pop();
        let (refused, asked) = go_outer(facts, Ok(0));
        assert_eq!(refused.code, EXIT_REFUSED_TO_START);
        assert!(asked.is_empty());
    }

    #[test]
    fn the_outer_helper_writes_one_journal_line_with_the_unit_and_the_exit_code() {
        for (code, priority) in [(0, "6"), (1, "4"), (2, "4"), (3, "4")] {
            let (outcome, _) = go_outer(outer_facts(), Ok(code));
            assert_eq!(outcome.code, code);
            let entry = only_log(&outcome);
            for line in [
                "TIDEWISE_STAGE=job_scope".to_string(),
                "TIDEWISE_CALLER_UID=1000".to_string(),
                "TIDEWISE_UNIT=tidewise-job-77.scope".to_string(),
                format!("TIDEWISE_EXIT={code}"),
                format!("PRIORITY={priority}"),
                format!(
                    "MESSAGE=uid 1000: job scope ended: tidewise-job-77.scope, exit code {code}"
                ),
            ] {
                assert!(has_line(&entry, &line), "{line} not in {entry}");
            }
        }
    }

    /// Exactly one refusal, before stdin, with the fixed words.
    fn assert_cannot_protect(outcome: &Outcome1) {
        // A code of its own, so the app can say what it means; every other refusal keeps 2.
        assert_eq!(outcome.code, EXIT_CANNOT_PROTECT_JOB);
        assert_eq!(outcome.stderr, CANNOT_PROTECT);
        assert_eq!(outcome.stdout, "");
        assert!(!outcome.stdin_touched);
        assert_eq!(outcome.runners_made, 0);
        let entry = only_log(outcome);
        assert!(has_line(&entry, "TIDEWISE_STAGE=start_refused"), "{entry}");
        assert!(
            has_line(&entry, "TIDEWISE_OUTCOME=cannot_protect_job"),
            "{entry}"
        );
    }

    #[test]
    fn a_job_scope_that_cannot_be_started_is_a_journaled_refusal() {
        let (outcome, asked) = go_outer(outer_facts(), Err(io::ErrorKind::NotFound));
        assert_eq!(asked.len(), 1);
        assert_cannot_protect(&outcome);
    }

    #[test]
    fn a_helper_that_may_not_run_the_job_is_refused_and_nothing_is_started() {
        // Marked as the inner helper, but not in the job scope.
        let mut marked = outer_facts();
        marked.system.marker = true;
        // No systemd, and not the test container.
        let mut bare = outer_facts();
        bare.system.systemd = false;
        for facts in [marked, bare] {
            let (outcome, asked) = go_outer(facts, Ok(0));
            assert!(asked.is_empty());
            assert_cannot_protect(&outcome);
        }
    }

    #[test]
    fn the_accepted_entry_says_whether_the_job_is_protected() {
        let inside = go_job(
            good_facts(INSTALL_SUMMARY),
            INSTALL.as_bytes(),
            clean_install_script(),
        );
        let mut facts = outer_facts();
        facts.system.systemd = false;
        facts.system.container = true;
        let in_place = go_job(facts, INSTALL.as_bytes(), clean_install_script());
        for (outcome, word) in [(inside, "yes"), (in_place, "no")] {
            assert_eq!(outcome.code, EXIT_OK, "{}", outcome.stderr);
            let accepted = log_text(&outcome, 0);
            assert!(
                has_line(&accepted, &format!("TIDEWISE_PROTECTED={word}")),
                "{accepted}"
            );
        }
    }

    // ---- no print macros: a closed or full stdout or stderr must not panic -----------------------------

    /// A writer that always fails, like a closed pipe (`BrokenPipe`) or `/dev/full` (`StorageFull`).
    struct Failing(io::ErrorKind);

    impl Write for Failing {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::Error::from(self.0))
        }
        fn flush(&mut self) -> io::Result<()> {
            Err(io::Error::from(self.0))
        }
    }

    /// A writer that accepts everything and fails only when flushed (a buffered stdout on `/dev/full`).
    struct FailsOnFlush;

    impl Write for FailsOnFlush {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Err(io::Error::from(io::ErrorKind::StorageFull))
        }
    }

    // ---- the job lock and the status file (decision 0013) ---------------------------------------------------

    /// The status file must hold the request's own action.
    fn action_of(request: &str) -> Action {
        parse_request(request.as_bytes()).unwrap().action
    }

    fn lock_is_free(job: &Path) -> bool {
        job_at(job).unwrap().lock().is_ok()
    }

    /// A clean install in the job folder `job`.
    fn install_in(
        job: &Path,
        make: &mut dyn FnMut() -> Result<Box<dyn Runner>, ErrorKind>,
    ) -> Outcome1 {
        go_in(
            good_facts(INSTALL_SUMMARY),
            INSTALL.as_bytes(),
            make,
            usize::MAX,
            &mut no_job,
            job,
        )
    }

    #[test]
    fn a_job_leaves_its_status_with_the_result_and_a_free_lock() {
        let temp = TempDir::new("run-ok");
        let job = temp.join("job");
        let outcome = install_in(&job, &mut fake(clean_install_script()));
        assert_eq!(outcome.code, EXIT_OK);
        let status = outcome.status.expect("a status file");
        assert_eq!((status.helper_pid, status.caller_uid), (77, Some(1000)));
        assert_eq!(status.action, action_of(INSTALL));
        assert_eq!(status.outcome, Some(Outcome::Ok));
        assert!(status.started_at > 1_700_000_000);
        assert!(status.finished_at.unwrap() >= status.started_at);
        assert!(status.progress.is_some(), "{status:?}");
        assert!(!status.lines.is_empty(), "{status:?}");
        assert_eq!(status.notices, []);
        assert!(lock_is_free(&job));
        assert_eq!(outcome.logged.len(), 2);
    }

    #[test]
    fn a_failed_job_leaves_the_same_result_and_notices_as_its_lines() {
        let temp = TempDir::new("run-failed");
        // The dry run fails.
        let script = vec![out(1, "", ""), out(1, "", "error: nope")];
        let outcome = go_in(
            good_facts(INSTALL_SUMMARY),
            INSTALL.as_bytes(),
            &mut fake(script),
            // The journal is down: the app is told so, and the status says it too.
            0,
            &mut no_job,
            &temp.join("job"),
        );
        let last = parse_event(lines(&outcome).last().unwrap()).unwrap();
        let status = outcome.status.expect("a status file");
        assert_eq!(Event::Finished(status.outcome.unwrap()), last);
        assert_eq!(status.notices, [Notice::AuditEntryNotWritten]);
    }

    #[test]
    fn while_a_job_runs_the_lock_is_held_and_the_status_has_no_result() {
        let temp = TempDir::new("run-during");
        let job = temp.join("job");
        let mut seen = None;
        let mut make = || {
            seen = Some((
                job_at(&job).unwrap().lock().err(),
                status_at(&job).map(|status| status.outcome),
            ));
            fake(clean_install_script())()
        };
        install_in(&job, &mut make);
        assert_eq!(seen, Some((Some(JobError::Busy), Some(None))));
    }

    /// stdout that looks at the job folder at the moment the final line is written.
    struct LooksAtTheEnd {
        job: std::path::PathBuf,
        seen: Arc<Mutex<Option<(bool, bool)>>>,
    }

    impl Write for LooksAtTheEnd {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            if String::from_utf8_lossy(buf).contains("\"finished\"") {
                let has_result = status_at(&self.job).is_some_and(|s| s.outcome.is_some());
                *self.seen.lock().unwrap() = Some((has_result, lock_is_free(&self.job)));
            }
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// The app that reads "finished" must find the same in the file, and may start the next job at once.
    #[test]
    fn the_result_is_in_the_file_and_the_lock_free_before_the_final_line() {
        let temp = TempDir::new("run-order");
        let job = temp.join("job");
        let seen = Arc::new(Mutex::new(None));
        let stdout = LooksAtTheEnd {
            job: job.clone(),
            seen: seen.clone(),
        };
        run(
            good_facts(INSTALL_SUMMARY),
            Cursor::new(INSTALL.as_bytes().to_vec()),
            stdout,
            &mut Vec::new(),
            &mut |_| true,
            &mut fake(clean_install_script()),
            &mut || job_at(&job),
            &mut no_job,
            Deadlines::default(),
        );
        assert_eq!(*seen.lock().unwrap(), Some((true, true)));
    }

    #[test]
    fn a_refused_request_and_the_outer_helper_never_open_the_job_folder() {
        let refused = go(good_facts(INSTALL_SUMMARY), b"{}");
        assert_eq!((refused.jobs_opened, refused.status), (0, None));

        let mut facts = good_facts(INSTALL_SUMMARY);
        facts.system = outer_system();
        let outer = go_placed(
            facts,
            INSTALL.as_bytes(),
            &mut fake(Vec::new()),
            usize::MAX,
            &mut |_, _, _| Ok(0),
        );
        assert_eq!((outer.jobs_opened, outer.status), (0, None));
    }

    #[test]
    fn a_second_job_is_database_locked_and_does_not_touch_the_first_ones_status() {
        let temp = TempDir::new("run-busy");
        let job = temp.join("job");
        let first = job_at(&job).unwrap();
        let _held = first.lock().unwrap();
        std::fs::write(job.join(STATUS_FILE), b"the first job's").unwrap();
        let printed = Arc::new(Mutex::new(Vec::new()));
        let code = run(
            good_facts(INSTALL_SUMMARY),
            Cursor::new(INSTALL.as_bytes().to_vec()),
            Recorder {
                order: Arc::new(Mutex::new(Vec::new())),
                bytes: printed.clone(),
            },
            &mut Vec::new(),
            &mut |_| true,
            &mut || panic!("no runner"),
            &mut || job_at(&job),
            &mut no_job,
            Deadlines::default(),
        );
        assert_eq!(code, EXIT_ERROR_LINE);
        assert_eq!(
            String::from_utf8(printed.lock().unwrap().clone()).unwrap(),
            "{\"finished\":{\"error\":\"database_locked\"}}\n"
        );
        assert_eq!(
            std::fs::read(job.join(STATUS_FILE)).unwrap(),
            b"the first job's"
        );
    }

    #[test]
    fn a_job_folder_that_cannot_be_used_refuses_the_job() {
        let temp = TempDir::new("run-unusable");
        let job = temp.join("job");
        std::fs::write(&job, b"a file in the way").unwrap();
        // `status_at` would trip over a file used as a folder, so it is run by hand.
        let printed = Arc::new(Mutex::new(Vec::new()));
        let mut logged = Vec::new();
        let code = run(
            good_facts(INSTALL_SUMMARY),
            Cursor::new(INSTALL.as_bytes().to_vec()),
            Recorder {
                order: Arc::new(Mutex::new(Vec::new())),
                bytes: printed.clone(),
            },
            &mut Vec::new(),
            &mut |datagram| {
                logged.push(String::from_utf8(datagram.to_vec()).unwrap());
                true
            },
            &mut || panic!("no runner"),
            &mut || job_at(&job),
            &mut no_job,
            Deadlines::default(),
        );
        assert_eq!(code, EXIT_ERROR_LINE);
        let printed = String::from_utf8(printed.lock().unwrap().clone()).unwrap();
        assert!(
            printed.contains("{\"helper_stopped\":\"job_folder_unusable\"}"),
            "{printed}"
        );
        assert_eq!(logged.len(), 2);
        assert!(
            logged[1].contains(
                "TIDEWISE_OUTCOME=helper_stopped\nTIDEWISE_STOP_REASON=job_folder_unusable\n"
            ),
            "{}",
            logged[1]
        );
    }

    /// A full or broken `/run`: the job goes on as if nothing happened, and the journal has one entry about it.
    #[test]
    fn a_status_that_cannot_be_written_changes_nothing_but_one_journal_entry() {
        let temp = TempDir::new("run-unwritable");
        let job = temp.join("job");
        // An earlier job's "ok": it must not survive as this job's (review 6.25a R-01).
        let earlier = go_in(
            good_facts(INSTALL_SUMMARY),
            INSTALL.as_bytes(),
            &mut fake(clean_install_script()),
            usize::MAX,
            &mut no_job,
            &job,
        );
        assert!(earlier.status.is_some());
        // A folder where the staged file goes: every write fails.
        std::fs::create_dir(job.join(STAGED_FILE)).unwrap();
        let outcome = install_in(&job, &mut fake(clean_install_script()));
        assert_eq!(outcome.code, EXIT_OK);
        assert_eq!(lines(&outcome).last(), Some(&"{\"finished\":\"ok\"}"));
        assert!(!outcome.stdout.contains("notice"), "{}", outcome.stdout);
        assert_eq!(outcome.status, None);
        assert_eq!(outcome.logged.len(), 3);
        assert!(log_text(&outcome, 1).contains("TIDEWISE_OUTCOME=ok\n"));
        assert!(log_text(&outcome, 2).contains("TIDEWISE_STAGE=status_not_written\n"));
        assert!(lock_is_free(&job));
    }

    /// Nothing in the lock order waits, so two jobs started together cannot deadlock: one runs, one is told to wait.
    #[test]
    fn two_jobs_started_together_end_with_one_database_locked_and_neither_waits() {
        let temp = TempDir::new("run-together");
        let job = temp.join("job");
        let gate = Arc::new(std::sync::Barrier::new(2));
        let (ended, other_ended) = mpsc::channel::<()>();
        let other_ended = Arc::new(Mutex::new(other_ended));
        let threads: Vec<_> = (0..2)
            .map(|_| {
                let (job, gate, ended) = (job.clone(), gate.clone(), ended.clone());
                let other_ended = other_ended.clone();
                std::thread::spawn(move || {
                    // Only the winner makes a runner. It stays there until the loser is done, so a loser that waited
                    // for the lock would be a deadlock, and the winner would give up.
                    let mut make = || {
                        other_ended
                            .lock()
                            .unwrap()
                            .recv_timeout(Duration::from_secs(10))
                            .expect("the other job never ended: it waited for this one");
                        fake(clean_install_script())()
                    };
                    let mut open = || {
                        let opened = job_at(&job);
                        gate.wait();
                        opened
                    };
                    let code = run(
                        good_facts(INSTALL_SUMMARY),
                        Cursor::new(INSTALL.as_bytes().to_vec()),
                        Vec::new(),
                        &mut Vec::new(),
                        &mut |_| true,
                        &mut make,
                        &mut open,
                        &mut no_job,
                        Deadlines::default(),
                    );
                    let _ = ended.send(());
                    code
                })
            })
            .collect();
        let mut codes: Vec<u8> = threads.into_iter().map(|t| t.join().unwrap()).collect();
        codes.sort_unstable();
        assert_eq!(codes, [EXIT_OK, EXIT_ERROR_LINE]);
        assert!(lock_is_free(&job));
    }

    #[test]
    fn write_line_writes_the_line_and_a_new_line() {
        let mut out = Vec::new();
        write_line(&mut out, "hello").unwrap();
        assert_eq!(out, b"hello\n");
    }

    #[test]
    fn write_line_returns_the_error_instead_of_panicking() {
        for kind in [
            io::ErrorKind::BrokenPipe,
            io::ErrorKind::StorageFull,
            io::ErrorKind::PermissionDenied,
        ] {
            assert!(write_line(&mut Failing(kind), "x").is_err());
        }
        assert!(write_line(&mut FailsOnFlush, "x").is_err());
    }

    /// A whole clean install with this stdout; the journal and the runner are fakes.
    fn job_with_stdout(stdout: impl Write + Send + 'static) -> (u8, Vec<Vec<u8>>) {
        let mut logged = Vec::new();
        let mut make = fake(clean_install_script());
        let temp = TempDir::new("run-stdout");
        let job = temp.join("job");
        let code = run(
            good_facts(INSTALL_SUMMARY),
            Cursor::new(INSTALL.as_bytes().to_vec()),
            stdout,
            &mut Vec::new(),
            &mut |datagram| {
                logged.push(datagram.to_vec());
                true
            },
            &mut make,
            &mut || job_at(&job),
            &mut no_job,
            Deadlines::default(),
        );
        (code, logged)
    }

    #[test]
    fn a_stdout_that_cannot_be_written_changes_neither_the_job_nor_the_exit_code_nor_the_journal() {
        for kind in [
            io::ErrorKind::BrokenPipe,
            io::ErrorKind::StorageFull,
            io::ErrorKind::WriteZero,
        ] {
            let (code, logged) = job_with_stdout(Failing(kind));
            assert_eq!(code, EXIT_OK, "{kind:?}");
            assert_eq!(logged.len(), 2, "{kind:?}");
        }
        let (code, logged) = job_with_stdout(FailsOnFlush);
        assert_eq!(code, EXIT_OK);
        assert_eq!(logged.len(), 2);
    }

    #[test]
    fn a_stderr_that_cannot_be_written_still_gives_exit_2_and_no_journal_entry() {
        for kind in [io::ErrorKind::BrokenPipe, io::ErrorKind::StorageFull] {
            let mut facts = good_facts(UPDATE_SUMMARY);
            facts.status = Ok("Uid:\t1000\t1000\t1000\t1000\n".to_string());
            let mut logged = Vec::new();
            let mut make = fake(vec![]);
            let code = run(
                facts,
                Cursor::new(Vec::new()),
                Vec::new(),
                &mut Failing(kind),
                &mut |datagram| {
                    logged.push(datagram.to_vec());
                    true
                },
                &mut make,
                &mut || panic!("a refusal to start opens no job folder"),
                &mut no_job,
                Deadlines::default(),
            );
            assert_eq!(code, EXIT_REFUSED_TO_START, "{kind:?}");
            assert!(logged.is_empty());
        }
    }

    // ---- R-04: what the caller controls (review 5.8 R-04, question 34) ------------------------------------------
    //
    // The helper's stdout and stdin belong to the caller. A caller that never reads stdout, or never writes stdin,
    // must not be able to hold an authorised root job. Each of these runs `run` in its own thread and waits
    // for it with a time limit, so a helper that is stuck fails the test after `WAIT`; it never hangs `cargo test`.

    use tidewise_helper_protocol::MAX_EVENT_LINE_BYTES;

    /// The longest any of these tests waits for `run` before it calls the helper stuck.
    const WAIT: Duration = Duration::from_secs(10);

    /// stdout that blocks on its first write until the test sends on the sender `new` returns, then keeps everything
    /// written. The gate holds a sender of its own, so a test that never releases it has a reader that never reads
    /// (not a closed one: a closed pipe is a different case, an error that returns at once).
    struct Gate {
        release: Receiver<()>,
        _hold: Sender<()>,
        open: bool,
        seen: Arc<Mutex<Vec<u8>>>,
    }

    impl Gate {
        fn new() -> (Gate, Sender<()>, Arc<Mutex<Vec<u8>>>) {
            let (release_sender, release) = mpsc::channel();
            let seen = Arc::new(Mutex::new(Vec::new()));
            let gate = Gate {
                release,
                _hold: release_sender.clone(),
                open: false,
                seen: seen.clone(),
            };
            (gate, release_sender, seen)
        }
    }

    impl Write for Gate {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            if !self.open {
                let _ = self.release.recv();
                self.open = true;
            }
            self.seen.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// stdin that stays open and says nothing: a read waits forever.
    struct Silent {
        wait: Receiver<()>,
        _hold: Sender<()>,
    }

    impl Silent {
        fn new() -> Silent {
            let (hold, wait) = mpsc::channel();
            Silent { wait, _hold: hold }
        }
    }

    impl Read for Silent {
        fn read(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
            let _ = self.wait.recv();
            Ok(0)
        }
    }

    /// stdin that hands the request over a few bytes at a time, with a pause before each piece.
    struct Chunked {
        data: Vec<u8>,
        at: usize,
        chunk: usize,
        pause: Duration,
    }

    impl Read for Chunked {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            std::thread::sleep(self.pause);
            let rest = &self.data[self.at..];
            let n = rest.len().min(self.chunk).min(buf.len());
            buf[..n].copy_from_slice(&rest[..n]);
            self.at += n;
            Ok(n)
        }
    }

    /// A run in progress: the exit code (when it returns), each journal entry as it is written, how many runners
    /// were made.
    struct Started {
        done: Receiver<u8>,
        journal: Receiver<Vec<u8>>,
        runners: Arc<AtomicU32>,
    }

    fn start_run(
        facts: Facts,
        stdin: impl Read + Send + 'static,
        stdout: impl Write + Send + 'static,
        script: Script,
        deadlines: Deadlines,
    ) -> Started {
        start_run_with(facts, stdin, stdout, fake(script), deadlines)
    }

    /// `start_run` with the maker of the runner, for a fake that needs more than a script.
    fn start_run_with(
        facts: Facts,
        stdin: impl Read + Send + 'static,
        stdout: impl Write + Send + 'static,
        mut make: impl FnMut() -> Result<Box<dyn Runner>, ErrorKind> + Send + 'static,
        deadlines: Deadlines,
    ) -> Started {
        let (done_sender, done) = mpsc::channel();
        let (journal_sender, journal) = mpsc::channel();
        let runners = Arc::new(AtomicU32::new(0));
        let made = runners.clone();
        let temp = TempDir::new("run-thread");
        let job = temp.join("job");
        std::thread::spawn(move || {
            // The folder lives as long as the run.
            let _temp = temp;
            let mut stderr = Vec::new();
            let mut log = |datagram: &[u8]| {
                let _ = journal_sender.send(datagram.to_vec());
                true
            };
            let mut counted = || {
                made.fetch_add(1, Ordering::SeqCst);
                make()
            };
            let code = run(
                facts,
                stdin,
                stdout,
                &mut stderr,
                &mut log,
                &mut counted,
                &mut || job_at(&job),
                &mut no_job,
                deadlines,
            );
            let _ = done_sender.send(code);
        });
        Started {
            done,
            journal,
            runners,
        }
    }

    fn entry_text(entry: Vec<u8>) -> String {
        String::from_utf8(entry).unwrap()
    }

    /// The number in `TIDEWISE_EVENTS_DROPPED=<n>` of a journal entry, if the field is there.
    fn dropped_in(entry: &str) -> Option<usize> {
        entry
            .lines()
            .find_map(|line| line.strip_prefix("TIDEWISE_EVENTS_DROPPED="))
            .and_then(|number| number.parse().ok())
    }

    /// An update of `count` packages whose real run prints a download line and an install line for each one:
    /// `2 * count + 3` progress events (the first heading from the sync, the "Retrieving" and "Processing" headings,
    /// and one line per package in each of those two phases).
    struct BigUpdate {
        request: Vec<u8>,
        summary: String,
        script: Script,
        events: usize,
        transaction: Vec<TransactionItem>,
    }

    fn big_update(count: usize) -> BigUpdate {
        let items: Vec<String> = (0..count)
            .map(|n| format!("{{\"repo\":\"extra\",\"name\":\"pkg{n:04}\",\"version\":\"1-1\"}}"))
            .collect();
        let request = format!(
            "{{\"protocol_version\":4,\"action\":{{\"update_system\":{{\"transaction\":[{}]}}}}}}",
            items.join(",")
        );
        let transaction = match parse_request(request.as_bytes()).unwrap().action {
            Action::UpdateSystem(update) => update.transaction,
            _ => panic!("the request is an update"),
        };
        let mut real = String::from("resolving dependencies...\n:: Retrieving packages...\n");
        for n in 0..count {
            real.push_str(&format!(" pkg{n:04}-1-1-any downloading...\n"));
        }
        real.push_str(":: Processing package changes...\n");
        for n in 0..count {
            real.push_str(&format!("installing pkg{n:04}...\n"));
        }
        let script = vec![
            ok(":: Synchronizing package databases...\n"),
            ok(&print_text(&transaction)), // the dry run on the private copy
            ok(&installed_text(&transaction)), // the provider check
            ok(&plain_si(&transaction)),
            passes(&transaction),          // pacman's own check
            ok(&print_text(&transaction)), // and on the real lists after the move
            ok("pacman 7.1.0-1\n"),
            ok(&real),
            ok(&installed_text(&transaction)),
        ];
        BigUpdate {
            request: request.into_bytes(),
            summary: format!("update system ({count} packages)"),
            script,
            events: 2 * count + 3,
            transaction,
        }
    }

    #[test]
    fn a_stdout_that_never_takes_a_line_does_not_stop_the_job() {
        let (gate, _release, _seen) = Gate::new();
        let deadlines = Deadlines {
            stdin: STDIN_DEADLINE,
            final_write: Duration::from_millis(200),
        };
        let started = start_run(
            good_facts(INSTALL_SUMMARY),
            Cursor::new(INSTALL.as_bytes().to_vec()),
            gate,
            clean_install_script(),
            deadlines,
        );
        let code = started.done.recv_timeout(WAIT).expect(
            "run did not return within 10 s: a stdout that nobody reads is holding the job (R-04)",
        );
        assert_eq!(
            code, EXIT_OK,
            "the job's result does not depend on the reader"
        );
        let entries: Vec<String> = started.journal.try_iter().map(entry_text).collect();
        assert_eq!(entries.len(), 2, "{entries:?}");
        assert!(
            entries[1].contains("TIDEWISE_OUTCOME=ok\n"),
            "{}",
            entries[1]
        );
    }

    #[test]
    fn lines_that_do_not_fit_are_dropped_and_counted_and_the_result_is_unchanged() {
        let big = big_update(1500);
        let (gate, _release, _seen) = Gate::new();
        let deadlines = Deadlines {
            stdin: STDIN_DEADLINE,
            final_write: Duration::from_millis(200),
        };
        let started = start_run(
            good_facts(&big.summary),
            Cursor::new(big.request.clone()),
            gate,
            big.script.clone(),
            deadlines,
        );
        let code = started.done.recv_timeout(WAIT).expect(
            "run did not return within 10 s: a stdout that nobody reads is holding the job (R-04)",
        );
        assert_eq!(code, EXIT_OK, "dropping progress lines changes no result");
        let entries: Vec<String> = started.journal.try_iter().map(entry_text).collect();
        assert_eq!(entries.len(), 2, "{entries:?}");
        assert!(
            entries[1].contains("TIDEWISE_OUTCOME=ok\n"),
            "{}",
            entries[1]
        );
        // One line may be in the writer's hand and LINE_QUEUE in the queue: everything else is dropped, and counted.
        let dropped = dropped_in(&entries[1])
            .expect("the finished entry says how many lines were dropped: TIDEWISE_EVENTS_DROPPED");
        assert!(
            (big.events - LINE_QUEUE - 1..=big.events).contains(&dropped),
            "{dropped} dropped of {} events",
            big.events
        );
    }

    #[test]
    fn a_full_queue_still_delivers_the_final_outcome_when_the_reader_resumes_within_the_deadline() {
        let big = big_update(1500);
        let (gate, release, seen) = Gate::new();
        let started = start_run(
            good_facts(&big.summary),
            Cursor::new(big.request.clone()),
            gate,
            big.script.clone(),
            Deadlines::default(),
        );
        // The job runs to its end while nobody reads: both journal entries appear, the second one just before the
        // final line is handed to the (blocked) writer.
        let began = std::time::Instant::now();
        let mut entries = Vec::new();
        for which in ["accepted", "finished"] {
            let entry = started.journal.recv_timeout(WAIT).unwrap_or_else(|_| {
                panic!("the {which} journal entry did not appear within 10 s: the job is held by a reader that does not read (R-04)")
            });
            entries.push(entry_text(entry));
        }
        // The job did not wait for the reader at all (the 5 s the final line may wait for room come only after it).
        assert!(
            began.elapsed() < Duration::from_secs(2),
            "the job took {:?}: a progress line waited for a reader that was not reading",
            began.elapsed()
        );
        assert!(
            entries[1].contains("TIDEWISE_OUTCOME=ok\n"),
            "{}",
            entries[1]
        );
        assert!(
            dropped_in(&entries[1]).is_some_and(|dropped| dropped > 0),
            "{}",
            entries[1]
        );
        assert!(seen.lock().unwrap().is_empty(), "nothing was read yet");

        // The reader resumes, well inside the 5 s the final line waits for room.
        release.send(()).unwrap();
        let code = started
            .done
            .recv_timeout(WAIT)
            .expect("run did not return after the reader resumed");
        assert_eq!(code, EXIT_OK);
        let text = String::from_utf8(seen.lock().unwrap().clone()).unwrap();
        assert_eq!(
            text.lines().last(),
            Some("{\"finished\":\"ok\"}"),
            "the final outcome is never dropped"
        );
        assert_eq!(text.lines().filter(|l| l.contains("finished")).count(), 1);
        for line in text.lines() {
            assert!(parse_event(line).is_ok(), "not an event: {line}");
        }
    }

    #[test]
    fn a_notice_is_delivered_like_the_final_line_when_the_queue_is_full() {
        // The last package is not installed after the run: that is a notice ("1 not installed") the user needs.
        let mut big = big_update(1500);
        let all_but_one = big.transaction[..1499].to_vec();
        big.script[8] = ok(&installed_text(&all_but_one));
        let (gate, release, seen) = Gate::new();
        let started = start_run(
            good_facts(&big.summary),
            Cursor::new(big.request.clone()),
            gate,
            big.script.clone(),
            Deadlines::default(),
        );
        started
            .journal
            .recv_timeout(WAIT)
            .expect("the accepted journal entry did not appear");
        // The fake pacman is instant, so within this pause every progress line has been offered, the queue is full,
        // and the notice is waiting for room. The notice waits (it is delivered, not dropped), and so does the finished
        // journal entry behind it: that entry comes only after the notice has been queued.
        std::thread::sleep(Duration::from_millis(500));
        assert!(
            started.journal.try_recv().is_err(),
            "the finished entry was written while the notice still had no room"
        );
        release.send(()).unwrap();
        let code = started.done.recv_timeout(WAIT).expect("run did not return");
        assert_eq!(code, EXIT_OK);
        let text = String::from_utf8(seen.lock().unwrap().clone()).unwrap();
        let events: Vec<Event> = text.lines().map(|l| parse_event(l).unwrap()).collect();
        let notices = events
            .iter()
            .filter(|event| matches!(event, Event::Notice(_)))
            .count();
        assert_eq!(notices, 1, "the notice was dropped: {:?}", events.last());
        // Notice first, then the final line, as always.
        let n = events.len();
        assert!(
            matches!(events[n - 2], Event::Notice(_)),
            "{:?}",
            events[n - 2]
        );
        assert!(matches!(events[n - 1], Event::Finished(Outcome::Ok)));
    }

    /// Review 8.1 R-08 with T-26 R-03: 5,000 names are more than the queue holds (1 MiB). A reader that is late gets
    /// every one of them before the final line.
    #[test]
    fn no_removed_name_is_lost_when_the_queue_is_full() {
        let temp = TempDir::new("run-names");
        let cache = temp.join("pkg");
        std::fs::create_dir(&cache).unwrap();
        std::fs::set_permissions(&cache, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
        let ending = "-1-1-any.pkg.tar.zst";
        let names: Vec<String> = (0..5_000)
            .map(|n| format!("{}{n:05}{ending}", "a".repeat(250 - ending.len())))
            .collect();
        for name in &names {
            std::fs::write(cache.join(name), "").unwrap();
        }
        let request = Request {
            protocol_version: PROTOCOL_VERSION,
            action: Action::CleanPackageCache(CleanPackageCache {
                keep: 3,
                old_versions: Vec::new(),
                removed_apps: names.clone(),
            }),
        };
        let folders = format!("{}\n", cache.display());
        let make = move || {
            let mut fake = Fake::new(vec![ok("a 1-1\n")]);
            fake.cache_folders = ok(&folders);
            Ok(Box::new(fake) as Box<dyn Runner>)
        };
        let (gate, release, seen) = Gate::new();
        let started = start_run_with(
            good_facts(&summary(&request)),
            Cursor::new(request_json(&request).unwrap()),
            gate,
            make,
            Deadlines::default(),
        );
        started
            .journal
            .recv_timeout(WAIT)
            .expect("the accepted journal entry did not appear");
        // The names wait for room, and so does the finished entry behind them.
        std::thread::sleep(Duration::from_millis(1500));
        release.send(()).unwrap();
        let code = started.done.recv_timeout(WAIT).expect("run did not return");
        assert_eq!(code, EXIT_OK);
        let text = String::from_utf8(seen.lock().unwrap().clone()).unwrap();
        let sent: Vec<String> = text
            .lines()
            .filter_map(|line| match parse_event(line).unwrap() {
                Event::RemovedFiles(removed) => Some(removed.names),
                _ => None,
            })
            .flatten()
            .collect();
        assert_eq!(sent.len(), names.len(), "names were dropped");
        assert_eq!(sent, names);
        assert_eq!(text.lines().last(), Some("{\"finished\":\"ok\"}"));
    }

    #[test]
    fn a_silent_stdin_is_refused_as_malformed_after_the_deadline() {
        let (out, release, seen) = Gate::new();
        release.send(()).unwrap();
        let deadlines = Deadlines {
            stdin: Duration::from_millis(100),
            final_write: Duration::from_millis(200),
        };
        let started = start_run(
            good_facts(UPDATE_SUMMARY),
            Silent::new(),
            out,
            Vec::new(),
            deadlines,
        );
        let code = started.done.recv_timeout(WAIT).expect(
            "run did not return within 10 s: a stdin that stays silent parks an approved helper (R-04)",
        );
        assert_eq!(code, EXIT_ERROR_LINE);
        let text = String::from_utf8(seen.lock().unwrap().clone()).unwrap();
        assert_eq!(text, "{\"finished\":{\"error\":\"malformed\"}}\n");
        let entries: Vec<String> = started.journal.try_iter().map(entry_text).collect();
        assert_eq!(entries.len(), 1, "{entries:?}");
        assert!(
            entries[0].contains("TIDEWISE_OUTCOME=malformed\n"),
            "{}",
            entries[0]
        );
        assert_eq!(
            started.runners.load(Ordering::SeqCst),
            0,
            "no pacman was ever started"
        );
    }

    #[test]
    fn a_request_that_arrives_in_pieces_within_the_deadline_is_accepted() {
        // Starts green on purpose: it guards the deadline against being applied to a caller that is only slow.
        let reader = Chunked {
            data: INSTALL.as_bytes().to_vec(),
            at: 0,
            chunk: 40,
            pause: Duration::from_millis(20),
        };
        let (out, release, seen) = Gate::new();
        release.send(()).unwrap();
        let started = start_run(
            good_facts(INSTALL_SUMMARY),
            reader,
            out,
            clean_install_script(),
            Deadlines::default(),
        );
        let code = started.done.recv_timeout(WAIT).expect("run did not return");
        assert_eq!(code, EXIT_OK);
        let text = String::from_utf8(seen.lock().unwrap().clone()).unwrap();
        assert_eq!(text.lines().last(), Some("{\"finished\":\"ok\"}"));
    }

    #[test]
    fn the_bounds_are_pinned() {
        // Starts green on purpose (the shim carries the decided values): a change must be a decision, not an accident.
        assert_eq!(STDIN_DEADLINE, Duration::from_secs(10));
        assert_eq!(FINAL_WRITE_DEADLINE, Duration::from_secs(5));
        assert_eq!(LINE_QUEUE, 1024);
        assert_eq!(QUEUE_BYTES, 1024 * 1024);
        assert_eq!(
            Deadlines::default(),
            Deadlines {
                stdin: STDIN_DEADLINE,
                final_write: FINAL_WRITE_DEADLINE
            }
        );
        // Why there is a byte cap at all: a line may be 16 KiB, so the line count alone allows 16 MiB.
        // Checked when the test is compiled: these compare constants.
        const {
            assert!(LINE_QUEUE * MAX_EVENT_LINE_BYTES > 4 * 1024 * 1024);
            assert!(QUEUE_BYTES <= 4 * 1024 * 1024);
            assert!(QUEUE_BYTES >= MAX_EVENT_LINE_BYTES);
        }
    }
}
