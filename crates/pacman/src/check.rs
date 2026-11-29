//! Reads what `pacman -Sw` and `pacman -Suw` print when they are given no answers (stdin at its end, no
//! `--noconfirm`, no `--ask`): the provider questions pacman itself has, and nothing is downloaded (WBS 6.20,
//! golden rule 10).
//!
//! **Fail closed:** every line must be one of the kinds listed here. One line that is not, on either stream, and the
//! whole output is refused, so a new or reworded pacman message stops a transaction instead of slipping past it.
use std::path::Path;

use crate::PackageRef;
use tidewise_names::{is_helper_repo_name, is_valid_package_name, is_version_text};

/// One question pacman has: which package provides `dependency`. The first candidate is its default.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderQuestion {
    /// pacman's words, for example `java-runtime>=21` or `libx.so=1-64`.
    pub dependency: String,
    pub candidates: Vec<PackageRef>,
}

/// What a check that ran to its end says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    pub questions: Vec<ProviderQuestion>,
    /// What pacman would install: the caller compares it with the list the user confirmed.
    pub packages: Listed,
}

/// pacman's list of the packages, in whichever of its two forms `VerbosePkgLists` chose.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Listed {
    /// The table: repository, name and the new version.
    Rows(Vec<ListedRow>),
    /// The one line: `name-version` words.
    Words(Vec<String>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListedRow {
    pub repo: String,
    pub name: String,
    pub version: String,
}

/// The first line that is none of the kinds this module knows, or what is missing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnrecognisedLine(pub String);

/// pacman's prompt for a provider choice, on stderr.
const SELECT: &str = "Enter a number (default=1): ";
/// pacman's last prompt, on stderr, with no new line. At the end of stdin pacman takes it as "no".
const PROCEED: &str = ":: Proceed with download? [Y/n] ";

/// The provider questions and the package list in the output of a download-only run that ended at "Proceed with
/// download?". The caller also checks that pacman exited with 1 and that the output was not cut.
pub fn parse_check(stdout: &str, stderr: &str) -> Result<Check, UnrecognisedLine> {
    // The helper's pacman runs with LC_ALL=C and everything it prints here is plain: printable ASCII and new lines.
    // Judged first, so nothing below can take a tab, a carriage return or a foreign blank for a space.
    for stream in [stdout, stderr] {
        let plain = |c: char| c == '\n' || c == ' ' || c.is_ascii_graphic();
        if let Some(line) = stream.split('\n').find(|line| !line.chars().all(plain)) {
            return Err(unknown(line));
        }
    }
    let prompts = read_stderr(stderr)?;
    let Check {
        questions,
        packages,
    } = read_stdout(stdout)?;
    if prompts != questions.len() {
        return Err(UnrecognisedLine(format!(
            "{} provider questions but {prompts} prompts",
            questions.len()
        )));
    }
    Ok(Check {
        questions,
        packages,
    })
}

/// What a whole check run says. The helper and the app both judge with this, so they cannot differ.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckVerdict {
    /// pacman has no question and ended at its download question: what it would install.
    Clear(Listed),
    /// pacman has these questions, in its order. The first candidate of each is its default.
    Questions(Vec<ProviderQuestion>),
    /// A line, or an exit status, that is none of the known ones: the line that stopped it.
    Unrecognised(String),
    /// More was printed than is read.
    Cut,
    /// pacman did not finish: it was stopped, it has no exit status, or it could not take the lock.
    Unfinished,
}

/// Fail closed: a check is `Clear` only if every line is known, there is no question, and pacman ended at its
/// download question (which it answers "no" itself at the end of stdin: exit status 1).
///
/// `exit` is `None` when a signal ended pacman. The caller still has to compare `Clear`'s packages with its list
/// (`Listed::holds_exactly`).
pub fn judge_check(
    stdout: &str,
    stderr: &str,
    exit: Option<i32>,
    timed_out: bool,
    cut: bool,
) -> CheckVerdict {
    if cut {
        return CheckVerdict::Cut;
    }
    if timed_out || exit.is_none() || is_lock_failure(stderr) {
        return CheckVerdict::Unfinished;
    }
    match parse_check(stdout, stderr) {
        Err(line) => CheckVerdict::Unrecognised(line.0),
        Ok(_) if exit != Some(1) => {
            CheckVerdict::Unrecognised("pacman did not end at its download question.".to_string())
        }
        // A question first: pacman's default choice may well have changed the list.
        Ok(check) if !check.questions.is_empty() => CheckVerdict::Questions(check.questions),
        Ok(check) => CheckVerdict::Clear(check.packages),
    }
}

