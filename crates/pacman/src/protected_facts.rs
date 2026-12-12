//! What only this machine can say about the protected set (decision 0021): `HoldPkg`, the kernels and the display
//! manager. Read as the normal user. The judging of each answer is separate from starting programs, and the program
//! runner is a parameter, so the root helper can use the same code with its own runner.
//!
//! Every function fails closed: a fact that cannot be read or understood is an error, never an empty answer.

use std::error::Error;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Output;

use tidewise_names::{HoldPattern, MachineFacts, is_valid_package_name};

use crate::run::{PACMAN, PACMAN_CONF, check_exit};
use crate::{PacmanError, ParseError};

/// Why a removal could not be checked. Its own type: `PacmanError` words are about other things.
#[derive(Debug)]
pub enum RemovalError {
    /// pacman could not be run, failed, or printed something unreadable.
    Pacman(PacmanError),
    /// A file or folder a fact comes from could not be read.
    Unreadable { path: PathBuf, source: io::Error },
    /// pacman's answer about who owns a file was neither one package nor "no package owns it".
    UnknownOwner { path: PathBuf, words: String },
}

impl From<PacmanError> for RemovalError {
    fn from(error: PacmanError) -> Self {
        Self::Pacman(error)
    }
}

impl From<ParseError> for RemovalError {
    fn from(error: ParseError) -> Self {
        Self::Pacman(PacmanError::Parse(error))
    }
}

impl fmt::Display for RemovalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Pacman(error) => error.fmt(f),
            Self::Unreadable { path, source } => {
                write!(f, "could not read {}: {source}", path.display())
            }
            Self::UnknownOwner { path, words } => {
                write!(
                    f,
                    "could not tell which package owns {}: {words:?}",
                    path.display()
                )
            }
        }
    }
}

impl Error for RemovalError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Pacman(error) => Some(error),
            Self::Unreadable { source, .. } => Some(source),
            Self::UnknownOwner { .. } => None,
        }
    }
}

/// Starts a program (absolute path, argument list) and waits for it.
pub type Runner<'a> = dyn Fn(&Path, &[&str]) -> Result<Output, PacmanError> + 'a;

/// Where the facts are read from.
#[derive(Debug, Clone)]
pub struct MachinePaths {
    /// One folder per kernel; each may hold a `pkgbase` file.
    pub modules: PathBuf,
    pub display_manager: PathBuf,
}

impl MachinePaths {
    pub fn system() -> Self {
        Self {
            modules: PathBuf::from("/usr/lib/modules"),
            display_manager: PathBuf::from("/etc/systemd/system/display-manager.service"),
        }
    }
}

/// More `HoldPkg` entries than anybody writes.
const MAX_HOLD_PATTERNS: usize = 256;

/// The patterns of `pacman-conf HoldPkg`, one per line. No line at all is a real answer: nothing is held.
pub fn parse_hold_pkg(text: &str) -> Result<Vec<HoldPattern>, ParseError> {
    let bad = |index: usize, line: &str| ParseError::BadConfigLine {
        what: "HoldPkg",
        line_number: index + 1,
        line: line.to_string(),
    };
    text.lines()
        .enumerate()
        .map(|(index, line)| {
            if index >= MAX_HOLD_PATTERNS {
                return Err(bad(index, line));
            }
            HoldPattern::parse(line).map_err(|_| bad(index, line))
        })
        .collect()
}

/// The owner `pacman -Qoq -- <path>` named: `None` for exactly "no package owns it". Anything else is an error.
pub fn judge_owner(output: &Output, path: &Path) -> Result<Option<String>, RemovalError> {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    match output.status.code() {
        Some(0) => {
            let mut lines = stdout.lines();
            if let (Some(name), None) = (lines.next(), lines.next())
                && is_valid_package_name(name)
            {
                return Ok(Some(name.to_string()));
            }
        }
        Some(1) => {
            let unowned = format!("error: No package owns {}", path.display());
            if stdout.is_empty() && stderr.lines().eq([unowned.as_str()]) {
                return Ok(None);
            }
        }
        _ => {}
    }
    Err(RemovalError::UnknownOwner {
        path: path.to_path_buf(),
        words: format!("{} {}", stdout.trim(), stderr.trim()),
    })
}

