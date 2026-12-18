//! Text that comes from outside (a file name, a drive label) and is shown on screen. The one place that says which
//! characters are not shown as they are.
//! Library code must not panic, so no indexing or `unwrap` outside the tests.

/// Zero-width and direction marks: they change how a name reads without being seen.
pub fn is_format_mark(character: char) -> bool {
    matches!(character, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}')
}