impl Listed {
    /// Whether the list a check printed is exactly `wanted` (`(repo, name, version)`): the same packages, no more and
    /// no fewer, in any order (review R-01 and R-02 of 6.20a). The one-line form names no repository.
    pub fn holds_exactly<'a>(
        &self,
        wanted: impl IntoIterator<Item = (&'a str, &'a str, &'a str)>,
    ) -> bool {
        let wanted = wanted.into_iter();
        let (mut wanted, mut found): (Vec<String>, Vec<String>) = match self {
            Listed::Rows(rows) => (
                wanted
                    .map(|(repo, name, version)| format!("{repo}/{name} {version}"))
                    .collect(),
                rows.iter()
                    .map(|r| format!("{}/{} {}", r.repo, r.name, r.version))
                    .collect(),
            ),
            Listed::Words(words) => (
                wanted
                    .map(|(_, name, version)| format!("{name}-{version}"))
                    .collect(),
                words.clone(),
            ),
        };
        wanted.sort_unstable();
        found.sort_unstable();
        wanted == found
    }
}

/// The three messages pacman prints when it cannot take the database lock (`-S`, `-D`, `-Sy`), as seen in the
/// container.
const LOCK_MESSAGES: [&str; 3] = [
    "error: failed to init transaction (unable to lock database)",
    "error: could not lock database",
    "error: failed to synchronize all databases (unable to lock database)",
];

/// True if pacman's error text says the database is locked. Only a line that starts with one of the three exact
/// messages counts (seen in the container): text of a package's own scriptlet that merely mentions it does not.
pub fn is_lock_failure(stderr: &str) -> bool {
    stderr.lines().any(|line| {
        LOCK_MESSAGES
            .iter()
            .any(|message| line.starts_with(message))
    })
}

/// Whether what `pacman-conf DBPath` printed is pacman's standard database folder: one line that names it. A doubled
/// or trailing slash and a `.` name the same folder; anything else, `..` included, does not.
pub fn is_standard_database_path(stdout: &str) -> bool {
    let standard = Path::new("/var/lib/pacman");
    stdout.strip_suffix('\n').is_some_and(|line| {
        !line.contains('\n') && Path::new(line).components().eq(standard.components())
    })
}

fn unknown(line: &str) -> UnrecognisedLine {
    UnrecognisedLine(line.to_string())
}

/// How many provider prompts stderr holds. It must end with the download prompt.
fn read_stderr(stderr: &str) -> Result<usize, UnrecognisedLine> {
    let Some(before) = stderr.strip_suffix(PROCEED) else {
        let last = stderr.lines().next_back().unwrap_or_default();
        return Err(unknown(last));
    };
    let mut prompts = 0;
    // `split`, not `lines`: a carriage return must stay and be refused.
    for line in before.split('\n') {
        // A prompt has no new line of its own, so what pacman says next can follow it on the same line.
        let mut rest = line;
        while let Some(after) = rest.strip_prefix(SELECT) {
            rest = after;
            prompts += 1;
        }
        if !rest.is_empty() && !is_known_warning(rest) {
            return Err(unknown(line));
        }
    }
    Ok(prompts)
}

/// The warnings a check may carry. Each only says that pacman leaves a package as it is.
fn is_known_warning(line: &str) -> bool {
    let Some(text) = line.strip_prefix("warning: ") else {
        return false;
    };
    let words: Vec<&str> = text.split(' ').collect();
    match words.as_slice() {
        // IgnorePkg or IgnoreGroup hid a package from the resolution.
        ["ignoring", "package", package] => {
            is_version_text(package) || is_valid_package_name(package)
        }
        ["ignoring", "package", "replacement", old, "=>", new] => {
            old.strip_prefix('(').is_some_and(is_package_word)
                && new.strip_suffix(')').is_some_and(is_package_word)
        }
        [name, "ignoring", "package", "upgrade", old, "=>", new] => {
            name.strip_suffix(':').is_some_and(is_valid_package_name)
                && old.strip_prefix('(').is_some_and(is_version_text)
                && new.strip_suffix(')').is_some_and(is_version_text)
        }
        // A testing or hand-built package. A downgrade is judged by the version comparison, not by this line.
        [name, "local", old, "is", "newer", "than", repo, new] => {
            name.strip_suffix(':').is_some_and(is_valid_package_name)
                && in_brackets(old)
                && is_helper_repo_name(repo)
                && in_brackets(new)
        }
        _ => false,
    }
}

