# 0013 — Reattach to a running job

- Status: **Accepted** (30 Nov 2026). Helper side: WBS 6.25a. App side: WBS 6.25b, built (see "App side").
- Decided by: Bahauddin Hassan (human)

## Context

A reopened Tidewise (the window closed, or a logout and login, which 6.18 survives) knew nothing about a job that was
still running or had ended while it was closed. It may **watch**, never control: no endpoint into the helper, no lock
deletion, no killing.

## Measured

- `/proc/locks` is world-readable. A `flock` shows as `<n>: FLOCK ADVISORY WRITE <pid> <maj>:<min>:<inode> 0 EOF`,
  major and minor in hex, and is gone when the holder's descriptor is closed
  (`tests/container/tests/job_lock_measure.rs`; lines of the same shape were seen by hand on the host, kernel 7.3.6).
  So the app can see that a lock is held, and by which process, without opening the file.
- In a private pid namespace (a container), `/proc/locks` hides a held lock whose taker has exited (review 6.25a
  R-02, measured with `unshare`). A test that must know whether a lock is free therefore tries to take it.
- `/run` is a tmpfs, `root root 755`: its contents are gone after a boot.

## Decision

The helper that runs the job (the **inner** one of decision 0012) makes `/run/tidewise-job/`, `root root 0755`. It is
judged like the work folder: a real folder, owned by root, mode exactly 0755, else the job is refused and nothing is
repaired.

| File | Mode | What |
|---|---|---|
| `lock` | `root 0600` | An exclusive, non-blocking `flock`, from right after the request is accepted until the last status write. Only root can open it, so no user can take it and block every job |
| `status.json` | `root 0644` | One `JobStatus`: every local user may read it (the human's decision, kept after review R-06). pacman's stderr and the lines of the private list sync (`--logfile /dev/null`) are **not** in the world-readable `/var/log/pacman.log`; see T-27 for what they can show |

- A kernel lock, never a PID file: it is dropped when its holder dies. The descriptor is close-on-exec, so pacman and
  its hooks never hold it.
- **Lock free and no result means "not known how it ended"**, not "killed" and not "stopped" (review R-03): the
  helper may have been killed while pacman goes on, or the later writes failed and the job worked.
- A second helper that finds the lock taken ends with `DatabaseLocked`, before it makes a runner, and does not touch
  the status file. No new error kind.
- `status.json` is written whole: `status.json.new`, then one `rename` over `status.json` (the one new exception to the
  ban on `rename`, `replace_status_file`). Written right after the lock is taken, then at most once a second while
  something changed, and once with the result. A thread does the writing, so the loop that supervises pacman never
  waits for it.
- It holds: the helper's pid, the caller's uid, start and end times, the request's action (names and versions, already
  validated), the last progress, step and download figures, the notices, the last 300 output lines with their numbers,
  and the result. At most 3 MiB (a confirmed list may be 5,000 packages).
- **No download total** (superseded by decision 0019: from status format 2 the reading carries the total). The helper's
  dry run asked for names and versions only and the request carries no sizes, so it did not know the total.
- **A status write that fails never touches the job:** one journal entry (`TIDEWISE_STAGE=status_not_written`), no
  more periodic writes, one last try with the result.
