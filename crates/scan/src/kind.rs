//! What a file is, from the end of its name. The one table of extensions: browsing words and Largest files both use it.
//! It never looks inside a file. No panics: no indexing, no `unwrap` outside the tests.

/// A kind of file by extension.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FileKind {
    Video,
    Audio,
    Picture,
    Document,
    Archive,
    DiskImage,
    /// No extension, one that is not text, or one not in the table.
    Other,
}

/// The kind of the file called `name` (bytes: a name need not be text). The extension is compared without regard to
/// case. A name that only starts with a dot (".hidden") has no extension.
pub fn kind_of(name: &[u8]) -> FileKind {
    let Some(dot) = name.iter().rposition(|&byte| byte == b'.') else {
        return FileKind::Other;
    };
    let Some(extension) = name
        .get(dot + 1..)
        .filter(|rest| !rest.is_empty() && dot > 0)
    else {
        return FileKind::Other;
    };
    let Ok(extension) = std::str::from_utf8(extension) else {
        return FileKind::Other;
    };
    match extension.to_ascii_lowercase().as_str() {
        "mp4" | "mkv" | "avi" | "mov" | "webm" | "wmv" | "flv" | "m4v" | "mpg" | "mpeg" => {
            FileKind::Video
        }
        "mp3" | "flac" | "wav" | "ogg" | "opus" | "m4a" | "aac" | "wma" => FileKind::Audio,
        "jpg" | "jpeg" | "png" | "gif" | "webp" | "bmp" | "svg" | "heic" | "tif" | "tiff"
        | "raw" => FileKind::Picture,
        "pdf" | "doc" | "docx" | "odt" | "txt" | "md" | "rtf" | "epub" | "ppt" | "pptx" | "odp"
        | "xls" | "xlsx" | "ods" | "csv" => FileKind::Document,
        "zip" | "tar" | "gz" | "bz2" | "xz" | "zst" | "7z" | "rar" | "tgz" => FileKind::Archive,
        "iso" | "img" | "qcow2" | "vdi" | "vmdk" => FileKind::DiskImage,
        _ => FileKind::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_kind_comes_from_the_extension_in_any_case() {
        assert_eq!(kind_of(b"a.MKV"), FileKind::Video);
        assert_eq!(kind_of(b"a.flac"), FileKind::Audio);
        assert_eq!(kind_of(b"a.jpeg"), FileKind::Picture);
        assert_eq!(kind_of(b"a.pdf"), FileKind::Document);
        assert_eq!(kind_of(b"a.tar.zst"), FileKind::Archive);
        assert_eq!(kind_of(b"a.qcow2"), FileKind::DiskImage);
    }

    #[test]
    fn a_name_without_a_usable_extension_is_other() {
        for name in [&b"README"[..], b".mp4", b"a.", b"a.xyz", b"bad.\xff", b""] {
            assert_eq!(kind_of(name), FileKind::Other, "{name:?}");
        }
        assert_eq!(kind_of(b"bad\xff.mp4"), FileKind::Video);
    }
}
