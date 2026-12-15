# 0022 — Cleaning rules

- Status: **Accepted** (14 Dec 2026)
- Decided by: Bahauddin Hassan (human); written down by Claude Code
- Task: WBS 8.4, the research half of 8.1, 8.2, 8.6 and 8.7 (golden rules 1, 5, 6, 7, 8, 9)

## Context

M6 adds the Cleaner. It deletes things, some of them as root, so what each tool really does was measured before any
code: real pacman and journalctl in the test container (`tests/container/tests/cleaner_*.rs`), `paccache` as a dry run
on empty files, and read-only looks at one real machine. Fixtures: `tests/fixtures/cleaner/`.

## Measured

Package cache:

1. `paccache` groups files by name and architecture, orders them with `vercmp`, and marks all but the newest `-k`. It
   does **not** look at what is installed: with three newer versions cached, `-k3` picked the installed version's file
   (`paccache-scratch.txt`). `-u` only leaves out every package that is installed. `-i` leaves out named packages.
2. It counts a `.part` file as a version. With `-k1` a newer `.part` made it pick the only complete file. A folder
   named like a package is picked too. `download-*/` folders are not looked at.
3. `pacman -Sc` keeps only the files of installed versions: it removes cached newer and older versions, uninstalled
   packages, their `.sig`, **and unused sync databases**. It leaves `.part` files, files it cannot read as packages and
   `download-*/` folders, and still exits 0 (`pacman-sc.txt`).
4. While pacman downloads, `db.lck` exists and `download-XXXXXX/` (owned by `alpm`, mode 700) holds the `.part`. A
   second pacman is refused. After SIGKILL the lock, the folder and the `.part` all stay, and a later `-Sc` does not
   remove the folder (`pacman-lock.txt`).
5. `pacman -Sc` unlinks a link that looks like a package (not its target). When `CacheDir` itself is a link, pacman
   follows it and cleans the folder it points at (`cache-is-a-link.txt`).

`~/.cache`:

6. A scan of the user's own `/proc/<pid>` takes under a tenth of a second. Font and shader caches were only memory
   maps, never open files; a running browser held many open files in its folder (`proc-in-use.txt`). A few processes
   cannot be read (not dumpable).
7. Lock files (browser `LOCK` files and the like) stay on disk when the app is closed, so their presence says nothing.

Trash:

8. The specification read is <https://specifications.freedesktop.org/trash/latest/>, version 1.0 (2 Jan 2014). It says
   to write the `.trashinfo` before moving a file in. It gives **no order for emptying**. KDE's kio
   (`trashimpl.cpp`, master, read 14 Dec 2026) deletes the item, then its `.trashinfo`, keeps the info when deleting
   fails, and also removes files that have no info. GNOME's gvfs source was not read: **unverified**.
9. `directorysizes` had stale lines: 3 of its 5 lines named folders that were gone.

Journal:

10. `journalctl --vacuum-*` removes only archived files (`journalctl(1)`, systemd 262). There is no dry run.
11. `--vacuum-time` judges a file by its **first** entry. A file whose last entry is far newer than the cutoff is
    removed whole (`journal-vacuum.txt`). On a real journal this meant a short cutoff would have removed entries up to
    the day before.
12. Anyone can list archived file names and sizes; the name holds the first entry's time. The last entry's time is in
    the header (`journalctl --file=X --header`), which needs `systemd-journal`, `wheel` or `adm`.

Batch C (14 Dec 2026, `cleaner_batch_c.rs`, fixtures `batch-c-*.txt`; systemd 262 in the container):

13. `--vacuum-time` judges an archived file by the time in its **name**, or by its **mtime** when that is older. The
    time of its entries is not read. Read in systemd's `journal-vacuum.c` (tag v262), not measured because a test
    cannot set them back: ctime, atime and the birth time lower it the same way (`patch_realtime`).
14. A `.journal~` file is judged the same way; the time in its name is when journald moved it aside.
15. Vacuum deletes a file **at any age** when it is shorter than a journal header or its header records no entries
    (`journal_file_empty`): empty, 14 bytes of text, zeros, cut to 100 bytes, `n_entries` = 0, both `.journal` and
    `.journal~`. Other damage (junk, a bad signature, cut to 4096 bytes) is judged by the times. `--header` fails on
    every one of them and its message does not tell the two groups apart.
