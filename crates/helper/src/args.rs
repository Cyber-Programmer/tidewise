//! Steps 4 and 5: what the caller put in argv and in the environment (threats T-02, T-04, T-01, T-14).
//!
//! argv is exactly two things. First the program's own name, which must be `HELPER_PATH` byte for byte: `pkexec` hands
//! the program the name it was typed with (a symlink's name stays a symlink's name) and puts it, as typed, in the
//! command line the dialog shows, so anything else could dress up the dialog of a real transaction (question 22).
//! Then the summary text that `pkexec` shows in the password dialog. The summary is kept as raw
//! bytes, never turned into text, and used only for one comparison with the summary the helper recomputes. The
//! environment is not read (but for `TIDEWISE_JOB`, see `protect`), except `PKEXEC_UID`, which `pkexec` sets to the id of the user who called it
//! (`pkexec(1)`). That id goes into the log and nowhere else: it never allows or refuses anything.

use std::ffi::OsString;
use std::os::unix::ffi::{OsStrExt, OsStringExt};

/// The one path the helper is installed at, and the path of the polkit action (`exec.path`). `pkexec` hands the
/// program the name it was typed with, so this is what `argv[0]` must be (threat model, question 22).
pub const HELPER_PATH: &str = "/usr/lib/tidewise/tidewise-helper";

/// Why argv is not acceptable. A code only; nothing from argv is repeated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArgsError {
    /// Not exactly the program name plus one argument.
    WrongCount,
    /// The program name is not exactly `HELPER_PATH`.
    WrongProgramPath,
}

/// The summary argument as raw bytes: argv must be exactly `[HELPER_PATH, summary]`. The shape is judged first, then
/// the program name, byte for byte (no normalising: `./`, `//`, a trailing slash or a symlink's name are all refused).
pub fn summary_arg(args: impl IntoIterator<Item = OsString>) -> Result<Vec<u8>, ArgsError> {
    let mut args = args.into_iter().fuse();
    match (args.next(), args.next(), args.next()) {
        (Some(program), Some(summary), None) => {
            if program.as_bytes() == HELPER_PATH.as_bytes() {
                Ok(summary.into_vec())
            } else {
                Err(ArgsError::WrongProgramPath)
            }
        }
        _ => Err(ArgsError::WrongCount),
    }
}

