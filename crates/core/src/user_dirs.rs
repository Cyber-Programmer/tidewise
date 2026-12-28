//! `user-dirs.dirs`, the person's main folders (WBS 9.6, decision 0023): Move to Trash never takes one. Pure: the
//! caller reads the file.
//! Library code must not panic, so no indexing or `unwrap` outside the tests.

use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::path::{Component, Path, PathBuf};

/// The folders xdg-user-dirs makes, with the names it gives them where nothing was translated.
const USUAL: [(&str, &str); 9] = [
    ("DESKTOP", "Desktop"),
    ("DOWNLOAD", "Downloads"),
    ("TEMPLATES", "Templates"),
    ("PUBLICSHARE", "Public"),
    ("DOCUMENTS", "Documents"),
    ("MUSIC", "Music"),
    ("PICTURES", "Pictures"),
    ("VIDEOS", "Videos"),
    ("PROJECTS", "Projects"),
];

/// The folders that are protected: every one the file names, and the usual English name for each folder it does not.
/// `None` is a missing file.
pub fn main_folders(text: Option<&[u8]>, home: &Path) -> Vec<PathBuf> {
    let mut named: Vec<&[u8]> = Vec::new();
    let mut folders = Vec::new();
    for line in text.unwrap_or_default().split(|&byte| byte == b'\n') {
        if let Some((name, folder)) = entry(line, home) {
            named.push(name);
            folders.push(folder);
        }
    }
    for (name, usual) in USUAL {
        if !named.contains(&name.as_bytes()) {
            folders.push(home.join(usual));
        }
    }
    folders
}

/// One `XDG_<name>_DIR="$HOME/..."` or `XDG_<name>_DIR="/..."` line, the only two forms the format has. A value is
/// shell-escaped inside its quotes.
fn entry<'a>(line: &'a [u8], home: &Path) -> Option<(&'a [u8], PathBuf)> {
    let line = line.trim_ascii();
    let equals = line.iter().position(|&byte| byte == b'=')?;
    let (key, value) = line.split_at_checked(equals)?;
    let name = key
        .trim_ascii()
        .strip_prefix(b"XDG_")?
        .strip_suffix(b"_DIR")?;
    let value = value.strip_prefix(b"=")?.trim_ascii().strip_prefix(b"\"")?;
    let (relative, value) = match value.strip_prefix(b"$HOME") {
        Some(rest) if matches!(rest.first(), Some(b'/' | b'"')) => (true, rest),
        Some(_) => return None,
        None if value.first() == Some(&b'/') => (false, value),
        None => return None,
    };
    let bytes = unquoted(value)?;
    if bytes.contains(&0) {
        return None;
    }
    let path = PathBuf::from(OsString::from_vec(bytes));
    if path.components().any(|part| part == Component::ParentDir) {
        return None;
    }
    let path = if relative {
        home.join(path.strip_prefix("/").unwrap_or(&path))
    } else {
        path
    };
    // Rebuilt from its parts, so that a trailing `/` goes.
    Some((name, path.components().collect()))
}

/// Up to the closing quote, with every `\x` standing for `x`. `None` when there is no closing quote.
fn unquoted(value: &[u8]) -> Option<Vec<u8>> {
    let mut bytes = Vec::with_capacity(value.len());
    let mut rest = value.iter().copied();
    loop {
        match rest.next()? {
            b'"' => return Some(bytes),
            b'\\' => bytes.push(rest.next()?),
            byte => bytes.push(byte),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STOCK: &[u8] = include_bytes!("../../../tests/fixtures/storage/user-dirs-stock.dirs");
    const TRANSLATED: &[u8] =
        include_bytes!("../../../tests/fixtures/storage/user-dirs-translated.dirs");
    const BROKEN: &[u8] = include_bytes!("../../../tests/fixtures/storage/user-dirs-broken.dirs");

    const ENGLISH: [&str; 9] = [
        "/h/Desktop",
        "/h/Documents",
        "/h/Downloads",
        "/h/Music",
        "/h/Pictures",
        "/h/Projects",
        "/h/Public",
        "/h/Templates",
        "/h/Videos",
    ];

    fn folders(text: Option<&[u8]>) -> Vec<String> {
        let mut found: Vec<String> = main_folders(text, Path::new("/h"))
            .iter()
            .map(|path| path.to_str().unwrap().to_string())
            .collect();
        found.sort();
        found
    }

    #[test]
    fn a_missing_file_gives_the_english_names() {
        assert_eq!(folders(None), ENGLISH);
    }

    #[test]
    fn the_stock_file_names_the_english_folders() {
        assert_eq!(folders(Some(STOCK)), ENGLISH);
    }

    #[test]
    fn translated_moved_and_escaped_folders_are_read() {
        assert_eq!(
            folders(Some(TRANSLATED)),
            [
                "/h",
                "/h/My \"Best\" Papers",
                // Not named in the file: the English names.
                "/h/Projects",
                "/h/Public",
                "/h/Schreibtisch",
                "/h/Templates",
                "/h/Téléchargements",
                "/h/a$b\\c",
                "/mnt/data/Music",
            ]
        );
    }

    #[test]
    fn a_broken_line_leaves_the_english_name() {
        assert_eq!(folders(Some(BROKEN)), ENGLISH);
    }

    #[test]
    fn a_folder_named_twice_protects_both() {
        let text = b"XDG_MUSIC_DIR=\"$HOME/one\"\nXDG_MUSIC_DIR=\"$HOME/two\"\n";
        let found = folders(Some(text));
        assert!(found.contains(&"/h/one".to_string()) && found.contains(&"/h/two".to_string()));
        assert!(!found.contains(&"/h/Music".to_string()));
    }

    #[test]
    fn a_nul_is_never_part_of_a_folder() {
        let text = b"XDG_MUSIC_DIR=\"$HOME/a\0b\"\n";
        assert_eq!(folders(Some(text)), ENGLISH);
    }
}
