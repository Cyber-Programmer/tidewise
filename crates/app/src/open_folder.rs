//! Open folder (WBS 9.8, decision 0023 item 7): the person's file manager shows a folder. One D-Bus call,
//! `org.freedesktop.FileManager1.ShowFolders`, made by `/usr/bin/busctl --user`: absolute path, arguments as a list,
//! no shell, a cleared environment. The folder is shown, a file is never opened, and when it fails the bar says so and
//! Copy path is still there.
//!
//! - **Which folder** (`folder_to_open`): a selected folder that can be opened opens itself; anything else opens the
//!   folder that holds it.
//! - **The address** (`file_uri`): `file://` and the path, every byte that is not plainly safe percent-encoded, built
//!   from bytes, so a name with a newline, a `%`, a `#` or bytes that are not text cannot become another address.
//! - **Time:** busctl is given 15 s (a file manager that is not running has to start first) and Tidewise gives up at
//!   16 s. The check that the folder is still a folder can block on a dead mount, where killing busctl does not help:
//!   after the limit the button comes back and the message shows, and while that old thread lives a new press shows
//!   the same message and starts nothing, so there is never more than one stuck thread (`OpenFolder`).
//! - **No test starts a file manager.** The runner is a trait with a fake.
//!
//! Library code must not panic, so no indexing or `unwrap` outside the tests.

use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// `busctl`'s own limit, in seconds.
pub const BUSCTL_SECONDS: u32 = 15;
/// Tidewise gives up this long after the press.
pub const GIVE_UP_AFTER: Duration = Duration::from_secs(16);
const BUSCTL: &str = "/usr/bin/busctl";

/// What the bar says when the file manager did not answer.
pub const NO_ANSWER: &str = "Your file manager didn't answer. You can copy the path instead.";
/// What it says when the folder is no longer there, or no longer a folder.
pub const NOT_THERE: &str = "That folder isn't there any more.";

/// The folder to show for a selected item: itself when it is a folder that can be opened, else the folder that holds
/// it (the last part is cut off at the last `/`; the top is `/`). Never a file.
pub fn folder_to_open(path: &[u8], is_folder_that_opens: bool) -> Vec<u8> {
    if is_folder_that_opens {
        return path.to_vec();
    }
    match path.iter().rposition(|byte| *byte == b'/') {
        Some(at) if at > 0 => path.get(..at).unwrap_or_default().to_vec(),
        _ => b"/".to_vec(),
    }
}

/// `file://` and `path`, percent-encoded from bytes. Only an absolute path has an address: anything else is `None`
/// (a path that did not start with `/` could be read as a host name).
pub fn file_uri(path: &[u8]) -> Option<String> {
    // "//host/share" would read as a host in some programs: no folder of ours starts that way.
    if path.first() != Some(&b'/') || path.get(1) == Some(&b'/') {
        return None;
    }
    let mut uri = String::from("file://");
    for byte in path {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => {
                uri.push(char::from(*byte));
            }
            other => uri.push_str(&format!("%{other:02X}")),
        }
    }
    Some(uri)
}

/// The arguments of the one `busctl` call, as a list.
pub fn busctl_args(uri: &str) -> Vec<OsString> {
    [
        "--user",
        &format!("--timeout={BUSCTL_SECONDS}"),
        "call",
        "org.freedesktop.FileManager1",
        "/org/freedesktop/FileManager1",
        "org.freedesktop.FileManager1",
        "ShowFolders",
        "ass",
        "1",
        uri,
        "",
    ]
    .into_iter()
    .map(OsString::from)
    .collect()
}

/// Why the file manager was not asked, or did not do it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenFailed {
    /// The program could not start, ended with an error or a signal.
    Failed,
    /// It did not end within the time.
    TimedOut,
}

/// Asks the file manager to show a folder. The real one runs busctl; the tests use a fake.
pub trait Opener: Send + Sync {
    fn open(&self, uri: &str) -> Result<(), OpenFailed>;
}

/// What one request came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Opened,
    /// The folder is gone, or is now a link or a file: nothing was asked.
    NotAFolder,
    Failed,
}

