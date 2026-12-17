# Errors measured

| Case | Call | Error |
|---|---|---|
| Name already in `info/` | `openat` with `O_EXCL` | `EEXIST` |
| Name already in `files/` | `renameat2(RENAME_NOREPLACE)` | `EEXIST` |
| Root-owned top folder, make `.Trash-<uid>` | `mkdirat` | `EACCES` |
| Read-only mount | `openat` (create), `renameat2` | `EROFS` |
| Another file system, or another btrfs subvolume | `renameat2` | `EXDEV` |
| ext4 disk detached during a scan | `statx` | `EIO` (190) |
| NTFS disk detached during a scan | `statx`, folder listing | `EIO` (31 and 1) |
| vfat disk detached during a scan | `statx` | `ENOENT` (48) |
| Any of the three, after the detach | paths under the old mount point | `ENOENT` |
