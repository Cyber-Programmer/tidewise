//! Looks at the journal's folders and asks `journalctl` for each file's times. Read-only, as the user. The only place
//! in this crate that starts a program.

use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{self, Read};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use tidewise_folders::{FolderRefusal, open_root_folder};

use crate::{
    Content, Header, HeaderError, JournalFile, JournalName, parse_header, parse_journal_name,
};

/// Where journald keeps files: on disk, and in memory.
pub const JOURNAL_ROOTS: [&str; 2] = ["/var/log/journal", "/run/log/journal"];

const JOURNALCTL: &str = "/usr/bin/journalctl";

/// How long one `journalctl --header` may take. It takes about 2 ms; this leaves room for a cold disk on a busy
/// machine, and a stuck one is given up on.
pub const HEADER_LIMIT: Duration = Duration::from_secs(5);

/// Why there is no list at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CantRead {
    /// The person may not read the files (that needs `systemd-journal`, `wheel` or `adm`).
    Permission,
    /// `journalctl` did not answer in time.
    TimedOut,
    /// `journalctl` was ended by a signal.
    Killed,
    /// `journalctl` could not be run.
    Journalctl(io::ErrorKind),
    /// It printed something this code does not understand.
    Unrecognised,
    /// The machine's journal folder, or a folder above it, is a link.
    FolderIsALink,
    /// Not a folder, not its owner's, or group or others can write to it: the helper would refuse it.
    FolderUnusable,
    NoMachineId,
    Unreadable(io::ErrorKind),
}

/// How one `journalctl --header` failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeaderFailure {
    TimedOut,
    /// It ran and said no: a damaged file.
    Failed,
    /// A signal ended it: nothing is known about the file.
    Killed,
    NotRun(io::ErrorKind),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Journal {
    /// This machine's files.
    pub files: Vec<JournalFile>,
    /// Other machines' or namespaces' folders: not read.
    pub other_folders: Vec<PathBuf>,
    /// Archived names that are in both folders. The helper refuses a trim that would remove one of them.
    pub in_two_folders: BTreeSet<String>,
}

/// `/etc/machine-id`: 32 lower-case hex digits and a newline.
pub fn parse_machine_id(text: &str) -> Option<&str> {
    let id = text.strip_suffix('\n').unwrap_or(text);
    let hex = id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    (id.len() == 32 && hex).then_some(id)
}

/// The journal of this machine.
pub fn read_journal() -> Result<Journal, CantRead> {
    let id = fs::read_to_string("/etc/machine-id").map_err(|_| CantRead::NoMachineId)?;
    let id = parse_machine_id(&id).ok_or(CantRead::NoMachineId)?;
    let roots = JOURNAL_ROOTS.map(PathBuf::from);
    read_journal_with(&roots, id, 0, &read_header)
}

/// `journalctl --file <path> --header`, within `HEADER_LIMIT`. `--file` takes a pattern: give only a path made of the
/// fixed roots, a checked machine id and a name `parse_journal_name` accepted, none of which holds a pattern character.
/// The app runs it as the user, the helper as root.
pub fn read_header(path: &Path) -> Result<String, HeaderFailure> {
    let args = [
        OsStr::new("--no-pager"),
        OsStr::new("--file"),
        path.as_os_str(),
        OsStr::new("--header"),
    ];
    run_limited(journal_command(Path::new(JOURNALCTL), &args), HEADER_LIMIT)
}

/// The files of `machine_id` under `roots`, their times asked of `header_of`. `owner` is the only user a machine folder
/// may belong to: root, outside the tests.
pub fn read_journal_with(
    roots: &[PathBuf],
    machine_id: &str,
    owner: u32,
    header_of: &dyn Fn(&Path) -> Result<String, HeaderFailure>,
) -> Result<Journal, CantRead> {
    let mut journal = Journal::default();
    let mut archived = BTreeSet::new();
    for root in roots {
        for entry in list(root)? {
            let path = root.join(&entry);
            if entry != machine_id && fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir()) {
                journal.other_folders.push(path);
            }
        }

        let folder = root.join(machine_id);
        // The helper's own rule, link and owner checks on the whole path.
        match open_root_folder(&folder, owner) {
            Ok(_) => {}
            Err(FolderRefusal::Missing) => continue,
            Err(FolderRefusal::Linked) => return Err(CantRead::FolderIsALink),
            Err(FolderRefusal::NotAFolder | FolderRefusal::NotOwners) => {
                return Err(CantRead::FolderUnusable);
            }
            Err(FolderRefusal::Unreadable(kind)) => return Err(cant(&kind.into())),
        }
        for name in list(&folder)? {
            let Some((text, parsed)) = name
                .to_str()
                .and_then(|text| Some((text, parse_journal_name(text)?)))
            else {
                continue;
            };
            if matches!(parsed, JournalName::Archived { .. }) && !archived.insert(text.to_string())
            {
                journal.in_two_folders.insert(text.to_string());
            }
            read_file(&folder.join(&name), parsed, header_of, &mut journal.files)?;
        }
    }
    Ok(journal)
}