/// Checks the folder is still a folder (the last part not followed: a link is not one), then asks. On the worker
/// thread. `is_folder` is the check, so a test can answer without a file system.
pub fn open_once(target: &[u8], opener: &dyn Opener, is_folder: &dyn Fn(&Path) -> bool) -> Outcome {
    if !is_folder(Path::new(OsStr::from_bytes(target))) {
        return Outcome::NotAFolder;
    }
    let Some(uri) = file_uri(target) else {
        return Outcome::NotAFolder;
    };
    match opener.open(&uri) {
        Ok(()) => Outcome::Opened,
        Err(_) => Outcome::Failed,
    }
}

/// The real check: a folder, not a link to one.
pub fn is_a_folder(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|found| found.file_type().is_dir())
}

/// Where the button is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Idle,
    Running {
        since: Duration,
    },
    /// Given up on; the thread may still live.
    Stuck,
}

/// The button's state: one request at a time, the message, and the stuck thread. Time is an argument (the time since
/// something fixed, for example the window starting).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenFolder {
    phase: Phase,
    message: &'static str,
}

impl Default for OpenFolder {
    fn default() -> Self {
        Self {
            phase: Phase::Idle,
            message: "",
        }
    }
}

impl OpenFolder {
    /// The button was pressed for `target`. `Some` when a request is to be started now.
    pub fn press(&mut self, now: Duration, target: Vec<u8>) -> Option<Vec<u8>> {
        match self.phase {
            // One at a time.
            Phase::Running { .. } => None,
            // The old request has not ended: nothing is started, whatever is pressed.
            Phase::Stuck => {
                self.message = NO_ANSWER;
                None
            }
            Phase::Idle => {
                self.message = "";
                self.phase = Phase::Running { since: now };
                Some(target)
            }
        }
    }

    /// The request ended (the worker answered), in time or late.
    pub fn answered(&mut self, outcome: Outcome) {
        match self.phase {
            Phase::Running { .. } => {
                self.phase = Phase::Idle;
                self.message = match outcome {
                    Outcome::Opened => "",
                    Outcome::NotAFolder => NOT_THERE,
                    Outcome::Failed => NO_ANSWER,
                };
            }
            // Late: what the bar said at 16 s stays.
            Phase::Stuck => self.phase = Phase::Idle,
            Phase::Idle => {}
        }
    }

    /// Time passed.
    pub fn tick(&mut self, now: Duration) {
        if let Phase::Running { since } = self.phase
            && now.saturating_sub(since) >= GIVE_UP_AFTER
        {
            self.phase = Phase::Stuck;
            self.message = NO_ANSWER;
        }
    }

    /// "Opening…": a request runs and the button is off.
    pub fn opening(&self) -> bool {
        matches!(self.phase, Phase::Running { .. })
    }

    /// Something is to be waited for: a request runs, or an old one that was given up on has not ended.
    pub fn waiting(&self) -> bool {
        self.phase != Phase::Idle
    }

    /// What the bar says about the last press, or empty.
    pub fn message(&self) -> &'static str {
        self.message
    }

    /// Another item was selected: the old message is not about it.
    pub fn clear_message(&mut self) {
        self.message = "";
    }
}

/// The program, its arguments as a list, an environment cleared but for `LC_ALL=C` and what the session bus needs.
/// Nothing is read, nothing is written, there is no input.
#[expect(
    clippy::disallowed_methods,
    reason = "Open folder (WBS 9.8, decision 0023 item 7): /usr/bin/busctl --user by absolute path, argument list, no shell (golden rule 3)"
)]
fn open_folder_command(program: &Path, args: &[OsString], session: &[(&str, OsString)]) -> Command {
    let mut command = Command::new(program);
    command
        .args(args)
        .env_clear()
        .env("LC_ALL", "C")
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    for (name, value) in session {
        command.env(name, value);
    }
    command
}

