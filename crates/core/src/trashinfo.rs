//! A `.trashinfo` file of the freedesktop Trash specification 1.0 (decisions 0022 and 0023). Pure: the caller reads
//! and writes it.
//! Library code must not panic, so no indexing or `unwrap` outside the tests.

use std::ffi::{OsStr, OsString};
use std::fmt::Write;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Component, Path, PathBuf};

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

/// The text of the `.trashinfo` file for an item that was at `path`. Every byte of the path but the plainly safe ones
/// is percent-encoded, so no name can add a line of its own.
pub fn write_trashinfo(path: &Path, when: Deleted) -> Vec<u8> {
    let mut text = String::from("[Trash Info]\nPath=");
    for &byte in path.as_os_str().as_bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~/".contains(&byte) {
            text.push(char::from(byte));
        } else {
            // Writing to a String cannot fail.
            let _ = write!(text, "%{byte:02X}");
        }
    }
    let Deleted {
        year,
        month,
        day,
        hour,
        minute,
        second,
    } = when;
    let _ = write!(
        text,
        "\nDeletionDate={year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}\n"
    );
    text.into_bytes()
}

/// The longest name a file system here takes, in bytes.
const NAME_MAX: usize = 255;

/// The name an item gets in a Trash: its own for `number` 1, else with `.<number>`, cut so that the info file's name
/// (`.trashinfo` after it) still fits. Restoring gives back the full name, which the info file keeps.
pub fn trash_name(name: &OsStr, number: u32) -> OsString {
    let suffix = if number > 1 {
        format!(".{number}")
    } else {
        String::new()
    };
    let room = NAME_MAX.saturating_sub(".trashinfo".len() + suffix.len());
    let bytes = name.as_bytes();
    let mut end = bytes.len().min(room);
    // Not in the middle of a character: at most 3 bytes belong to the one before.
    for _ in 0..3 {
        if bytes.get(end).is_some_and(|byte| byte & 0xC0 == 0x80) {
            end = end.saturating_sub(1);
        }
    }
    let mut cut = bytes.get(..end).unwrap_or(bytes).to_vec();
    cut.extend_from_slice(suffix.as_bytes());
    OsString::from_vec(cut)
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

    #[test]
    fn what_is_written_reads_back_byte_for_byte() {
        let odd = OsStr::from_bytes(b"/home/u/a b/100%\n#?\xff\xc3\xa9 [Trash Info]");
        for path in [Path::new(odd), Path::new("photos/x y"), Path::new("/a")] {
            let when = date(2026, 12, 28, 9, 5, 0).unwrap();
            let text = write_trashinfo(path, when);
            let info = parse_trashinfo(&text).unwrap();
            assert_eq!(info.path, path);
            assert_eq!(info.deleted, Some(when));
        }
    }

    #[test]
    fn the_file_is_the_specifications_and_escapes_all_but_the_plainly_safe() {
        let text = write_trashinfo(
            Path::new("/h/a b~-._%\n"),
            date(2026, 1, 2, 3, 4, 5).unwrap(),
        );
        assert_eq!(
            text,
            b"[Trash Info]\nPath=/h/a%20b~-._%25%0A\nDeletionDate=2026-01-02T03:04:05\n"
        );
    }

    #[test]
    fn a_name_gets_the_clash_number_after_it() {
        assert_eq!(trash_name(OsStr::new("a.txt"), 1), "a.txt");
        assert_eq!(trash_name(OsStr::new("a.txt"), 2), "a.txt.2");
        assert_eq!(trash_name(OsStr::new("a.txt"), 17), "a.txt.17");
    }

    #[test]
    fn a_long_name_is_cut_so_that_number_and_suffix_fit() {
        let long = "x".repeat(255);
        for number in [1, 2, 10, 1000] {
            let name = trash_name(OsStr::new(&long), number);
            assert_eq!(name.len() + ".trashinfo".len(), 255, "{number}");
            if number > 1 {
                assert!(name.as_bytes().ends_with(format!(".{number}").as_bytes()));
            }
        }
        // 245 bytes still fit as they are.
        let fits = "y".repeat(245);
        assert_eq!(trash_name(OsStr::new(&fits), 1), fits.as_str());
        assert_eq!(trash_name(OsStr::new(&fits), 2).len(), 245);
    }

    #[test]
    fn a_long_name_is_cut_between_characters() {
        // 3 bytes each.
        let long = "\u{20ac}".repeat(85);
        let name = trash_name(OsStr::new(&long), 1);
        assert_eq!(name.to_str(), Some("\u{20ac}".repeat(81).as_str()));
        // Bytes that are no characters are cut all the same.
        let bytes = [0x80_u8; 255];
        assert!(trash_name(OsStr::from_bytes(&bytes), 1).len() <= 245);
    }
}