fn in_brackets(word: &str) -> bool {
    word.strip_prefix('(')
        .and_then(|w| w.strip_suffix(')'))
        .is_some_and(is_version_text)
}

/// `name-version`, as pacman writes a package in one word. Both parts use characters of this set.
fn is_package_word(word: &str) -> bool {
    !word.is_empty()
        && word
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "@._+:~-".contains(c))
}

/// A question being read: how many candidates it announced, and the repository of the next candidate line.
struct Open {
    announced: usize,
    repo: Option<String>,
    question: ProviderQuestion,
}

fn read_stdout(stdout: &str) -> Result<Check, UnrecognisedLine> {
    let mut questions = Vec::new();
    let mut open: Option<Open> = None;
    let mut lists = 0;
    // The table: how many rows its header announced, and the rows read. Or the words of the one-line form.
    let mut announced = None;
    let mut rows = Vec::new();
    let mut words = None;
    for line in stdout.split('\n') {
        if let Some(current) = open.as_mut() {
            if let Some(repo) = line.strip_prefix(":: Repository ") {
                if !is_helper_repo_name(repo) {
                    return Err(unknown(line));
                }
                current.repo = Some(repo.to_string());
                continue;
            }
            if line.starts_with("   ") {
                read_candidates(current, line)?;
                continue;
            }
        }
        // Anything else ends the question being read.
        if let Some(done) = open.take() {
            questions.push(finish(done)?);
        }
        if let Some(question) = question_line(line) {
            open = Some(question);
        } else if let Some(count) = header_count(line) {
            lists += 1;
            announced = Some(count);
        } else if let Some(list) = package_list(line) {
            lists += 1;
            words = Some(list);
        } else if let Some(row) = row_of(line).filter(|_| announced.is_some()) {
            rows.push(row);
        } else if !(line.is_empty()
            || line == "resolving dependencies..."
            || line == ":: Starting full system upgrade..."
            || is_total(line))
        {
            return Err(unknown(line));
        }
    }
    if let Some(done) = open {
        questions.push(finish(done)?);
    }
    // Without the list of packages, pacman did not get to the end of its resolution.
    if lists != 1 {
        return Err(unknown("no single list of packages"));
    }
    let packages = match words {
        Some(words) => Listed::Words(words),
        None if announced == Some(rows.len()) => Listed::Rows(rows),
        None => return Err(unknown("the table of packages does not add up")),
    };
    Ok(Check {
        questions,
        packages,
    })
}

/// `:: There are 2 providers available for jack:`
fn question_line(line: &str) -> Option<Open> {
    let rest = line.strip_prefix(":: There are ")?;
    let (count, rest) = rest.split_once(" providers available for ")?;
    let dependency = rest.strip_suffix(':')?;
    let plain = !dependency.is_empty()
        && dependency
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "@._+:~-<>=".contains(c));
    Some(Open {
        announced: count.parse().ok().filter(|_| plain)?,
        repo: None,
        question: ProviderQuestion {
            dependency: dependency.to_string(),
            candidates: Vec::new(),
        },
    })
}

/// `   1) jack2  2) pipewire-jack`, numbered on from the line before.
fn read_candidates(open: &mut Open, line: &str) -> Result<(), UnrecognisedLine> {
    let repo = open.repo.clone().ok_or_else(|| unknown(line))?;
    let mut words = line.split_whitespace();
    let mut any = false;
    while let Some(number) = words.next() {
        let expected = format!("{})", open.question.candidates.len() + 1);
        let name = words.next().ok_or_else(|| unknown(line))?;
        if number != expected || !is_valid_package_name(name) {
            return Err(unknown(line));
        }
        open.question.candidates.push(PackageRef {
            repo: repo.clone(),
            name: name.to_string(),
        });
        any = true;
    }
    if any { Ok(()) } else { Err(unknown(line)) }
}

