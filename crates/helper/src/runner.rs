//! Running pacman (threats T-04, T-08, T-10, T-13, T-17; golden rules 3, 4, 9, 10).
//!
//! `/usr/bin/pacman` by absolute path, the argument list from `pacman_args` (names after `--`), stdin null, no shell,
//! and an environment that is neither empty nor the caller's: `env_clear` plus the fixed pair from `env`.
//!
//! **Output goes to files, never to pipes.** Measured in the test container: when the reader of a pipe goes away,
//! pacman is killed by SIGPIPE at its next write and leaves a stale `db.lck`. The files are in the verified work folder
//! (`workdir`); this module reads them as they grow (progress) and after the run (parsing), keeps at most a fixed
//! amount, and removes them at the end.
//!
//! **Own process group** for the child (`CommandExt::process_group(0)`, safe): a terminal's SIGINT or SIGHUP, sent to
//! the helper's group, then never reaches pacman. Measured: SIGHUP in the middle of a commit makes pacman stop after
//! the current package with exit status 0, a half transaction that looks like success.
//!
//! Timeouts only on reads and dry runs (they hold no lock, T-17). A real transaction is never killed here.

use std::fs::{self, File};
use std::io::{self, Read};
use std::os::unix::fs::MetadataExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use std::time::{SystemTime, UNIX_EPOCH};
use tidewise_journal::{HeaderFailure, JOURNAL_ROOTS, read_header};

use crate::downloads::{DownloadWatch, folder_state, pick_cache_folder};
use crate::env::pacman_environment;
use crate::lists::{CheckCache, CheckFolder, Lists, ListsError, MoveError};
use crate::pacman_args::{ArgsRefused, PACMAN, PacmanCommand, args, program as program_of};
use tidewise_helper_protocol::TransactionItem;
use tidewise_pacman::MachinePaths;

use crate::relay::{Sample, Seen};
use crate::removal::remove_work_file;
use crate::workdir::{WorkDir, WorkDirError};

/// Dry runs and reads that take longer than this are killed.
pub const READ_TIMEOUT: Duration = Duration::from_secs(120);
/// Most stdout kept per run, in bytes (a 5 000-line `--print` is well under 1 MiB).
pub const STDOUT_CAP: usize = 4 * 1024 * 1024;
/// Most stderr kept per run, in bytes.
pub const STDERR_CAP: usize = 64 * 1024;
/// Most of one output file read in one go while pacman runs, so that something writing without end cannot keep the
/// loop from looking at the process and ticking (review of 6.17, R-01).
pub const DRAIN_LIMIT: u64 = 1024 * 1024;
/// How often a watched run looks at what is going on.
pub const TICK: Duration = Duration::from_secs(1);
/// A line longer than this is delivered in pieces.
pub const MAX_LINE_BYTES: usize = 64 * 1024;
/// pacman's database lock. Only ever looked at, never created, changed or removed (golden rule 9).
pub const DATABASE_LOCK: &str = "/var/lib/pacman/db.lck";

/// What one pacman run left behind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunOutput {
    /// The exit status, or `None` if pacman was killed (by a signal, or by the timeout).
    pub exit: Option<i32>,
    /// What pacman wrote to stdout, up to the cap, with invalid UTF-8 replaced.
    pub stdout: String,
    /// What pacman wrote to stderr, up to the cap, with invalid UTF-8 replaced.
    pub stderr: String,
    /// The run was killed because it took longer than the timeout.
    pub timed_out: bool,
    /// More output was written than the cap kept.
    pub truncated: bool,
}

/// Why pacman could not be run at all. Codes only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunnerError {
    /// No command line could be built (bad name, no packages).
    Args(ArgsRefused),
    /// The work folder could not be used.
    WorkDir(WorkDirError),
    /// The program could not be started.
    Spawn,
    /// Reading the output failed.
    Io,
}

/// What the jobs need: run a pacman command (feeding stdout lines as they appear), and look at the lock.
pub trait Runner {
    fn run(
        &mut self,
        command: &PacmanCommand,
        on_stdout_line: &mut dyn FnMut(&str),
    ) -> Result<RunOutput, RunnerError>;

    /// The same run, with stderr lines too and a tick every second while it goes (WBS 6.17).
    fn run_watched(
        &mut self,
        command: &PacmanCommand,
        on_seen: &mut dyn FnMut(Seen<'_>),
    ) -> Result<RunOutput, RunnerError>;

    /// A look at the package lists being downloaded into the private copy. Asked for **before** the sync starts.
    fn watch_lists(&mut self) -> Option<Sample>;

    /// A look at the packages of `transaction` being downloaded into whichever of `cache_folders` pacman uses. Asked
    /// for before the real run starts. `None` if there is no folder to watch.
    fn watch_packages(
        &mut self,
        cache_folders: &[PathBuf],
        transaction: &[TransactionItem],
        total: u64,
    ) -> Option<Sample>;

    /// Where the facts of the protected set are read from (decision 0021).
    fn machine_paths(&self) -> MachinePaths;

    /// True if `db.lck` exists (or cannot be checked: unknown is treated as present).
    fn database_lock_present(&self) -> bool;

    /// When the list of installed packages (`/var/lib/pacman/local`) last changed, or `None` if it cannot be looked at
    /// (review 8.1 R-02). Looked at with the lock: pacman can take the lock, change a package and give it back between
    /// two looks at the lock.
    fn installed_list_stamp(&self) -> Option<ListStamp>;

    /// The only user a package cache folder may belong to (decision 0022).
    fn cache_folder_owner(&self) -> u32;

    /// Where the journal is and who may own its folders (decision 0022).
    fn journal_places(&self) -> JournalPlaces;

    /// What `journalctl --header` prints for one journal file, within its time limit.
    fn journal_header(&self, path: &Path) -> Result<String, HeaderFailure>;

    /// The time now, in microseconds since 1970: what a journal trim's cutoff is counted from.
    fn now_us(&self) -> u64;

    /// Makes the private folder for the package lists exist and checks it (decision 0007). Refuses, never repairs.
    fn prepare_private_lists(&mut self) -> Result<(), ListsError>;

    /// True if the private `db.lck` exists (or cannot be checked). A look only; the helper never touches that lock.
    fn private_lock_present(&self) -> bool;

    /// Copies the refreshed private lists into the real `sync/` (see `lists::Lists::move_in`).
    /// Returns how many lists were renamed into place (0: the real lists are untouched).
    fn move_lists_in(&mut self) -> Result<u32, MoveError>;

    /// Makes the new, empty cache folder one check is given.
    fn make_check_cache(&mut self) -> Result<CheckCache, ListsError>;

    /// Looks at it after the check; an error if anything is in it.
    fn judge_check_cache(&mut self, cache: CheckCache) -> Result<(), ListsError>;

    /// Makes the new folder one install check runs in (WBS 6.22).
    fn make_check_folder(&mut self) -> Result<CheckFolder, ListsError>;

    /// Looks at its cache after the check; an error if anything is in it.
    fn judge_check_folder(&mut self, folder: CheckFolder) -> Result<(), ListsError>;
}

/// Cuts a byte stream into lines at `\n` only, as chunks arrive.
#[derive(Debug, Default)]
pub struct LineBuffer {
    partial: Vec<u8>,
}

impl LineBuffer {
    pub fn new() -> Self {
        LineBuffer::default()
    }