16. Candidates of one sequence are taken in sequence order, and vacuum **stops at the first one that is new enough**:
    an older file after it stays.
17. With no `--directory`, root's vacuum cleans this machine's folder under `/var/log/journal` and **every** machine
    folder under `/run/log/journal`, another machine's too. It leaves another machine's and a namespace folder under
    `/var`.
18. A cached file removed **before** `pacman -S` is downloaded again. With no server reachable the transaction fails
    ("failed to commit transaction (failed to retrieve some files)") and nothing changes.
19. A cached file removed **after** pacman's integrity check (by a PreTransaction hook; the saved output shows the
    check, then the hook) breaks the transaction: the packages before it are installed, and the one whose file is gone
    is **recorded as installed with none of its files** (`/var/lib/pacman/local/<pkg>/files` is missing, `-Qk` says
    "0 total files"). Installing it again is the way back; not measured. The helper cannot reach this except in the
    moment between its look at `db.lck` and its unlink, because pacman holds the lock from before the check.

## Decision

### Groups on the Cleaner screen

| Group | What | Runs as | Ticked |
|---|---|---|---|
| Old package versions | installed packages, all but the newest N; N is 3 by default, the user picks 1 to 3 | helper | yes |
| Files of removed apps | cached files whose package is not installed | helper | yes |
| App caches | one row per `~/.cache/<folder>` | the app, as the user | by tier, below |
| Trash | empty the Trash | the app, as the user | **no** |

Orphans stay in Apps → Not needed; the Cleaner only links there.

### Package cache

- **The installed version's file is never removed**, whatever N is. N counts the newest complete versions; the
  installed one is kept on top of them when it is older.
- A `.part` file is never counted as a version and never deleted.
- A `CacheDir` that is a link is refused, with the reason shown.
- Deleted: only regular files directly in a folder `pacman-conf CacheDir` names, whose name is
  `<name>-<version>-<arch>.pkg.tar[.ext]`, and that file's `.sig`. `lstat` only; links, folders and other names stay.
- With several `CacheDir` folders, **N is kept per folder** (the human, 14 Dec 2026): more is kept, never fewer.
- The helper computes the list again as root and refuses if it differs from the confirmed one (rule 5).
- The helper takes no path from the app: it reads `CacheDir` itself and takes only package file names.
- `db.lck` there (looked at with `lstat`) → wait and explain (rule 9).
- **`CleanMethod` of pacman.conf is followed** (review 8.1 R-01; the human, 14 Dec 2026). With `KeepCurrent`, a file
  whose version is in the sync databases (`pacman -Sl`) is kept, in both groups. The installed version is kept either
  way. A value Tidewise does not know, or a list that cannot be read or is empty, refuses the clean
  (`clean_rules_unreadable`).
- A file name that writes the epoch's `:` as `.` counts as the installed version (R-03). A `.sig` whose package file is
  gone is listed with the group that version would be in, never for a kept version (R-04).
- A `CacheDir` that is **not owned by root, or that group or others can write**, is refused
  (`cache_folder_unusable`, its own fixed reason in the journal) (the human, 14 Dec 2026).
- **Freed space is counted only for a file with one link** (`st_nlink` = 1 at the look). A file with more is removed
  and counted apart, so the screen never claims space that was not freed (the human, 14 Dec 2026).
- After each `unlinkat` the helper looks at the name again (no link followed): gone is "removed"; still there is its
  own notice and is never counted as removed (the human, 14 Dec 2026).

**How it deletes: option A, our own keep-N, the helper removing the files itself.**

| | A: own function | B: helper runs `paccache` | C: helper runs `pacman -Sc` |
|---|---|---|---|
| Installed version kept | yes, by our rule | no | yes |
| Keep 1 to 3 | yes | yes | no |
| Screen shows exactly what goes | yes | close (`.part`, folders) | partly (also sync databases) |
| pacman's lock held | no | no | yes |
| T-20 (links, paths) | our code, tested | a root bash script we don't control | pacman follows a linked folder |
| T-26 (what the job reports) | our own list | a script's words | pacman's lines |
| Golden rules 2, 3 | one new action | a shell script as root, and a new dependency | one new action |
| `clippy.toml` | one more named `remove_file` exception | none | none |