fn finish(open: Open) -> Result<ProviderQuestion, UnrecognisedLine> {
    if open.question.candidates.len() == open.announced {
        Ok(open.question)
    } else {
        Err(unknown(&format!(
            "the providers of {} do not add up",
            open.question.dependency
        )))
    }
}

/// `Package (2)  [Old Version]  New Version  Net Change  [Download Size]`, the header of the `VerbosePkgLists`
/// table: the number of rows it announces.
fn header_count(line: &str) -> Option<usize> {
    let mut words = line.split_whitespace();
    if words.next() != Some("Package") {
        return None;
    }
    let count = count_of(words.next()?)?;
    let rest: Vec<&str> = words.collect();
    let rest = rest.strip_prefix(&["Old", "Version"]).unwrap_or(&rest);
    matches!(
        rest.strip_prefix(&["New", "Version", "Net", "Change"]),
        Some([] | ["Download", "Size"])
    )
    .then_some(count)
}

/// `(12)`
fn count_of(word: &str) -> Option<usize> {
    let digits = word.strip_prefix('(')?.strip_suffix(')')?;
    if !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

/// `Packages (3) a-1.0-1  b-2.0-1  c-1-1`, the list without `VerbosePkgLists`. One line: the helper gives pacman no
/// `COLUMNS`, so it does not wrap.
fn package_list(line: &str) -> Option<Vec<String>> {
    let mut words = line.split_whitespace();
    if words.next() != Some("Packages") {
        return None;
    }
    let count = count_of(words.next()?)?;
    let packages: Vec<String> = words.map(str::to_string).collect();
    (packages.len() == count && packages.iter().all(|w| is_package_word(w))).then_some(packages)
}

/// `repo/name  [old]  new  1.00 MiB  [0.20 MiB]`
fn row_of(line: &str) -> Option<ListedRow> {
    let words: Vec<&str> = line.split_whitespace().collect();
    let (first, mut rest) = words.split_first()?;
    let (repo, name) = first.split_once('/')?;
    if !line.starts_with(|c: char| c.is_ascii_alphanumeric())
        || !is_helper_repo_name(repo)
        || !is_valid_package_name(name)
    {
        return None;
    }
    // The sizes are taken off the end; what is left is one or two versions.
    let mut sizes = 0;
    while let [before @ .., number, "MiB"] = rest {
        if !is_size(number) {
            return None;
        }
        rest = before;
        sizes += 1;
    }
    if !(1..=2).contains(&sizes)
        || !(1..=2).contains(&rest.len())
        || !rest.iter().all(|v| is_version_text(v))
    {
        return None;
    }
    // With an old version in front, the new one is the last.
    Some(ListedRow {
        repo: repo.to_string(),
        name: name.to_string(),
        version: rest.last()?.to_string(),
    })
}

/// `-0.52` or `12.00`
fn is_size(number: &str) -> bool {
    let number = number.strip_prefix('-').unwrap_or(number);
    !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit() || b == b'.')
}

fn is_total(line: &str) -> bool {
    line.strip_prefix("Total Download Size:  ")
        .and_then(|rest| rest.trim_start().strip_suffix(" MiB"))
        .is_some_and(is_size)
}

#[cfg(test)]
mod tests {
    use super::*;

    macro_rules! saved {
        ($name:literal) => {
            (
                include_str!(concat!(
                    "../../../tests/fixtures/pacman-check/",
                    $name,
                    ".out"
                )),
                include_str!(concat!(
                    "../../../tests/fixtures/pacman-check/",
                    $name,
                    ".err"
                )),
            )
        };
    }

    fn pkg(repo: &str, name: &str) -> PackageRef {
        PackageRef {
            repo: repo.to_string(),
            name: name.to_string(),
        }
    }

    fn question(dependency: &str, candidates: &[(&str, &str)]) -> ProviderQuestion {
        ProviderQuestion {
            dependency: dependency.to_string(),
            candidates: candidates.iter().map(|(r, n)| pkg(r, n)).collect(),
        }
    }

    fn read((stdout, stderr): (&str, &str)) -> Result<Vec<ProviderQuestion>, UnrecognisedLine> {
        parse_check(stdout, stderr).map(|check| check.questions)
    }