/// The unit the display manager link leads to. `None` when there is no link, or it leads to a file that is gone (no
/// installed package can be behind that).
pub fn judge_display_manager(
    resolved: io::Result<PathBuf>,
    link: &Path,
) -> Result<Option<PathBuf>, RemovalError> {
    match resolved {
        Ok(unit) => Ok(Some(unit)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(unreadable(link, source)),
    }
}

/// Reads every fact, with the programs started by `run`.
pub fn machine_facts_with(
    paths: &MachinePaths,
    run: &Runner,
) -> Result<MachineFacts, RemovalError> {
    let output = run(Path::new(PACMAN_CONF), &["HoldPkg"])?;
    check_exit(&output)?;
    let hold_patterns = parse_hold_pkg(&String::from_utf8_lossy(&output.stdout))?;

    let mut kernels = Vec::new();
    for pkgbase in pkgbase_files(&paths.modules)? {
        if let Some(owner) = owner_of(&pkgbase, run)? {
            kernels.push(owner);
        }
    }

    let resolved = fs::canonicalize(&paths.display_manager);
    let display_manager = match judge_display_manager(resolved, &paths.display_manager)? {
        Some(unit) => owner_of(&unit, run)?,
        None => None,
    };

    Ok(MachineFacts {
        hold_patterns,
        kernels,
        display_manager,
    })
}

/// The facts of this machine, read as the user who runs the app.
pub fn machine_facts() -> Result<MachineFacts, RemovalError> {
    machine_facts_with(&MachinePaths::system(), &crate::run::run)
}

/// `pacman -Qoq` of one file.
fn owner_of(path: &Path, run: &Runner) -> Result<Option<String>, RemovalError> {
    let Some(text) = path.to_str() else {
        return Err(RemovalError::UnknownOwner {
            path: path.to_path_buf(),
            words: "the path is not plain text".to_string(),
        });
    };
    let output = run(Path::new(PACMAN), &["-Qoq", "--", text])?;
    judge_owner(&output, path)
}

/// Every `<modules>/<folder>/pkgbase` that exists, in name order. No modules folder at all: no kernels.
fn pkgbase_files(modules: &Path) -> Result<Vec<PathBuf>, RemovalError> {
    let entries = match fs::read_dir(modules) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(source) => return Err(unreadable(modules, source)),
    };
    let mut files = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|source| unreadable(modules, source))?;
        let pkgbase = entry.path().join("pkgbase");
        match fs::symlink_metadata(&pkgbase) {
            Ok(_) => files.push(pkgbase),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                ) => {}
            Err(source) => return Err(unreadable(&pkgbase, source)),
        }
    }
    files.sort();
    Ok(files)
}

