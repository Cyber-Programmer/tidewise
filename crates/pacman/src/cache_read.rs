//! Looks at a package cache folder (WBS 8.1, decision 0022). Read-only, never follows a link.

/// What an entry is, as `lstat` sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    File,
    Folder,
    Link,
    /// A socket, a pipe, a device, or a name that is not UTF-8.
    Other,
}
