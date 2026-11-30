# 0013 — Reattach to a running job

- Status: **Accepted** (30 Nov 2026). Helper side: WBS 6.25a. App side: WBS 6.25b, not built yet.
- Decided by: Bahauddin Hassan (human)

## Context

A reopened Tidewise (the window closed, or a logout and login, which 6.18 survives) knew nothing about a job that was
still running or had ended while it was closed. It may **watch**, never control: no endpoint into the helper, no lock
deletion, no killing.

## Measured

- `/proc/locks` is world-readable. A `flock` shows as `<n>: FLOCK ADVISORY WRITE <pid> <maj>:<min>:<inode> 0 EOF`,
  major and minor in hex, and is gone when the holder's descriptor is closed
  (`tests/container/tests/job_lock_measure.rs`; the same shape on the host, kernel 7.3.6). So the app can see that a
  lock is held, and by which process, without opening the file.
- `/run` is a tmpfs, `root root 755`: its contents are gone after a boot.

## Decision

The helper that runs the job (the **inner** one of decision 0012) makes `/run/tidewise-job/`, `root root 0755`. It is
judged like the work folder: a real folder, owned by root, mode exactly 0755, else the job is refused and nothing is
repaired.

| File | Mode | What |
|---|---|---|
| `lock` | `root 0600` | An exclusive, non-blocking `flock`, from right after the request is accepted until the last status write. Only root can open it, so no user can take it and block every job |
| `status.json` | `root 0644` | One `JobStatus`: every local user may read it (the human's decision; pacman's lines are in the world-readable `/var/log/pacman.log` too) |

- A kernel lock, never a PID file: it is dropped when its holder dies, so "lock free and no result" means the job was
  killed. The descriptor is close-on-exec, so pacman and its hooks never hold it.
- A second helper that finds the lock taken ends with `DatabaseLocked`, before it makes a runner, and does not touch
  the status file. No new error kind.
- `status.json` is written whole: `status.json.new`, then one `rename` over `status.json` (the one new exception to the
  ban on `rename`, `replace_status_file`). Written right after the lock is taken, then at most once a second while
  something changed, and once with the result. A thread does the writing, so the loop that supervises pacman never
  waits for it.
- It holds: the helper's pid, the caller's uid, start and end times, the request's action (names and versions, already
  validated), the last progress, step and download figures, the notices, the last 300 output lines with their numbers,
  and the result. At most 3 MiB (a confirmed list may be 5,000 packages).
- **No download total.** The helper's dry run asks for names and versions only and the request carries no sizes, so it
  does not know the total. A reopened app shows the moving bar while downloading.
- **A status write that fails never touches the job:** one journal entry (`TIDEWISE_STAGE=status_not_written`), no
  more periodic writes, one last try with the result.

## Lock order

1. the job lock (`/run/tidewise-job/lock`),
2. the private-lists lock (decision 0007, taken only by jobs that use the private folder),
3. pacman's own `db.lck`.

All three are taken without waiting (`LOCK_NB`; pacman fails at once on `db.lck`), so no order of arrival can deadlock.
The job lock is first so that only its holder ever writes the status file.

## Consequences

- One new folder and two files in `/run`, written by root. Nothing is ever deleted there.
- The app must not trust the file beyond showing it, and for another user's job it uses nothing but "busy" (6.25b).
- A `/run` that cannot hold the folder or the lock refuses the job, like an unusable work folder.