fn cant(error: &io::Error) -> CantRead {
    if error.kind() == io::ErrorKind::PermissionDenied {
        CantRead::Permission
    } else {
        CantRead::Unreadable(error.kind())
    }
}

/// The names in a folder, sorted; one that is not there is empty.
fn list(folder: &Path) -> Result<Vec<OsString>, CantRead> {
    let listing = match fs::read_dir(folder) {
        Ok(listing) => listing,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(cant(&error)),
    };
    let mut names = listing
        .map(|entry| entry.map(|entry| entry.file_name()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| cant(&error))?;
    names.sort();
    Ok(names)
}

/// Adds what is known about one file. A link or anything else that is not a regular file is not a journal file.
fn read_file(
    path: &Path,
    name: JournalName,
    header_of: &dyn Fn(&Path) -> Result<String, HeaderFailure>,
    files: &mut Vec<JournalFile>,
) -> Result<(), CantRead> {
    // journald rotates and vacuums while we read: a file that is gone is simply not there.
    let gone = |error: &io::Error| error.kind() == io::ErrorKind::NotFound;
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() => metadata,
        Ok(_) => return Ok(()),
        Err(error) if gone(&error) => return Ok(()),
        Err(error) => return Err(cant(&error)),
    };
    let name_us = match name {
        JournalName::Active(_) => None,
        JournalName::Archived { head_us, .. } => Some(head_us),
        JournalName::Damaged { time_us, .. } => Some(time_us),
    };
    // Opened only to tell "may not read" apart from a damaged file.
    match File::open(path) {
        Ok(_) => {}
        Err(error) if gone(&error) => return Ok(()),
        Err(_) if name_us.is_none() => return Ok(()),
        Err(error) => return Err(cant(&error)),
    }

    let times = if matches!(name, JournalName::Damaged { .. }) {
        None
    } else if name_us.is_none() {
        // An active file. The helper never reads one, so no answer about it may hold the list up.
        header_of(path)
            .ok()
            .and_then(|text| parse_header(&text).ok())
    } else {
        match header_of(path) {
            Ok(text) => match parse_header(&text) {
                Ok(header) => Some(header),
                Err(HeaderError::Empty | HeaderError::Backwards) => None,
                Err(_) => return Err(CantRead::Unrecognised),
            },
            Err(HeaderFailure::Failed) if fs::symlink_metadata(path).is_err() => return Ok(()),
            Err(HeaderFailure::Failed) => None,
            Err(HeaderFailure::Killed) => return Err(CantRead::Killed),
            Err(HeaderFailure::TimedOut) => return Err(CantRead::TimedOut),
            Err(HeaderFailure::NotRun(kind)) => return Err(CantRead::Journalctl(kind)),
        }
    };
    let content = match (name_us, times) {
        (None, Some(Header { head_us, tail_us })) => Content::Active { head_us, tail_us },
        // An active file without times is in no plan.
        (None, None) => return Ok(()),
        (Some(_), Some(Header { head_us, tail_us }))
            if !matches!(name, JournalName::Damaged { .. }) =>
        {
            Content::Archived { head_us, tail_us }
        }
        (Some(name_us), _) => Content::Damaged { name_us },
    };
    files.push(JournalFile {
        path: path.to_path_buf(),
        disk_bytes: metadata.blocks().saturating_mul(512),
        content,
    });
    Ok(())
}

/// Absolute program, arguments as a list, an empty environment but `LC_ALL=C`, no input.
#[expect(
    clippy::disallowed_methods,
    reason = "the one place the journal reader starts a program: /usr/bin/journalctl, argument list, no shell (golden rule 3)"
)]
fn journal_command(program: &Path, args: &[&OsStr]) -> Command {
    let mut command = Command::new(program);
    command
        .args(args)
        .env_clear()
        .env("LC_ALL", "C")
        .stdin(Stdio::null());
    command
}

