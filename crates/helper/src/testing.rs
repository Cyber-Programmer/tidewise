//! Test support: a scripted `Runner` that answers each command with the next prepared result and remembers what was
//! run. Used by the flow tests and the `run` tests. Compiled only for tests.

use std::cell::Cell;
use std::collections::VecDeque;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use tidewise_helper_protocol::{Activity, TransactionItem};
use tidewise_journal::HeaderFailure;
use tidewise_pacman::MachinePaths;

use crate::lists::{CheckCache, CheckFolder, ListsError, MoveError};
use crate::pacman_args::PacmanCommand;
use crate::relay::{Sample, Seen};
use crate::runner::{JournalPlaces, ListStamp, RunOutput, Runner, RunnerError};

/// The cache folder the fake "makes".
pub const CACHE: CheckCache = CheckCache { pid: 7, serial: 0 };
/// The folder the fake "makes" for an install check.
pub const FOLDER: CheckFolder = CheckFolder { pid: 7, serial: 0 };

/// A test's `journalctl --header`.
pub type HeaderAnswers = Box<dyn Fn(&Path) -> Result<String, HeaderFailure>>;

/// Answers each command with the next scripted result and remembers what was run.
pub struct Fake {
    pub lock: bool,
    /// The lock "appears" once this many looks have answered that it is not there.
    pub lock_appears_after: Option<usize>,
    /// Called at every look at the lock with its number, from 0: a test changes files "while the job runs".
    pub on_lock_look: Option<Box<dyn Fn(usize)>>,
    pub lock_looks: Cell<usize>,
    /// The installed list's stamp changes from this look at it on, counted from 0.
    pub list_changes_after: Option<usize>,
    pub list_unreadable: bool,
    pub list_looks: Cell<usize>,
    /// How many commands had run at the first look.
    pub list_first_look_after: Cell<Option<usize>>,
    /// Where the protected facts are read: a machine with nothing on it, unless a test builds one.
    pub machine: MachinePaths,
    pub script: VecDeque<Result<RunOutput, RunnerError>>,
    pub ran: Vec<PacmanCommand>,
    /// The private `db.lck` is "there".
    pub private_lock: bool,
    /// What `prepare_private_lists` answers, and how often it was asked.
    pub prepare_result: Result<(), ListsError>,
    pub prepared: u32,
    /// What `move_lists_in` answers; `moved_after` is how many commands had run when it was asked (None: never asked).
    pub move_result: Result<u32, MoveError>,
    pub moved_after: Option<usize>,
    /// The check of WBS 6.20 and 6.22: what the folder steps answer, and after how many commands each was asked.
    /// What making the cache (an update's) or the folder (an install's) answers, and when each was asked and judged.
    pub make_cache_result: Result<(), ListsError>,
    pub cache_made_after: Option<usize>,
    pub judge_cache_result: Result<(), ListsError>,
    pub cache_judged_after: Option<usize>,
    /// What `pacman-conf DBPath` answers: apart from the script, so the scripts hold the job's own pacman runs.
    /// `location_asked_after` is how many of those had run (None: never asked).
    pub location: Result<RunOutput, RunnerError>,
    pub location_asked_after: Option<usize>,
    /// What `pacman-conf CacheDir` answers (apart from the script, like the location), and when it was asked.
    pub cache_folders: Result<RunOutput, RunnerError>,
    pub cache_folders_asked_after: Option<usize>,
    /// What `pacman-conf CleanMethod` and `pacman -Sl` answer, apart from the script like the cache folders.
    pub clean_method: Result<RunOutput, RunnerError>,
    pub sync_list: Result<RunOutput, RunnerError>,
    pub sync_list_read: bool,
    /// Every watch that was asked for: what it was, and how many commands had run by then.
    pub watched: Vec<(String, usize)>,
    /// The commands that were run watched.
    pub watched_runs: Vec<PacmanCommand>,
    /// What each look at the downloads answers.
    pub activity: Option<Activity>,
    /// Where the journal is: nowhere, unless a test builds one.
    pub journal_places: JournalPlaces,
    /// What `journalctl --header` answers for a file; a test can change files here, "while the job runs".
    pub journal_header: HeaderAnswers,
    pub now_us: u64,
}