A costs a new way to delete as root, which needs its own review. Its limit: it cannot hold pacman's lock (rule 9
forbids creating it), so pacman can start while files are being removed. **The human accepts this** (14 Dec 2026),
with this mitigation: the helper looks at `db.lck` (`lstat`) **right before each file**, stops at the first sight of
it, and reports what was removed. The worst case is measured in batch C (items 18 and 19).

**The lock is not enough on its own** (review 8.1 R-02; the human, 14 Dec 2026). The installed list is read once, and a
`pacman -U` or a downgrade can start and end between two looks at the lock: its version's file would then be removed
as an old one. So the helper takes the change time of `/var/lib/pacman/local` before `pacman -Q` and looks at it, with
`db.lck`, before every file; a change stops the clean (`installed_list_changed`).

**What is still accepted:** a transaction that starts in the moment between those two looks and that file's `unlinkat`.
**Any** transaction that reads the file then is at risk, not only a reinstall of a removed app: an install, `pacman -U`
or a downgrade from a cached file too. Expected, not measured. A change within one tick of the change time's clock of
the previous change would also go unseen; not measured.

### App caches (`~/.cache`)

The folder is `$XDG_CACHE_HOME` if it is set to an absolute path, else `~/.cache`. One row per top-level folder.
Four tiers, in a short list in code, each entry with its reason:

| Tier | Screen | Entries to start with | Reason |
|---|---|---|---|
| Known, rebuilds itself | ticked | `thumbnails`, `mesa_shader_cache`, `fontconfig`, `mozilla`, `google-chrome`, `chromium` | made again from files already here, or web pages fetched again as you browse |
| Known, costly | not ticked, "needs a download to rebuild" | `yay`, `paru` (built packages and sources), `huggingface` (models), `ms-playwright`, `hyperframes` (browsers), `legendary`, `heroic_gogdl` (code a launcher runs) | the app does not work offline until it is fetched again |
| Known, sensitive | **not offered** | `ms-playwright-mcp` (a browser profile with cookies), `Proton` (holds a GnuPG folder), `stirling.pdf.dev` (a cookie file) | sign-ins or keys would be lost |
| Unknown | not ticked, "Tidewise doesn't know this folder" | everything else | |

- **No detection of cookie or key files** in folders that are not on the lists (the human, 14 Dec 2026): a heuristic
  would promise more than it can keep. Such a folder is "unknown": unticked, and the screen says Tidewise doesn't know
  it.

- **A folder measured only in part** (200,000 entries, 64 levels, or 10 seconds for the whole scan) starts
  **unticked but can be ticked** (the human, 14 Dec 2026): the limits protect the scan, not the delete, which checks
  every entry itself (no links followed, same device, own files only). The row says "at least <size>, not fully
  counted", the review says "at least", and the done card reports as freed what was measured.
- Sizes are the space on disk, as `du` shows it; the apparent size is kept beside it.
- **In use** = one of the user's processes has a file open in the folder (`/proc/<pid>/fd`), has its working folder
  inside it, or runs an executable that is inside it (`/proc/<pid>/exe`). A memory map alone does **not** count: removing a mapped file is safe on Linux. A folder in use is shown
  and cannot be ticked. The scan runs again right before deleting.
- What the scan misses: processes it may not read, and an app that has nothing open at that moment.
- "One of the user's processes" means real and effective user id both the user's. Closed processes are counted in two
  numbers: other users' and setuid ones (never shown), and the user's own (not dumpable: on Plasma about 6, the
  compositor, the polkit agent, `sd-pam`), shown only under technical details.
- Loose files directly in `~/.cache` are left out of M6.
- Deleting is done by the app as the user: a walk relative to open folder handles that never follows a link, stays on
  the same device, skips anything another user owns, and on any surprise leaves it and reports it. Not
  `std::fs::remove_dir_all`: it does not check owner or mount. One named function with `#[expect]` for the banned
  unlink calls. Whether it lives in `crates/core` (with `rustix` added there) is for the task that builds it: ask first.

### Trash

- Unticked. Its own review lists **every item**, and a red button names the count. **No password**: the user's own
  files, deleted as the user, never as root.