/// What `command` printed, if it ended well within `limit`; it is killed after that.
fn run_limited(mut command: Command, limit: Duration) -> Result<String, HeaderFailure> {
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| HeaderFailure::NotRun(error.kind()))?;
    // Read on a thread of its own, so a full pipe never blocks the child.
    let (sender, received) = mpsc::channel();
    if let Some(pipe) = child.stdout.take() {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let read = pipe.take(MAX_HEADER_BYTES).read_to_end(&mut bytes);
            let _ = sender.send(read.map(|_| bytes));
        });
    }
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() < limit => std::thread::sleep(Duration::from_millis(1)),
            _ => {
                let _ = child.kill();
                // Reaped elsewhere: a child stuck in the kernel must not hold this thread.
                std::thread::spawn(move || child.wait());
                return Err(HeaderFailure::TimedOut);
            }
        }
    };
    how_it_ended(status)?;
    match received.recv_timeout(limit) {
        Ok(Ok(bytes)) => Ok(String::from_utf8_lossy(&bytes).into_owned()),
        Ok(Err(_)) => Err(HeaderFailure::Failed),
        Err(_) => Err(HeaderFailure::TimedOut),
    }
}

/// Whether the program ended well. One that a signal ended has no exit code and said nothing about the file; an exit
/// code, also one above 128, is the program's own answer.
fn how_it_ended(status: ExitStatus) -> Result<(), HeaderFailure> {
    if status.code().is_none() {
        return Err(HeaderFailure::Killed);
    }
    if !status.success() {
        return Err(HeaderFailure::Failed);
    }
    Ok(())
}