- **If the job's first write fails, the earlier job's `status.json` is emptied in place** (review R-01, approved by the
  human): opened without following a link, judged (a regular file, root's, 0644), then `set_len(0)`. It works on a full
  `/run`, deletes nothing and creates nothing. **An empty `status.json` means "no status".** A part-written
  `status.json.new` is left: the app never reads it and the next write truncates it.

## Lock order

1. the job lock (`/run/tidewise-job/lock`),
2. the private-lists lock (decision 0007, taken only by jobs that use the private folder),
3. pacman's own `db.lck`.

All three are taken without waiting (`LOCK_NB`; pacman fails at once on `db.lck`), so no order of arrival can deadlock.
The job lock is first so that only its holder ever writes the status file.

## What the app (6.25b) must not trust (review 6.25a)

- An empty file is "no status". Between a new job taking the lock and its first write, the file is still the earlier
  job's: while the lock is held, use it only if `helper_pid` is the holder's pid in `/proc/locks`. `helper_pid` is the inner helper (0012), not the pid `pkexec` gave
  the app.
- Read at most `MAX_STATUS_BYTES + 1`, without following links, a regular file owned by root. Never lock it.
- `parse_status` does not check that the fields agree with each other. `step`, `progress` and `activity` are each the
  last one seen, with no order between them.

## Consequences

- One new folder and two files in `/run`, written by root. Nothing is ever deleted there.
- The app must not trust the file beyond showing it, and for another user's job it uses nothing but "busy" (6.25b).
- A `/run` that cannot hold the folder or the lock refuses the job, like an unusable work folder.

## App side (6.25b)

The app only looks: it takes no lock, writes nothing in `/run`, and checks only that `/var/lib/pacman/db.lck` exists.
Looks are made at start, on "Check again", and once a second while a job is watched or is "starting" (not while the
window is hidden or minimised).

**What is read.** The job lock's device and inode (`stat`), then `/proc/locks` (at most 1 MiB) for its exclusive
`FLOCK` holder. **A `/proc/locks` that is over the cap or cannot be read means the lock state is unknown: the app
starts normally** (the helper still refuses a second job with `database_locked`); a card already on screen stays.
`status.json` is read only if it is a regular file, root's, mode 0644 and at most 3 MiB: std cannot open without
following a link, so it is looked at with `lstat`, opened, and the opened file must have the same device and inode
(only root can change the folder). The lock is read again after the files; if it changed they are read again, three
times at most, then "unknown": otherwise a job starting between the two would pair a free lock with its resultless
status.

**Which card** (`crates/app/src/reattach.rs`, `me` = this user):

| Lock | Status | `db.lck` | Card |
|---|---|---|---|
| unknown | | | none (normal start) |
| held, holder = `helper_pid`, caller = me | | | watch the running job (read-only) |
| held, holder = `helper_pid`, other or no caller | nothing else used | | "changing packages for another user" |
| held, no status of the holder (empty, old, unreadable) | nothing used | | "starting a job"; after 15 s "Tidewise is changing packages", "Check again", no more automatic looks |
| free | mine, no result | there, at most 2 s newer than the status | "Tidewise's job stopped reporting": pacman may still be working, don't restart (R-01, R-03) |
| free | anything else | there | "Another program is changing packages" |
| free | mine, result, not yet shown | no | the finished or failed card, "while Tidewise was closed" |
| free | mine, no result, not yet shown | no | "the result is unknown", "while Tidewise was closed" |
| free | otherwise | no | none |

For another user's job the answer carries no data at all, so nothing from the file can reach the screen.

**What a reopened job does not have** (superseded by decision 0019 for format 2): download sizes (the count is over
the whole confirmed list, with the moving bar), and so no speed.

**Already shown.** One line, `boot_id helper_pid started_at`, in `$XDG_STATE_HOME/tidewise/reattach-shown` (default
`~/.local/state/tidewise/`): the app's one write in the user's home (threat T-28). Folder 0700, file 0600, staged and
renamed over (`replace_shown_file`, the app's one rename). A `tidewise/` that is already there is used if it is a real
folder of this user and not group or other writable; it keeps its mode (the old v1 app left it 0755). Anything missing,
broken or writable by others means "not shown". A job the open app ran or watched to its end is marked too.

**The dead job's lock or a newer one** (the human's decisions after 6.25b): `db.lck` counts as the killed job's own
if `lstat` says it is **at most 2 s newer** than `status.json` (modification times; nothing is opened, rule 9). The
grace is there because the helper writes at most once a second, so it can be killed before the write that would have
followed the lock. A later `pacman` in a terminal, more than 2 s after the job's last write, gets "another program".

**Accepted limits:**

- **Another user's killed job** with `db.lck` left gets the "another program … restart your computer" card, because
  nothing of their status may be used (the human's decision).
- A `pacman` started within 2 s after a killed job's last write is taken for the job's own: it gets "stopped
  reporting" (the careful advice) until `db.lck` is gone.
- A helper killed after pacman took `db.lck`, before pacman printed anything, when its last status write was already
  more than 2 s old, would still read as "another program". Reasoned, not measured or seen.
- A change of the system clock between the two writes can order them wrongly.