    fn listed((stdout, stderr): (&str, &str)) -> Listed {
        parse_check(stdout, stderr).unwrap().packages
    }

    fn rows(rows: &[(&str, &str, &str)]) -> Listed {
        Listed::Rows(
            rows.iter()
                .map(|(repo, name, version)| ListedRow {
                    repo: repo.to_string(),
                    name: name.to_string(),
                    version: version.to_string(),
                })
                .collect(),
        )
    }

    #[test]
    fn the_table_gives_each_package_with_its_new_version() {
        assert_eq!(
            listed(saved!("check-nested")),
            rows(&[
                ("scratch", "n-a", "1.0-1"),
                ("scratch", "n-w1", "1.0-1"),
                ("scratch", "n-top", "1.0-1"),
            ])
        );
        // With an "Old Version" column the new version is the second one.
        assert_eq!(
            listed(saved!("update-upgrades")),
            rows(&[("scratch", "up-plain", "2.0-1")])
        );
    }

    #[test]
    fn the_one_line_list_gives_its_words() {
        let Listed::Words(words) = listed(saved!("check-plain-list")) else {
            panic!("not the one-line form");
        };
        assert_eq!(words.len(), 13);
        assert_eq!(words[0], "long-named-dependency-number-01-1.0-1");
        assert_eq!(words[12], "l-top-1.0-1");
    }

    #[test]
    fn a_table_that_does_not_add_up_is_refused() {
        let (stdout, stderr) = saved!("check-one-question");
        let (quiet, _) = saved!("check-plain-list");
        let line = quiet.lines().find(|l| l.starts_with("Packages (")).unwrap();
        for broken in [
            // The header announces another number of rows.
            stdout.replace("Package (2)", "Package (3)"),
            stdout.replace("Package (2)", "Package (1)"),
            // A row with no table to belong to, before the header or beside the one-line list.
            stdout.replace(":: There are", "scratch/x 1.0-1 0.00 MiB\n:: There are"),
            format!("{quiet}scratch/x 1.0-1 0.00 MiB\n"),
            // Both forms in one output.
            format!("{stdout}{line}\n"),
        ] {
            assert!(parse_check(&broken, stderr).is_err(), "{broken}");
        }
    }

    #[test]
    fn output_with_no_question_has_none() {
        for (name, output) in [
            ("no question", saved!("check-no-question")),
            ("reinstall", saved!("check-reinstall")),
            ("downgrade", saved!("check-downgrade")),
            ("cycle", saved!("check-cycle")),
            ("one-line package list", saved!("check-plain-list")),
            ("everything cached", saved!("check-cached")),
            ("update, upgrades only", saved!("update-upgrades")),
        ] {
            assert_eq!(read(output), Ok(vec![]), "{name}");
        }
    }

    #[test]
    fn a_question_carries_pacmans_words_and_its_candidates_in_order() {
        assert_eq!(
            read(saved!("check-one-question")),
            Ok(vec![question(
                "v-virt",
                &[("scratch", "v-a"), ("scratch", "v-b")]
            )])
        );
        assert_eq!(
            read(saved!("check-versioned")),
            Ok(vec![question(
                "u3v>=2",
                &[("scratch", "u3-d1"), ("scratch", "u3-d2")]
            )])
        );
        assert_eq!(
            read(saved!("check-soname")),
            Ok(vec![question(
                "libw1.so>=1",
                &[("scratch", "w1-a"), ("scratch", "w1-b")]
            )])
        );
    }

    #[test]
    fn candidates_are_numbered_across_repositories() {
        assert_eq!(
            read(saved!("check-two-repos")),
            Ok(vec![question(
                "v-virt",
                &[("scratch", "v-a"), ("scratch", "v-b"), ("second", "v-c")]
            )])
        );
    }

    #[test]
    fn every_question_is_read() {
        let found = read(saved!("check-nested")).unwrap();
        let names: Vec<&str> = found.iter().map(|q| q.dependency.as_str()).collect();
        assert_eq!(names, ["n-v", "n-w"]);
    }

    #[test]
    fn known_warnings_are_let_through() {
        // `IgnorePkg` hid a provider, so pacman had nothing to ask.
        assert_eq!(read(saved!("check-ignored")), Ok(vec![]));
        assert_eq!(read(saved!("update-question")).map(|q| q.len()), Ok(1));
    }

