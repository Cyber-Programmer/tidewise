//! Parsers for the removal dry run (WBS 7.2, decision 0021): the list `pacman -Rs --print` prints, the three ways it
//! refuses, and `-Qi` "Optional For". Pure functions; anything not recognised is refused, never guessed.

use std::collections::HashSet;

use tidewise_names::{is_valid_package_name, is_version_text};

use crate::ParseError;
use crate::record::{Record, split_records};

/// One package the removal would take away.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemovalLine {
    pub name: String,
    pub version: String,
}

/// One "breaks dependency" line of a refusal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Need {
    /// The package that was to be removed.
    pub target: String,
    /// What the other package asks for, as pacman prints it: a name, a `provides` name, or versioned.
    pub dependency: String,
    /// The installed package that would break. This is what the card names.
    pub required_by: String,
    /// pacman's own line, for the technical details.
    pub line: String,
}

/// Why `pacman -Rs --print` printed no list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    Needed(Vec<Need>),
    /// A `HoldPkg` package is in the list: pacman stops at its question and prints no list.
    Held,
    NotFound(Vec<String>),
}

/// The list of a dry run with `--print-format '%n %v'`.
pub fn parse_removal_print(text: &str) -> Result<Vec<RemovalLine>, ParseError> {
    let mut seen = HashSet::new();
    text.lines()
        .enumerate()
        .map(|(index, line)| {
            let bad = || ParseError::BadRemovalLine {
                line_number: index + 1,
                line: line.to_string(),
            };
            let (name, version) = line.split_once(' ').ok_or_else(bad)?;
            if !is_valid_package_name(name) || !is_version_text(version) || !seen.insert(name) {
                return Err(bad());
            }
            Ok(RemovalLine {
                name: name.to_string(),
                version: version.to_string(),
            })
        })
        .collect()
}

/// pacman's words for a dry run that cannot go ahead because something installed needs a target.
const NEEDED_ERROR: &str = "error: failed to prepare transaction (could not satisfy dependencies)";

/// pacman's question when a `HoldPkg` package is in the list. Under `--print` nobody answers it, so no list follows.
const HELD_QUESTION: &str = ":: HoldPkg was found in target list. Do you want to continue? [y/N]";

/// What a refused dry run (exit 1) printed. `None` if any line of either stream is not one of the known ones.
pub fn parse_removal_refusal(stdout: &str, stderr: &str) -> Option<Refusal> {
    let out: Vec<&str> = lines_of(stdout);
    let err: Vec<&str> = lines_of(stderr);
    if out == [HELD_QUESTION] {
        return err
            .iter()
            .all(|line| is_held_warning(line))
            .then_some(Refusal::Held);
    }
    if out.is_empty() {
        let names: Option<Vec<String>> = err
            .iter()
            .map(|line| {
                line.strip_prefix("error: target not found: ")
                    .filter(|name| is_valid_package_name(name))
                    .map(str::to_string)
            })
            .collect();
        return names
            .filter(|names| !names.is_empty())
            .map(Refusal::NotFound);
    }
    if err != [NEEDED_ERROR] {
        return None;
    }
    out.iter()
        .map(|line| parse_need(line))
        .collect::<Option<Vec<Need>>>()
        .map(Refusal::Needed)
}

/// The lines with text on them, without trailing blanks (pacman's question ends in a space).
fn lines_of(text: &str) -> Vec<&str> {
    text.lines()
        .map(str::trim_end)
        .filter(|line| !line.is_empty())
        .collect()
}

fn is_held_warning(line: &str) -> bool {
    line.strip_prefix("warning: ")
        .and_then(|rest| rest.strip_suffix(" is designated as a HoldPkg."))
        .is_some_and(is_valid_package_name)
}

/// `:: removing X breaks dependency 'D' required by Y`
fn parse_need(line: &str) -> Option<Need> {
    let rest = line.strip_prefix(":: removing ")?;
    let (target, rest) = rest.split_once(" breaks dependency '")?;
    let (dependency, required_by) = rest.rsplit_once("' required by ")?;
    let plain = !dependency.is_empty() && !dependency.chars().any(|c| c.is_control() || c == '\'');
    (is_valid_package_name(target) && is_valid_package_name(required_by) && plain).then(|| Need {
        target: target.to_string(),
        dependency: dependency.to_string(),
        required_by: required_by.to_string(),
        line: line.to_string(),
    })
}