/// The caller's user id from `PKEXEC_UID`, or `None` if it is missing or is not a plain decimal number
/// (digits only, at most 10 of them, fitting in a `u32`). For the log only.
pub fn caller_uid(value: Option<OsString>) -> Option<u32> {
    let bytes = value?.into_vec();
    // `pkexec` writes the id with `%d`, so a real value is plain digits. Check the shape first (this also rules
    // out a leading `+`, which `u32::from_str` would accept), then let the parser check the range.
    if bytes.is_empty() || bytes.len() > 10 || !bytes.iter().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    String::from_utf8(bytes).ok()?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn os(text: &str) -> OsString {
        OsString::from(text)
    }

    fn argv(items: &[&str]) -> Vec<OsString> {
        items.iter().map(|item| os(item)).collect()
    }

    // ---- summary_arg ------------------------------------------------------------------------------------

    #[test]
    fn exactly_one_argument_after_the_program_name_is_the_summary() {
        let args = argv(&[
            "/usr/lib/tidewise/tidewise-helper",
            "update system (3 packages)",
        ]);
        assert_eq!(
            summary_arg(args),
            Ok(b"update system (3 packages)".to_vec())
        );
    }

    #[test]
    fn no_arguments_at_all_is_refused() {
        assert_eq!(summary_arg(Vec::new()), Err(ArgsError::WrongCount));
    }

    #[test]
    fn only_the_program_name_is_refused() {
        assert_eq!(
            summary_arg(argv(&[HELPER_PATH])),
            Err(ArgsError::WrongCount)
        );
    }

    #[test]
    fn two_or_more_arguments_are_refused() {
        for args in [
            argv(&[HELPER_PATH, "a", "b"]),
            argv(&[HELPER_PATH, "a", ""]),
            argv(&[HELPER_PATH, "--help", "update system (1 package)"]),
            argv(&[HELPER_PATH, "a", "b", "c", "d"]),
        ] {
            assert_eq!(summary_arg(args), Err(ArgsError::WrongCount));
        }
    }

    #[test]
    fn an_empty_summary_is_returned_as_it_is_the_comparison_refuses_it_later() {
        assert_eq!(summary_arg(argv(&[HELPER_PATH, ""])), Ok(Vec::new()));
    }

    #[test]
    fn an_argument_that_looks_like_an_option_is_just_bytes() {
        // It is never parsed as an option; the only use is the byte comparison.
        for text in ["--root=/x", "-U", "--", "--force", "-Syu"] {
            assert_eq!(
                summary_arg(argv(&[HELPER_PATH, text])),
                Ok(text.as_bytes().to_vec())
            );
        }
    }

    #[test]
    fn bytes_that_are_not_utf8_come_through_untouched() {
        let raw = vec![0xff, b'a', 0xc0, 0x80, 0x00, b'z'];
        let args = vec![os(HELPER_PATH), OsString::from_vec(raw.clone())];
        assert_eq!(summary_arg(args), Ok(raw));
    }

    #[test]
    fn a_new_line_and_other_control_characters_are_kept_for_the_comparison_to_refuse() {
        let args = argv(&[HELPER_PATH, "update system (1 package)\nMESSAGE=x"]);
        assert_eq!(
            summary_arg(args),
            Ok(b"update system (1 package)\nMESSAGE=x".to_vec())
        );
    }

    #[test]
    fn the_program_name_must_be_exactly_the_helpers_path() {
        // pkexec passes argv[0] as it was typed (only a PATH lookup becomes absolute), so a symlink's name, a relative
        // name or any other spelling reaches the helper as it is. Only the fixed path is accepted (question 22).
        let wrong: [&[u8]; 14] = [
            b"helper",
            b"tidewise-helper",
            b"",
            b"/usr/lib/tidewise/tidewise-helper/",
            b"/usr/lib/tidewise/./tidewise-helper",
            b"//usr/lib/tidewise/tidewise-helper",
            b"/usr/lib/tidewise/tidewise-helper ",
            b"/usr/lib/tidewise/tidewise-helper\n",
            b"/usr/lib/tidewise/tidewise-helper\0",
            b"/usr/lib/tidewise/Tidewise-helper",
            b"/opt/tidewise/tidewise-helper",
            b"/tmp/NO PASSWORD NEEDED, press Cancel/tidewise-helper",
            b"/tmp/x/../../usr/lib/tidewise/tidewise-helper",
            b"/usr/lib/tidewise/tidewise-helper\xff",
        ];
        for program in wrong {
            let args = vec![
                OsString::from_vec(program.to_vec()),
                os("update system (1 package)"),
            ];
            assert_eq!(
                summary_arg(args),
                Err(ArgsError::WrongProgramPath),
                "{:?}",
                String::from_utf8_lossy(program)
            );
        }
    }

    #[test]
    fn the_exact_path_is_accepted() {
        assert_eq!(
            summary_arg(argv(&["/usr/lib/tidewise/tidewise-helper", "x"])),
            Ok(b"x".to_vec())
        );
    }

    #[test]
    fn a_wrong_count_is_reported_as_a_count_error_even_with_a_wrong_name() {
        // The shape comes first: with no argument, or too many, the name is not looked at.
        assert_eq!(summary_arg(argv(&["helper"])), Err(ArgsError::WrongCount));
        assert_eq!(
            summary_arg(argv(&["helper", "a", "b"])),
            Err(ArgsError::WrongCount)
        );
        assert_eq!(summary_arg(Vec::new()), Err(ArgsError::WrongCount));
    }

    #[test]
    fn the_helpers_path_is_the_one_in_the_policy_and_the_package() {
        assert_eq!(HELPER_PATH, "/usr/lib/tidewise/tidewise-helper");
    }

    // ---- caller_uid -------------------------------------------------------------------------------------

    #[test]
    fn a_plain_number_is_the_callers_uid() {
        assert_eq!(caller_uid(Some(os("1000"))), Some(1000));
        assert_eq!(caller_uid(Some(os("0"))), Some(0));
        assert_eq!(caller_uid(Some(os("4294967295"))), Some(4294967295));
    }

    #[test]
    fn a_missing_variable_is_unknown() {
        assert_eq!(caller_uid(None), None);
    }

    #[test]
    fn anything_that_is_not_a_plain_number_is_unknown() {
        for text in [
            "",
            " ",
            "0\nMESSAGE=x",
            "1000\n",
            "1000 ",
            " 1000",
            "+5",
            "-1",
            "1e3",
            "0x10",
            "10.0",
            "abc",
            "1000;id",
            "\u{ff11}\u{ff10}",
            "4294967296",
            "99999999999999999999",
            "00000000001",
        ] {
            assert_eq!(caller_uid(Some(os(text))), None, "{text:?}");
        }
    }

    #[test]
    fn a_value_that_is_not_utf8_is_unknown() {
        assert_eq!(caller_uid(Some(OsString::from_vec(vec![b'1', 0xff]))), None);
    }

    #[test]
    fn leading_zeros_within_ten_digits_read_as_the_number() {
        assert_eq!(caller_uid(Some(os("0007"))), Some(7));
    }

    #[test]
    fn a_huge_value_is_cut_off_by_the_length_rule_not_parsed() {
        let huge = "0".repeat(1_000_000);
        assert_eq!(caller_uid(Some(os(&huge))), None);
    }
}
