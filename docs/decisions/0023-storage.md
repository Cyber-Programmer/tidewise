# 0023 — Storage: scanning, browsing, Move to Trash

- Status: **Accepted** (18 Dec 2026)
- Decided by: Bahauddin Hassan (human); written down by Claude Code (draft 17 Dec 2026)
- Task: WBS 9.3 (measurements only; no product code)

## Context

v0.4.0 adds Storage. Already agreed: plain groups first, then browse folders from `/`; any mounted local drive,
USB and external included; scan on first opening, with Stop; Copy path and Move to Trash, one item at a time; the 50
largest files with age and type filters. No root, no helper changes, no permanent delete.
Phones (MTP) are out of v0.4.0.

## Measured (17 Dec 2026)

A throwaway Rust prototype (`openat`, `statx`, no link followed), not in the repo. It printed counts only.

| | Host | VM |
|---|---|---|
| Kernel | 7.3.8-arch1-1 | 7.3.9-arch1-1 |
| File systems | ext4 `/`, vfat `/boot` | ext4 `/`, USB disk images |
| Tools | dosfstools 4.2, e2fsprogs 1.47.4, ntfs-3g 2026.11.30 (`mkntfs`) | btrfs-progs 7.3, exfatprogs 1.4.5, udisks2 2.12.1, plasma-desktop 6.8.4, dolphin 26.12.0, thunar 4.20.11, gvfs 1.62.0 |

The VM's disks were image files attached as USB (libvirt 12.10.0, QEMU 11.1.4).

### 1. Whole-disk scan (host)

1. `/` and `/boot`: 2,762,200 entries, 215,503 folders, about 2.28 million files, 266,291 links, deepest level 29.
2. Time: **36.8 s** on the first run, 7.4 s on the second, 3.5 to 4 s after that. The first run was not a cold
   cache (the machine had been in use; dropping the cache needs root). A cold scan is **not measured**.
3. 577 folders could not be opened. What is in them cannot be sized without root.
4. Memory, KiB. "Held" is PSS after the scan with the result kept (the empty prototype is about 600):

| What is kept | Peak during scan | Held |
|---|---|---|
| Nothing (counting only) | 5,864 | 808 |
| Every folder, one allocation per name | 19,036 | 14,848 |
| Every folder, names in one buffer | 13,128 | 8,940 |
| Folders to level 2 (156) | 5,812 | 788 |
| Folders to level 3 (1,664) | 5,900 | 896 |
| Keys of files with several names (111,672) | 8,064 | 3,096 |

   "Every folder" is a name, a parent number and a size per folder (2.76 MB of names). The peak of every row
   includes the set that stops a hard link being counted twice (1.7 MiB of keys here).
5. Reading again what was not kept, warm cache: the biggest level-2 folder (1.87 million entries) 2.7 s, the next
   four 0.4 s or less. Below level 3 the five biggest took 0.64 s or less. Cold: **not measured**.
6. Largest files in the home folder (1,866,830 entries, 2.5 s):

| Kept | Files | Held, KiB |
|---|---|---|
| Every file of 1 MB or more | 19,048 | 4,440 |
| Every file of 10 MB or more | 2,918 | 1,236 |
| Every file of 50 MB or more | 532 | 856 |
| Top 50 for each of 6 type groups and 3 age groups | 868 | 928 |

7. The installed 0.3.0 app, idle in the VM, PSS: **32,155 KiB with `SLINT_BACKEND=winit-software`, 106,181 KiB
   with no setting** (it then used OpenGL, through llvmpipe in the VM). On real graphics hardware: **not measured**.
   The budget (≤ 40 MB) is stated for the software renderer.

### 2. Used space and what the scan counts

8. Host `/`: used 315.30 GB, counted 279.54 GB, **35.76 GB (11 %) not counted**, with 577 unreadable folders (365
   in the home folder; 323 of those belong to neither root nor the person).
9. VM `/`, the same scan as user and as root: the difference is **2,695,835,648 bytes as user and 143,360 bytes as
   root**. So on that ext4 disk nearly all of the difference is unreadable folders.
10. Reserved blocks (`f_bfree − f_bavail`: 25.57 GB on the host) are not part of "used" as computed, so they are not
    in the difference. The screen's free space should be `f_bavail` and reserved space its own line.
11. VM `/boot` cannot be opened by the person at all (49 MB). On the host it can.
12. A file with several names must be counted once: 132,124 extra names on the host's `/`.

### 3. Mounts, bind mounts, btrfs

13. `mount_kind` calls a tmpfs outside `/run`, `/dev` and `/sys` **Local** (`/tmp`). Storage needs its own rule.
14. A bind mount of a subfolder has the **same `st_dev`** and a **different `statx` mount ID**. Staying on one
    `st_dev` counted a 100 MB file twice (209.7 MB); staying on one mount ID counted it once (104.9 MB).
15. btrfs: each subvolume, nested ones and snapshots too, has its **own `st_dev`** and the **same mount ID**. None
    of them equals the major:minor in mountinfo.