    /// Feeds a chunk; calls `on_line` for every complete line (without the `\n`).
    pub fn push(&mut self, chunk: &[u8], on_line: &mut dyn FnMut(&str)) {
        for &byte in chunk {
            if byte == b'\n' {
                self.emit(on_line);
            } else {
                self.partial.push(byte);
                // A line that never ends must not grow without limit: hand it over in pieces.
                if self.partial.len() >= MAX_LINE_BYTES {
                    self.emit(on_line);
                }
            }
        }
    }

    /// The last line, if the stream ended without a `\n`.
    pub fn finish(&mut self, on_line: &mut dyn FnMut(&str)) {
        if !self.partial.is_empty() {
            self.emit(on_line);
        }
    }

    fn emit(&mut self, on_line: &mut dyn FnMut(&str)) {
        on_line(&String::from_utf8_lossy(&self.partial));
        self.partial.clear();
    }
}

/// The time limit of a command: reads and dry runs have one, real transactions never.
pub fn timeout_for(command: &PacmanCommand) -> Option<Duration> {
    match command {
        PacmanCommand::PendingUpdates
        | PacmanCommand::DryRunInstall(_)
        | PacmanCommand::DryRunUpdate(_)
        | PacmanCommand::PrivateDryRunUpdate(_)
        | PacmanCommand::PackageDetails(_)
        | PacmanCommand::PrivatePackageDetails(_)
        | PacmanCommand::DepTest(_)
        | PacmanCommand::VersionCompare { .. }
        | PacmanCommand::DatabasePath
        | PacmanCommand::CacheFolders
        | PacmanCommand::CleanMethod
        | PacmanCommand::SyncList
        | PacmanCommand::ListInstalled
        | PacmanCommand::InstalledNames
        | PacmanCommand::InstalledGroups
        | PacmanCommand::HoldPkg
        | PacmanCommand::OwnerOf(_)
        | PacmanCommand::DryRunRemove(_) => Some(READ_TIMEOUT),
        PacmanCommand::PrivateSync
        | PacmanCommand::CheckInstall(..)
        | PacmanCommand::CheckUpdate(_)
        | PacmanCommand::RealInstall(_)
        | PacmanCommand::RealUpdate(_)
        | PacmanCommand::MarkAsDeps(_)
        | PacmanCommand::RealRemove(_) => None,
    }
}

/// The environment a command is started with: the fixed pair for pacman, nothing at all for `vercmp`, only the locale
/// for `pacman-conf`.
pub fn environment_of(command: &PacmanCommand) -> Vec<(&'static str, &'static str)> {
    match command {
        PacmanCommand::VersionCompare { .. } => Vec::new(),
        PacmanCommand::DatabasePath
        | PacmanCommand::CacheFolders
        | PacmanCommand::CleanMethod
        | PacmanCommand::HoldPkg => {
            vec![("LC_ALL", "C")]
        }
        _ => pacman_environment(),
    }
}

/// The command for one run: the program, its arguments as a list (no shell), a cleared environment plus exactly the
/// fixed one, and no stdin. The helper's one place that starts a program; `run_program` adds the output files, the
/// process group and the spawn.
#[expect(
    clippy::disallowed_methods,
    reason = "the one place the helper starts a program: absolute path, argument list, cleared environment, no shell (golden rule 3)"
)]
fn pacman_command(program: &Path, arguments: &[String], environment: &[(&str, &str)]) -> Command {
    let mut command = Command::new(program);
    command
        .args(arguments)
        .env_clear()
        .envs(environment.iter().copied())
        .stdin(Stdio::null());
    command
}

/// Removes the run's two files when it ends, however it ends. Through `removal.rs`, the helper's one way to delete.
struct Cleanup<'a> {
    dir: &'a WorkDir,
    paths: Vec<PathBuf>,
}

impl Drop for Cleanup<'_> {
    fn drop(&mut self) {
        for path in &self.paths {
            let _ = remove_work_file(self.dir, path);
        }
    }
}

/// The change time of a folder: seconds and nanoseconds.
pub type ListStamp = (i64, i64);

/// pacman's list of installed packages, one folder each. The database path is checked to be the standard one before
/// any job that looks here.
const LOCAL_DATABASE: &str = "/var/lib/pacman/local";

/// The journal of this machine, as the helper looks for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JournalPlaces {
    /// The file holding this machine's id.
    pub machine_id: PathBuf,
    /// The folders that may hold a folder of this machine's journal files.
    pub roots: Vec<PathBuf>,
    /// The only user such a folder may belong to.
    pub owner: u32,
}