- Sizes are measured by Tidewise; `directorysizes` is not trusted.
- Order: **the item first, then its `.trashinfo`** (KDE's order; GNOME unverified). If the item cannot be removed
  completely, its info stays and the screen says which.
- A link in the Trash is removed as a link, never followed.
- Trash on other local mounts (`$topdir/.Trash/$uid` after the spec's sticky-bit and not-a-link checks, and
  `$topdir/.Trash-$uid`) is listed too. **Network and FUSE mounts are skipped** (by file system type from
  `/proc/self/mountinfo`), every look has a time limit, and the screen says what was skipped.
- ~~To settle when building: files with no info (the spec calls this an emergency to show clearly) and info files with
  no item; whether to rewrite `directorysizes` (a rename) or remove it.~~ Settled in batch D (below).

### Journal

The user may trim **old** journal entries after a review that says exactly what is lost. The helper action is a later
batch and needs its own OK (rule 2).

- ~~The list is computed from the archived files' headers: a file may go only if **its last entry** is older than the
  chosen cutoff. `T` = the earliest first entry among the files that must stay. The files to remove are those whose
  first entry is clearly before `T`.~~ **Replaced by option B** (below).
- ~~The helper re-reads the headers as root, computes the list again for the confirmed cutoff, and **refuses if it
  differs** from the confirmed list (rule 5). Only then does it run `journalctl --vacuum-time=<age>s`.~~ **Replaced by option B** (below).
- ~~`<age>` aims **halfway** between the newest first entry to be removed and `T`, because journalctl works the limit
  out when it runs; an age aimed exactly at `T` could remove the file that must stay. A file too close to `T` for
  that margin is left out of the list.~~ **Replaced by option B** (below).
- ~~**A damaged or unreadable archived journal file** (the human, 14 Dec 2026): if the vacuum point would remove it,
  refuse the whole trim, because journalctl judges an archived file by the time in its **name** and the file would
  go without having been shown; otherwise ignore it. Measured in batch C (items 13 to 15): a damaged file with no
  entries goes at any age, so "would remove it" includes it whatever the point.~~ **Replaced by option B** (below).
- If the list only **shrank** because journald removed files by itself, that is a notice, not a refusal. Wording:
  "The system had already removed some of the old entries on its own. Nothing extra was removed."
- The review shows the date range (oldest first entry to newest last entry), the size, and that files go whole, so
  somewhat more is kept than asked. It lists `/var/log/journal` and, if present, `/run/log/journal`: the trim looks at
  this machine's folder in both.
- A user who cannot read the headers sees why, and no button.
- Lasting fix, shown as information only: `SystemMaxUse=` or `MaxRetentionSec=` in `journald.conf`. Tidewise does not
  edit it.

The journal part of golden rule 8, reworded (accepted by the human 14 Dec 2026; in CLAUDE.md and PLAN §3):

> The journal is never removed or stopped. Only archived journal files whose every entry is older than an age the
> person chose may be removed, after a review that shows the date range and size.

## Built in batch B (read side, 14 Dec 2026)

- **Versions are compared by a port of pacman's `alpm_pkg_vercmp`** (`crates/pacman/src/vercmp.rs`), not by starting
  `vercmp`: a scan needs hundreds of comparisons, and the helper would start them as root. A fixture of real `vercmp`
  answers is checked on every test run; an ignored test asks the real `vercmp` again after a pacman upgrade. The
  downgrade check still runs `vercmp`.
- **The journal code is its own crate**, `crates/journal`, without dependencies; the helper will use the same planner.
- ~~**The journal margin is one hour** on each side of the vacuum point. A damaged file is refused unless its name's time
  is at least that far **after** the point, since journalctl works the point out later than we do.~~ **Replaced by
  option B**: there is no vacuum point and no margin.
- A file journalctl refuses to read, or one with no usable times, counts as damaged. Output whose time lines are missing
  or changed gives no list at all.

## For the app (batch D)

- The scan must find a `CacheDir` that is a link, has a linked parent, is not owned by root or is writable by group or
  others, and say why, so the screen never offers a clean the helper will refuse.
- The app must check the 5,000-file cap itself and say so plainly, instead of sending a request the helper refuses
  (the human, 14 Dec 2026).
- A ticked group must be sent as the whole of the helper's group. With several cache folders that is the union of
  every folder's own list, each file name once. `plan_keep` needs the versions `versions_to_keep()` reads, or the
  lists differ under `CleanMethod = KeepCurrent`.
- **"Freed" on the done card** (review 8.1 R-09; the human, 14 Dec 2026) is free space measured before and after
  (`statvfs`). The per-file total (`Freed.bytes`) goes under the technical details: it cannot see a btrfs snapshot, a
  reflink or a file still held open.
- **Journal folders** (review 8.6 R-04; the human, 14 Dec 2026): the app **calls** the helper's folder rule (owner,
  mode, no link anywhere on the way) from a shared crate, not a copy of its own, so the screen never offers a trim the
  helper refuses. Today `read_journal` checks only a linked machine folder.
