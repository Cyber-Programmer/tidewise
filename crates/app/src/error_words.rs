//! Plain-language words for a pacman failure, shared by the Apps and Search screens.

use tidewise_pacman::PacmanError;

/// Plain-language text for a failure, plus the technical line behind the "details" switch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErrorText {
    pub title: String,
    pub body: String,
    pub technical: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErrorView {
    pub title: String,
    pub body: String,
    /// Behind the "Technical details" toggle.
    pub technical: String,
    /// "Nothing on your system was changed."
    pub unchanged: String,
    /// Plain text, not a link in M1.
    pub report: String,
}

/// The amber error panel's texts: the failure's words, the reassurance, and where to report it.
pub fn error_view(text: &ErrorText) -> ErrorView {
    ErrorView {
        title: text.title.clone(),
        body: text.body.clone(),
        technical: text.technical.clone(),
        unchanged: "Nothing on your system was changed.".to_string(),
        report: "Report problems at github.com/Cyber-Programmer/tidewise/issues".to_string(),
    }
}

/// What Tidewise was asking pacman for when it failed, so the title can say so.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Doing {
    /// The Apps list: `pacman -Qi`.
    ListingInstalled,
    /// A search: `pacman -Ss`.
    Searching,
    /// The details of one package: `pacman -Si`.
    LookingUp,
    /// How new the package lists are: `pacman-conf` and the files in the sync folder.
    CheckingLists,
    /// Working out what an install needs: the dry runs of the resolver (WBS 6.2).
    Resolving,
    /// The review of a full update (WBS 6.5).
    CheckingUpdates,
}