/// A header is about 1 KiB.
const MAX_HEADER_BYTES: u64 = 64 * 1024;

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::io::ErrorKind;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::os::unix::process::ExitStatusExt;

    use super::*;
    use crate::testing::TempDir;

    const HEADER: &str = include_str!("../../../tests/fixtures/cleaner/journal-header.txt");
    const ID: &str = "0123456789abcdef0123456789abcdef";
    const HEAD: u64 = 0x0006_60f6_d27e_96e4;
    const TAIL: u64 = 0x0006_6275_097a_b6e4;

    fn archived(owner: &str, head: u64) -> String {
        format!("{owner}@{ID}-0000000000000001-{head:016x}.journal")
    }

    fn me() -> u32 {
        fs::metadata("/proc/self").unwrap().uid()
    }

    fn set_mode(path: &Path, mode: u32) {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    /// A journal root with this machine's folder and the named files in it.
    fn root(names: &[&str]) -> TempDir {
        let root = TempDir::new("journal");
        fs::create_dir(root.path().join(ID)).unwrap();
        set_mode(&root.path().join(ID), 0o755);
        for name in names {
            fs::write(root.path().join(ID).join(name), b"x").unwrap();
        }
        root
    }

    fn read(
        root: &TempDir,
        header_of: &dyn Fn(&Path) -> Result<String, HeaderFailure>,
    ) -> Result<Journal, CantRead> {
        let roots = [root.path().to_path_buf(), root.path().join("missing")];
        read_journal_with(&roots, ID, me(), header_of)
    }

    fn fine(_: &Path) -> Result<String, HeaderFailure> {
        Ok(HEADER.to_string())
    }

    fn contents(journal: &Journal) -> Vec<(String, Content)> {
        journal
            .files
            .iter()
            .map(|file| {
                let name = file.path.file_name().unwrap().to_string_lossy();
                (name.into_owned(), file.content)
            })
            .collect()
    }

    /// Read-only, on this machine's own journal, as the user: counts and sizes only, no entry is read.
    #[test]
    #[ignore = "reads the real journal; run with: cargo test -p tidewise-journal real_journal -- --ignored --nocapture"]
    fn real_journal_is_read_and_planned() {
        let started = Instant::now();
        let journal = read_journal().unwrap();
        let kinds = |wanted: fn(&Content) -> bool| {
            journal.files.iter().filter(|f| wanted(&f.content)).count()
        };
        println!(
            "read in {:?}: {} archived, {} active, {} damaged, {} other folders",
            started.elapsed(),
            kinds(|c| matches!(c, Content::Archived { .. })),
            kinds(|c| matches!(c, Content::Active { .. })),
            kinds(|c| matches!(c, Content::Damaged { .. })),
            journal.other_folders.len()
        );
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_micros() as u64;
        for age in [
            crate::Age::OneWeek,
            crate::Age::TwoWeeks,
            crate::Age::OneMonth,
        ] {
            let plan = crate::plan_trim(&journal.files, age, now);
            println!(
                "{age:?}: {} files, {} MB",
                plan.files.len(),
                plan.total_disk_bytes / 1_000_000
            );
        }
    }

    #[test]
    fn the_machine_id_is_32_hex_digits() {
        assert_eq!(parse_machine_id(&format!("{ID}\n")), Some(ID));
        assert_eq!(parse_machine_id(ID), Some(ID));
        for bad in [
            "",
            "uninitialized\n",
            "0123\n",
            "../x\n",
            &ID.to_uppercase(),
        ] {
            assert_eq!(parse_machine_id(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn each_file_of_this_machine_is_read_and_damaged_ones_are_not_asked_about() {
        let old = archived("system", HEAD);
        let damaged = "user-1000@00000000000000ff-0000000000000001.journal~";
        let root = root(&[&old, damaged, "system.journal", "notes.txt"]);
        symlink(
            "/etc/passwd",
            root.path().join(ID).join(archived("system", 5)),
        )
        .unwrap();
        fs::create_dir(root.path().join("fedcba98765432100123456789abcdef")).unwrap();

        let asked = RefCell::new(Vec::new());
        let journal = read(&root, &|path| {
            asked
                .borrow_mut()
                .push(path.file_name().unwrap().to_owned());
            fine(path)
        })
        .unwrap();
        assert_eq!(
            contents(&journal),
            [
                (
                    "system.journal".to_string(),
                    Content::Active {
                        head_us: HEAD,
                        tail_us: TAIL
                    }
                ),
                (
                    old.clone(),
                    Content::Archived {
                        head_us: HEAD,
                        tail_us: TAIL
                    }
                ),
                (damaged.to_string(), Content::Damaged { name_us: 255 }),
            ]
        );
        assert_eq!(asked.into_inner().len(), 2);
        let file = fs::metadata(root.path().join(ID).join(&old)).unwrap();
        assert_eq!(journal.files[1].disk_bytes, file.blocks() * 512);
        assert_eq!(
            journal.other_folders,
            [root.path().join("fedcba98765432100123456789abcdef")]
        );
    }

    #[test]
    fn a_file_journalctl_refuses_or_an_empty_one_counts_as_damaged() {
        let name = archived("system", 7);
        let root = root(&[&name, "user-1000.journal"]);
        let empty = "Head realtime timestamp: n/a (0)\nTail realtime timestamp: n/a (0)\n";
        for answer in [Err(HeaderFailure::Failed), Ok(empty.to_string())] {
            let journal = read(&root, &|_| answer.clone()).unwrap();
            // The active one without times is left out altogether.
            assert_eq!(
                contents(&journal),
                [(name.clone(), Content::Damaged { name_us: 7 })]
            );
        }
    }

    #[test]
    fn output_that_is_not_understood_a_slow_or_a_missing_journalctl_give_no_list() {
        let root = root(&[&archived("system", 7)]);
        for (answer, why) in [
            (Ok("something new\n".to_string()), CantRead::Unrecognised),
            (Err(HeaderFailure::TimedOut), CantRead::TimedOut),
            (Err(HeaderFailure::Killed), CantRead::Killed),
            (
                Err(HeaderFailure::NotRun(ErrorKind::NotFound)),
                CantRead::Journalctl(ErrorKind::NotFound),
            ),
        ] {
            assert_eq!(read(&root, &|_| answer.clone()), Err(why));
        }
    }

    /// The helper reads the headers of archived files only, so an active one holds nothing up.
    #[test]
    fn an_active_file_that_gives_no_answer_is_left_out_and_the_rest_is_listed() {
        let name = archived("system", 7);
        let root = root(&[&name, "system.journal"]);
        for answer in [
            Ok("something new\n".to_string()),
            Err(HeaderFailure::TimedOut),
            Err(HeaderFailure::Killed),
            Err(HeaderFailure::NotRun(ErrorKind::NotFound)),
        ] {
            let journal = read(&root, &|path| {
                if path.ends_with("system.journal") {
                    answer.clone()
                } else {
                    fine(path)
                }
            })
            .unwrap();
            assert_eq!(
                contents(&journal),
                [(
                    name.clone(),
                    Content::Archived {
                        head_us: HEAD,
                        tail_us: TAIL
                    }
                )],
                "{answer:?}"
            );
        }
    }

    #[test]
    fn a_file_or_folder_that_may_not_be_read_gives_no_list() {
        let name = archived("system", 7);
        let root = root(&[&name]);
        let folder = root.path().join(ID);
        let close = |path: &Path, mode| {
            fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
        };
        close(&folder.join(&name), 0o000);
        let file = read(&root, &fine);
        close(&folder.join(&name), 0o600);
        close(&folder, 0o000);
        let whole = read(&root, &fine);
        close(&folder, 0o700);
        assert_eq!(file, Err(CantRead::Permission));
        assert_eq!(whole, Err(CantRead::Permission));
    }

    #[test]
    fn a_linked_machine_folder_is_not_read() {
        let real = root(&[&archived("system", 7)]);
        let linked = TempDir::new("linked");
        symlink(real.path().join(ID), linked.path().join(ID)).unwrap();
        assert_eq!(read(&linked, &fine), Err(CantRead::FolderIsALink));
    }

    /// Review 8.6 R-04: what the helper refuses is not offered.
    #[test]
    fn a_folder_under_a_linked_journal_root_is_not_read() {
        let real = root(&[&archived("system", 7)]);
        let holder = TempDir::new("holder");
        let linked = holder.path().join("journal");
        symlink(real.path(), &linked).unwrap();
        let answer = read_journal_with(&[linked], ID, me(), &fine);
        assert_eq!(answer, Err(CantRead::FolderIsALink));
    }

    #[test]
    fn a_folder_of_someone_else_or_one_others_can_write_to_is_not_read() {
        let root = root(&[&archived("system", 7)]);
        let roots = [root.path().to_path_buf()];
        let other = read_journal_with(&roots, ID, me() + 1, &fine);
        assert_eq!(other, Err(CantRead::FolderUnusable));
        // With an ACL the group bits are its mask.
        for mode in [0o2775, 0o757] {
            set_mode(&root.path().join(ID), mode);
            assert_eq!(
                read(&root, &fine),
                Err(CantRead::FolderUnusable),
                "{mode:o}"
            );
        }
        set_mode(&root.path().join(ID), 0o2755);
        assert!(read(&root, &fine).is_ok());
    }

    #[test]
    fn an_archived_name_in_both_folders_is_named() {
        let both = archived("system", 7);
        let linked_in_one = archived("system", 8);
        let one = archived("system", 9);
        let first = root(&[&both, &linked_in_one, &one, "system.journal"]);
        let second = root(&[&both, "system.journal"]);
        symlink("/dev/null", second.path().join(ID).join(&linked_in_one)).unwrap();
        let roots = [first.path().to_path_buf(), second.path().to_path_buf()];
        let journal = read_journal_with(&roots, ID, me(), &fine).unwrap();
        // The helper counts every entry of that name, a link too.
        assert_eq!(
            journal.in_two_folders,
            BTreeSet::from([both, linked_in_one])
        );
    }

    fn run(program: &str, args: &[&str], limit: Duration) -> Result<String, HeaderFailure> {
        let args: Vec<&OsStr> = args.iter().map(OsStr::new).collect();
        run_limited(journal_command(Path::new(program), &args), limit)
    }

    #[test]
    fn the_command_gets_no_environment_but_the_locale_and_a_time_limit() {
        let long = Duration::from_secs(30);
        assert_eq!(run("/usr/bin/env", &[], long), Ok("LC_ALL=C\n".to_string()));
        assert_eq!(run("/usr/bin/false", &[], long), Err(HeaderFailure::Failed));
        assert_eq!(
            run("/usr/bin/tidewise-no-such-program", &[], long),
            Err(HeaderFailure::NotRun(ErrorKind::NotFound))
        );
        let started = std::time::Instant::now();
        let slow = run("/usr/bin/sleep", &["30"], Duration::from_millis(100));
        assert_eq!(slow, Err(HeaderFailure::TimedOut));
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    /// Review 8.6 R-06: a program that was killed said nothing about the file. The statuses are made here, so no
    /// program on this machine has to die in one particular way.
    #[test]
    fn a_program_ended_by_a_signal_is_not_one_that_said_no() {
        // The raw form `wait` gives: a signal's number, or the exit code shifted left by 8.
        let ended = |raw| how_it_ended(ExitStatus::from_raw(raw));
        assert_eq!(ended(0), Ok(()));
        // SIGKILL and SIGPIPE.
        assert_eq!(ended(9), Err(HeaderFailure::Killed));
        assert_eq!(ended(13), Err(HeaderFailure::Killed));
        assert_eq!(ended(1 << 8), Err(HeaderFailure::Failed));
        // 137 is how a shell, and some `timeout`s, report a kill: the program itself exited.
        assert_eq!(ended(137 << 8), Err(HeaderFailure::Failed));
    }

    /// Review 8.6 R-07: no more than the cap is kept. Output without end loses its pipe there, which ends the program
    /// (SIGPIPE); without the cap this would run into the time limit.
    #[test]
    fn output_past_the_cap_is_not_read() {
        let endless = run("/usr/bin/yes", &[], Duration::from_secs(30));
        assert_eq!(endless, Err(HeaderFailure::Killed));
    }
}