impl Fake {
    pub fn new(script: Vec<Result<RunOutput, RunnerError>>) -> Fake {
        Fake {
            lock: false,
            lock_appears_after: None,
            on_lock_look: None,
            lock_looks: Cell::new(0),
            list_changes_after: None,
            list_unreadable: false,
            list_looks: Cell::new(0),
            list_first_look_after: Cell::new(None),
            machine: MachinePaths {
                modules: PathBuf::from("/nonexistent/modules"),
                display_manager: PathBuf::from("/nonexistent/display-manager.service"),
            },
            script: script.into(),
            ran: Vec::new(),
            private_lock: false,
            prepare_result: Ok(()),
            prepared: 0,
            move_result: Ok(1),
            moved_after: None,
            make_cache_result: Ok(()),
            cache_made_after: None,
            judge_cache_result: Ok(()),
            cache_judged_after: None,
            location: ok("/var/lib/pacman/\n"),
            location_asked_after: None,
            cache_folders: ok("/var/cache/pacman/pkg/\n"),
            cache_folders_asked_after: None,
            clean_method: ok("KeepInstalled\n"),
            sync_list: ok(""),
            sync_list_read: false,
            watched: Vec::new(),
            watched_runs: Vec::new(),
            activity: None,
            journal_places: JournalPlaces {
                machine_id: PathBuf::from("/nonexistent/machine-id"),
                roots: Vec::new(),
                owner: 0,
            },
            journal_header: Box::new(|_| Err(HeaderFailure::Failed)),
            now_us: 0,
        }
    }
}

impl Runner for Fake {
    fn run(
        &mut self,
        command: &PacmanCommand,
        on_stdout_line: &mut dyn FnMut(&str),
    ) -> Result<RunOutput, RunnerError> {
        if *command == PacmanCommand::DatabasePath {
            self.location_asked_after = Some(self.ran.len());
            return self.location.clone();
        }
        if *command == PacmanCommand::CacheFolders {
            self.cache_folders_asked_after = Some(self.ran.len());
            return self.cache_folders.clone();
        }
        if *command == PacmanCommand::CleanMethod {
            return self.clean_method.clone();
        }
        if *command == PacmanCommand::SyncList {
            self.sync_list_read = true;
            return self.sync_list.clone();
        }
        self.ran.push(command.clone());
        let answer = self.script.pop_front().unwrap_or(Err(RunnerError::Io))?;
        for line in answer.stdout.split('\n') {
            on_stdout_line(line);
        }
        Ok(answer)
    }

