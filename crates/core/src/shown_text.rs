//! Text that comes from outside (a file name, a drive label) and is shown on screen. The one place that says which
//! characters are not shown as they are.
//! Library code must not panic, so no indexing or `unwrap` outside the tests.

/// Zero-width and direction marks: they change how a name reads without being seen.
pub fn is_format_mark(character: char) -> bool {
    matches!(
        character,
        '\u{00AD}'
            | '\u{061C}'
            | '\u{180E}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{206F}'
            | '\u{FEFF}'
            | '\u{E0001}'
            | '\u{E0020}'..='\u{E007F}'
    )
}

/// A name or path made safe to show, and what can be said about copying it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shown {
    /// What is drawn: control characters, bytes that are not text and hidden format characters are each one U+FFFD.
    pub text: String,
    /// The exact text when it is valid UTF-8 with no control character: the only thing Copy path may copy.
    pub copy: Option<String>,
    /// It holds a direction mark or another invisible format character. It may still be copied (the person is told).
    pub hidden: bool,
}

/// Makes the bytes of a name or a path safe to show.
pub fn show(bytes: &[u8]) -> Shown {
    let (text, whole) = match std::str::from_utf8(bytes) {
        Ok(text) => (text.to_string(), true),
        Err(_) => (String::from_utf8_lossy(bytes).into_owned(), false),
    };
    let (mut control, mut hidden) = (false, false);
    let shown: String = text
        .chars()
        .map(|character| {
            if character.is_control() {
                control = true;
                '\u{FFFD}'
            } else if is_format_mark(character) {
                hidden = true;
                '\u{FFFD}'
            } else {
                character
            }
        })
        .collect();
    Shown {
        copy: (whole && !control).then_some(text),
        text: shown,
        hidden,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plain_name_is_shown_and_copied_as_it_is() {
        let shown = show("Recording 2026 é.mp4".as_bytes());
        assert_eq!(shown.text, "Recording 2026 é.mp4");
        assert_eq!(shown.copy.as_deref(), Some("Recording 2026 é.mp4"));
        assert!(!shown.hidden);
    }

    #[test]
    fn control_characters_are_replaced_and_cannot_be_copied() {
        let shown = show(b"a\nb\x1b[31m\tc");
        assert_eq!(shown.text, "a\u{FFFD}b\u{FFFD}[31m\u{FFFD}c");
        assert_eq!(shown.copy, None);
        assert!(!shown.hidden);
    }

    #[test]
    fn bytes_that_are_not_text_are_replaced_one_for_one_and_cannot_be_copied() {
        let shown = show(b"x\xff\xfey");
        assert_eq!(shown.text, "x\u{FFFD}\u{FFFD}y");
        assert_eq!(shown.copy, None);
        // A cut multi-byte character is one bad sequence per byte too, never a panic.
        assert_eq!(show(&"é".as_bytes()[..1]).text, "\u{FFFD}");
    }

    #[test]
    fn direction_marks_and_invisible_characters_are_shown_as_replacements_but_may_be_copied() {
        for mark in [
            '\u{202E}',
            '\u{200B}',
            '\u{FEFF}',
            '\u{2066}',
            '\u{00AD}',
            '\u{061C}',
            '\u{2060}',
            '\u{206A}',
            '\u{E0041}',
        ] {
            let name = format!("report{mark}fdp.exe");
            let shown = show(name.as_bytes());
            assert_eq!(shown.text, "report\u{FFFD}fdp.exe", "{mark:?}");
            assert_eq!(shown.copy.as_deref(), Some(name.as_str()), "{mark:?}");
            assert!(shown.hidden, "{mark:?}");
        }
    }

    #[test]
    fn a_name_with_both_problems_cannot_be_copied_and_still_says_hidden() {
        let shown = show("a\u{202E}b\nc".as_bytes());
        assert_eq!(shown.text, "a\u{FFFD}b\u{FFFD}c");
        assert_eq!(shown.copy, None);
        assert!(shown.hidden);
    }

    #[test]
    fn a_path_keeps_its_slashes() {
        let shown = show(b"/home/you/Videos");
        assert_eq!(shown.text, "/home/you/Videos");
        assert_eq!(shown.copy.as_deref(), Some("/home/you/Videos"));
    }
}