/// Runs `command`; it is killed when it has not ended within `limit`.
fn run_limited(mut command: Command, limit: Duration) -> Result<(), OpenFailed> {
    let mut child = command.spawn().map_err(|_| OpenFailed::Failed)?;
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                return if status.success() {
                    Ok(())
                } else {
                    Err(OpenFailed::Failed)
                };
            }
            Ok(None) if started.elapsed() < limit => std::thread::sleep(Duration::from_millis(5)),
            Ok(None) => {
                let _ = child.kill();
                // Reaped elsewhere: a child stuck in the kernel must not hold this thread.
                std::thread::spawn(move || child.wait());
                return Err(OpenFailed::TimedOut);
            }
            Err(_) => return Err(OpenFailed::Failed),
        }
    }
}

/// The real opener: `busctl`, as the person.
pub struct Busctl;

impl Opener for Busctl {
    fn open(&self, uri: &str) -> Result<(), OpenFailed> {
        let session: Vec<(&str, OsString)> = SESSION_VARIABLES
            .iter()
            .filter_map(|name| std::env::var_os(name).map(|value| (*name, value)))
            .collect();
        let command = open_folder_command(Path::new(BUSCTL), &busctl_args(uri), &session);
        run_limited(command, GIVE_UP_AFTER)
    }
}