/// Turns a pacman failure into the words the screen shows, plus the technical line for the details switch.
pub fn error_text(error: &PacmanError, doing: Doing) -> ErrorText {
    match error {
        PacmanError::NotFound { .. } => ErrorText {
            title: "Tidewise can't find pacman".to_string(),
            body: "Tidewise is made for Arch Linux and reads your apps through pacman, \
                   but there is no pacman at /usr/bin/pacman on this system."
                .to_string(),
            technical: error.to_string(),
        },
        PacmanError::Spawn { .. } => ErrorText {
            title: "Tidewise couldn't start pacman".to_string(),
            body: "pacman is there but wouldn't start. Try again, or check its permissions."
                .to_string(),
            technical: error.to_string(),
        },
        PacmanError::Failed { code, stderr } => {
            let how = match code {
                Some(code) => format!("exit code {code}"),
                None => "stopped by a signal".to_string(),
            };
            let stderr = stderr.trim();
            ErrorText {
                title: match doing {
                    Doing::ListingInstalled => "pacman couldn't list your packages",
                    Doing::CheckingLists => "pacman couldn't check the package lists",
                    Doing::Searching => "pacman couldn't finish the search",
                    Doing::LookingUp => "pacman couldn't look up this package",
                    Doing::Resolving => "pacman couldn't work out what to install",
                    Doing::CheckingUpdates => "Tidewise couldn't check for updates",
                }
                .to_string(),
                body: "pacman stopped with an error before it finished. \
                       This is usually temporary; trying again often works."
                    .to_string(),
                technical: if stderr.is_empty() {
                    how
                } else {
                    format!("{how}: {stderr}")
                },
            }
        }
        PacmanError::Parse(parse_error) => ErrorText {
            title: "Tidewise couldn't read pacman's answer".to_string(),
            body: match doing {
                Doing::CheckingLists => {
                    "pacman's answer looked wrong, so Tidewise can't tell how new your \
                     package lists are."
                }
                Doing::ListingInstalled => {
                    "The list from pacman looked incomplete, so Tidewise shows nothing \
                     rather than a list with packages missing."
                }
                Doing::Searching => {
                    "The search results from pacman looked incomplete, so Tidewise shows none \
                     rather than a list with packages missing."
                }
                Doing::LookingUp => {
                    "The details from pacman looked incomplete, so Tidewise shows none \
                     rather than details with something missing."
                }
                Doing::CheckingUpdates => {
                    "pacman's answer looked incomplete, so Tidewise shows no updates \
                     rather than a list with packages missing."
                }
                Doing::Resolving => {
                    "pacman's answer looked incomplete, so Tidewise shows no list \
                     rather than a list with packages missing."
                }
            }
            .to_string(),
            technical: parse_error.to_string(),
        },
        // Only the Search screen can get this: the Apps list never searches.
        PacmanError::BadQuery { .. } => ErrorText {
            title: "That search can't be used".to_string(),
            body: "Tidewise didn't search because the text was too long or had characters \
                   it can't use. Try a shorter, simpler search."
                .to_string(),
            technical: error.to_string(),
        },
        // The Search screen only passes names that pacman itself printed, so this is a bug in Tidewise.
        PacmanError::BadPackageRef { .. } => ErrorText {
            title: "Tidewise asked pacman about an invalid package".to_string(),
            body: "This is a bug in Tidewise, not something you did. Please report it.".to_string(),
            technical: error.to_string(),
        },
        // The Home screen (M4) will show this when the package lists can't be checked.
        PacmanError::ReadLists { .. } => ErrorText {
            title: "Tidewise couldn't read your package lists".to_string(),
            body: "Tidewise couldn't check how up to date your package lists are, because one of \
                   pacman's database files couldn't be read. Try again, or check the folder's permissions."
                .to_string(),
            technical: error.to_string(),
        },
        // The install screens (WBS 6.2). Words from the M4 board; "Nothing was changed" is added by the screen.
        PacmanError::TooManyRounds { .. } => ErrorText {
            title: "This install needs too many questions".to_string(),
            body: "Each answer led to more choices, so Tidewise stopped asking. \
                   Try installing fewer packages at once."
                .to_string(),
            technical: error.to_string(),
        },
        PacmanError::Check { .. } => ErrorText {
            title: "Tidewise couldn't ask pacman its questions".to_string(),
            body: "pacman has to be asked before you type your password, and that didn't finish. \
                   Try again."
                .to_string(),
            technical: error.to_string(),
        },
        PacmanError::BadDbPath { .. } | PacmanError::Inconsistent { .. } => ErrorText {
            title: "Tidewise couldn't work out what to install".to_string(),
            body: "pacman's answers didn't add up, so Tidewise did not go on. \
                   This is a bug in Tidewise, not something you did."
                .to_string(),
            technical: error.to_string(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn failed() -> PacmanError {
        PacmanError::Failed {
            code: Some(1),
            stderr: "error: unable to lock database\n".to_string(),
        }
    }

    fn parse_failed() -> PacmanError {
        PacmanError::Parse(tidewise_pacman::ParseError::MissingField {
            package: Some("zsh".to_string()),
            field: "Description",
        })
    }

    const FAILED_BODY: &str = "pacman stopped with an error before it finished. \
                               This is usually temporary; trying again often works.";

    #[test]
    fn the_apps_list_keeps_its_words() {
        let text = error_text(&failed(), Doing::ListingInstalled);
        assert_eq!(text.title, "pacman couldn't list your packages");
        assert_eq!(text.body, FAILED_BODY);
        let text = error_text(&parse_failed(), Doing::ListingInstalled);
        assert_eq!(
            text.body,
            "The list from pacman looked incomplete, so Tidewise shows nothing \
             rather than a list with packages missing."
        );
    }

    #[test]
    fn a_failed_search_says_the_search_failed() {
        let text = error_text(&failed(), Doing::Searching);
        assert_eq!(text.title, "pacman couldn't finish the search");
        assert_eq!(text.body, FAILED_BODY);
        assert_eq!(
            text.technical,
            "exit code 1: error: unable to lock database"
        );
    }

    #[test]
    fn a_failed_lookup_says_the_lookup_failed() {
        let text = error_text(&failed(), Doing::LookingUp);
        assert_eq!(text.title, "pacman couldn't look up this package");
        assert_eq!(text.body, FAILED_BODY);
    }

    #[test]
    fn an_unreadable_search_answer_says_results() {
        let text = error_text(&parse_failed(), Doing::Searching);
        assert_eq!(text.title, "Tidewise couldn't read pacman's answer");
        assert_eq!(
            text.body,
            "The search results from pacman looked incomplete, so Tidewise shows none \
             rather than a list with packages missing."
        );
        assert!(text.technical.contains("zsh"));
    }

    #[test]
    fn an_unreadable_lookup_answer_says_details() {
        let text = error_text(&parse_failed(), Doing::LookingUp);
        assert_eq!(text.title, "Tidewise couldn't read pacman's answer");
        assert_eq!(
            text.body,
            "The details from pacman looked incomplete, so Tidewise shows none \
             rather than details with something missing."
        );
    }

    #[test]
    fn failures_that_do_not_depend_on_the_task_read_the_same() {
        let missing = PacmanError::NotFound {
            program: "/usr/bin/pacman".into(),
        };
        let apps = error_text(&missing, Doing::ListingInstalled);
        assert_eq!(error_text(&missing, Doing::Searching), apps);
        assert_eq!(error_text(&missing, Doing::LookingUp), apps);
    }

    #[test]
    fn a_failed_list_check_says_the_package_lists_could_not_be_checked() {
        let text = error_text(&failed(), Doing::CheckingLists);
        assert_eq!(text.title, "pacman couldn't check the package lists");
        assert_eq!(text.body, FAILED_BODY);
    }

    #[test]
    fn an_unreadable_list_check_answer_says_what_could_not_be_told() {
        let text = error_text(&parse_failed(), Doing::CheckingLists);
        assert_eq!(text.title, "Tidewise couldn't read pacman's answer");
        assert_eq!(
            text.body,
            "pacman's answer looked wrong, so Tidewise can't tell how new your \
             package lists are."
        );
    }

    #[test]
    fn a_failed_resolve_says_pacman_could_not_work_out_what_to_install() {
        let text = error_text(&failed(), Doing::Resolving);
        assert_eq!(text.title, "pacman couldn't work out what to install");
        assert_eq!(text.body, FAILED_BODY);
        let text = error_text(&parse_failed(), Doing::Resolving);
        assert_eq!(text.title, "Tidewise couldn't read pacman's answer");
        assert_eq!(
            text.body,
            "pacman's answer looked incomplete, so Tidewise shows no list \
             rather than a list with packages missing."
        );
    }

    #[test]
    fn too_many_rounds_has_the_designed_words() {
        let error = PacmanError::TooManyRounds { limit: 5 };
        let text = error_text(&error, Doing::Resolving);
        assert_eq!(text.title, "This install needs too many questions");
        assert_eq!(
            text.body,
            "Each answer led to more choices, so Tidewise stopped asking. \
             Try installing fewer packages at once."
        );
        assert_eq!(text.technical, error.to_string());
    }

    #[test]
    fn resolver_bugs_have_the_designed_words_and_keep_the_technical_line() {
        for error in [
            PacmanError::BadDbPath {
                reason: "not absolute",
            },
            PacmanError::Inconsistent {
                reason: "a provider stays unnamed",
            },
        ] {
            let text = error_text(&error, Doing::Resolving);
            assert_eq!(text.title, "Tidewise couldn't work out what to install");
            assert_eq!(
                text.body,
                "pacman's answers didn't add up, so Tidewise did not go on. \
                 This is a bug in Tidewise, not something you did."
            );
            assert_eq!(text.technical, error.to_string());
        }
    }
}
