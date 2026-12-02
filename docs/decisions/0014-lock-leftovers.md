# 0014 — Leftovers in the helper's private folder, and a pacman lock left behind

- Status: **Accepted** (1 Dec 2026, texts 2 Dec 2026)
- Decided by: Bahauddin Hassan (human)
- Task: WBS 6.22 (review 6.20a R-03, R-05, R-06, S-01, S-04; golden rules 2, 5, 9, 10)
- Changes: the install command of decision 0011; the look of decision 0007 is now an update's only; the app's words for
  pacman's lock (0013, "App side").

## Context

A killed install check (`-Sw`) or private sync (`-Sy`) left `db.lck` in `/run/tidewise-helper-lists/`, and `copy_real_in`
could leave a stale `<repo>.db.sig` there. Both blocked every install until a restart, and the install then said "an
earlier refresh of the package lists was interrupted", which is wrong for an install. And the app told the user to
restart the computer when pacman's **real** `db.lck` stayed behind. That lock is on `/var`, so a restart never clears it
(Arch FS#58960, FS#55975).

## Measured (WBS 6.22, `c323685`, pacman 7.1.0, `DownloadUser = alpm`, no network)

The check run as root in `/run/<test>/check-X/` (root, 0700) holding `local` and `sync` as links to the real
`/var/lib/pacman/local` and `/sync` and an empty 0700 `cache/` printed, byte for byte, what today's copy prints (a package
not cached, a provider question, a missing target). Afterwards all of `/var/lib/pacman` (the folder itself, so a file
made and taken away again would show), the package cache and `pacman.log` were unchanged in content, mode, owner,
size, mtime and ctime. The real `db.lck` is neither made nor needed (the check still works while it is held). The private
`db.lck` appears in the check's own folder. After a `SIGKILL` at the question that folder keeps its `db.lck`, and the
next check in a new folder gives the usual answer. Tests: `pacman_check_folder.rs`, `pacman_check_folder_locked.rs`.

## Decision

### A. The install check has a folder of its own (helper)

- Each install check makes `/run/tidewise-helper-lists/check-<pid>-<n>/` with `mkdir` (root, mode 0700, so never reused
  and never read again; up to 1000 serials), then two links made and judged like 0007's `local` (a wrong one is
  refused, never repaired) and its own empty 0700 `cache/`, judged after the check as before. The command is
  `pacman -Sw --dbpath <folder>/ --cachedir <folder>/cache/ --logfile /dev/null -- repo/name…`.
- The install no longer copies lists, no longer calls `prepare()`, no longer takes the `flock` and no longer looks at the
  shared private `db.lck`. `prepare()`, the shared `sync/` and `local` are the update's alone. The job lock of 0013
  already lets one job run at a time, and an install shares nothing with an update's private sync. The parent folder
  is made and judged as before (0711, root's, not a link).
- `copy_real_in` is gone (dead code). `replace_list`, the one rename, serves the update's move only.
- Nothing is deleted, nothing new is renamed: each check leaves one small folder (two links, an empty folder, and a
  `db.lck` only after a kill) until the next boot clears `/run`. Update checks keep `check-cache-<pid>-<n>`.
- Review R-05 and R-06 cannot happen for an install: it reads no list of its own. They stay as written for updates.
  A stale private `.sig` stays an accepted limit for updates (threat model question 38 a).

### B. The update side (helper): the words only

The update keeps the shared folder, the private `-Sy` and `-Suw`, the look at the private `db.lck` and "never delete any
`db.lck`". Its refusal now says "An earlier update was interrupted and left a lock in Tidewise's own copy of the package
lists. Nothing was changed. Please restart the computer, then try again." The restart advice is right here: `/run` is
tmpfs. The refusal for a check folder or cache that was not as expected (S-04) says "try again; if it happens again,
restart", because every cause but all 1000 names of a boot being used is gone on the next try.

### C. pacman's real `db.lck` with no job (app only, no helper change)

- The app looks at the lock with `lstat` only (never opened, followed, changed or removed; golden rule 9) and compares
  its own time with `btime` of `/proc/stat` (`tidewise_core::proc_stat::parse_boot_time`: exactly one line `btime <digits>`
  with its newline; fuzz target `boot`). Made more than 10 s before the boot means left behind: no process survives a boot.
  Anything else, or a boot time that cannot be read, means it may be in use.
- A left-behind lock gets card 7a ahead of "stopped reporting" (a lock from before this boot cannot be a job's own, so
  the 2 s grace of 6.25b is untouched). A lock of this boot goes through the table of 6.25b unchanged. The same age words
  the `DatabaseLocked` refusal of the update and install cards (the age is looked at on the job's thread, only after that
  refusal; with no `db.lck` the refusal keeps "another update is still running"). A job found ended while the app was
  closed keeps its old words: the lock there now is not the one it met.
- The words are the human's (board M4LiveProgress, 2 Dec 2026). They name two commands, `sudo fuser /var/lib/pacman/db.lck`
  and `sudo rm /var/lib/pacman/db.lck`, each shown on a line of its own with a Copy button (the details panel's recipe).
  Copy only puts text on the clipboard. **No button runs a command or removes the lock.** CLAUDE.md golden rule 9 says
  the same (reworded with the human's OK on 2 Dec 2026): the app only looks at the lock (lstat) and may show the command a
  person can run themselves, after the check the card names.
- **Why `sudo fuser` (review 6.22 R-04, the human's decision):** libalpm keeps `db.lck` open while it holds the lock
  (measured: fd 6 of a running pacman), so `fuser` finds any program that uses it, PackageKit and pamac included; `pgrep -a
  pacman` finds only processes called pacman. `psmisc` (which has `fuser`) is a dependency of `base`. It must run with
  `sudo`: as a user it cannot see root's open files, and would print nothing for a lock root holds.
- **Why the hedge ("almost certainly", and look first):** `btime` is "now minus uptime". A clock stepped forward after
  the boot (NTP) moves `btime` later, so a lock made earlier in the same boot, before the step, can read as older than
  the boot. That needs pacman to run before the clock is set, and the cost of a wrong "left behind" would be a lock
  removed while pacman works, so the card asks for one check (`sudo fuser`) first. The 10 s margin covers the usual wobble
  of `btime`, not a step. **Accepted limit (review 6.22 R-03):** the same wrong "left behind" can come from a dead or
  missing RTC (the clock starts at a wrong time and is set later), a clock set by hand, and a VM restored from a snapshot.
  The check (`fuser` prints nothing only when nothing holds the lock) is what stands between those cases and a lock
  removed while a program uses it.

## Consequences

- A killed check or an update's leftover lock no longer blocks installs; the install shows no wrong text.
- A user can now be told to run `sudo rm` on pacman's lock. The app still never does it, and never offers a button that does.
- `/run` gains one small folder per install check until the next boot.
- Accepted: the clock-step case above; a lock whose time is in the future counts as "may be in use".
