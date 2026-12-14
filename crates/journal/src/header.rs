//! What `journalctl --file <f> --header` printed: the times of the first and last entry, from the hex in parentheses
//! (microseconds since 1970), so the time zone never matters. Pure.

/// The first and last entry's times.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header {
    pub head_us: u64,
    pub tail_us: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeaderError {
    /// A line that should be there is not: the output is not what this code was written against.
    MissingHead,
    MissingTail,
    /// A time line that is there twice or does not end in `(hex)`.
    Unrecognised,
    /// The file holds no entry.
    Empty,
    /// The last entry is older than the first: a clock that jumped.
    Backwards,
}

/// Reads the two time lines. Refused whenever one is missing or looks different.
pub fn parse_header(text: &str) -> Result<Header, HeaderError> {
    let head_us = time(text, "Head realtime timestamp: ")?.ok_or(HeaderError::MissingHead)?;
    let tail_us = time(text, "Tail realtime timestamp: ")?.ok_or(HeaderError::MissingTail)?;
    if head_us == 0 || tail_us == 0 {
        return Err(HeaderError::Empty);
    }
    if tail_us < head_us {
        return Err(HeaderError::Backwards);
    }
    Ok(Header { head_us, tail_us })
}

/// The number in parentheses at the end of the one line that begins with `label`.
fn time(text: &str, label: &str) -> Result<Option<u64>, HeaderError> {
    let mut lines = text.lines().filter_map(|line| line.strip_prefix(label));
    let Some(line) = lines.next() else {
        return Ok(None);
    };
    if lines.next().is_some() {
        return Err(HeaderError::Unrecognised);
    }
    let hex = line
        .strip_suffix(')')
        .and_then(|line| line.rsplit_once('('))
        .map(|(_, hex)| hex)
        .filter(|hex| {
            (1..=16).contains(&hex.len()) && hex.bytes().all(|byte| byte.is_ascii_hexdigit())
        })
        .ok_or(HeaderError::Unrecognised)?;
    u64::from_str_radix(hex, 16)
        .map(Some)
        .map_err(|_| HeaderError::Unrecognised)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEADER: &str = include_str!("../../../tests/fixtures/cleaner/journal-header.txt");

    fn with(head: &str, tail: &str) -> String {
        format!("Head realtime timestamp: {head}\nTail realtime timestamp: {tail}\n")
    }

    #[test]
    fn the_real_header_gives_its_two_times() {
        assert_eq!(
            parse_header(HEADER),
            Ok(Header {
                head_us: 0x0006_60f6_d27e_96e4,
                tail_us: 0x0006_6275_097a_b6e4
            })
        );
    }

    #[test]
    fn missing_and_broken_lines_are_refused() {
        use HeaderError::{Backwards, Empty, MissingHead, MissingTail, Unrecognised};
        // Cut off in the middle of the head line's hex. (The same digits are in the file's path too.)
        let cut = &HEADER[..HEADER.find("(660f6d27e96e4").unwrap() + 6];
        for (text, why) in [
            (String::new(), MissingHead),
            ("Tail realtime timestamp: x (1)\n".to_string(), MissingHead),
            ("Head realtime timestamp: x (1)\n".to_string(), MissingTail),
            (cut.to_string(), Unrecognised),
            (with("x (1)", "x (zz)"), Unrecognised),
            (with("x (1)", "x ()"), Unrecognised),
            (with("x (1)", "x (+1)"), Unrecognised),
            (with("x (1)", "x 2"), Unrecognised),
            (with("x (1)", "x (11111111111111111)"), Unrecognised),
            (with("x (1)", "x (2) more"), Unrecognised),
            (
                with("x (1)", "x (2)\nHead realtime timestamp: x (1)"),
                Unrecognised,
            ),
            (with("n/a (0)", "n/a (0)"), Empty),
            (with("x (2)", "x (1)"), Backwards),
        ] {
            assert_eq!(parse_header(&text), Err(why), "{text:?}");
        }
    }
}