/// For every record of `pacman -Qi`, the packages that optionally use it (`Optional For`).
pub fn parse_optional_for(text: &str) -> Result<Vec<(String, Vec<String>)>, ParseError> {
    split_records(text)?
        .iter()
        .map(|record| {
            let name = field(record, "Name", None)?;
            if !is_valid_package_name(name) {
                return Err(bad_value(None, "Name", name));
            }
            let value = field(record, "Optional For", Some(name))?;
            if value == "None" {
                return Ok((name.to_string(), Vec::new()));
            }
            let users = value
                .split_whitespace()
                .map(|user| {
                    is_valid_package_name(user)
                        .then(|| user.to_string())
                        .ok_or_else(|| bad_value(Some(name), "Optional For", user))
                })
                .collect::<Result<Vec<String>, ParseError>>()?;
            Ok((name.to_string(), users))
        })
        .collect()
}

fn field<'a>(
    record: &'a Record,
    key: &'static str,
    package: Option<&str>,
) -> Result<&'a str, ParseError> {
    record.get(key).ok_or_else(|| ParseError::MissingField {
        package: package.map(str::to_string),
        field: key,
    })
}

fn bad_value(package: Option<&str>, field: &'static str, value: &str) -> ParseError {
    ParseError::BadValue {
        package: package.map(str::to_string),
        field,
        value: value.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    macro_rules! fixture {
        ($file:literal) => {
            include_str!(concat!("../../../tests/fixtures/pacman/", $file))
        };
    }

    fn line(name: &str, version: &str) -> RemovalLine {
        RemovalLine {
            name: name.to_string(),
            version: version.to_string(),
        }
    }

    fn need(target: &str, dependency: &str, required_by: &str) -> Need {
        Need {
            target: target.to_string(),
            dependency: dependency.to_string(),
            required_by: required_by.to_string(),
            line: format!(
                ":: removing {target} breaks dependency '{dependency}' required by {required_by}"
            ),
        }
    }

    fn needed(stdout: &str, stderr: &str) -> Vec<Need> {
        match parse_removal_refusal(stdout, stderr) {
            Some(Refusal::Needed(needs)) => needs,
            other => panic!("expected Needed, got {other:?}"),
        }
    }

    #[test]
    fn the_printed_list_keeps_pacmans_order_and_versions() {
        assert_eq!(
            parse_removal_print(fixture!("container/remove-print-three.stdout.txt")).unwrap(),
            vec![
                line("tidewise-dummy-rm8-app", "1.0-1"),
                line("tidewise-dummy-rm8-d2", "1.0-1"),
                line("tidewise-dummy-rm8-d1", "1.0-1"),
            ]
        );
        assert_eq!(
            parse_removal_print("pipewire 1:1.6.12-1\n").unwrap(),
            vec![line("pipewire", "1:1.6.12-1")]
        );
        assert_eq!(parse_removal_print("").unwrap(), vec![]);
    }

    #[test]
    fn a_line_that_is_not_name_and_version_is_refused_with_its_number() {
        for bad in [
            "a 1.0-1\nb\n",
            "a 1.0-1\nb 1 2\n",
            "a 1.0-1\n-b 1\n",
            "a 1.0-1\nb -1\n",
            "a 1.0-1\n:: HoldPkg was found in target list.\n",
            "a 1.0-1\n\n",
            "a 1.0-1\na 1.0-1\n",
        ] {
            assert!(
                matches!(
                    parse_removal_print(bad),
                    Err(ParseError::BadRemovalLine { line_number: 2, .. })
                ),
                "{bad:?}: {:?}",
                parse_removal_print(bad)
            );
        }
    }

    #[test]
    fn a_needed_target_names_every_dependent() {
        assert_eq!(
            needed(
                fixture!("container/remove-needed-two.stdout.txt"),
                // the real run's error line is the same as the dry run's
                fixture!("container/remove-needed-print.stderr.txt"),
            ),
            vec![
                need(
                    "tidewise-dummy-rm10-x",
                    "tidewise-dummy-rm10-x",
                    "tidewise-dummy-rm10-y"
                ),
                need(
                    "tidewise-dummy-rm10-x",
                    "tidewise-dummy-rm10-x",
                    "tidewise-dummy-rm10-z"
                ),
            ]
        );
    }

    #[test]
    fn the_dependency_may_be_a_provided_or_a_versioned_name() {
        assert_eq!(
            needed(
                fixture!("container/remove-needed-provides.stdout.txt"),
                fixture!("container/remove-needed-provides.stderr.txt"),
            ),
            vec![need(
                "tidewise-dummy-rm2b-x",
                "tidewise-dummy-rm2b-virtual",
                "tidewise-dummy-rm2b-y"
            )]
        );
        let pipewire = needed(
            fixture!("vm/rs-print-pipewire.stdout.txt"),
            fixture!("vm/rs-print-pipewire.stderr.txt"),
        );
        assert_eq!(pipewire.len(), 5);
        assert_eq!(
            pipewire[0],
            need("pipewire", "pipewire=1:1.6.12-1", "pipewire-audio")
        );
        let workspace = needed(
            fixture!("vm/rs-print-plasma-workspace.stdout.txt"),
            fixture!("vm/rs-print-plasma-workspace.stderr.txt"),
        );
        assert_eq!(workspace.len(), 10);
        assert_eq!(workspace[9].required_by, "xdg-desktop-portal-kde");
    }

    #[test]
    fn the_holdpkg_question_is_a_refusal_not_a_parse_failure() {
        assert_eq!(
            parse_removal_refusal(
                fixture!("container/remove-holdpkg-print.stdout.txt"),
                fixture!("container/remove-holdpkg-print.stderr.txt"),
            ),
            Some(Refusal::Held)
        );
        assert_eq!(
            parse_removal_refusal(
                fixture!("container/remove-holdpkg-print.stdout.txt"),
                fixture!("container/remove-holdpkg.stderr.txt"),
            ),
            Some(Refusal::Held)
        );
    }

    #[test]
    fn a_target_that_is_not_installed_is_told_apart() {
        for (stdout, stderr) in [
            (
                fixture!("container/remove-not-installed.stdout.txt"),
                fixture!("container/remove-not-installed.stderr.txt"),
            ),
            (
                fixture!("container/remove-not-installed-mixed.stdout.txt"),
                fixture!("container/remove-not-installed-mixed.stderr.txt"),
            ),
        ] {
            assert_eq!(
                parse_removal_refusal(stdout, stderr),
                Some(Refusal::NotFound(vec![
                    "tidewise-dummy-rm11-nosuch".to_string()
                ]))
            );
        }
    }

    #[test]
    fn anything_else_is_not_a_refusal() {
        let needed = fixture!("vm/rs-print-wireplumber.stdout.txt");
        let error = fixture!("vm/rs-print-wireplumber.stderr.txt");
        let held = fixture!("container/remove-holdpkg-print.stdout.txt");
        let missing = fixture!("container/remove-not-installed.stderr.txt");
        for (stdout, stderr) in [
            ("", ""),
            (needed, ""),
            ("", error),
            (
                needed,
                "error: failed to init transaction (unable to lock database)\n",
            ),
            (needed, &format!("{error}warning: something else\n")),
            (&format!("{needed}something else\n"), error),
            (&format!("{needed}{held}"), error),
            (held, error),
            (needed, missing),
            ("a 1.0-1\n", missing),
            (
                ":: removing a breaks dependency 'b' required by -c\n",
                error,
            ),
            (":: removing a breaks dependency '' required by c\n", error),
            (":: removing a breaks dependency b required by c\n", error),
            ("", "error: target not found: -x\n"),
        ] {
            assert_eq!(
                parse_removal_refusal(stdout, stderr),
                None,
                "{stdout:?} {stderr:?}"
            );
        }
    }

    /// The VM fixture holds only some lines of each record, with no blank line between records.
    fn vm_required_by() -> String {
        fixture!("vm/required-by.stdout.txt").replace("Name  ", "\nName  ")
    }

    #[test]
    fn optional_for_is_read_from_every_record() {
        let records = parse_optional_for(&vm_required_by()).unwrap();
        let of = |name: &str| records.iter().find(|r| r.0 == name).unwrap().1.clone();
        assert_eq!(records.len(), 5);
        assert_eq!(of("pipewire"), vec!["qt6-webengine", "sdl3"]);
        assert_eq!(of("wireplumber"), vec!["pipewire"]);
        assert!(of("plasma-workspace").is_empty());
        let zsh = parse_optional_for(fixture!("qi-zsh.txt")).unwrap();
        assert_eq!(zsh[0].1, vec!["fzf", "kitty-shell-integration"]);
    }

    #[test]
    fn a_record_without_a_usable_optional_for_is_an_error() {
        for bad in [
            "Name : a\n",
            "Optional For : b\n",
            "Name : a\nOptional For : -b\n",
            "Name : -a\nOptional For : None\n",
        ] {
            assert!(parse_optional_for(bad).is_err(), "{bad:?}");
        }
    }
}
