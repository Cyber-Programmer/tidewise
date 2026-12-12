//! Parsers for the removal dry run (WBS 7.2, decision 0021): the list `pacman -Rs --print` prints, the three ways it
//! refuses, and `-Qi` "Optional For". Pure functions; anything not recognised is refused, never guessed.

use crate::ParseError;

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
pub fn parse_removal_print(_text: &str) -> Result<Vec<RemovalLine>, ParseError> {
    Ok(Vec::new())
}

/// What a refused dry run (exit 1) printed. `None` if any line of either stream is not one of the known ones.
pub fn parse_removal_refusal(_stdout: &str, _stderr: &str) -> Option<Refusal> {
    None
}

/// For every record of `pacman -Qi`, the packages that optionally use it (`Optional For`).
pub fn parse_optional_for(_text: &str) -> Result<Vec<(String, Vec<String>)>, ParseError> {
    Ok(Vec::new())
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