- **More than 5,000 cache files** (review 8.6 R-02; the human, 14 Dec 2026): treat the cache's cap the way the journal's
  is now treated (the shared planner lists at most the cap, oldest first, and the rest go next time). Until that is
  built, the cap bullet above holds. It changes `keep_plan`, which the helper uses: ask first.

## Built in batch C (the helper's clean, 14 Dec 2026)

- `Action::CleanPackageCache { keep, old_versions, removed_apps }`: file names only, protocol 4, status format 4.
- The helper opens each folder with `openat2` and no link followed anywhere on the way, refuses a folder that is not
  root's alone to write to, and passes over one that does not exist.
- **Changed after review 8.1 R-07 (GATE 1b, 14 Dec 2026):** a folder that is linked, not root's alone or cannot be
  listed is left out and named (`folder_skipped`), and the others are cleaned. The app's read side leaves out the same
  folders, so a request that covers only usable folders is valid. With no usable folder the clean is refused with the
  first one's reason. More than 16 `CacheDir` folders refuse it (`too_many_cache_folders`); the list is never cut.
- **A folder that holds a package repository (review 8.1 R-01, the human, 14 Dec 2026):** left out like a linked one,
  by the helper and the app, with the reason `holds_repository`; with no other folder the clean is refused
  (`cache_folder_holds_repository`). "Not installed here" says nothing about a repository's packages, and removing them
  leaves its database listing files that are gone. The sign is a **regular file** directly in the folder whose name:
  - ends in `.db.tar`, or contains `.db.tar.`: what `repo-add` writes (`repo-add(8)`: `.db` followed by `.tar`, alone
    or compressed). The second form also matches its `.old` and `.lck` files.
  - ends in `.db`: the name pacman fetches. `repo-add` makes it a link, but a copy or mirror of a repository can make
    it a file.

  A link or a folder of such a name does not count, so a folder whose only database is a link to a file kept elsewhere
  is not recognised. `.files` databases are not looked for: `repo-add` writes them beside a `.db`.
- **The removed names (review 8.1 R-08, GATE 1b):** sent 50 to a `removed_files` event, also when the clean stops
  midway, and kept in the status file; at most one per confirmed file (5,000). These events and `folder_skipped` are
  delivered like `freed`, never dropped: if a delivery fails, the final line does not arrive either. The journal gets
  no names, only the number of folders skipped.
- It works out keep-N per folder and refuses unless each ticked group equals its own.
- It looks at `db.lck` and at the change time of `/var/lib/pacman/local` before every file, signatures included. A
  package that could not be removed keeps its `.sig`.
- A removal is `unlinkat` relative to the folder, then a second look: only a name that is gone counts. Space counts
  as freed only for a file with one link (the human, 14 Dec 2026).
- The journal entry keeps the two causes of a file left alone apart (not a regular file; the removal failed) and never
  names a file.

## Open for the deleting batch

- ~~**Batch D:** the app's job view ignores `removed_files` and `folder_skipped` while the job runs; only the card of a
  reattached job shows them so far.~~ The job keeps them now.
- ~~The app-cache walk reads by path. Deleting must walk by open folder handles.~~ Built (below). The measuring walk
  still reads by path.

## Built in batch D, part 1 (the app's deleting, 14 Dec 2026)

Decided by the human at GATE 0:

- **The folder rule is its own crate**, `tidewise-folders` (`open_root_folder`), called by the helper, the app's cache
  read and the app's journal read.
