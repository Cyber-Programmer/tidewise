//! The one error type for every parser in this crate.

use std::fmt;
use std::io;
use std::path::PathBuf;

/// Why some pacman text could not be parsed. Parsing is all-or-nothing: the first problem is returned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseError {
    /// A required field is absent from a `-Qi` record.
    MissingField {
        package: Option<String>,
        field: &'static str,
    },
    /// A field is there but its value can't be understood.
    BadValue {
        package: Option<String>,
        field: &'static str,
        value: String,
    },
    /// The same field appears twice in one record.
    DuplicateField {
        package: Option<String>,
        field: String,
    },
    /// A line that is neither `Key : value` nor an indented continuation line.
    MalformedLine {
        package: Option<String>,
        line_number: usize,
        line: String,
    },
    /// A `-Qq` line that is not a valid package name.
    BadName { line_number: usize, name: String },
    /// `pacman -Si` printed a package that was not asked for, or printed one twice.
    UnexpectedPackage { repo: String, name: String },
    /// `pacman -Si` neither printed a requested package nor said it was not found.
    MissingPackage { repo: String, name: String },
    /// A `-Qu` line that is not `name old -> new` (optionally followed by ` [ignored]`).
    BadUpdateLine { line_number: usize, line: String },
    /// A line of `pacman -S --print --print-format '%r/%n %v %s'` that is not `repo/name version size`.
    BadPrintLine { line_number: usize, line: String },
    /// A line of `pacman -Rs --print --print-format '%n %v'` that is not `name version`, or names a package twice.
    BadRemovalLine { line_number: usize, line: String },
    /// A line of `pacman -Sg <group>` that is not `group member`.
    BadGroupLine { line_number: usize, line: String },
    /// A line of `pacman-conf` output (`what` says which setting) that can't be used.
    BadConfigLine {
        what: &'static str,
        line_number: usize,
        line: String,
    },
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // `{:?}` on a string shows quotes and escapes control characters, so odd input stays readable.
        match self {
            Self::MissingField { package, field } => {
                write!(f, "{}: missing field {field:?}", who(package))
            }
            Self::BadValue {
                package,
                field,
                value,
            } => write!(
                f,
                "{}: field {field:?} has a value that can't be read: {value:?}",
                who(package)
            ),
            Self::DuplicateField { package, field } => {
                write!(f, "{}: field {field:?} appears twice", who(package))
            }
            Self::MalformedLine {
                package,
                line_number,
                line,
            } => write!(
                f,
                "{}: line {line_number} is not \"Key : value\": {line:?}",
                who(package)
            ),
            Self::BadName { line_number, name } => {
                write!(
                    f,
                    "line {line_number}: {name:?} is not a valid package name"
                )
            }
            Self::UnexpectedPackage { repo, name } => write!(
                f,
                "pacman printed {repo}/{name}, which was not asked for (or printed it twice)"
            ),
            Self::MissingPackage { repo, name } => write!(
                f,
                "pacman said nothing about {repo}/{name}: neither details nor \"not found\""
            ),
            Self::BadUpdateLine { line_number, line } => {
                write!(f, "line {line_number} is not \"name old -> new\": {line:?}")
            }
            Self::BadPrintLine { line_number, line } => write!(
                f,
                "line {line_number} is not \"repo/name version size\": {line:?}"
            ),
            Self::BadRemovalLine { line_number, line } => {
                write!(
                    f,
                    "line {line_number} of the removal list is not `name version`: {line:?}"
                )
            }
            Self::BadGroupLine { line_number, line } => {
                write!(f, "line {line_number} is not \"group member\": {line:?}")
            }
            Self::BadConfigLine {
                what,
                line_number,
                line,
            } => write!(
                f,
                "pacman-conf {what}: line {line_number} can't be used: {line:?}"
            ),
        }
    }
}

/// How an error refers to the package: by name when we know it.
fn who(package: &Option<String>) -> String {
    match package {
        Some(name) => format!("package {name:?}"),
        None => "record without a package name".to_string(),
    }
}

impl std::error::Error for ParseError {}

/// Why running pacman, or reading its answer, failed.
#[derive(Debug)]
pub enum PacmanError {
    /// The program is not there (spawn failed with "not found").
    NotFound { program: PathBuf },
    /// The program exists but could not be started (for example permission denied).
    Spawn { program: PathBuf, source: io::Error },
    /// pacman ran and exited with an error. `code` is `None` if a signal ended it.
    Failed { code: Option<i32>, stderr: String },
    /// pacman succeeded but its text could not be parsed (the 3.3 error, wrapped).
    Parse(ParseError),
    /// The search text was refused before pacman was started (too long, or it has control characters).
    BadQuery { reason: &'static str },
    /// A repository or package name given to the details lookup was refused before pacman was started.
    /// Callers pass names that came from pacman, so this means a bug in the caller.
    BadPackageRef { reason: &'static str },
    /// A package list (`<repo>.db`) exists but its details could not be read (for example permission denied).
    /// A list that is simply not there is not an error: see `SyncLists::missing`.
    ReadLists { path: PathBuf, source: io::Error },
    /// The install resolver was asked for a question round after the last one it allows (`MAX_ROUNDS`).
    TooManyRounds { limit: u32 },
    /// The package-list folder given to the resolver is not an absolute path made of plain text.
    BadDbPath { reason: &'static str },
    /// pacman's answers did not add up (for example a provider that stays unnamed). A bug or a changed pacman,
    /// never the user's doing; the plan is not offered.
    Inconsistent { reason: &'static str },
    /// pacman could not be asked its questions this time (WBS 6.20b): another check holds the folder, it was
    /// stopped, or it left something behind.
    Check { reason: &'static str },
}

impl From<ParseError> for PacmanError {
    fn from(error: ParseError) -> Self {
        Self::Parse(error)
    }
}

impl fmt::Display for PacmanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound { program } => write!(f, "pacman not found at {}", program.display()),
            Self::Spawn { program, source } => {
                write!(f, "could not start {}: {source}", program.display())
            }
            Self::Failed {
                code: Some(code),
                stderr,
            } => write!(f, "pacman failed (exit code {code}): {stderr}"),
            Self::Failed { code: None, stderr } => {
                write!(f, "pacman was stopped by a signal: {stderr}")
            }
            Self::Parse(error) => write!(f, "could not read pacman's output: {error}"),
            Self::BadQuery { reason } => write!(f, "search text not accepted: {reason}"),
            Self::BadPackageRef { reason } => write!(f, "package reference not accepted: {reason}"),
            Self::ReadLists { path, source } => {
                write!(
                    f,
                    "could not read the package list {}: {source}",
                    path.display()
                )
            }
            Self::TooManyRounds { limit } => write!(
                f,
                "the install needs more than {limit} rounds of questions; it was stopped"
            ),
            Self::BadDbPath { reason } => write!(f, "package list folder not accepted: {reason}"),
            Self::Inconsistent { reason } => {
                write!(f, "pacman's answers do not add up: {reason}")
            }
            Self::Check { reason } => write!(f, "pacman could not be asked: {reason}"),
        }
    }
}

impl std::error::Error for PacmanError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Spawn { source, .. } | Self::ReadLists { source, .. } => Some(source),
            Self::Parse(error) => Some(error),
            Self::NotFound { .. }
            | Self::Failed { .. }
            | Self::BadQuery { .. }
            | Self::BadPackageRef { .. }
            | Self::TooManyRounds { .. }
            | Self::BadDbPath { .. }
            | Self::Inconsistent { .. }
            | Self::Check { .. } => None,
        }
    }
}