fn unreadable(path: &Path, source: io::Error) -> RemovalError {
    RemovalError::Unreadable {
        path: path.to_path_buf(),
        source,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TempDir;
    use std::cell::RefCell;
    use std::os::unix::fs::symlink;
    use std::os::unix::process::ExitStatusExt;
    use std::process::ExitStatus;
    use tidewise_names::ProtectedFamily;

    const VM_HOLDPKG: &str = include_str!("../../../tests/fixtures/pacman/vm/holdpkg.stdout.txt");
    const VM_PKGBASE_OWNERS: &str =
        include_str!("../../../tests/fixtures/pacman/vm/pkgbase-owners.stdout.txt");
    const UNOWNED: &str = include_str!(
        "../../../tests/fixtures/pacman/container/protected-unowned-pkgbase.stderr.txt"
    );

    fn said(code: i32, stdout: &str, stderr: &str) -> Output {
        Output {
            status: ExitStatus::from_raw(code << 8),
            stdout: stdout.as_bytes().to_vec(),
            stderr: stderr.as_bytes().to_vec(),
        }
    }

    fn patterns(texts: &[&str]) -> Vec<HoldPattern> {
        texts
            .iter()
            .map(|t| HoldPattern::parse(t).unwrap())
            .collect()
    }

    #[test]
    fn holdpkg_is_one_pattern_per_line() {
        assert_eq!(
            parse_hold_pkg(VM_HOLDPKG).unwrap(),
            patterns(&["pacman", "glibc"])
        );
        assert_eq!(parse_hold_pkg("").unwrap(), vec![]);
    }

    #[test]
    fn a_holdpkg_line_that_is_not_understood_is_an_error_naming_the_line() {
        for bad in [
            "pacman\n[abc\n",
            "pacman\n\nglibc\n",
            "pacman\n[[:alpha:]]\n",
        ] {
            match parse_hold_pkg(bad) {
                Err(ParseError::BadConfigLine {
                    what: "HoldPkg",
                    line_number: 2,
                    ..
                }) => {}
                other => panic!("{bad:?}: {other:?}"),
            }
        }
        assert!(parse_hold_pkg(&"a\n".repeat(257)).is_err());
    }

    #[test]
    fn the_owner_is_one_name_or_exactly_no_package_owns() {
        let path = Path::new("/usr/lib/modules/0.0.0-leftover/pkgbase");
        assert_eq!(
            judge_owner(&said(0, VM_PKGBASE_OWNERS, ""), path).unwrap(),
            Some("linux".to_string())
        );
        assert_eq!(judge_owner(&said(1, "", UNOWNED), path).unwrap(), None);
    }

    #[test]
    fn any_other_owner_answer_is_an_error() {
        let path = Path::new("/usr/lib/modules/0.0.0-leftover/pkgbase");
        let other_path = Path::new("/usr/lib/modules/1/pkgbase");
        let cases = [
            (said(0, "", ""), path),
            (said(0, "linux\nlinux-lts\n", ""), path),
            (said(0, "-linux\n", ""), path),
            (said(1, "", "error: failed to read file\n"), path),
            (said(1, "linux\n", UNOWNED), path),
            (said(1, "", UNOWNED), other_path),
            (said(1, "", &format!("{UNOWNED}error: more\n")), path),
            (said(2, "", UNOWNED), path),
        ];
        for (output, path) in cases {
            assert!(
                matches!(
                    judge_owner(&output, path),
                    Err(RemovalError::UnknownOwner { .. })
                ),
                "{output:?}"
            );
        }
    }

    #[test]
    fn the_display_manager_link_is_read_missing_or_an_error() {
        let link = Path::new("/etc/systemd/system/display-manager.service");
        let unit = PathBuf::from("/usr/lib/systemd/system/plasmalogin.service");
        assert_eq!(
            judge_display_manager(Ok(unit.clone()), link).unwrap(),
            Some(unit)
        );
        assert_eq!(
            judge_display_manager(Err(io::ErrorKind::NotFound.into()), link).unwrap(),
            None
        );
        assert!(matches!(
            judge_display_manager(Err(io::ErrorKind::PermissionDenied.into()), link),
            Err(RemovalError::Unreadable { .. })
        ));
    }

    /// A machine in a folder: kernel folders, the display manager link and what pacman answers.
    struct Machine {
        dir: TempDir,
        paths: MachinePaths,
        ran: RefCell<Vec<String>>,
        hold: &'static str,
    }

    impl Machine {
        fn new(name: &str) -> Self {
            let dir = TempDir::new(name);
            let modules = dir.path().join("modules");
            let display_manager = dir.path().join("display-manager.service");
            fs::create_dir(&modules).unwrap();
            Self {
                paths: MachinePaths {
                    modules,
                    display_manager,
                },
                dir,
                ran: RefCell::new(Vec::new()),
                hold: VM_HOLDPKG,
            }
        }

        fn kernel(&self, folder: &str, pkgbase: bool) {
            let folder = self.paths.modules.join(folder);
            fs::create_dir(&folder).unwrap();
            if pkgbase {
                fs::write(folder.join("pkgbase"), "x\n").unwrap();
            }
        }

        fn display_manager(&self) {
            let unit = self.dir.path().join("plasmalogin.service");
            fs::write(&unit, "[Unit]\n").unwrap();
            symlink(&unit, &self.paths.display_manager).unwrap();
        }

        fn facts(&self) -> Result<MachineFacts, RemovalError> {
            machine_facts_with(&self.paths, &|program, args| {
                let program = program.to_str().unwrap();
                self.ran
                    .borrow_mut()
                    .push(format!("{program} {}", args.join(" ")));
                Ok(match (program, args) {
                    ("/usr/bin/pacman-conf", ["HoldPkg"]) => said(0, self.hold, ""),
                    ("/usr/bin/pacman", ["-Qoq", "--", path]) => {
                        if path.contains("leftover") {
                            said(1, "", &format!("error: No package owns {path}\n"))
                        } else if path.ends_with("plasmalogin.service") {
                            said(0, "plasma-login-manager\n", "")
                        } else {
                            said(0, VM_PKGBASE_OWNERS, "")
                        }
                    }
                    other => panic!("unexpected command {other:?}"),
                })
            })
        }
    }

    #[test]
    fn the_facts_of_the_test_vm_are_read_one_pkgbase_file_at_a_time() {
        let machine = Machine::new("vm");
        machine.kernel("7.3.8-arch1-1", true);
        machine.kernel("0.0.0-leftover", true);
        machine.kernel("extramodules", false);
        machine.display_manager();

        let facts = machine.facts().unwrap();

        assert_eq!(facts.kernels, vec!["linux".to_string()]);
        assert_eq!(
            facts.display_manager.as_deref(),
            Some("plasma-login-manager")
        );
        assert_eq!(facts.hold_patterns, patterns(&["pacman", "glibc"]));
        let owner_queries: Vec<String> = machine
            .ran
            .borrow()
            .iter()
            .filter(|c| c.contains("-Qoq"))
            .cloned()
            .collect();
        assert_eq!(owner_queries.len(), 3, "{owner_queries:?}");
        assert_eq!(
            tidewise_names::protected_in(&["linux"], &facts)[0].family,
            ProtectedFamily::Kernel
        );
    }

    #[test]
    fn no_modules_folder_and_no_display_manager_are_real_answers() {
        let mut machine = Machine::new("bare");
        machine.paths.modules = machine.dir.path().join("nothing-here");
        let facts = machine.facts().unwrap();
        assert!(facts.kernels.is_empty());
        assert_eq!(facts.display_manager, None);
        assert_eq!(facts.hold_patterns.len(), 2);
    }

    #[test]
    fn a_display_manager_link_that_leads_nowhere_names_no_package() {
        let machine = Machine::new("dangling");
        symlink(
            machine.dir.path().join("gone"),
            &machine.paths.display_manager,
        )
        .unwrap();
        assert_eq!(machine.facts().unwrap().display_manager, None);
    }

    #[test]
    fn a_fact_that_cannot_be_read_is_an_error() {
        // The modules "folder" is a file, so it cannot be listed.
        let mut machine = Machine::new("file");
        let file = machine.dir.path().join("a-file");
        fs::write(&file, "x").unwrap();
        machine.paths.modules = file;
        assert!(matches!(
            machine.facts(),
            Err(RemovalError::Unreadable { .. })
        ));

        // The display manager link goes through itself.
        let machine = Machine::new("loop");
        symlink(
            &machine.paths.display_manager,
            &machine.paths.display_manager,
        )
        .unwrap();
        assert!(matches!(
            machine.facts(),
            Err(RemovalError::Unreadable { .. })
        ));

        let mut machine = Machine::new("badhold");
        machine.hold = "pacman\n[abc\n";
        assert!(matches!(
            machine.facts(),
            Err(RemovalError::Pacman(PacmanError::Parse(_)))
        ));
    }
}