    fn run_watched(
        &mut self,
        command: &PacmanCommand,
        on_seen: &mut dyn FnMut(Seen<'_>),
    ) -> Result<RunOutput, RunnerError> {
        self.watched_runs.push(command.clone());
        // A second passes while pacman is still downloading, then its lines arrive.
        on_seen(Seen::Tick);
        let answer = self.run(command, &mut |line| on_seen(Seen::Stdout(line)))?;
        for line in answer.stderr.lines() {
            on_seen(Seen::Stderr(line));
        }
        Ok(answer)
    }

    fn watch_lists(&mut self) -> Option<Sample> {
        self.watched.push(("lists".to_string(), self.ran.len()));
        self.sample()
    }

    fn watch_packages(
        &mut self,
        cache_folders: &[PathBuf],
        transaction: &[TransactionItem],
        total: u64,
    ) -> Option<Sample> {
        let folders: Vec<String> = cache_folders
            .iter()
            .map(|folder| folder.display().to_string())
            .collect();
        let what = format!(
            "packages {} {} {total}",
            folders.join(" "),
            transaction.len()
        );
        self.watched.push((what, self.ran.len()));
        self.sample()
    }

    fn machine_paths(&self) -> MachinePaths {
        self.machine.clone()
    }

    fn journal_places(&self) -> JournalPlaces {
        self.journal_places.clone()
    }

    fn journal_header(&self, path: &Path) -> Result<String, HeaderFailure> {
        (self.journal_header)(path)
    }

    fn now_us(&self) -> u64 {
        self.now_us
    }

    fn database_lock_present(&self) -> bool {
        let look = self.lock_looks.get();
        self.lock_looks.set(look + 1);
        if let Some(change) = &self.on_lock_look {
            change(look);
        }
        self.lock || self.lock_appears_after.is_some_and(|after| look >= after)
    }

    fn installed_list_stamp(&self) -> Option<ListStamp> {
        let look = self.list_looks.get();
        self.list_looks.set(look + 1);
        if look == 0 {
            self.list_first_look_after.set(Some(self.ran.len()));
        }
        if self.list_unreadable {
            return None;
        }
        let changed = self.list_changes_after.is_some_and(|after| look >= after);
        Some((if changed { 2 } else { 1 }, 0))
    }

    /// The tests own the folders they make.
    fn cache_folder_owner(&self) -> u32 {
        fs::metadata("/proc/self").unwrap().uid()
    }

    fn prepare_private_lists(&mut self) -> Result<(), ListsError> {
        self.prepared += 1;
        self.prepare_result
    }

    fn private_lock_present(&self) -> bool {
        self.private_lock
    }

    fn move_lists_in(&mut self) -> Result<u32, MoveError> {
        self.moved_after = Some(self.ran.len());
        self.move_result
    }

    fn make_check_cache(&mut self) -> Result<CheckCache, ListsError> {
        self.cache_made_after = Some(self.ran.len());
        self.make_cache_result.map(|()| CACHE)
    }

    fn judge_check_cache(&mut self, cache: CheckCache) -> Result<(), ListsError> {
        assert_eq!(cache, CACHE, "not the folder that was made");
        self.cache_judged_after = Some(self.ran.len());
        self.judge_cache_result
    }

    fn make_check_folder(&mut self) -> Result<CheckFolder, ListsError> {
        self.cache_made_after = Some(self.ran.len());
        self.make_cache_result.map(|()| FOLDER)
    }

    fn judge_check_folder(&mut self, folder: CheckFolder) -> Result<(), ListsError> {
        assert_eq!(folder, FOLDER, "not the folder that was made");
        self.cache_judged_after = Some(self.ran.len());
        self.judge_cache_result
    }
}

impl Fake {
    fn sample(&self) -> Option<Sample> {
        let activity = self.activity.clone()?;
        Some(Box::new(move || Some(activity.clone())))
    }
}

pub fn out(exit: i32, stdout: &str, stderr: &str) -> Result<RunOutput, RunnerError> {
    Ok(RunOutput {
        exit: Some(exit),
        stdout: stdout.to_string(),
        stderr: stderr.to_string(),
        timed_out: false,
        truncated: false,
    })
}

pub fn ok(stdout: &str) -> Result<RunOutput, RunnerError> {
    out(0, stdout, "")
}

/// A throwaway folder under the system temp dir, removed when dropped. (No `tempfile` crate: this crate has one
/// dependency.) The one TempDir of this crate's unit tests, so the only place they delete a folder. The counter makes
/// every folder unique inside a process, whatever the test's name.
pub struct TempDir(pub PathBuf);

impl TempDir {
    #[expect(
        clippy::disallowed_methods,
        reason = "the unit tests' one TempDir removes a stale folder of its own name before it creates it"
    )]
    pub fn new(test: &str) -> TempDir {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let number = COUNT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "tidewise-helper-test-{}-{number}-{test}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        TempDir(path)
    }

    pub fn join(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for TempDir {
    #[expect(
        clippy::disallowed_methods,
        reason = "the unit tests' one TempDir removes its own folder when the test ends"
    )]
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