- **The cap** (`plan_clean`, helper and app alike): the ticked groups only, old versions before removed apps, then file
  name in byte order, at most 5,000 package names; signatures do not count; the rest go next time. Nothing uses a time,
  so "oldest" in "the oldest 5,000" means this fixed order, and the screen does not say "oldest". This replaces the cap
  bullet of "For the app".
- **Deleting** (`crates/core/src/delete.rs`): by open folder handles; 256 levels, deeper is left; a folder that group or
  others may write to is never entered; a name that is empty, `.`, `..` or holds `/` or NUL is refused before any call.
  `openat2` with `RESOLVE_NO_XDEV` refuses a bind mount of the same file system, which the device number cannot see.
- **In use** is asked again right before each cache folder. A scanned, offered folder is the only thing deleted.
- **Trash:** each item, then its `.trashinfo` only if nothing of the item is left. An item with no info is listed
  ("Origin unknown") and deleted like the others. An info file with no item is removed, and named in the technical
  details. **`directorysizes` is not touched.** The specification (1.0, section 7) says implementations SHOULD create or
  update it, so this is a departure from a SHOULD. It records a folder's size with its `.trashinfo`'s time, and the
  algorithm of section 8 (not normative) works a line out again when that time differs and drops a line with no folder.
- **Freed** is measured with `statvfs` before and after, once per device (by the mount source, so that two btrfs
  subvolumes are not counted twice; not tried on btrfs), else per file system id; `f_bfree`, not `f_bavail`.
- A journal trim whose plan holds a file that is in both journal folders is not offered: the helper refuses it.

Where part 1 differs from the plan approved at GATE 0:

1. **A journal name in both folders is not offered at all**, instead of listed once: the helper refuses it either way.
2. **Freed space is counted once per mount source**, not per `f_fsid`. Untested on btrfs (on the VM list,
   `docs/security/pentest-checklist.md`).
3. **A bind mount of the same disk is refused** (`RESOLVE_NO_XDEV`).
4. **`directorysizes` is left alone**, although the specification says implementations SHOULD update it.

## Picks for review 8.2 (the human, 15 Dec 2026)

- **What is deleted is what was reviewed.** A cache folder is matched by device and inode only: its contents and times
  change while apps run. A Trash item, `files/` and `info/` are matched by those and ctime. What differs is left as
  "changed since you reviewed it", so a Trash that anything was added to after the review is left whole.
- **A moved item stops.** Asked once per folder entered, not per file.
- **A cache folder may not hold your files:** not `/`, the home folder or above it, the data or config folders
  (`XDG_DATA_HOME`, `XDG_CONFIG_HOME`, `~/.local/share`, `~/.config`), inside one of them or above one. Elsewhere,
  another drive too, is fine.
- **Folders others can write to** are skipped or flagged by the scans, with the reason.
- **No package rows** when a `CacheDir` cannot be read by the person or `DBPath` is not standard.
- **An info file with no item** is removed only when written over 24 hours ago, and named in the technical details.
- **No process list, no deleting.** The kernel's " (deleted)" is cut only when the path with it is not there.

## Built in batch D, part 2 (the screen, 15 Dec 2026)

