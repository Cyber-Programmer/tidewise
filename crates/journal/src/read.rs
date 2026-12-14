//! Looks at the journal's folders and asks `journalctl` for each file's times. Read-only, as the user. The only place
//! in this crate that starts a program.

use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use crate::JournalFile;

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
    /// `journalctl` could not be run.
    Journalctl(io::ErrorKind),
    /// It printed something this code does not understand.
    Unrecognised,
    /// The machine's journal folder is a link.
    FolderIsALink,
    NoMachineId,
    Unreadable(io::ErrorKind),
}

/// How one `journalctl --header` failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeaderFailure {
    TimedOut,
    /// It ran and said no: a damaged file.
    Failed,
    NotRun(io::ErrorKind),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Journal {
    /// This machine's files.
    pub files: Vec<JournalFile>,
    /// Other machines' or namespaces' folders: not read.
    pub other_folders: Vec<PathBuf>,
}

/// `/etc/machine-id`: 32 lower-case hex digits and a newline.
pub fn parse_machine_id(_text: &str) -> Option<&str> {
    None
}

/// The journal of this machine.
pub fn read_journal() -> Result<Journal, CantRead> {
    Err(CantRead::NoMachineId)
}

/// The files of `machine_id` under `roots`, their times asked of `header_of`.
pub fn read_journal_with(
    _roots: &[PathBuf],
    _machine_id: &str,
    _header_of: &dyn Fn(&Path) -> Result<String, HeaderFailure>,
) -> Result<Journal, CantRead> {
    Ok(Journal::default())
}

/// Absolute program, arguments as a list, an empty environment but `LC_ALL=C`, no input.
#[expect(
    clippy::disallowed_methods,
    reason = "the one place the journal reader starts a program: /usr/bin/journalctl, argument list, no shell (golden rule 3)"
)]
fn journal_command(program: &Path, args: &[&OsStr]) -> Command {
    let mut command = Command::new(program);
    command.args(args).env_clear().env("LC_ALL", "C");
    command
}

/// What `command` printed, if it ended well within `limit`; it is killed after that.
fn run_limited(_command: Command, _limit: Duration) -> Result<String, HeaderFailure> {
    Err(HeaderFailure::Failed)
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::fs;
    use std::io::ErrorKind;
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};

    use super::*;
    use crate::Content;
    use crate::testing::TempDir;

    const HEADER: &str = include_str!("../../../tests/fixtures/cleaner/journal-header.txt");
    const ID: &str = "0123456789abcdef0123456789abcdef";
    const HEAD: u64 = 0x0006_60f6_d27e_96e4;
    const TAIL: u64 = 0x0006_6275_097a_b6e4;

    fn archived(owner: &str, head: u64) -> String {
        format!("{owner}@{ID}-0000000000000001-{head:016x}.journal")
    }

    /// A journal root with this machine's folder and the named files in it.
    fn root(names: &[&str]) -> TempDir {
        let root = TempDir::new("journal");
        fs::create_dir(root.path().join(ID)).unwrap();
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
        read_journal_with(&roots, ID, header_of)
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
                    old.clone(),
                    Content::Archived {
                        head_us: HEAD,
                        tail_us: TAIL,
                        name_us: HEAD
                    }
                ),
                (
                    "system.journal".to_string(),
                    Content::Active {
                        head_us: HEAD,
                        tail_us: TAIL
                    }
                ),
                (damaged.to_string(), Content::Damaged { name_us: 255 }),
            ]
        );
        assert_eq!(asked.into_inner().len(), 2);
        let file = fs::metadata(root.path().join(ID).join(&old)).unwrap();
        assert_eq!(journal.files[0].disk_bytes, file.blocks() * 512);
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
            (
                Err(HeaderFailure::NotRun(ErrorKind::NotFound)),
                CantRead::Journalctl(ErrorKind::NotFound),
            ),
        ] {
            assert_eq!(read(&root, &|_| answer.clone()), Err(why));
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
}
