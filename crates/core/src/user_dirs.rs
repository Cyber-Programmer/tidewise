//! `user-dirs.dirs`, the person's main folders (WBS 9.6, decision 0023): Move to Trash never takes one. Pure: the
//! caller reads the file.
//! Library code must not panic, so no indexing or `unwrap` outside the tests.

use std::path::{Path, PathBuf};

/// The folders that are protected: every one the file names, and the usual English name for each folder it does not.
/// `None` is a missing file.
pub fn main_folders(_text: Option<&[u8]>, _home: &Path) -> Vec<PathBuf> {
    Vec::new()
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