    #[test]
    fn real_packages_from_the_arch_repositories() {
        let firefox = read(saved!("check-real-firefox")).unwrap();
        let names: Vec<&str> = firefox.iter().map(|q| q.dependency.as_str()).collect();
        assert_eq!(names, ["jack", "ttf-font"]);
        assert_eq!(firefox[1].candidates.len(), 11);
        let plasma = read(saved!("real-plasma-desktop")).unwrap();
        assert_eq!(plasma.len(), 3);
    }

    /// A replacement question, a failure, nothing to do: none of these is a check that passed.
    #[test]
    fn anything_else_is_refused() {
        for (name, output) in [
            ("replacement asked", saved!("update-question-replace")),
            ("target not found", saved!("check-not-found")),
            ("unresolvable", saved!("check-unresolvable")),
            ("nothing to do", saved!("update-nothing")),
            ("empty", ("", "")),
        ] {
            assert!(read(output).is_err(), "{name}");
        }
    }

    /// One unknown line anywhere refuses output that is otherwise fine, and the line is reported.
    #[test]
    fn one_unknown_line_refuses_everything() {
        let (stdout, stderr) = saved!("check-one-question");
        let in_stdout = format!("Something new\n{stdout}");
        assert_eq!(
            parse_check(&in_stdout, stderr),
            Err(UnrecognisedLine("Something new".to_string()))
        );
        let in_stderr = format!("warning: something new\n{stderr}");
        assert_eq!(
            parse_check(stdout, &in_stderr),
            Err(UnrecognisedLine("warning: something new".to_string()))
        );
        let after_the_end = format!("{stderr}\n:: Install anyway? [Y/n] ");
        assert!(parse_check(stdout, &after_the_end).is_err());
    }

    #[test]
    fn the_output_must_end_at_the_download_question() {
        let (stdout, stderr) = saved!("check-one-question");
        let cut = stderr.trim_end_matches(":: Proceed with download? [Y/n] ");
        assert!(parse_check(stdout, cut).is_err());
        let installation = stderr.replace("download?", "installation?");
        assert!(parse_check(stdout, &installation).is_err());
    }

    #[test]
    fn a_question_that_does_not_add_up_is_refused() {
        let (stdout, stderr) = saved!("check-one-question");
        // The count and the list disagree.
        let three = stdout.replace("are 2 providers", "are 3 providers");
        assert!(parse_check(&three, stderr).is_err());
        // A question on stdout with no prompt on stderr, and the other way round.
        assert!(parse_check(stdout, ":: Proceed with download? [Y/n] ").is_err());
        let (quiet, _) = saved!("check-no-question");
        assert!(parse_check(quiet, stderr).is_err());
        // Numbers out of order, a candidate that is not a package name, a repository the helper would not take.
        for broken in [
            stdout.replace("2) v-b", "3) v-b"),
            stdout.replace("2) v-b", "2) v/b"),
            stdout.replace(":: Repository scratch", ":: Repository -x"),
        ] {
            assert!(parse_check(&broken, stderr).is_err(), "{broken}");
        }
    }

    /// A row is split on blanks: nothing but the printable characters and spaces pacman uses may be in one.
    #[test]
    fn a_control_or_foreign_character_anywhere_in_the_output_is_refused() {
        let (stdout, stderr) = saved!("check-one-question");
        for odd in [
            "\r", "\t", "\u{b}", "\u{c}", "\u{a0}", "\u{2028}", "\0", "\u{fffd}",
        ] {
            // At the end of a table row, and between its words.
            for broken in [
                stdout.replacen("MiB\n", &format!("MiB{odd}\n"), 1),
                stdout.replacen("1.0-1    ", &format!("1.0-1  {odd} "), 1),
            ] {
                assert_ne!(broken, stdout, "setup");
                assert!(parse_check(&broken, stderr).is_err(), "{odd:?}: {broken:?}");
            }
        }
    }

    #[test]
    fn a_carriage_return_or_an_escape_is_not_a_known_line() {
        let (stdout, stderr) = saved!("check-one-question");
        assert!(parse_check(&stdout.replace('\n', "\r\n"), stderr).is_err());
        let coloured = stdout.replace("resolving", "\u{1b}[1mresolving");
        assert!(parse_check(&coloured, stderr).is_err());
    }
}