16. A scan of the top of a btrfs disk holding two subvolumes, a nested one (not mounted by itself) and a snapshot:
    - staying on the mount ID entered them all and counted **262 MB where `statvfs` said 164 MB used** (the
      snapshot's shared data twice);
    - staying on `st_dev` entered none of them and counted 49 KB.
17. In a snapshot, a nested subvolume shows as an empty folder (inode 2).
18. `rename` from one subvolume to another: `EXDEV`.
19. A subvolume also mounted by itself has the same `statvfs` blocks and a different `f_fsid` (so counting free
    space once per mount source, as `free_space.rs` does, is right). Its files are also visible under the top
    mount, so scanning both mounts would count them twice (**expected, not run**).
20. A whole-disk scan of a real btrfs install (`@`, `@home` layout): **not measured**; required before v0.4.0.

### 4. Drives mounted by udisks

`udisksctl mount` worked as the user inside the desktop session, with no password. Over plain SSH it was refused.

| | vfat | exfat | ntfs3 | ext4, user's top folder | ext4, root's top folder (`mkfs` default) | btrfs, fresh |
|---|---|---|---|---|---|---|
| Top folder owner, mode | user, 755 | user, 755 | user, 777 | user, 755 | root, 755 | root, 755 |
| Links, hard links | no, no | no, no | yes, yes | yes, yes | yes, yes | yes, yes |
| `RENAME_NOREPLACE` | works | works | works | works | works | works |
| `.Trash-1000` mode | 755 | 755 | 700 | 700 | cannot be made (`EACCES`) | cannot be made (`EACCES`) |

21. `mount_kind` knows all of these types (NTFS is `ntfs3`). NTFS with the `ntfs-3g` FUSE driver: **not measured**.
22. FAT and exFAT do not store mode 700; udisks mounts them 755. Our Trash check (owner is the person, no write bit
    for group or others, `trash.rs`) accepts that. A mount with other masks: **not measured**.

### 5. Move to Trash

The prototype: create `info/<name>.trashinfo` with `O_EXCL`, then `renameat2(RENAME_NOREPLACE)` into `files/`.

23. A file, a folder and a link moved on every disk that could hold them. A link moved as a link; its target stayed.
24. Name taken in `info/`: `EEXIST`, the next name (`.2`) worked. Name taken in `files/` with no info: `EEXIST` from
    the rename, the new info removed, the next name worked.
25. Read-only mount: `EROFS` when making the info file; nothing changed.
26. From a drive to the home Trash: `EXDEV`. Without copying, an item can only go to a Trash on its own file system.
27. KDE (`kioclient`) on vfat wrote `Path=` relative to the drive's top folder, percent-encoded, a local
    `DeletionDate`, and also made `directorysizes`.
28. Dolphin listed the prototype's items from all four drives and restored a file, a folder and a link.
29. On the root-owned ext4 drive Dolphin said "The trash is not available for this item's location. Permanently
    delete it instead?" (Delete Permanently / Cancel).
30. **Tidewise 0.3.0** listed the drive items in Clean up and emptied all four drive Trashes; the link targets
    stayed.
31. Thunar had **no Trash at all without `gvfs`** (an optional dependency of thunar). With it, it listed the drive
    items and restored one.

### 6. Unplugging during a scan (virtual unplug: `virsh detach-device`, not a real stick)

| File system | Errors | Entries seen / made | Scan thread |
|---|---|---|---|
| ext4 | 190 `EIO` | 10,011 / about 40,200 | ended by itself |
| vfat (cache not cold: the remount failed) | 48 `ENOENT` | 1,884 / about 5,800 | ended by itself |
| NTFS | 32 `EIO` | 1,814 / about 2,000 | ended by itself |

32. **Nothing hung** (the watching thread never saw a second without progress). In all three the walk ended as if it
    had finished, with only part of the files. The system removed the mount by itself.
33. **Not measured:** a detach while one call is blocked on a slow device, a real USB stick or hard disk, exFAT and
    btrfs. So a hang cannot be ruled out.

### 7. Drive names, removable or built in

| Disk | `removable` | `/usb` in sysfs path | udev `ID_BUS` | udisks `HintSystem` |
|---|---|---|---|---|
| virtio system disk (VM) | 0 | no | none | not read |
| NVMe (host) | 0 | no | none | not read |
| USB, stick-like | 1 | yes | usb | false |
| USB, disk-like | **0** | yes | usb | false |

34. `removable` alone misses a USB hard disk. `ID_BUS=usb` (or the sysfs path) does not.
35. A name is available without a new dependency: the label (`ID_FS_LABEL` in `/run/udev/data/b<maj>:<min>`, or
    `/dev/disk/by-label`), and `device/model` and `device/vendor` in sysfs. The host's disk has no label.
36. SD cards, Thunderbolt, eSATA, real USB model names: **not measured**.

### 8. "Open folder" (report only)

37. `busctl --user call org.freedesktop.FileManager1 /org/freedesktop/FileManager1 org.freedesktop.FileManager1
    ShowFolders ass 1 file:///…  ""` opened the folder in Dolphin on Plasma and in Thunar on Xfce. The signature is
    `ass`. Both offer `ShowFolders`, `ShowItems`, `ShowItemProperties`.
38. Both Dolphin and Thunar ship a D-Bus service file for that name. With both installed, which one starts when
    neither is running is **not measured** as a rule (Plasma started Dolphin; on Xfce Thunar was already running).
39. No file manager installed, and `ShowItems` (highlighting a file): **not measured**.

## Options

**Staying on a file system**

| | `st_dev` | mount ID (`statx`) |
|---|---|---|
| Bind mount of a subfolder | counted twice | once |
| btrfs subvolumes not mounted by themselves | missed | entered |
| btrfs snapshot | missed | entered, shared data counted again |

**What the scan keeps**

| | Held | Browsing |
|---|---|---|
| A. Every folder | about 8 MB (names in one buffer) | at once |
| B. Top 3 levels, deeper read when opened | under 0.1 MB | a pause of up to about 1 s warm; cold unknown |
| C. A, only while Storage is open | 8 MB, then given back | at once; a new scan each visit |

With the app at about 32 MB (software renderer), A leaves nothing of the 40 MB budget, and it grows with the number
of folders.

**Largest files:** a size limit (files under it are missing from a filtered list) or a top 50 per type and age group
(exact for any filter made of those groups, about 0.1 MB).

## Decided (the human, 18 Dec 2026)

Answers to the seven questions of the draft, and what follows from them:

1. **btrfs:** accepted: folders may add up to more than the drive holds. A note says so, shown **only on btrfs
   drives**.
2. **Memory: B.** Keep three levels. Deeper folders are read when opened, with a loading state and Stop.
3. **Renderer and the 40 MB budget:** **not decided here.** The budget text stays as it is. It becomes its own task
   after the human measures real hardware (the VM's 106 MB is llvmpipe).
4. **A drive whose top folder is root's:** explain why and offer Copy path. No root, no permanent delete.
5. **Thunar without `gvfs`:** no message in Storage.
6. **A real USB stick:** the human pulls one during a scan at the VM check, before the release.
7. **Open folder:** in scope, as the **last build task**, and it can be dropped. `/usr/bin/busctl` by absolute path,
   arguments as a list, folders only, never opens a file. If it fails: Copy path.

Out of scope for v0.4.0: **phones (MTP).** On Plasma there is no mounted folder to scan.

## Proposed (now the plan for the build tasks)

1. **Stay on the mount ID.** Storage gets its own list of file systems: `mount_kind` Local **minus every tmpfs**.
   Prefer `STATX_MNT_ID_UNIQUE` where the kernel has it, because a plain mount ID can be reused after an unmount
   (it exists since Linux 6.8, `man 2 statx`; that kernel 7.3 answers it here is **not measured**).
2. **What a drive is, and what is counted once.** Mounts with the **same source** are one drive: shown once, with one
   used and free figure (`statvfs` of one of them, as `free_space.rs` already counts once per source, item 19). Its
   mounts are scanned together, and no file is counted twice:
   - `/` is always scanned at its own path, and so is the mount that holds the person's home folder.
   - When another mount of the same drive also shows those files, **that part is skipped inside the other mount**,
     not at the everyday path. Example: the btrfs top level at `/mnt/btrfs` also holds `@` and `@home`. They are
     counted at `/` and `/home`, skipped under `/mnt/btrfs`, and only the rest of the top level is counted there.
   - A bind mount of a subfolder is still skipped when the original path is scanned (item 14).
   - The same root mounted twice: keep `/` or the home mount; otherwise the shorter path, then byte order.
   - A skipped place **stays visible when browsing**, marked "Same files as <path>", and is not counted again.
   - **Not run:** this whole rule (the top level mounted as well, a subvolume mounted twice, a covering mount that
     something else hides). It is to be run in the VM with the btrfs install (item 13 below).
3. **btrfs:** enter subvolumes. The drive's used figure is `statvfs`'s. On btrfs drives only, the screen says copies
   and snapshots share space, so folders can add up to more than the drive holds.
4. **Not counted:** show `used − counted` as one line, "Couldn't be read without administrator rights, or used by
   the file system itself". No root.
5. **Keep B** (three levels) plus the largest-files heaps. A deeper folder is read when opened: a loading state and
   Stop, as for the scan. Drop the hard-link set when the scan ends.
6. **Limits:** not the app-cache ones (200,000 entries and 10 s would stop this disk early). No time limit (there is
   Stop, checked at every entry); 256 levels; a safety cap of 20 million entries and 100,000 kept folders, shown as
   "at least". The caps are suggestions, not measurements.
7. **A drive scan is complete only if** its mount **and** its block device are both still there afterwards, and
   there was no `EIO`. Any **unexpected `ENOENT` on a folder already listed** runs that check again (the vfat unplug
   gave only `ENOENT`, item 32). A drive that went away discards its result and says so. The walk runs on its own
   thread and the screen never waits on it.
8. **Move to Trash:** only within one file system, never a copy, never a delete instead. Info first with `O_EXCL`,
   then `RENAME_NOREPLACE`, `.2` on a clash, the info removed when the rename fails. Where no `.Trash-<uid>` can be
   made, or the rename gives `EXDEV`, offer Copy path only and say why.
9. **Never trash what Clean up cannot empty.** `delete.rs` refuses a folder that group or others can write to
   (`OTHERS_CAN_WRITE`, 0o022) and any entry of another user. So before a move, check the item by open handles, no
   link followed, on its own mount: if it holds a folder with a group or other write bit, an entry of someone else,
   or something unreadable, refuse and say which. NTFS (`ntfs3`) showed a **777** top folder (table in section 4), so
   this rule may refuse most folders on an NTFS drive. The modes `ntfs3` gives to **folders made by Windows**:
   **not measured**, to be read at the VM check before the rule is built.
10. **Protected, refused in code (T-35).**
    - *System disk:* only items **inside the person's home folder**.
    - *Other drives:* only the person's own items.
    - *Never, anywhere:* an item with a hidden part (a name starting with `.`) anywhere in its path; the main folders
      themselves (Documents, Downloads and the other XDG user folders); a mount point or a folder holding one; a
      Trash.
11. **External:** `ID_BUS=usb` or `removable=1`.
12. **Open folder:** the last build task, droppable. `busctl` by absolute path (a new `clippy.toml` exception),
    arguments as a list, `ShowFolders` on a folder only, never a file; Copy path when it fails.
13. **Before v0.4.0, in the VM:** a real btrfs install with `@` and `@home`, one snapshot, **and the top level mounted as
    well** (item 20 was not measured; item 2's rule is run here), and the human's unplug of one real USB stick during a scan (item 33).

## Still open

Only question 3 above (renderer and budget), as its own task after real hardware is measured.

## Amended (18 Dec 2026): Look as administrator

The human added **"Look as administrator"** to v0.4.0 as its own task (**WBS 9.7**). The helper measures folders the
person cannot read: **read-only, names and sizes only**. For that one action it **replaces** "No root, no helper
changes" in Context and in decided item 4 (a root-owned top folder still gets the explanation and Copy path; the new
action only adds a look). **No deleting as administrator**: Move to Trash and Clean up stay as the person. Adding the
action to the helper's allow-list needs the human's explicit OK in that task (golden rule 2). It is **not built in
9.1**: the scanner crate (`crates/scan`) is written so the helper can call it later (no UI types, no printing, no
panics).

## Amended (18 Dec 2026, WBS 9.4): drives, groups and the check that a drive is still there

Decided by the human while planning 9.4 (`crates/core`: `mountinfo`, `block_device`, `drives`, `scan_plan`,
`drive_groups`, `drive_check`, `drive_scan`). Where this section and "Proposed" differ, this section wins.

**Which mounts are drives (items 1 and 2)**
- Mounts that cannot be reached are dropped first: a mount that a later mount covers, at its own path or at a folder
  above it (the mount it was made on excepted), shows nothing of itself.
- A drive is a mount `mount_kind` calls Local minus every tmpfs, plus `fuseblk` when its source is a block device
  (NTFS through ntfs-3g): that one is **listed for viewing only and not measured** until the VM check. Any other unknown
  file system on a `/dev` source is not a drive; it goes into `left_out` with its type, so the screen can say why.
- Mounts are one drive when they have the same **device number of the source** when it is a block device (`/dev/mapper/x`
  and `/dev/dm-0` can be one disk; btrfs shows an anonymous `0:n` in mountinfo, so the number comes from the source),
  else the same source text.
- `/boot`, `/efi` and `/boot/efi` leave out a drive only when **all** its mounts are those. Sharing a source with `/`
  (or anything else), they are scanned with that drive.
- The drive holding `/` is "System disk". A drive of its own that holds the home folder is "Home". With no drive
  holding `/` (a live system, a container with an overlay) the list is normal and has no System disk.
- The home path is resolved once, at the start, with every link followed.
- **USB (item 11, extended after the 9.4 review):** a disk below the device is USB when udev says `ID_BUS=usb`, or
  `removable` is 1, **or its resolved sysfs path has a folder named `usb<number>`** (item 34 measured that this works).
  So a USB disk box that says `ata` is a USB drive, through an encrypted device too.

**What is counted where (item 2, replaced)**
- Order: `/`, the home mount, the shorter path, byte order.
- `/` and the home mount are **always kept** and counted at their own paths, even when home's root lies inside `/`'s
  (home is a bind mount of `/data/home`): it is scanned at `/home` and `/data/home` is left out inside `/`. Only when
  both have the very same root does `/` win.
- Another mount is "Same files as <path>" only if its root lies inside a kept mount's root **and the deepest mount
  holding that path is the kept one**. Otherwise something covers the original and the mount is scanned.
- A scanned mount leaves out, inside itself, the folders an earlier kept mount counts, again only where it really
  shows them.

**Groups (item 4, replaced)**
- A drive shows the groups whose folders are on it. **Caches, logs and Trash:** whichever of `~/.cache`, the home
  Trash, `/var/cache`, `/var/log` are on this drive. **Your files:** the rest of the home folder, on the drive that holds
  it. What is left is **Apps and system** on the drive holding `/`, **Other files on this drive** on any other drive that
  has groups (for example another person's home), and is left out when zero. A drive with none of these folders shows
  only **Files on this drive** and Not counted. Every byte is in exactly one group per drive; this also holds when
  `/var`, `/var/log` or `/var/cache` is its own partition.
- Watched folders lie inside each other; each is taken off an outer one once, and only when both were measured by the
  same scan of the same mount (a folder on a mount of its own is not in the outer total).
- A watched folder that does not exist, is a link, or is on another drive is not part of this drive's groups.
- **"At least"** is said by a group only when the scan that measured it was **stopped, hit a limit, or saw `EIO` or
  another error** (`!Scan::complete()`), decided from how the scan ended and its error counters, not from
  `Coverage::Partial`. Folders the person may not read do not cause it: "Not counted" covers them. (The brief had said
  otherwise.) The leftover says it when any scan of the drive was cut.
- **A planned mount the person may not open** (`Refused::Unreadable(PermissionDenied)`, for example `/.snapshots` while
  `/` is readable) is treated like such a folder: 0 bytes, no "at least", covered by Not counted, and still listed in the
  report with its reason. Any other refusal stays cut.
- After a Stop, the groups of a mount that finished stay exact; only what was not scanned says "at least" (the screen's
  words follow this in 9.2).
- Not counted is `used − counted`, never below zero. When more was counted than is used (btrfs snapshots share space),
  the result says how much (`counted_over_used`) instead of hiding it.

**Is the drive still there (item 7)**
- After each mount's scan the check is made **by path, with a fresh look**, never through a handle that is still open
  (a handle to a pulled drive can keep answering): the mount at the path has the ID the scan used (the unique one where
  the scan used it, a plain one can be reused) and mountinfo's, the block device behind the source is the same number,
  the kernel still knows it and every disk below it (an encrypted device can outlive its pulled disk). A vanished folder
  or file runs the check a second time. A drive with no block device is judged by its mount alone.
- **The drive is gone only when it is really gone:** its block device vanished (or a disk below it), or its **main
  mount** did: `/` for the system disk, the home mount for Home, the first planned mount for any other drive. Then
  the result is "drive gone" and every size is thrown away. If another mount of the drive vanishes while the device
  is still there, only that mount's sizes are dropped, its scan is marked cut (`MountReport::gone`) and the scan goes
  on; the leftover says "at least".
- Every handle is closed before the result is delivered, after a Stop, an error or a lost drive too, and the worker is
  joined: an open handle makes ejecting the drive fail as "busy".
- A drive that does not answer holds nothing up: the list is made with one thread per drive and one time limit
  (`within`, 2 s as the Trash has it); a running scan is asked about with `is_finished`, never waited on.

## Amended (18 Dec 2026, WBS 9.2b): browsing folders

What a person can open, and where each number and word comes from. Everything is read as the person, never root.

- **Where browsing starts.** Your files opens the home folder, Apps and system opens `/`, Files on this drive and Other
  files open the top of the drive (its first mount: for the system disk `/`, for a drive of its own the shortest
  mount point). The system disk also has "Browse everything from /". The buttons exist only on a finished scan.
- **How a folder is read** (`crates/core/src/folder_read.rs`, on its own thread, with Stop): the deepest mount that holds
  the path is opened and checked to be the listed one (`is_the_listed_mount`), the rest is opened with `openat2`
  (`BENEATH | NO_XDEV | NO_SYMLINKS | NO_MAGICLINKS`), and the folder's mount ID must be the mount's. Each entry is
  looked at with `statx` and no link is followed (a link shows where it points). The list is sent at once; folders
  without a known size are then measured by the scanner (`Ask::keep_levels = 1`, so only the folder's own children are
  kept) and sent again as sizes arrive. Every handle is closed before the last message, as in the drive scan.
- **Where a size comes from.** A folder the finished scan kept (levels 0 to 2 below a scanned mount) takes its size from
  the scan, and the screen says once "Folder sizes are from the scan at 15:40." when any size does. A child that is
  another mount of the same drive takes the size of that mount's own scan ("at least" when that scan was cut). The rest
  is measured now; the skips of the plan that lie inside the folder are passed on, so nothing is counted twice.
- **Special places** (`folder_places.rs`): Same files as <path> (a bind mount or a skipped folder: it opens that path),
  Another drive (opens that drive's own overview), Not stored on a disk (proc, sys, tmpfs and the like), Boot files on
  their own partition, a place Tidewise does not read (with its type). Locked folders say who may read them. None of
  these is measured.
- **Order and the cap.** Largest first, then name by bytes, unsized last. The screen is given at most 2,000 rows; the
  rest is a last line, "and N smaller items" with their size, or "and N more items" while some folder is still being
  measured (nothing can be called smaller yet). While folders are unmeasured and the folder is over the cap, the
  choice of the 2,000 favours folders; it is made again from the full list when the sizes are in. The reader holds at
  most 500,000 entries (`MOST_HELD`) and says so ("more than N items") when it cuts.
- **Selection.** The selected name is shared with the reader, so it stays in the list after sizes arrive (even outside
  the 2,000) and is scrolled into view; if it no longer exists the selection is cleared and the bar says so.
  Double-click and Enter open the item that was selected, found by name; when the rows changed between two clicks the
  second click only selects. Enter on a file does nothing: Tidewise does not open files.
- **Names.** Control characters, bad UTF-8 and direction or invisible marks are shown as U+FFFD (one rule in
  `shown_text.rs`). A path with control characters or bad bytes cannot be copied as text and the bar says why; hidden
  marks may be copied and the bar warns.
- **What is kept.** Only the open folder and the way back (path, selected name, scroll). Going back reads the folder
  again. Leaving Storage keeps the place; coming back reads it again.
- **A drive that goes** while a folder is read is "disconnected"; one that is gone afterwards is "removed".
- **Review of 9.2b (19 Dec 2026).** A read that met an error while the drive was still there (a listing error, a name or
  folder that could not be looked at) is `partial`: the list is what was read, the summary says "at least", a note says
  "Tidewise couldn't read everything in this folder." with Read again, and an empty partial list is never "This folder is
  empty." When the finished scan knows the folder, only the folders it does not know are measured, each by itself (the
  skips inside it left out); without a known scan it is one scan of the folder. A mount point that is not this drive's is
  decided from the mount table before any `statx` or `accessat`, because a dead network or FUSE mount can block for ever;
  every other look uses `NO_AUTOMOUNT`. The path at the top starts at the drive's base, or, when the open folder is not
  below it ("Same files as" can lead to another mount of the drive), at the mount that holds the folder. When a list
  arrives the list takes the keyboard focus; the reading card shows only after 200 ms and never takes the focus.

- Changes to earlier parts: `Ask` has `keep_levels` (default the old 3) and `DriveReport` has `skips`.

## Amended (19 Dec 2026, WBS 9.11): a scan never hangs on a dead mount

The scanner ran `statx` on every entry, mount points included (to see the mount ID), and a dead network or FUSE mount
can block that call where Stop cannot reach it.

- **A listed mount point is never looked at.** `Ask::mount_points` holds the mount points below the start, relative, as
  bytes, from the **reachable** table (a covered mount would hide an ordinary folder). A listed name that is one of them
  is counted in `other_mounts` without `statx` or `openat2`. Each open folder carries only the points still below it.
  The drive scan and folder measuring both give them. Numbers for healthy mounts are unchanged.
- **A heartbeat.** `Ask::beat` is added to before every step of the walk, and the drive scan adds to it around each look
  it makes itself. **No beat for 15 s** (`STALL_AFTER`; also after Stop was pressed): the panel says "<drive> isn't
  answering. It may be asleep, busy or disconnected. Nothing was changed." and Stop reads **Stop waiting**. A new beat
  clears it.
- **Stop waiting** leaves at once: the drive is not scanned, the late result is dropped. While that thread lives, that
  **mounting** is not scanned again ("Tidewise is still waiting for this drive."); a stick plugged in again is a new
  mounting. A drive that vanishes mid-scan goes the same way. Nothing is said about ejecting while it is silent.
- **Browsing.** Stop leaves at once; only the end of the stopped read is still listened to. A folder whose old read has
  not ended is not read again ("Tidewise is still waiting for this folder.", after 200 ms, never takes the focus), so a
  stuck folder costs one thread.
- **Closing the app** asks every thread to stop and waits for none. A thread in uninterruptible sleep on a dead device
  can keep the process alive after the window has gone; nothing in user space can end it.
- **The scan is started off the UI thread** (`start_drive_scan_with`): the home folder is resolved there.
- **Not covered:** the list of drives is read on a thread of its own, but its `resolve_home` and the `statx` of each
  drive's main mount point (`mount_ids`) are outside its 2 s limit. If one blocks, the list never arrives: the screen
  keeps "Looking for drives" at the first opening, and later lists and Scan again wait behind it.

## Amended (20 Dec 2026, WBS 9.5, 9.8, 9.10): Largest files, Open folder, memory

Three tasks on one branch, with the human's OK (it bends "one task per session"). Where this section and the text above
differ, this section wins.

**Largest files (card 6, WBS 9.5)**
- **One scan, no second one.** The walk keeps, for each of 6 type groups (Videos, Pictures, Music, Archives and disk
  images, Documents, Other) and 3 age groups, the 50 largest regular files: 18 lists, 900 files at most, so every filter
  of the screen is exact. The one table of extensions is `tidewise_scan::kind_of`, which the browsing rows use too.
- **Age** is whole days from the last change to "now", which is an argument (no clock in `scan` or `core`): under 183
  days is "under 6 months", 183 to 364 is "6 to 12 months", 365 or more is "over 1 year". A date in the future is 0 days:
  recent. The screen's "Over 6 months ago" is the last two groups, "Over 1 year ago" the last one.
- **Size** is space on disk (`blocks x 512`), the figure the walk already has. An empty file is never listed. A file with
  several names is listed **once, at the first name the walk reaches, and says it has other names**. Consequence, as
  decided: **a file whose first name was met outside home is not listed in home.**
- **A path is built only for a file that enters a list**, and a file that only ties with the smallest of a full list stays
  out. Names are bytes; sums saturate; no link followed, no mount crossed.
- **Where.** The drive that holds the home folder lists **home only**: the home mount lists the files below home (the
  start itself may be home), a mount of the same drive that lies below home lists all its files, any other mount of it
  none. Any other drive lists every mount. **If home cannot be found or opened, the list is empty with a reason ("Tidewise
  couldn't open your home folder"), never the whole drive.** The screen says which: "in your home folder", "on this drive".
- **Left out of the list, still counted in every size:** the home Trash (by its watched folder) and `.Trash-<uid>` and
  `.Trash/<uid>` at the top of each listed mount, opened with no link followed.
- **One list per drive.** The mounts' lists are merged (still 50 per group and age) and taken out of the mounts' scans;
  `DriveReport::largest` holds the one list, whether the scan was cut, and where it came from.
- **Words.** "Last changed", never "not opened" (Linux does not reliably record when a file was last opened). "4 files ·
  15 GB · in your home folder", "From the scan at 15:40.", "No files like that. Try another type or age." with Clear
  filters, "The scan didn't finish, so this list may be incomplete." (the size then says "at least"), "Largest files appear
  when the scan has finished." Sizes follow Storage's one rule (10 or more of a unit is a whole number), so the card's
  14.5 GB total reads "15 GB". The filters stay for the session; the selection (by path) is cleared by another drive or a
  new scan.
- **Layout (the human's decision).** Title, drives, tabs, filters, summary and the 50 rows are **one scroll area**, with
  the actions bar fixed below it: no scroll area inside another, no drop-down, no `ListView` (the rows are a plain `for`).
  The row, the cursor (`Cursor`: selection, scroll, keys) and the key map are browsing's own. A key move keeps the selected
  row in view counting the height above the list; a click never scrolls. At 928x480, once scrolled, at least 3 whole rows
  and the whole bar show (a layout test).
- No Trash button yet. Enter and Backspace do nothing here: files are never opened.

**Largest files, layout B (the human's decision, 22 Dec 2026, after the hand check; replaces the "Layout" item above)**
- **The filters are two drop-downs on the right of the tab row:** "Type: All" and "Changed: Any time" (the button always
  shows the choice; the open list has the full words, and a screen reader hears "Type" and "Last changed", combo box, with
  the value). Each button is as wide as its widest choice ("Changed: Over 6 months ago"), so nothing moves when the choice
  changes. When the row has no room for the tabs and both, they go on one line under the tabs, never two lines of filters
  (at 928 they fit: 784 px of column, 747 needed: tabs 241, Type 252, Changed 234, and the gaps).
- **Only the list scrolls**, in its own box, as when browsing. The drives, the tab row and the summary line stay put, the
  actions bar is fixed below the box at one height (108 px, 88 px in a window shorter than 600 px) so it does not move
  when the list is replaced by a card. The whole-page scroll area, the chips and the "Storage" title are gone. The title is
  gone from the overview too: both tabs start with the drives, then the tabs, at the same place. The screen is still a tab
  panel named "Storage" for a screen reader. The two notes about the scan are the last lines of the list.
- **Choosing a filter** keeps the selection and keeps it in view if the file is still listed; otherwise the list goes back
  to the top. A selected file that a filter hides is remembered, not shown (nothing acts on it); it is selected again when
  a filter lists it.
- **The drop-down is our own widget** (`widgets/dropdown.slint`). Slint's ComboBox (1.19.1) was read: its look is
  Fluent's (32 px, 3 px corners, its own focus border) and cannot be set to the theme; on the closed box Up and Down change
  the value without opening it and Down and Space do not open it; in the open list each Up or Down already chooses, so
  Escape cannot take it back; its list is a popup below, never upward. Ours: Tab reaches it; Enter, Space or Down opens it
  on the current choice; Up, Down, Home and End move without wrapping; Enter or Space chooses and closes; Escape closes
  with no change; the focus stays on the button throughout, so the list of files, the tabs and the window hear no key while
  a list is open (every key is taken, Tab excepted, which closes it); a click outside closes it and does nothing else (a
  clear sheet takes the click and the wheel).
- **Placement** (`dropdown::place`, tested): below the button when it fits, else above, else slid up over the button, always
  inside the window (8 px from its edge), and capped and scrolling when taller than the window. It is drawn as the page's
  last child, so it lies over the list and pushes nothing. At 928x480 the Type list (316 px) does not fit below or above
  its button and covers it; the human accepted that.
- **The numbers at 928x480** (measured in the layout test), and the human's answer (23 Dec 2026). With the 88 px bar, the 3
  rows (156 px) and what is fixed above and below, 412 px are fixed plus the tallest drive button: one-line names (60 px) fit
  with 8 px to spare, a two-line name (78 px) put the bar 10 px below the window, a three-line one (96 px) 28 px below.
  Decided: **a drive button's name wraps to two lines at most and ends with "…"** (the whole name stays in the panel and in
  the button's accessible label), and **under 520 px of window height the top padding of Storage is 16 px, not 32** (on both
  tabs, so the drives and tabs still start at the same place). Now the 68-letter name fits at 928x480 and the three-row test
  uses it.
- **The overview** lost 48 px above its drives: two unseen measuring texts stood among its parts and each was given a
  24 px gap. They now stand with the drives.

**Open folder (WBS 9.8; item 7 of the decisions, item 12 of the plan)**
- A button beside Copy path, on the browsing page and on Largest files. A selected folder that opens in place is shown
  itself; anything else (a file, a link, a locked folder, a place not on a disk, a "same files" folder) by the folder that
  holds it. A file is never the target.
- `/usr/bin/busctl --user --timeout=15 call org.freedesktop.FileManager1 /org/freedesktop/FileManager1
  org.freedesktop.FileManager1 ShowFolders ass 1 <address> ""`, by absolute path, arguments as a list, no shell, the
  environment cleared but `LC_ALL=C`, `DBUS_SESSION_BUS_ADDRESS` and `XDG_RUNTIME_DIR`, "/" as its folder, no input or
  output. The address is `file://` and the path with every byte but `A-Za-z0-9-._~/` percent-encoded, built from bytes.
- On a worker thread; the folder is checked to be a folder (a link is not one) just before. 15 s for busctl and 16 s for
  Tidewise (a file manager that is not running has to start first); while it runs the button says "Opening…" and is off.
  **The check can block on a dead mount, where killing busctl does not help:** after 16 s the message shows and the button
  comes back; while that old thread lives a new press shows the same message and starts nothing, so there is never more
  than one stuck thread.
- If it fails: "Your file manager didn't answer. You can copy the path instead." It is the first line in the bar, so a long
  name never pushes it out of sight. One `clippy.toml` exception, `open_folder_command` in `crates/app/src/open_folder.rs`.
  Threat T-39. **Not run:** a real file manager (none was started by any test); two installed, which starts (item 38).

**Memory (WBS 9.10)**
- The human measured 47,542 kB PSS after browsing into a folder of 1,668 items (release, software renderer). **Measured
  here, without a window on the desktop** (`crates/app/tests/memory_print_numbers_only.rs`: the real scan, the real folder
  reads on their threads, the model, the fill of the Slint models and Slint's software renderer drawing into a buffer after
  every step; a folder of 1,424 items; release; PSS from `smaps_rollup`):

  | Step | Default | `arena_max=1` | `trim_threshold=0` | both |
  |---|---|---|---|---|
  | Disk scanned (kB) | 20,695 | 20,508 | 20,499 | 20,298 |
  | Folder open | 22,307 | 21,860 | 21,862 | 21,674 |
  | Left the folder | 22,339 | 21,888 | 21,566 | 21,354 |
  | After 50 other (small) folders | 22,611 | 22,212 | 21,699 | 21,678 |
  | The same folder 50 more times | 23,343 | 22,944 | 22,019 | 21,962 |
  | Largest files open | 23,867 | 23,108 | 22,887 | 22,722 |

- **What this shows.** Browsing a folder of 1.4 to 1.7 thousand items costs about **1.3 to 1.6 MB**, not 10 MB. **Most of
  that stays after leaving** the folder (98 % with the defaults, 78 % with `trim_threshold=0`): even when the allocator
  is told to give memory back it returns only 0.3 MB, so it is mostly held by live things (the renderer's caches; not
  proven which), not by freed memory waiting in glibc. The screen's own list of rows is not emptied after leaving (1,424 rows stay in the Slint model);
  emptying it by hand changed nothing measurable. **Many folders in a row do not make it grow without end:** 50 more
  folders cost 0.3 MB, and the same folder opened 50 more times costs 0.7 MB (about 15 kB a time; 6 kB with
  `trim_threshold=0`), which is fragmentation. The read threads are joined: the thread count stays at 2. Largest files
  adds about 0.5 MB.
- **What it does not show.** The 47.5 MB (about 10 MB more than idle) is **not reproduced**: a window on the desktop adds
  the window system's buffers, and the real renderers load **system fonts** when a name has a character the embedded
  fonts lack (this test's platform has none: a folder of Arabic, CJK and emoji names cost 1.3 MB here). Which of these
  holds the 10 MB cannot be told without a window. **The numbers do not point to one clear cause, so no product code was
  changed.** The human measures both renderers from one build (commands in `docs/progress.md`) and then decides.
- Options if the real window shows the growth: (1) set `GLIBC_TUNABLES=glibc.malloc.arena_max=1` for the app in the
  `.desktop` file and the PKGBUILD (saves 0.4 to 0.8 MB here; no code; changes how every thread allocates); (2) empty the
  screen's row models when the page is left (about 0.1 MB, simple, safe); (3) a reader pool instead of a thread for each
  folder (no gain measured: the threads are not the cause). **My pick: none yet; (2) is harmless and can follow the
  measurement.** The renderer is not changed here.

**Scan time** (this machine, release, `this_machines_drives_print_numbers_only`, system disk, 4 runs each, alternating):
before, on `main`: 4,863, 4,679, 4,993, 4,988 ms (median 4,925); after, on this branch with Largest files on for home:
4,739, 4,936, 4,917, 5,083 ms (median 4,926). No difference beyond the noise. The earlier figure of 2,743 ms was taken on
another day, with fewer files under home; the two columns here were taken together.

## Amended (28 Dec 2026, WBS 9.6): Move to Trash, the engine

Stage A: `crates/core` only (`user_dirs`, `trash_rules`, `trash_check`, `trash_place`, `trash_move`, `trash_refusal`,
`trash_task`, the writer in `trashinfo`). No screen reaches it. Where this section and items 8 to 10 differ, this wins.

**Decided by the human**
- **Quick rules** from the path and the mount table alone, with no look at any disk. On the system disk only items
  inside home. Never, anywhere: a hidden part; a main XDG folder or a folder holding one; a mount point or a folder
  holding one; a Trash; home; `/`. The main folders come from `user-dirs.dirs` (`$XDG_CONFIG_HOME`), the usual English
  names when it is missing. `$RECYCLE.BIN` and `System Volume Information`, and anything inside them, on every drive.
- **Windows:** everything on a drive whose top folder has `Windows/System32`, in any letter case.
- **The full check** runs when the button is pressed: one walk by open handles, no link followed, no mount crossed,
  with Stop and a heartbeat. Refused with a reason: another owner; a folder group or others can write to; something
  unreadable; deeper than `delete.rs` can empty; a folder its owner cannot write to or enter (Clean up could not empty
  it); a protected folder inside, by identity. It gives the exact size on disk and the item count.
- **It also says whether a Trash can be used or made**, making nothing: an existing one passes its checks, or the mount
  is writable and the person may write to the folder it would be made in. The move checks again.
- **Identity:** compared with what the list showed (kind, last changed, size for a file); a `Stamp` at the check;
  the `Stamp`, the mount and the mount table again just before the move, and **once more after the info file is written
  and synced, directly before the rename** (a sync can take seconds on a slow stick). The parent is compared by device
  and inode only (its times change when anything arrives in it). After the rename, device and inode only (a rename
  changes the change time).
- **Trash:** the home Trash when it is on the item's mount, else `.Trash/<uid>` when `.Trash` passes the specification,
  else `.Trash-<uid>`, made with mode 700 and checked as `trash.rs` checks. If none can be made: refused.
- **Move:** info file with `O_EXCL`, then `renameat_with(NOREPLACE)`, `.2` on a clash; the new info removed when the
  rename fails. `Path=` absolute in the home Trash, relative on a drive. Never a copy, never a delete.
- **Results:** moved, stopped, changed, refused (why), failed (why), can't tell. "Another item was moved" has its own
  reason inside "can't tell", apart from a lost drive, so the screen can use different words.
- **No `directorysizes`.** Writing it safely needs a second rename over an existing file, which would be a second
  `clippy.toml` exception in `core`. It is only a cache: other file managers work out sizes themselves without it.
- One new `clippy.toml` exception: `rename_into_trash` in `crates/core/src/trash_move.rs`.

**Calls made while planning, agreed by the human**
1. A nested btrfs subvolume inside an item is refused (same mount ID, another device; `delete.rs` stops there).
2. NTFS through ntfs-3g (`fuseblk`) is refused: Clean up does not look at Trashes there.
3. A long name is cut in the Trash so that name, clash number and `.trashinfo` fit in 255 bytes; `Path=` keeps it whole.
4. Protected folders are matched by path and by identity; identity only for folders on the item's own drive, and a
   path is followed only through mounts of the system disk, the home drive and the item's drive, so a network folder
   or a sleeping drive is not touched.
5. A folder `user-dirs.dirs` does not name gets its English name; a file that is there and cannot be read refuses.
6. A home Trash that exists and fails its checks refuses; no other Trash is made on that mount.
7. A separate `/home` drive is an "other drive": the "only inside home" rule is the system disk's.
8. The deletion date is given by the caller (the app has local time); no new dependency.
9. After a rename error the item is looked at first: the info goes only when the item is seen in its place.

**Limits that stay.** Linux cannot rename by handle: between the last comparison and the rename another item can take
the name; the result then says that another item was moved (it is in the Trash and can be restored). The `Stamp` sees
changes to the item itself, not deep inside a folder. **FAT and exFAT inode numbers are made up in memory (`iunique`),**
so one can change if the kernel drops the file from its cache between the check and the move; the result is then
"changed" and nothing moves. That is safe.

**NTFS, read on 27 Dec 2026** (the human; one `ntfs3` drive mounted by udisks, `uid=1000`): the top folder 777 and the
person's; 100 folders 755 owned by root, so probably not made by Windows. Those are refused (another owner). The modes
`ntfs3` gives to **folders made by Windows are still not measured**, owed at the VM check (9.9).

### After the fresh review (28 Dec 2026)

**Changed, decided by the human** (where this differs from the text above, this wins)
- A path on the way to a protected folder, `user-dirs.dirs` or the home Trash gives one of four answers: found; not
  there (a missing name with `..` still to come, as the kernel says); elsewhere (told from the mount table without a
  look); can't tell. **In use** is every local mount that the path of the item, of home or of `/` goes through, and
  other mounts of the same drives, at the check and at the move. Network and FUSE mounts are never touched. Folders of
  an in-memory file system are passed through (udisks mounts below `/run`).
- A main folder that is not there or leads elsewhere is skipped; one that cannot be told refuses
  (`UnknownMainFolders`). A home Trash that leads elsewhere is not on the item's mount; one that cannot be told refuses
  (`BadTrash`, unreadable).
- **`user-dirs.dirs` that leads elsewhere or cannot be told refuses (`UnknownMainFolders`):** what is protected cannot
  be told. Only a missing file gives the usual English names.
- After a rename error: in the old place, failed; in `files/`, moved; in neither and `ENOENT`, changed; else can't tell,
  "in neither place" when both were looked at and "no answer" when a look failed.
- A drive lost before the rename is its own result, `DriveGone`: nothing was moved.
- A mount that shows part of a drive also has the top of a mount of the whole drive looked at for Windows: the first
  that opens, of those whose every mount above is in use or in memory.
- The Trash rule applies to the home Trash's real path. The check refuses a parent that cannot be written to, and a
  Trash on another device than the parent (`TrashOnOtherDevice`).
- `info/` is synced before the rename, best effort. The Windows check hears Stop and beats.

**Limits recorded**
- A protected folder on a network or FUSE mount, or on a drive that no path to the item, home or `/` goes through, is
  not protected, so that someone with Documents on a NAS can still move other things.
- A mount showing part of a Windows drive passes when no mount of the whole drive can be used (there is none, none
  opens, or each is behind a mount that is not in use). btrfs is usually mounted so.
- Tidewise's own files are covered only by the hidden and outside-home rules.
- A parent renamed between the last comparison and the rename: "moved", with the old `Path=`.
- The walk has no memory cap: it holds the names of each open folder and every file with several names.
- The screen (stage B) must give the home path with its links already followed.

## Amended (28 Dec 2026, WBS 9.6 stage B): Move to Trash, the screen

The third button of the actions bar (browsing and Largest files share the bar). Where this section and the engine's
section differ, this wins. The model is `StorageModel` + `TrashFlow` (`storage_trash.rs`, no Slint, no clock, no disk);
the words are `storage_trash_words.rs`; the threads are `storage_window/trash.rs`.

**Decided by the human (plan of 28 Dec 2026, with eight changes)**
- **One at a time, never two.** A press while anything runs starts nothing. A press on the question's Move to Trash in
  its first 400 ms is ignored (time passed in), and a second press finds the move already running.
- **The selection must stay the item's:** selecting another item, opening another folder or changing the tab cancels a
  check, and no question opens for an item that is no longer selected. A new list with the same item selected does not
  cancel.
- **Nothing that touches a disk runs on the UI thread:** `resolve_home`, the mount table, the main folders and the
  request are built on the check's own thread (`trash_start`), as the scan does it.
- **The kept scan is corrected, not scanned again** (`trash_report`): the folders that held the item get smaller, those on
  the way to the Trash bigger, "Your files" down and "Caches, logs and Trash" up by the same amount for the home Trash,
  Largest files lose the item and what is below it. A kept folder that moved goes, with the kept folders below it, and
  the `Folder::parent` indexes are made again.
- **Where it shows:** Checking, Moving and Done in the actions bar; the question and every other result as a card in the
  one overlay, which covers the window (the sidebar too).
- Refused after the confirm: "“x” wasn't moved" and the same sentence as for the missing button. Checked → Changed is
  card 7's; Checked → DriveGone the DriveGone words. A task that ends with no answer: for a check, "Tidewise couldn't
  check this, so it leaves it alone."; for a move, the NoAnswer words.
- Words made true: OutsideHome, Root and HoldsHome say "This is outside your home folder, so Tidewise doesn't move it. To
  remove an app, use Apps." (replaces card 8's first sentence); OwnerCannotWrite for the item itself says "This folder is
  read-only…"; NotYours and OwnerCannotWrite tell the item from what is inside by comparing `Refusal::path` with the item;
  Trash says "The Trash is here…"; Unreadable "Tidewise couldn't look at all of this…"; MountPoint "A drive is connected
  here."; a read-only file system (also `ReadOnlyFilesystem`) says "The drive can only be read, not changed."

**Decided in the build (for the human to confirm)**
- **The reason and the last press's message come first in the bar,** above the name, like the Open folder message: a
  200-character name would push them out of sight in a bar of fixed height (the layout tests showed it). Card 8 has the
  reason below the path.
- **The sidebar and the screen are hidden while the overlay shows** (as for the close dialog), so Tab and the keys cannot
  reach them; the page behind is blank, not dimmed.
- **`Checked::other_names`:** true when the walk met fewer names of a file than its link count (a name outside the item).
  A file says "This file has other names on the drive, so emptying the Trash won't free its space."; a folder with such a
  file inside says "Some files inside have other names…"; the Done bar does not promise the space either.
- **Look again** reads the open folder again. On Largest files there is no open folder, so the card's button says **Close**
  there (the human's decision, 28 Dec 2026, after the review).
- **A press on a drive with an old thread** (stopped, cancelled or given up on, not yet ended) starts nothing and says
  "Tidewise is still waiting for this drive."; this also holds for a plain Cancel until the thread ends (milliseconds).
- **After a move nothing is selected** and the open folder is read again; the Done bar stays until something is selected
  or the folder or tab changes.
- A path on a mount whose scan did not run is corrected nowhere: the mount further out never lends it its folders
  (`folder_known::holding` still does, for browsing; unchanged).

**After the third review pass (28 Dec 2026):** the close dialog cancels an open question; the question's 400 ms start
again whenever its card is made anew; Close on a stalled move also asks it to stop; a move that was left or given up on
and ends as Moved still corrects the kept scan and Largest files and tells Clean up (nothing shown, no selection touched);
after a move only the moved item's selection is cleared and the open folder is read again only if it is the item's; a move
whose thread never started says so; the tasks are looked at once a second when every one is only waited for.

**Limits that stay**
- The report's `watched` sizes (the ones the groups were made from) are not corrected; only the groups, the kept folders
  and the mount's total are.
- A held Enter or Space repeats on Cancel, which only closes the question.
- Not run here (owed at 9.9): the whole flow in a window with a real Trash, on a real stick, with a pulled drive.

## Consequences

- Threat model: rows T-32 to T-38 added as **proposed**; T-34 to T-38 now follow items 2 and 7 to 10. T-39 (Open folder)
  and T-40 (Largest files) added as **proposed** in 9.5 and 9.8.
- `walk.rs` and `mountinfo.rs` cannot be reused as they are: the walk reads by path and stops on `st_dev`.
- Open folder adds a program start, so it needs its own threat row and clippy exception when it is built.
- Fixtures: `tests/fixtures/storage/`.
