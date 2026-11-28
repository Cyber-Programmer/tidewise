//! Reads what `pacman -Sw` and `pacman -Suw` print when they are given no answers (stdin at its end, no
//! `--noconfirm`, no `--ask`): the provider questions pacman itself has, and nothing is downloaded (WBS 6.20,
//! golden rule 10).
//!
//! **Fail closed:** every line must be one of the kinds listed here. One line that is not, on either stream, and the
//! whole output is refused, so a new or reworded pacman message stops a transaction instead of slipping past it.
use crate::PackageRef;

/// One question pacman has: which package provides `dependency`. The first candidate is its default.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderQuestion {
    /// pacman's words, for example `java-runtime>=21` or `libx.so=1-64`.
    pub dependency: String,
    pub candidates: Vec<PackageRef>,
}

/// The first line that is none of the kinds this module knows, or what is missing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnrecognisedLine(pub String);

/// The provider questions in the output of a download-only run that ended at "Proceed with download?".
pub fn parse_check(
    _stdout: &str,
    _stderr: &str,
) -> Result<Vec<ProviderQuestion>, UnrecognisedLine> {
    Err(UnrecognisedLine(String::new()))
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
        parse_check(stdout, stderr)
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

    #[test]
    fn a_carriage_return_or_an_escape_is_not_a_known_line() {
        let (stdout, stderr) = saved!("check-one-question");
        assert!(parse_check(&stdout.replace('\n', "\r\n"), stderr).is_err());
        let coloured = stdout.replace("resolving", "\u{1b}[1mresolving");
        assert!(parse_check(&coloured, stderr).is_err());
    }
}