/// Runs the real pacman.
#[derive(Debug)]
pub struct PacmanRunner {
    workdir: WorkDir,
    serial: u32,
    program: PathBuf,
    read_timeout: Duration,
    /// How often a watched run says `Seen::Tick`.
    tick: Duration,
    stdout_cap: usize,
    stderr_cap: usize,
    lock_path: PathBuf,
    local_db_path: PathBuf,
    lists: Lists,
}

impl PacmanRunner {
    /// The real thing: `/usr/bin/pacman`, the real limits, the real lock path.
    pub fn new(workdir: WorkDir) -> Self {
        PacmanRunner {
            workdir,
            serial: 0,
            program: PathBuf::from(PACMAN),
            read_timeout: READ_TIMEOUT,
            tick: TICK,
            stdout_cap: STDOUT_CAP,
            stderr_cap: STDERR_CAP,
            lock_path: PathBuf::from(DATABASE_LOCK),
            local_db_path: PathBuf::from(LOCAL_DATABASE),
            lists: Lists::standard(),
        }
    }

    /// The program and its arguments, with an optional time limit. `run` calls this with pacman.
    fn run_program(
        &mut self,
        program: &Path,
        arguments: &[String],
        environment: &[(&str, &str)],
        timeout: Option<Duration>,
        on_seen: &mut dyn FnMut(Seen<'_>),
    ) -> Result<RunOutput, RunnerError> {
        let serial = self.serial;
        self.serial = self.serial.wrapping_add(1);
        let files = self
            .workdir
            .create_output_files(std::process::id(), serial)
            .map_err(RunnerError::WorkDir)?;
        let _cleanup = Cleanup {
            dir: &self.workdir,
            paths: vec![files.out_path.clone(), files.err_path.clone()],
        };
        let mut stdout_reader = File::open(&files.out_path).map_err(|_| RunnerError::Io)?;
        let mut stderr_reader = File::open(&files.err_path).map_err(|_| RunnerError::Io)?;

        let mut child = pacman_command(program, arguments, environment)
            .stdout(Stdio::from(files.out))
            .stderr(Stdio::from(files.err))
            .process_group(0)
            .spawn()
            .map_err(|_| RunnerError::Spawn)?;

        let mut capture = Capture::new(self.stdout_cap);
        let mut errors = Capture::new(self.stderr_cap);
        let mut next_tick = Instant::now() + self.tick;
        let started = Instant::now();
        let mut timed_out = false;
        // Once pacman is running, this loop never gives up on it: a read problem is treated as "nothing more for now",
        // and only the time limit of a read or dry run ends a run early.
        let status = loop {
            capture.drain(&mut stdout_reader, DRAIN_LIMIT, &mut |line| {
                on_seen(Seen::Stdout(line))
            });
            errors.drain(&mut stderr_reader, DRAIN_LIMIT, &mut |line| {
                on_seen(Seen::Stderr(line))
            });
            if Instant::now() >= next_tick {
                on_seen(Seen::Tick);
                next_tick = Instant::now() + self.tick;
            }
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) => {}
                Err(_) => return Err(RunnerError::Io),
            }
            if timeout.is_some_and(|limit| started.elapsed() >= limit) {
                let _ = child.kill();
                timed_out = true;
                break child.wait().map_err(|_| RunnerError::Io)?;
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        // The rest, up to what each file holds now: something pacman left running may go on writing for ever.
        let rest = capture.rest_of(&stdout_reader);
        capture.drain(&mut stdout_reader, rest, &mut |line| {
            on_seen(Seen::Stdout(line))
        });
        capture
            .lines
            .finish(&mut |line| on_seen(Seen::Stdout(line)));
        let rest = errors.rest_of(&stderr_reader);
        errors.drain(&mut stderr_reader, rest, &mut |line| {
            on_seen(Seen::Stderr(line))
        });
        errors.lines.finish(&mut |line| on_seen(Seen::Stderr(line)));

        Ok(RunOutput {
            exit: if timed_out { None } else { status.code() },
            stdout: String::from_utf8_lossy(&capture.bytes).into_owned(),
            stderr: String::from_utf8_lossy(&errors.bytes).into_owned(),
            timed_out,
            truncated: capture.truncated,
        })
    }
}

/// What has been read from one of the output files so far.
struct Capture {
    bytes: Vec<u8>,
    truncated: bool,
    cap: usize,
    lines: LineBuffer,
    /// Bytes read from the file so far, kept or not.
    read: u64,
}

impl Capture {
    fn new(cap: usize) -> Self {
        Capture {
            bytes: Vec::new(),
            truncated: false,
            cap,
            lines: LineBuffer::new(),
            read: 0,
        }
    }

    /// How much of `file` has not been read yet. If that cannot be told, one more drain's worth, marked as cut.
    fn rest_of(&mut self, file: &File) -> u64 {
        match file.metadata() {
            Ok(found) => found.len().saturating_sub(self.read),
            Err(_) => {
                self.truncated = true;
                DRAIN_LIMIT
            }
        }
    }

    /// Reads what the file holds now, up to `limit` bytes. A read error stops the reading and marks the output as cut.
    fn drain(&mut self, reader: &mut impl Read, limit: u64, on_line: &mut dyn FnMut(&str)) {
        let mut buffer = [0u8; 16 * 1024];
        let mut left = limit;
        while left > 0 {
            let want = usize::try_from(left).map_or(buffer.len(), |n| n.min(buffer.len()));
            let Some(space) = buffer.get_mut(..want) else {
                return;
            };
            match reader.read(space) {
                Ok(0) => return,
                // A failed read is not the end of the output (R-03): mark it cut, so a short list is never trusted.
                Err(_) => {
                    self.truncated = true;
                    return;
                }
                Ok(n) => {
                    left = left.saturating_sub(n as u64);
                    self.read = self.read.saturating_add(n as u64);
                    let chunk = buffer.get(..n).unwrap_or(&[]);
                    let room = self.cap.saturating_sub(self.bytes.len());
                    if chunk.len() > room {
                        self.truncated = true;
                    }
                    self.bytes
                        .extend_from_slice(chunk.get(..room.min(chunk.len())).unwrap_or(&[]));
                    self.lines.push(chunk, on_line);
                }
            }
        }
    }
}

fn sample_of(mut watch: DownloadWatch) -> Sample {
    Box::new(move || watch.sample())
}

impl Runner for PacmanRunner {
    fn run(
        &mut self,
        command: &PacmanCommand,
        on_stdout_line: &mut dyn FnMut(&str),
    ) -> Result<RunOutput, RunnerError> {
        self.run_watched(command, &mut |seen| {
            if let Seen::Stdout(line) = seen {
                on_stdout_line(line);
            }
        })
    }

