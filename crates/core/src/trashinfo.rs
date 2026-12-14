//! A `.trashinfo` file of the freedesktop Trash specification 1.0 (decision 0022). Pure: the caller reads it.
//! Library code must not panic, so no indexing or `unwrap` outside the tests.

use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::path::{Component, PathBuf};

/// When an item was trashed, in local time, as the file writes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Deleted {
    pub year: u16,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrashInfo {
    /// Where the item was: absolute, or (in a disk's own Trash) relative to that disk's top folder.
    pub path: PathBuf,
    /// `None` if the date is missing or not in the specification's form: the item still counts.
    pub deleted: Option<Deleted>,
}

/// Why a file says nothing about where its item was.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrashInfoError {
    /// The first line is not `[Trash Info]`.
    NoHeader,
    NoPath,
    /// A `%` not followed by two hex digits.
    BadEscape,
    /// Empty, with a NUL, or with `..`.
    BadPath,
}

/// Reads one file. The first `Path` and `DeletionDate` count, as the specification says.
pub fn parse_trashinfo(text: &[u8]) -> Result<TrashInfo, TrashInfoError> {
    let mut lines = text
        .split(|&byte| byte == b'\n')
        .map(|line| line.strip_suffix(b"\r").unwrap_or(line));
    if lines.next() != Some(b"[Trash Info]") {
        return Err(TrashInfoError::NoHeader);
    }
    let (mut path, mut date) = (None, None);
    for line in lines {
        if let Some(value) = line.strip_prefix(b"Path=") {
            path.get_or_insert(value);
        } else if let Some(value) = line.strip_prefix(b"DeletionDate=") {
            date.get_or_insert(value);
        }
    }
    let path = decode(path.ok_or(TrashInfoError::NoPath)?)?;
    if path.is_empty() || path.contains(&0) {
        return Err(TrashInfoError::BadPath);
    }
    let path = PathBuf::from(OsString::from_vec(path));
    if path.components().any(|part| part == Component::ParentDir) {
        return Err(TrashInfoError::BadPath);
    }
    Ok(TrashInfo {
        path,
        deleted: date.and_then(deleted),
    })
}

/// Percent-decoding, as in a URL's path.
fn decode(value: &[u8]) -> Result<Vec<u8>, TrashInfoError> {
    let mut bytes = Vec::with_capacity(value.len());
    let mut rest = value;
    while let Some((&first, after)) = rest.split_first() {
        if first != b'%' {
            bytes.push(first);
            rest = after;
            continue;
        }
        let (digits, after) = after.split_at_checked(2).ok_or(TrashInfoError::BadEscape)?;
        let [high, low] = digits else {
            return Err(TrashInfoError::BadEscape);
        };
        let digit = |byte: u8| char::from(byte).to_digit(16);
        let (Some(high), Some(low)) = (digit(*high), digit(*low)) else {
            return Err(TrashInfoError::BadEscape);
        };
        bytes.push(u8::try_from(high * 16 + low).map_err(|_| TrashInfoError::BadEscape)?);
        rest = after;
    }
    Ok(bytes)
}

