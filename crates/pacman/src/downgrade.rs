//! No downgrades through Tidewise (WBS 6.20, decision 0011): pacman downgrades a dependency without asking or
//! warning, so every listed package that is installed at another version is compared with `vercmp`. The helper and
//! the app both use these two steps; each starts `vercmp` its own way.

use tidewise_names::is_version_text;

/// What there is to compare for one listed package.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VersionChange<'a> {
    /// Not installed, or installed at the listed version.
    None,
    /// A version has characters that must not be an argument: refuse.
    Unreadable,
    /// Ask `vercmp <installed> <new>`.
    Compare { installed: &'a str },
}

pub fn version_change<'a>(installed: Option<&'a str>, new: &str) -> VersionChange<'a> {
    match installed {
        Some(installed) if installed != new => {
            if is_version_text(installed) && is_version_text(new) {
                VersionChange::Compare { installed }
            } else {
                VersionChange::Unreadable
            }
        }
        _ => VersionChange::None,
    }
}

/// Reads what `vercmp <installed> <new>` printed: whether the installed one is newer. `None`: not an answer.
pub fn installed_is_newer(stdout: &str) -> Option<bool> {
    match stdout.strip_suffix('\n') {
        Some("1") => Some(true),
        Some("0" | "-1") => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_another_installed_version_is_compared() {
        assert_eq!(version_change(None, "1-1"), VersionChange::None);
        assert_eq!(version_change(Some("1-1"), "1-1"), VersionChange::None);
        assert_eq!(
            version_change(Some("2-1"), "1-1"),
            VersionChange::Compare { installed: "2-1" }
        );
        for (installed, new) in [("-1", "1-1"), ("1-1", "--help"), ("1 1", "1-1")] {
            assert_eq!(
                version_change(Some(installed), new),
                VersionChange::Unreadable,
                "{installed:?} {new:?}"
            );
        }
    }

    #[test]
    fn only_vercmps_three_answers_are_read() {
        assert_eq!(installed_is_newer("1\n"), Some(true));
        assert_eq!(installed_is_newer("0\n"), Some(false));
        assert_eq!(installed_is_newer("-1\n"), Some(false));
        for other in ["", "1", "2\n", " 1\n", "1\n1\n"] {
            assert_eq!(installed_is_newer(other), None, "{other:?}");
        }
    }
}