/// What `busctl --user` needs to find the person's session bus.
const SESSION_VARIABLES: [&str; 2] = ["DBUS_SESSION_BUS_ADDRESS", "XDG_RUNTIME_DIR"];

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;
    use std::sync::Mutex;

    use super::*;
    use crate::testing::TempDir;

    // ---- which folder ----

    #[test]
    fn a_folder_that_opens_is_shown_itself_and_anything_else_by_the_folder_that_holds_it() {
        assert_eq!(
            folder_to_open(b"/home/you/Videos", true),
            b"/home/you/Videos"
        );
        assert_eq!(
            folder_to_open(b"/home/you/Videos/a.mkv", false),
            b"/home/you/Videos"
        );
        assert_eq!(folder_to_open(b"/home/you/link", false), b"/home/you");
        assert_eq!(folder_to_open(b"/a.iso", false), b"/");
        assert_eq!(folder_to_open(b"/", true), b"/");
    }

    #[test]
    fn a_file_is_never_the_folder_to_open() {
        for path in [&b"/x/y/z.txt"[..], b"/x/y.d/z", b"/z"] {
            let shown = folder_to_open(path, false);
            assert!(
                path.starts_with(&shown) && shown.len() < path.len(),
                "{path:?}"
            );
        }
    }

    // ---- the address ----

    #[test]
    fn the_address_encodes_every_byte_but_the_plainly_safe_ones() {
        assert_eq!(
            file_uri(b"/home/you/a-b_c.d~e/F9").as_deref(),
            Some("file:///home/you/a-b_c.d~e/F9")
        );
        assert_eq!(file_uri(b"/a b").as_deref(), Some("file:///a%20b"));
        assert_eq!(file_uri(b"/a\nb").as_deref(), Some("file:///a%0Ab"));
        assert_eq!(
            file_uri(b"/100%#1?x=y&z").as_deref(),
            Some("file:///100%25%231%3Fx%3Dy%26z")
        );
        assert_eq!(
            file_uri(b"/bad\xff\xfe").as_deref(),
            Some("file:///bad%FF%FE")
        );
        assert_eq!(
            file_uri("/caf\u{e9}".as_bytes()).as_deref(),
            Some("file:///caf%C3%A9")
        );
        assert_eq!(file_uri(b"/").as_deref(), Some("file:///"));
    }

    #[test]
    fn a_path_that_is_not_absolute_has_no_address() {
        for path in [&b""[..], b"relative", b"-rf", b"//host/share", b"./x"] {
            let uri = file_uri(path);
            assert!(
                uri.as_deref()
                    .is_none_or(|uri| uri.starts_with("file:///") && !uri.starts_with("file:////")),
                "{path:?} gave {uri:?}"
            );
        }
        assert_eq!(file_uri(b"relative"), None);
        assert_eq!(file_uri(b""), None);
        assert_eq!(file_uri(b"-rf"), None);
    }

    #[test]
    fn the_call_is_show_folders_with_one_address_as_one_argument() {
        let args = busctl_args("file:///home/you/a b");
        let words: Vec<&str> = args.iter().filter_map(|arg| arg.to_str()).collect();
        assert_eq!(
            words,
            [
                "--user",
                "--timeout=15",
                "call",
                "org.freedesktop.FileManager1",
                "/org/freedesktop/FileManager1",
                "org.freedesktop.FileManager1",
                "ShowFolders",
                "ass",
                "1",
                "file:///home/you/a b",
                "",
            ]
        );
    }

    // ---- asking, with a fake ----

    struct Fake {
        asked: Mutex<Vec<String>>,
        answer: Result<(), OpenFailed>,
    }

    impl Opener for Fake {
        fn open(&self, uri: &str) -> Result<(), OpenFailed> {
            self.asked.lock().unwrap().push(uri.to_string());
            self.answer
        }
    }

    fn fake(answer: Result<(), OpenFailed>) -> Fake {
        Fake {
            asked: Mutex::new(Vec::new()),
            answer,
        }
    }

    #[test]
    fn a_folder_is_asked_for_by_its_address() {
        let opener = fake(Ok(()));
        let outcome = open_once(b"/home/you/My Videos", &opener, &|_| true);
        assert_eq!(outcome, Outcome::Opened);
        assert_eq!(
            *opener.asked.lock().unwrap(),
            ["file:///home/you/My%20Videos"]
        );
    }

    #[test]
    fn a_folder_that_became_a_link_or_a_file_is_not_asked_for() {
        let opener = fake(Ok(()));
        assert_eq!(
            open_once(b"/home/you/x", &opener, &|_| false),
            Outcome::NotAFolder
        );
        assert!(opener.asked.lock().unwrap().is_empty());
        assert_eq!(
            open_once(b"relative", &opener, &|_| true),
            Outcome::NotAFolder
        );
        assert!(opener.asked.lock().unwrap().is_empty());
    }

    #[test]
    fn a_file_manager_that_fails_or_times_out_is_a_failure() {
        for answer in [OpenFailed::Failed, OpenFailed::TimedOut] {
            let opener = fake(Err(answer));
            assert_eq!(open_once(b"/home/you", &opener, &|_| true), Outcome::Failed);
        }
    }

    #[test]
    fn the_real_check_accepts_a_folder_and_nothing_that_only_leads_to_one() {
        let temp = TempDir::new("open-folder-check");
        let folder = temp.path().join("folder");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(temp.path().join("file"), b"x").unwrap();
        std::os::unix::fs::symlink(&folder, temp.path().join("link")).unwrap();
        assert!(is_a_folder(&folder));
        assert!(!is_a_folder(&temp.path().join("file")));
        assert!(!is_a_folder(&temp.path().join("link")));
        assert!(!is_a_folder(&temp.path().join("missing")));
    }

    // ---- the button ----

    const MESSAGE: &str = "Your file manager didn't answer. You can copy the path instead.";

    fn at(seconds: u64) -> Duration {
        Duration::from_secs(seconds)
    }

    #[test]
    fn a_press_starts_one_request_and_the_button_says_opening_until_it_answers() {
        let mut button = OpenFolder::default();
        assert!(!button.opening());
        assert_eq!(button.press(at(0), b"/a".to_vec()), Some(b"/a".to_vec()));
        assert!(button.opening() && button.waiting());
        assert_eq!(button.press(at(1), b"/b".to_vec()), None);
        button.answered(Outcome::Opened);
        assert!(!button.opening() && !button.waiting());
        assert_eq!(button.message(), "");
        assert_eq!(button.press(at(2), b"/b".to_vec()), Some(b"/b".to_vec()));
    }

    #[test]
    fn a_failure_says_so_and_the_button_comes_back() {
        let mut button = OpenFolder::default();
        button.press(at(0), b"/a".to_vec());
        button.answered(Outcome::Failed);
        assert_eq!(button.message(), MESSAGE);
        assert!(!button.opening());
        button.press(at(5), b"/a".to_vec());
        assert_eq!(button.message(), "", "a new request clears the old message");
        button.answered(Outcome::NotAFolder);
        assert_eq!(button.message(), "That folder isn't there any more.");
    }

    #[test]
    fn after_the_limit_the_message_shows_and_the_button_comes_back() {
        let mut button = OpenFolder::default();
        button.press(at(0), b"/a".to_vec());
        button.tick(Duration::from_millis(15_999));
        assert!(button.opening());
        button.tick(at(16));
        assert!(!button.opening());
        assert_eq!(button.message(), MESSAGE);
        assert!(button.waiting(), "the old thread may still live");
    }

    #[test]
    fn a_press_while_a_stuck_open_lives_starts_nothing() {
        let mut button = OpenFolder::default();
        button.press(at(0), b"/a".to_vec());
        button.tick(at(16));
        button.clear_message();
        assert_eq!(button.press(at(20), b"/b".to_vec()), None);
        assert_eq!(button.message(), MESSAGE);
        assert!(!button.opening());
        // The old thread ends, late: the next press starts normally.
        button.answered(Outcome::Failed);
        assert!(!button.waiting());
        assert_eq!(button.press(at(30), b"/b".to_vec()), Some(b"/b".to_vec()));
    }

    #[test]
    fn a_late_answer_does_not_change_what_the_bar_says() {
        let mut button = OpenFolder::default();
        button.press(at(0), b"/a".to_vec());
        button.tick(at(16));
        button.answered(Outcome::Opened);
        assert_eq!(button.message(), MESSAGE);
        assert!(!button.waiting());
    }

    // ---- the one program ----

    #[test]
    fn busctl_starts_by_absolute_path_with_a_cleared_environment() {
        let args = busctl_args("file:///x");
        let session = [
            (
                "DBUS_SESSION_BUS_ADDRESS",
                OsString::from("unix:path=/run/user/1000/bus"),
            ),
            ("XDG_RUNTIME_DIR", OsString::from("/run/user/1000")),
        ];
        let command = open_folder_command(Path::new("/usr/bin/busctl"), &args, &session);
        assert_eq!(command.get_program(), "/usr/bin/busctl");
        let got: Vec<&OsStr> = command.get_args().collect();
        let want: Vec<&OsStr> = args.iter().map(OsString::as_os_str).collect();
        assert_eq!(got, want);
        let envs: Vec<(String, String)> = command
            .get_envs()
            .map(|(k, v)| {
                (
                    k.to_string_lossy().into_owned(),
                    v.unwrap().to_string_lossy().into_owned(),
                )
            })
            .collect();
        // `get_envs` lists them by name. Nothing else is passed on.
        assert_eq!(
            envs,
            [
                (
                    "DBUS_SESSION_BUS_ADDRESS".to_string(),
                    "unix:path=/run/user/1000/bus".to_string()
                ),
                ("LC_ALL".to_string(), "C".to_string()),
                ("XDG_RUNTIME_DIR".to_string(), "/run/user/1000".to_string()),
            ]
        );
        assert_eq!(command.get_current_dir(), Some(Path::new("/")));
        assert!(format!("{command:?}").contains("env -i "), "{command:?}");
    }

    // The same builder runs harmless system programs here: no test starts busctl or a file manager.
    fn run(program: &str, args: &[&str], limit: Duration) -> Result<(), OpenFailed> {
        let args: Vec<OsString> = args.iter().map(OsString::from).collect();
        run_limited(open_folder_command(Path::new(program), &args, &[]), limit)
    }

    #[test]
    fn a_program_that_ends_well_is_fine_and_one_that_fails_or_is_missing_is_not() {
        assert_eq!(run("/usr/bin/true", &[], Duration::from_secs(5)), Ok(()));
        assert_eq!(
            run("/usr/bin/false", &[], Duration::from_secs(5)),
            Err(OpenFailed::Failed)
        );
        assert_eq!(
            run("/nonexistent/busctl", &[], Duration::from_secs(5)),
            Err(OpenFailed::Failed)
        );
    }

    #[test]
    fn a_program_that_hangs_is_given_up_after_the_limit() {
        let started = std::time::Instant::now();
        assert_eq!(
            run("/usr/bin/sleep", &["30"], Duration::from_millis(100)),
            Err(OpenFailed::TimedOut)
        );
        assert!(started.elapsed() < Duration::from_secs(5));
    }
}