GATE 2 was approved ahead by the human. "Clean up" is the fourth sidebar item: `clean_model.rs` (states and words,
tested), `clean_run.rs` (helper first, the app's own deleting only if it ended well), `clean_window.rs` and
`ui/clean/` (glue and layout, checked by hand).

- The package lists on screen are the helper's own capped plan; an app cache that is in use, or that others can write
  to, has no checkbox.
- Found clean and trim jobs are shown on this screen, no longer on Apps.
- Closing the window during a clean asks first: the helper's part carries on, the app's own deleting stops.
- The machine is read when the screen is first opened and on "Scan again", not on every visit.

**Answers (the human, 15 Dec 2026):**

- **Damaged journal files: the screen follows the helper.** A file whose header reads as damaged, empty or backwards is
  left out, the trim stays possible, and one line says how many are left alone. The trim is blocked with "One old log
  file can't be read" only when `journalctl` was killed or timed out. A missing `journalctl` or output that is not
  understood also blocks ("Can't read the journal"), as the helper refuses those too. The reader now asks nothing
  decisive of an active file: the helper never reads one.
- The age picker starts at 2 weeks. The "Old system logs" row shows what that frees ("older than 2 weeks"); the whole
  journal's size is in the review.
- The words for states the board does not draw are accepted; the PR lists them.
- A helper job that ends (install, remove, update, clean, trim; here or found running) makes the next visit to Clean up
  read the machine again.

## Journal trim: option B (the human, 14 Dec 2026)

**The helper unlinks exactly the confirmed archived journal files itself.** It does not run `journalctl --vacuum-*`.

- The journal folder is opened by handle (`openat2`, no link followed anywhere on the way), as the package cache is.
  Only this machine's folder: `/var/log/journal/<machine-id>` and `/run/log/journal/<machine-id>`. **Other machines'
  folders and namespace folders are never touched.**
- **Active files are refused by name.** `*.journal~` and other damaged or unreadable files are **never listed**.
- `plan_trim` is one rule: an archived file may go if **its last entry is before now − the chosen age**. No vacuum
  point, no margin, no refusal for a damaged file.
- The helper reads the headers again as root and works the plan out again. The request must equal it, except for files
  that are already gone (journald's own vacuum), which is the notice above. Anything else refuses the trim and nothing
  is removed.
- **A file whose last entry crosses the cutoff between the review and the password** makes the plan grow, so the trim
  is refused (`TransactionChanged`). The app plans again and says "The journal changed since you reviewed it" (board
  card 7).

**Added after review 8.6 (the human, 14 Dec 2026):**

- **R-01, accepted limit.** "Every entry is older" is judged by the entry written **last**. journald keeps a file in
  time order (it rotates when the clock jumps back), so this is exact for files journald wrote. A file another writer
  made out of order, in this machine's folder, can lose a newer entry that the date range does not show.
- **R-02.** One plan lists at most the **oldest 1000** old files, in the plan's own order (first entry, path); the app
  and the helper use the same function, so they agree and a big journal is trimmed in rounds. With more than 1000 old
  files, one vacuumed between the review and the password lets the next one into the plan, so that trim is refused and
  the app plans again.
- **R-03.** If neither journal folder is there, the trim is refused (`journal_folder_unusable`).
- **R-06.** A `journalctl` ended by a signal refuses the trim (`journal_unreadable`). A journal file that crashes
  `journalctl` therefore blocks the trim until it is gone. No overall time limit: the first timeout stops the job.

**Option A is not taken** (adapt `plan_trim` to vacuum's rules and keep `journalctl --vacuum-time`). Measured reasons,
items 13 to 17: vacuum judges a file by the time in its name or its mtime, never by its entries; it deletes empty and
header-only files at any age; it stops at the first file of a sequence that is new enough; and it cleans every
machine's folder under `/run/log/journal`. Even with a plan that knew these rules, root would run a tool whose choice
Tidewise can only predict.

## Built in batch C2 (the helper's trim, 14 Dec 2026)

- `Action::TrimJournal { age, files }`: an age from a closed set and archived file names only, at most 1000, protocol 4
  and status format 4 extended.
- The helper reads the machine id, opens this machine's two folders with the same folder rule as the cache, reads each
  header as root, plans with `plan_trim` and removes through the one `unlinkat`, only a file whose inode is the one
  that was read.
- The app has the cards of a trim found running or over. It sends no trim request yet (batch D). "Nothing was removed"
  is said, for a clean and a trim, only when no removal succeeded; removals that could not be checked are counted
  (review 8.6 R-05).

## Later (not in M6)

- **`download-*` leftovers** in the package cache: they are never removed by `pacman -Sc` or `paccache`, can be many,
  and only root can see inside, so their contents and size cannot be shown before the password. A live download looks
  the same. Needs its own design.
- Loose files directly in `~/.cache`.

## Consequences

- Threat model: T-20 is live for M6; new rows T-30 (the app deletes in the home folder) and T-31 (journal trim);
  questions 53 and 54, answered 14 Dec 2026. Still open there: GNOME's order for emptying the Trash. The two
  journal questions that were open (a clock jump, and what a vacuum does under `/run`) are closed by option B.
- New root code (package cache, then journal) needs container tests and an adversarial review before it ships.
- The tier lists name particular apps and will need upkeep.