    fn run_watched(
        &mut self,
        command: &PacmanCommand,
        on_seen: &mut dyn FnMut(Seen<'_>),
    ) -> Result<RunOutput, RunnerError> {
        let arguments = args(command).map_err(RunnerError::Args)?;
        let timeout = timeout_for(command).map(|_| self.read_timeout);
        // `self.program` stands for pacman only (the tests replace it); which command is which program is
        // `program_of`'s answer alone.
        let program = match program_of(command) {
            PACMAN => self.program.clone(),
            other => PathBuf::from(other),
        };
        let environment = environment_of(command);
        self.run_program(&program, &arguments, &environment, timeout, on_seen)
    }

    fn watch_lists(&mut self) -> Option<Sample> {
        let watch = DownloadWatch::lists(self.lists.private_sync(), self.lists.real_sync());
        Some(sample_of(watch))
    }

    fn watch_packages(
        &mut self,
        cache_folders: &[PathBuf],
        transaction: &[TransactionItem],
        total: u64,
    ) -> Option<Sample> {
        let folder = pick_cache_folder(cache_folders, folder_state)?;
        Some(sample_of(DownloadWatch::packages(
            folder,
            transaction,
            total,
        )))
    }

    fn machine_paths(&self) -> MachinePaths {
        MachinePaths::system()
    }

    fn cache_folder_owner(&self) -> u32 {
        0
    }

    fn journal_places(&self) -> JournalPlaces {
        JournalPlaces {
            machine_id: PathBuf::from("/etc/machine-id"),
            roots: JOURNAL_ROOTS.map(PathBuf::from).to_vec(),
            owner: 0,
        }
    }

    fn journal_header(&self, path: &Path) -> Result<String, HeaderFailure> {
        read_header(path)
    }

    fn now_us(&self) -> u64 {
        // A clock before 1970 makes nothing old, so nothing is removed.
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|since| u64::try_from(since.as_micros()).ok())
            .unwrap_or(0)
    }

    fn installed_list_stamp(&self) -> Option<ListStamp> {
        let found = fs::symlink_metadata(&self.local_db_path).ok()?;
        Some((found.ctime(), found.ctime_nsec()))
    }

    fn database_lock_present(&self) -> bool {
        match fs::symlink_metadata(&self.lock_path) {
            Ok(_) => true,
            Err(error) => error.kind() != io::ErrorKind::NotFound,
        }
    }

    fn prepare_private_lists(&mut self) -> Result<(), ListsError> {
        self.lists.prepare()
    }

    fn private_lock_present(&self) -> bool {
        self.lists.private_lock_present()
    }

    fn move_lists_in(&mut self) -> Result<u32, MoveError> {
        self.lists.move_in()
    }

    fn make_check_cache(&mut self) -> Result<CheckCache, ListsError> {
        self.lists.make_check_cache()
    }

    fn judge_check_cache(&mut self, cache: CheckCache) -> Result<(), ListsError> {
        self.lists.judge_check_cache(cache)
    }

    fn make_check_folder(&mut self) -> Result<CheckFolder, ListsError> {
        self.lists.make_check_folder()
    }