/// `YYYY-MM-DDThh:mm:ss`, nothing else.
fn deleted(value: &[u8]) -> Option<Deleted> {
    const SHAPE: &[u8] = b"0000-00-00T00:00:00";
    let fits = value.len() == SHAPE.len()
        && value.iter().zip(SHAPE).all(|(&byte, &shape)| {
            if shape == b'0' {
                byte.is_ascii_digit()
            } else {
                byte == shape
            }
        });
    if !fits {
        return None;
    }
    let number = |from: usize, to: usize| -> Option<u16> {
        std::str::from_utf8(value.get(from..to)?).ok()?.parse().ok()
    };
    let small = |from, to, lowest, highest| {
        u8::try_from(number(from, to)?)
            .ok()
            .filter(|n| (lowest..=highest).contains(n))
    };
    Some(Deleted {
        year: number(0, 4)?,
        month: small(5, 7, 1, 12)?,
        day: small(8, 10, 1, 31)?,
        hour: small(11, 13, 0, 23)?,
        minute: small(14, 16, 0, 59)?,
        // 60 for a leap second.
        second: small(17, 19, 0, 60)?,
    })
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;

    use super::*;

    const SHAPE: &str = include_str!("../../../tests/fixtures/cleaner/trash-shape.txt");

    fn date(year: u16, month: u8, day: u8, hour: u8, minute: u8, second: u8) -> Option<Deleted> {
        Some(Deleted {
            year,
            month,
            day,
            hour,
            minute,
            second,
        })
    }

    #[test]
    fn the_shape_fixtures_file_is_read() {
        let text: Vec<&str> = SHAPE
            .lines()
            .skip_while(|line| *line != "--- info/notes.txt.trashinfo")
            .skip(1)
            .take_while(|line| !line.starts_with("---"))
            .collect();
        assert_eq!(
            parse_trashinfo(text.join("\n").as_bytes()),
            Ok(TrashInfo {
                path: "/home/user/Documents/notes.txt".into(),
                deleted: date(2026, 11, 20, 10, 0, 0),
            })
        );
    }

    #[test]
    fn percent_escapes_give_the_bytes_of_the_name() {
        let info = parse_trashinfo(b"[Trash Info]\nPath=a%20b/%C3%A9%ff%25\n").unwrap();
        assert_eq!(
            info.path,
            Path::new(OsStr::from_bytes(b"a b/\xc3\xa9\xff%"))
        );
        assert_eq!(info.deleted, None);
    }

    #[test]
    fn the_first_path_and_date_count_and_other_keys_are_ignored() {
        let text = b"[Trash Info]\r\nOther=1\nPath=/a\nPath=/b\nDeletionDate=2026-01-02T03:04:05\nDeletionDate=2000-01-01T00:00:00\n";
        let info = parse_trashinfo(text).unwrap();
        assert_eq!(info.path, Path::new("/a"));
        assert_eq!(info.deleted, date(2026, 1, 2, 3, 4, 5));
    }

    #[test]
    fn a_date_that_is_no_date_leaves_the_item_without_one() {
        for bad in [
            "",
            "yesterday",
            "2026-11-20",
            "2026-11-20 10:00:00",
            "2026-13-01T00:00:00",
            "2026-00-01T00:00:00",
            "2026-01-32T00:00:00",
            "2026-01-01T24:00:00",
            "2026-01-01T00:60:00",
            "2026-01-01T00:00:61",
            "2026-1-01T00:00:00",
            "2026-01-01T00:00:00Z",
            "+026-01-01T00:00:00",
        ] {
            let text = format!("[Trash Info]\nPath=/a\nDeletionDate={bad}\n");
            assert_eq!(
                parse_trashinfo(text.as_bytes()).unwrap().deleted,
                None,
                "{bad:?}"
            );
        }
    }

    #[test]
    fn a_file_that_cannot_say_where_is_refused_with_the_reason() {
        use TrashInfoError::{BadEscape, BadPath, NoHeader, NoPath};
        for (text, why) in [
            ("", NoHeader),
            ("Path=/a\n", NoHeader),
            ("\n[Trash Info]\nPath=/a\n", NoHeader),
            ("[Trash info]\nPath=/a\n", NoHeader),
            ("[Trash Info]\n", NoPath),
            ("[Trash Info]\npath=/a\n", NoPath),
            ("[Trash Info]\nPath=\n", BadPath),
            ("[Trash Info]\nPath=/a%00b\n", BadPath),
            ("[Trash Info]\nPath=/a/../etc\n", BadPath),
            ("[Trash Info]\nPath=%2e%2e/x\n", BadPath),
            ("[Trash Info]\nPath=/a%\n", BadEscape),
            ("[Trash Info]\nPath=/a%4\n", BadEscape),
            ("[Trash Info]\nPath=/a%zz\n", BadEscape),
            ("[Trash Info]\nPath=/a%+1\n", BadEscape),
        ] {
            assert_eq!(parse_trashinfo(text.as_bytes()), Err(why), "{text:?}");
        }
    }
}