    fn judge_check_folder(&mut self, folder: CheckFolder) -> Result<(), ListsError> {
        self.lists.judge_check_folder(folder)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TempDir;
    use std::fs;
    use std::os::unix::fs::MetadataExt;
    use tidewise_helper_protocol::PackageRef;

    // ---- a work folder for the tests and a runner pointed at a stand-in program ---------------------------

    fn me() -> u32 {
        fs::metadata("/proc/self").unwrap().uid()
    }

    fn runner_in(temp: &TempDir) -> PacmanRunner {
        let workdir = WorkDir::open(&temp.0.join("work"), me()).unwrap();
        let mut runner = PacmanRunner::new(workdir);
        runner.lock_path = temp.0.join("db.lck");
        runner.local_db_path = temp.0.join("local");
        runner
    }

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    fn go(
        runner: &mut PacmanRunner,
        program: &str,
        args: &[&str],
        timeout: Option<Duration>,
    ) -> RunOutput {
        runner
            .run_program(
                Path::new(program),
                &strings(args),
                &crate::env::pacman_environment(),
                timeout,
                &mut |_| {},
            )
            .unwrap()
    }

    fn files_left(temp: &TempDir) -> Vec<String> {
        fs::read_dir(temp.0.join("work"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect()
    }

    /// vercmp is given no environment at all; pacman the fixed pair.
    #[test]
    fn each_program_gets_its_own_environment() {
        let compare = PacmanCommand::VersionCompare {
            installed: "2-1".to_string(),
            new: "1-1".to_string(),
        };
        assert_eq!(environment_of(&compare), Vec::new());
        assert_eq!(
            environment_of(&PacmanCommand::ListInstalled),
            crate::env::pacman_environment()
        );
        let built = pacman_command(Path::new("/usr/bin/vercmp"), &[], &environment_of(&compare));
        assert_eq!(built.get_envs().count(), 0);
        assert_eq!(timeout_for(&compare), Some(READ_TIMEOUT));
    }

    /// pacman-conf is given `LC_ALL=C` and nothing else, and is started by its own path.
    #[test]
    fn the_cache_folder_read_has_only_the_locale_and_a_time_limit() {
        let command = PacmanCommand::CacheFolders;
        assert_eq!(environment_of(&command), vec![("LC_ALL", "C")]);
        assert_eq!(timeout_for(&command), Some(Duration::from_secs(120)));
    }

    #[test]
    fn the_held_patterns_are_asked_of_pacman_conf_with_only_the_locale() {
        let command = PacmanCommand::HoldPkg;
        assert_eq!(environment_of(&command), vec![("LC_ALL", "C")]);
        let temp = TempDir::new("holdpkg-program");
        let mut runner = runner_in(&temp);
        // The stand-in for pacman must not take its place.
        runner.program = PathBuf::from("/usr/bin/echo");
        match runner.run(&command, &mut |_| {}) {
            Ok(out) => assert_ne!(out.stdout, "HoldPkg\n"),
            Err(error) => assert_eq!(error, RunnerError::Spawn),
        }
    }

    /// The runner chose the program from its own list and missed `CleanMethod`, which then ran `pacman CleanMethod`
    /// (the container test found it; no fake can). Every command pacman-conf answers is started by its own path.
    #[test]
    fn every_pacman_conf_command_is_started_as_pacman_conf() {
        let temp = TempDir::new("conf-programs");
        let mut runner = runner_in(&temp);
        runner.program = PathBuf::from("/usr/bin/echo");
        for command in [
            PacmanCommand::DatabasePath,
            PacmanCommand::CacheFolders,
            PacmanCommand::CleanMethod,
            PacmanCommand::HoldPkg,
        ] {
            let word = args(&command).unwrap().join(" ");
            match runner.run(&command, &mut |_| {}) {
                Ok(out) => assert_ne!(out.stdout, format!("{word}\n"), "{command:?}"),
                // A machine without pacman has no pacman-conf to start.
                Err(error) => assert_eq!(error, RunnerError::Spawn, "{command:?}"),
            }
        }
    }

    /// The human's words (GATE 0 of 7.4): the real removal is never killed by a timeout, like the real install (T-17).
    #[test]
    fn the_real_removal_is_never_killed_by_a_timeout() {
        let command = PacmanCommand::RealRemove(vec!["vim".to_string()]);
        assert_eq!(timeout_for(&command), None);
    }

    #[test]
    fn the_reads_and_the_dry_run_of_a_removal_have_a_time_limit() {
        for command in [
            PacmanCommand::InstalledNames,
            PacmanCommand::InstalledGroups,
            PacmanCommand::HoldPkg,
            PacmanCommand::OwnerOf("/usr/lib/modules/x/pkgbase".to_string()),
            PacmanCommand::DryRunRemove(vec!["vim".to_string()]),
        ] {
            assert_eq!(timeout_for(&command), Some(READ_TIMEOUT), "{command:?}");
        }
    }

    #[test]
    fn pacman_conf_gets_only_the_locale() {
        let command = PacmanCommand::DatabasePath;
        assert_eq!(environment_of(&command), vec![("LC_ALL", "C")]);
        assert_eq!(timeout_for(&command), Some(READ_TIMEOUT));
        let temp = TempDir::new("conf-program");
        let mut runner = runner_in(&temp);
        // The stand-in for pacman must not take its place.
        runner.program = PathBuf::from("/usr/bin/echo");
        match runner.run(&command, &mut |_| {}) {
            Ok(out) => assert_ne!(out.stdout, "DBPath\n"),
            // A machine without pacman has no pacman-conf to start.
            Err(error) => assert_eq!(error, RunnerError::Spawn),
        }
    }

    fn pkg(repo: &str, name: &str) -> PackageRef {
        PackageRef {
            repo: repo.to_string(),
            name: name.to_string(),
        }
    }

    // ---- the real defaults --------------------------------------------------------------------------------

    #[test]
    fn the_real_runner_ticks_once_a_second() {
        let temp = TempDir::new("tick-default");
        assert_eq!(runner_in(&temp).tick, Duration::from_secs(1));
    }

    #[test]
    fn the_real_runner_uses_pacman_by_absolute_path_and_the_real_limits() {
        let temp = TempDir::new("defaults");
        let runner = runner_in(&temp);
        assert_eq!(runner.program, Path::new("/usr/bin/pacman"));
        assert_eq!(runner.read_timeout, READ_TIMEOUT);
        assert_eq!(runner.stdout_cap, STDOUT_CAP);
        assert_eq!(runner.stderr_cap, STDERR_CAP);
        assert_eq!(DATABASE_LOCK, "/var/lib/pacman/db.lck");
    }

    #[test]
    fn reads_and_dry_runs_have_a_time_limit_and_real_transactions_never_do() {
        let list = vec![pkg("extra", "vim")];
        for command in [
            PacmanCommand::PendingUpdates,
            PacmanCommand::DryRunInstall(list.clone()),
            PacmanCommand::DryRunUpdate(vec![]),
            PacmanCommand::PrivateDryRunUpdate(vec![]),
            PacmanCommand::PackageDetails(list.clone()),
            PacmanCommand::PrivatePackageDetails(list.clone()),
            PacmanCommand::DepTest(tidewise_pacman::Dependency {
                name: "editor".to_string(),
                rule: None,
            }),
            PacmanCommand::ListInstalled,
        ] {
            assert_eq!(timeout_for(&command), Some(READ_TIMEOUT), "{command:?}");
        }
        for command in [
            PacmanCommand::PrivateSync,
            // A check takes the private lock: killing it would leave it (like the private sync).
            PacmanCommand::CheckInstall(list.clone(), CheckFolder { pid: 1, serial: 0 }),
            PacmanCommand::CheckUpdate(CheckCache { pid: 1, serial: 0 }),
            PacmanCommand::RealInstall(list.clone()),
            PacmanCommand::RealUpdate(vec![]),
            PacmanCommand::MarkAsDeps(list),
        ] {
            assert_eq!(timeout_for(&command), None, "{command:?}");
        }
    }

    // ---- how the child is started -------------------------------------------------------------------------

    #[test]
    fn stdout_and_stderr_are_files_in_the_work_folder_not_pipes() {
        let temp = TempDir::new("files");
        let mut runner = runner_in(&temp);
        let out = go(&mut runner, "/usr/bin/readlink", &["/proc/self/fd/1"], None);
        let work = temp.0.join("work");
        assert!(
            out.stdout.starts_with(work.to_str().unwrap()),
            "{}",
            out.stdout
        );
        assert!(out.stdout.trim_end().ends_with(".out"), "{}", out.stdout);
        let err = go(&mut runner, "/usr/bin/readlink", &["/proc/self/fd/2"], None);
        assert!(
            err.stdout.starts_with(work.to_str().unwrap()),
            "{}",
            err.stdout
        );
        assert!(err.stdout.trim_end().ends_with(".err"), "{}", err.stdout);
    }

    #[test]
    fn the_child_leads_its_own_process_group() {
        let temp = TempDir::new("group");
        let mut runner = runner_in(&temp);
        let out = go(&mut runner, "/usr/bin/cat", &["/proc/self/stat"], None);
        // "pid (comm) state ppid pgrp ..."
        let pid = out.stdout.split(' ').next().unwrap().to_string();
        let after_name = out.stdout.rsplit_once(") ").unwrap().1;
        let pgrp = after_name.split(' ').nth(2).unwrap();
        assert_eq!(pgrp, pid, "{}", out.stdout);
        assert_ne!(pgrp, std::process::id().to_string());
    }

    #[test]
    fn the_child_gets_exactly_the_fixed_environment() {
        let temp = TempDir::new("env");
        let mut runner = runner_in(&temp);
        let out = go(&mut runner, "/usr/bin/env", &[], None);
        let mut lines: Vec<&str> = out.stdout.lines().collect();
        lines.sort_unstable();
        assert_eq!(lines, vec!["LC_ALL=C", "PATH=/usr/bin"]);
    }

    #[test]
    fn stdin_is_null_so_a_program_that_reads_it_sees_the_end_at_once() {
        let temp = TempDir::new("stdin");
        let mut runner = runner_in(&temp);
        let out = go(
            &mut runner,
            "/usr/bin/cat",
            &[],
            Some(Duration::from_secs(20)),
        );
        assert_eq!((out.exit, out.timed_out), (Some(0), false));
        assert_eq!(out.stdout, "");
    }

    // ---- results ------------------------------------------------------------------------------------------

    #[test]
    fn the_exit_status_is_reported() {
        let temp = TempDir::new("exit");
        let mut runner = runner_in(&temp);
        assert_eq!(go(&mut runner, "/usr/bin/true", &[], None).exit, Some(0));
        assert_eq!(go(&mut runner, "/usr/bin/false", &[], None).exit, Some(1));
    }

    #[test]
    fn stdout_and_stderr_are_kept_apart() {
        let temp = TempDir::new("apart");
        let file = temp.0.join("input.txt");
        fs::write(&file, "from the file\n").unwrap();
        let mut runner = runner_in(&temp);
        let out = go(
            &mut runner,
            "/usr/bin/cat",
            &[file.to_str().unwrap(), "/nonexistent-tidewise"],
            None,
        );
        assert_eq!(out.stdout, "from the file\n");
        assert!(out.stderr.contains("No such file"), "{}", out.stderr);
        assert_eq!(out.exit, Some(1));
    }

    #[test]
    fn invalid_utf8_becomes_replacement_characters() {
        let temp = TempDir::new("utf8");
        let mut runner = runner_in(&temp);
        let out = go(&mut runner, "/usr/bin/printf", &["\\377abc"], None);
        assert_eq!(out.stdout, "\u{fffd}abc");
    }

    #[test]
    fn stdout_lines_are_delivered_in_order_including_a_last_line_without_a_new_line() {
        let temp = TempDir::new("lines");
        let mut runner = runner_in(&temp);
        let mut seen: Vec<String> = Vec::new();
        runner
            .run_program(
                Path::new("/usr/bin/printf"),
                &strings(&["a\\nb\\n\\nc"]),
                &crate::env::pacman_environment(),
                None,
                &mut |one| {
                    if let Seen::Stdout(line) = one {
                        seen.push(line.to_string());
                    }
                },
            )
            .unwrap();
        assert_eq!(seen, vec!["a", "b", "", "c"]);
    }

    // ---- watching (WBS 6.17) ------------------------------------------------------------------------------

    /// Runs `sh -c` (a test's stand-in for pacman) and notes what was seen and when.
    fn watched(runner: &mut PacmanRunner, script: &str) -> (RunOutput, Vec<(String, Instant)>) {
        let mut seen = Vec::new();
        let output = runner
            .run_program(
                Path::new("/usr/bin/sh"),
                &strings(&["-c", script]),
                &crate::env::pacman_environment(),
                None,
                &mut |one| {
                    let text = match one {
                        Seen::Stdout(line) => format!("out {line}"),
                        Seen::Stderr(line) => format!("err {line}"),
                        Seen::Tick => "tick".to_string(),
                    };
                    seen.push((text, Instant::now()));
                },
            )
            .unwrap();
        (output, seen)
    }

    #[test]
    fn stderr_lines_arrive_while_the_program_runs_and_are_still_kept() {
        let temp = TempDir::new("stderr-live");
        let mut runner = runner_in(&temp);
        let (output, seen) = watched(
            &mut runner,
            "echo first >&2; sleep 1; echo to-stdout; printf last >&2",
        );
        let finished = Instant::now();
        assert_eq!(output.stderr, "first\nlast");
        assert_eq!(output.stdout, "to-stdout\n");
        let lines: Vec<&str> = seen
            .iter()
            .map(|(text, _)| text.as_str())
            .filter(|text| *text != "tick")
            .collect();
        assert_eq!(lines, vec!["err first", "out to-stdout", "err last"]);
        let first = seen.iter().find(|(text, _)| text == "err first").unwrap().1;
        assert!(finished.duration_since(first) >= Duration::from_millis(800));
    }

    /// Something that is always writing: each read gives a full buffer, up to `left` bytes in all.
    struct Endless {
        left: usize,
    }

    impl Read for Endless {
        fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
            let n = buffer.len().min(self.left);
            buffer.iter_mut().take(n).for_each(|byte| *byte = b'\n');
            self.left -= n;
            Ok(n)
        }
    }

    #[test]
    fn one_drain_stops_at_its_limit_and_the_next_goes_on() {
        let mut capture = Capture::new(100);
        let mut source = Endless { left: 64 * 1024 };
        let mut lines = 0u64;
        capture.drain(&mut source, 1000, &mut |_| lines += 1);
        assert_eq!((lines, source.left), (1000, 64 * 1024 - 1000));
        capture.drain(&mut source, 500, &mut |_| lines += 1);
        assert_eq!(lines, 1500);
    }

    #[test]
    fn output_larger_than_one_drain_is_still_read_to_its_end() {
        let temp = TempDir::new("big");
        let mut runner = runner_in(&temp);
        let out = go(
            &mut runner,
            "/usr/bin/head",
            &["-c", "3000000", "/dev/zero"],
            None,
        );
        assert_eq!((out.stdout.len(), out.truncated), (3_000_000, false));
    }

    #[test]
    fn stderr_is_kept_only_up_to_its_cap_and_that_does_not_cut_stdout() {
        let temp = TempDir::new("err-cap");
        let mut runner = runner_in(&temp);
        runner.stderr_cap = 10;
        let (output, seen) = watched(&mut runner, "printf 0123456789ABC >&2; echo out");
        assert_eq!(output.stderr, "0123456789");
        assert_eq!((output.stdout.as_str(), output.truncated), ("out\n", false));
        // The line itself is still seen whole.
        assert!(seen.iter().any(|(text, _)| text == "err 0123456789ABC"));
    }

    #[test]
    fn a_tick_comes_regularly_while_the_program_runs() {
        let temp = TempDir::new("ticks");
        let mut runner = runner_in(&temp);
        runner.tick = Duration::from_millis(100);
        let (_, seen) = watched(&mut runner, "sleep 0.7");
        let ticks = seen.iter().filter(|(text, _)| text == "tick").count();
        assert!((3..=8).contains(&ticks), "{ticks}");
    }

    // ---- limits -------------------------------------------------------------------------------------------

    #[test]
    fn a_read_that_runs_too_long_is_killed() {
        let temp = TempDir::new("timeout");
        let mut runner = runner_in(&temp);
        let started = std::time::Instant::now();
        let out = go(
            &mut runner,
            "/usr/bin/sleep",
            &["30"],
            Some(Duration::from_millis(200)),
        );
        assert!(out.timed_out);
        assert_eq!(out.exit, None);
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn a_run_without_a_limit_is_left_to_finish() {
        let temp = TempDir::new("nolimit");
        let mut runner = runner_in(&temp);
        runner.read_timeout = Duration::from_millis(50);
        let out = go(&mut runner, "/usr/bin/sleep", &["1"], None);
        assert_eq!((out.exit, out.timed_out), (Some(0), false));
    }

    #[test]
    fn output_past_the_cap_is_dropped_and_said_so() {
        let temp = TempDir::new("cap");
        let mut runner = runner_in(&temp);
        runner.stdout_cap = 1000;
        let mut longest = 0;
        let mut lines = 0;
        let out = runner
            .run_program(
                Path::new("/usr/bin/head"),
                &strings(&["-c", "300000", "/dev/zero"]),
                &crate::env::pacman_environment(),
                None,
                &mut |one| {
                    if let Seen::Stdout(line) = one {
                        longest = longest.max(line.len());
                        lines += 1;
                    }
                },
            )
            .unwrap();
        assert!(out.truncated);
        assert!(out.stdout.len() <= 1000);
        assert!(lines >= 1);
        assert!(longest <= MAX_LINE_BYTES * 3, "{longest}");
    }

    #[test]
    fn a_read_error_while_capturing_marks_the_output_as_cut() {
        // R-03: a failed read is not "the end of the output"; a short list would look like removals.
        struct FailsAfterSomeBytes(bool);
        impl Read for FailsAfterSomeBytes {
            fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
                if self.0 {
                    return Err(std::io::Error::other("EIO"));
                }
                self.0 = true;
                buffer[..4].copy_from_slice(b"a 1\n");
                Ok(4)
            }
        }
        let mut capture = Capture::new(1000);
        capture.drain(&mut FailsAfterSomeBytes(false), DRAIN_LIMIT, &mut |_| {});
        assert_eq!(capture.bytes, b"a 1\n");
        assert!(capture.truncated);
    }

    #[test]
    fn small_output_is_not_marked_truncated() {
        let temp = TempDir::new("small");
        let mut runner = runner_in(&temp);
        assert!(!go(&mut runner, "/usr/bin/echo", &["hi"], None).truncated);
    }

    // ---- cleanup and refusals -----------------------------------------------------------------------------

    #[test]
    fn the_files_are_removed_after_success_failure_and_timeout() {
        let temp = TempDir::new("cleanup");
        let mut runner = runner_in(&temp);
        go(&mut runner, "/usr/bin/echo", &["x"], None);
        go(&mut runner, "/usr/bin/false", &[], None);
        go(
            &mut runner,
            "/usr/bin/sleep",
            &["30"],
            Some(Duration::from_millis(100)),
        );
        assert_eq!(files_left(&temp), Vec::<String>::new());
    }

    #[test]
    fn a_program_that_cannot_start_is_a_spawn_error_and_leaves_nothing() {
        let temp = TempDir::new("spawn");
        let mut runner = runner_in(&temp);
        let result = runner.run_program(
            Path::new("/nonexistent/pacman"),
            &[],
            &crate::env::pacman_environment(),
            None,
            &mut |_| {},
        );
        assert_eq!(result.unwrap_err(), RunnerError::Spawn);
        assert_eq!(files_left(&temp), Vec::<String>::new());
    }

    #[test]
    fn a_bad_command_is_refused_before_anything_is_created_or_run() {
        let temp = TempDir::new("refused");
        let mut runner = runner_in(&temp);
        let bad = PacmanCommand::RealInstall(vec![pkg("extra", "--force")]);
        assert_eq!(
            runner.run(&bad, &mut |_| {}).unwrap_err(),
            RunnerError::Args(ArgsRefused::BadName)
        );
        let none = PacmanCommand::RealInstall(vec![]);
        assert_eq!(
            runner.run(&none, &mut |_| {}).unwrap_err(),
            RunnerError::Args(ArgsRefused::NoTargets)
        );
        assert_eq!(files_left(&temp), Vec::<String>::new());
    }

    #[test]
    fn run_builds_the_command_line_and_runs_the_program() {
        // echo is not pacman, but it shows exactly what the argument list was.
        let temp = TempDir::new("plumbing");
        let mut runner = runner_in(&temp);
        runner.program = PathBuf::from("/usr/bin/echo");
        let out = runner
            .run(&PacmanCommand::PendingUpdates, &mut |_| {})
            .unwrap();
        assert_eq!(out.stdout, "-Qu\n");
        let out = runner
            .run(&PacmanCommand::ListInstalled, &mut |_| {})
            .unwrap();
        assert_eq!(out.stdout, "-Q\n");
    }

    #[test]
    fn two_runs_in_a_row_do_not_collide() {
        let temp = TempDir::new("serial");
        let mut runner = runner_in(&temp);
        for _ in 0..5 {
            assert_eq!(go(&mut runner, "/usr/bin/true", &[], None).exit, Some(0));
        }
    }

    // ---- the lock is only looked at -----------------------------------------------------------------------

    #[test]
    fn the_lock_is_present_when_the_file_is_and_never_touched() {
        let temp = TempDir::new("lock");
        let runner = runner_in(&temp);
        assert!(!runner.database_lock_present());
        fs::write(temp.0.join("db.lck"), b"").unwrap();
        let before = fs::metadata(temp.0.join("db.lck")).unwrap();
        assert!(runner.database_lock_present());
        let after = fs::metadata(temp.0.join("db.lck")).unwrap();
        assert_eq!(
            (before.ino(), before.mtime(), before.mtime_nsec()),
            (after.ino(), after.mtime(), after.mtime_nsec())
        );
    }

    /// Review 8.1 R-02: installing, upgrading or removing adds or takes a folder here, which moves its change time.
    #[test]
    fn the_installed_lists_stamp_moves_when_a_package_folder_comes() {
        let temp = TempDir::new("list-stamp");
        let runner = runner_in(&temp);
        assert_eq!(runner.installed_list_stamp(), None);
        fs::create_dir(temp.0.join("local")).unwrap();
        let before = runner.installed_list_stamp().unwrap();
        assert_eq!(runner.installed_list_stamp(), Some(before));
        // Longer than one tick of the clock the change time is taken from.
        std::thread::sleep(Duration::from_millis(30));
        fs::create_dir(temp.0.join("local/vlc-1.0-1")).unwrap();
        assert_ne!(runner.installed_list_stamp(), Some(before));
    }

    #[test]
    #[expect(
        clippy::disallowed_methods,
        reason = "the test swaps its own fake lock, a symlink in a temp folder, for a folder; the real db.lck is never touched"
    )]
    fn a_lock_that_is_a_symlink_or_a_folder_counts_as_present() {
        let temp = TempDir::new("lock-odd");
        let runner = runner_in(&temp);
        std::os::unix::fs::symlink("/nonexistent", temp.0.join("db.lck")).unwrap();
        assert!(runner.database_lock_present());
        fs::remove_file(temp.0.join("db.lck")).unwrap();
        fs::create_dir(temp.0.join("db.lck")).unwrap();
        assert!(runner.database_lock_present());
    }

    // ---- LineBuffer ---------------------------------------------------------------------------------------

    fn lines_of(chunks: &[&[u8]]) -> Vec<String> {
        let mut buffer = LineBuffer::new();
        let mut seen = Vec::new();
        for chunk in chunks {
            buffer.push(chunk, &mut |line| seen.push(line.to_string()));
        }
        buffer.finish(&mut |line| seen.push(line.to_string()));
        seen
    }

    #[test]
    fn lines_are_found_across_chunk_boundaries() {
        assert_eq!(
            lines_of(&[b"ab", b"c\nde", b"f\n", b"g"]),
            vec!["abc", "def", "g"]
        );
        assert_eq!(lines_of(&[b"a\n\nb\n"]), vec!["a", "", "b"]);
        assert_eq!(lines_of(&[b""]), Vec::<String>::new());
        assert_eq!(lines_of(&[b"\n"]), vec![""]);
    }

    #[test]
    fn only_a_new_line_ends_a_line_a_carriage_return_stays() {
        assert_eq!(lines_of(&[b"a\r\nb"]), vec!["a\r", "b"]);
    }

    #[test]
    fn invalid_utf8_in_a_line_is_replaced() {
        assert_eq!(lines_of(&[b"a\xffb\n"]), vec!["a\u{fffd}b"]);
    }

    #[test]
    fn a_line_without_an_end_is_delivered_in_pieces_not_stored_forever() {
        let big = vec![b'x'; MAX_LINE_BYTES * 3 + 10];
        let seen = lines_of(&[&big]);
        assert!(seen.len() >= 3, "{}", seen.len());
        assert!(
            seen.iter().all(|line| line.len() <= MAX_LINE_BYTES),
            "pieces are capped"
        );
        assert_eq!(
            seen.iter().map(String::len).sum::<usize>(),
            big.len(),
            "nothing is lost"
        );
    }
}
