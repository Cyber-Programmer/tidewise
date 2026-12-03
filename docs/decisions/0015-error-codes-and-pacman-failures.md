# 0015 — The helper's stops are codes; pacman's failures are told apart by the app

- Status: **Accepted** (2 Dec 2026)
- Decided by: Bahauddin Hassan (human), on the plan and at gate 1 of WBS 6.7a (words: board M4ErrorStates)
- Task: WBS 6.7a (golden rules 2, 4, 5, 10; threat model T-15, T-26)
- Changes: `ErrorKind` and `PROTOCOL_VERSION` of the helper protocol; the app's words for a failed job (decisions 0005,
  0011, 0013 and 0014 name some of them).

## Context

Everything that was not one of thirteen named `ErrorKind`s reached the app as `PacmanFailed(text)`: pacman's own stderr,
but also thirteen fixed sentences of the helper's own, `private_lock_left` and the lists texts. So the card said "The
package manager stopped with an error … Check Apps to see what is installed" even when pacman never ran and nothing had
changed, and the useful advice sat only under "Technical details" (seen in the 6.22 VM check, step 3). Only a failed
download had its own card (6.5).

## Measured first (`642f14e`, pacman 7.1.0, fixtures in `tests/fixtures/pacman-failure/`)

14 cases in the test container (disk full before, while downloading and after changes; a conflicting file nobody owns,
one an installed package owns, two new packages, an update; a signature by an unknown key, an untrusted key and a
marginally trusted key; a damaged signature and checksum; a refused connection). What decided the design:

- The helper's `-Sw` check ends at "Proceed with download?" and never downloads, so **every failure comes from the real
  run**; `--print` passes in every case.
- **The closing line does not tell the cause.** `(invalid or corrupted package (PGP signature))` covers unknown trust,
  marginal trust and a damaged file; `(failed to retrieve some files)` covers a refused connection **and a full disk**;
  a missing key ends with `(unexpected error)`. The lines before it decide.
- Under `--noconfirm --ask 66` pacman's "File … is corrupted … Do you want to delete it?" takes its default: **the cached
  package and its signature are deleted.**
- **A failure can come after changes and the helper then sends no notice.** pacman registers the package it failed to
  unpack (`pacman -Q` lists it) and still prints "no packages were upgraded". The counts cannot see it.

## Decision

### A. The helper's own stops are a closed code (protocol and helper)

`ErrorKind::HelperStopped(StopReason)`, 21 codes, no free text, one `u8` (the exit status of a pacman that ended
without a message). `PacmanFailed(Details)` is only pacman's own stderr: a run that ended without words is `TimedOut`,
`SilentExit` or `KilledBySignal`, never a sentence made to look like pacman's. Each code keeps its old English sentence
as `StopReason::technical_text()`, which the app shows under "Technical details" with the code. `code()` is the name on
the wire and in the journal (`TIDEWISE_STOP_REASON=<code>`, a fixed name, never the exit status).
`may_follow_the_real_run()` is true for six codes (the runs of a live pacman); it lets the app say "nothing was changed"
only where it is true. No catch-all arm anywhere: a new reason does not compile until it has a name, a text and an
answer.

`PROTOCOL_VERSION` is 2. App and helper ship in one package, but the final line has a new vocabulary: a mixed pair is
refused at the request as `VersionMismatch` instead of one reading `helper_stopped` as garbage. The app's words for
that: "Tidewise was updated while it was open. Close it and open it again." `STATUS_FORMAT` stays 1: a status file of
the old format reads correctly under the new vocabulary (a strict subset), and an old app reading a new one gets
`Malformed` (unusable, fail safe). Shown by tests: the three status fixtures written before 6.7a (`running.json`,
`finished-ok.json`, `finished-error.json`) still read, `a_helper_stop_round_trips_in_a_status_file_and_an_old_result_still_reads`
reads an old `pacman_failed` result and refuses an unknown reason as `Malformed`.

### B. pacman's failures are told apart by one pure function (pacman crate, no helper change)

`judge_failure(stderr) -> Failure { kind, before_changes, during_sync }`, kinds `DiskFull`, `WriteFailed`,
`FileConflict`, `KeyringOutdated`, `DamagedDownload`, `Download`, `Other`. The lines before pacman's closing line decide
the kind (a partition too full, a retrieve that failed writing, "exists in filesystem", a signature line, "required key
missing from keyring", "could not extract … (Write failed)"); the closing line is the stage and must be one the kind can
end with, or the answer is `Other`. `before_changes` comes only from pacman's own closing line, never for `WriteFailed`.
All deciding lines must agree; a signature reason that was not measured (an expired key) or two causes give `Other`.
`Other` keeps today's generic card. The download judgement of the app moved into it (`Download`).

Fuzz target `failure`; the measured stderr is its seed; `measure_failures.rs` re-checks all of it against real pacman and
the real helper on every container run.

### C. What a card may say changed

Cause, then what changed, then what to do. "Nothing was changed." only where pacman's closing line proves it stopped
before the first package, or the stop cannot come from the real run (`may_follow_the_real_run`), or the helper's own
counts say no package of the list was installed. A count of something changed (a removal, or fewer than all not
installed) beats any words. An update says **"No package was changed."** (never "Nothing"): its real run comes after the
refreshed lists were moved in, and those changed. "Nothing" is kept for the refresh of the lists itself, for what comes
before any job, and for `repository_stopped_signing` (found by `check_signatures` before anything is staged).
`WriteFailed` never says "nothing". Review decisions of 2 Dec: `timed_out`, `killed_by_signal`, `silent_exit` and
`output_not_read` never say "nothing" whatever the counts (a pacman killed while it unpacks leaves files no count can
see), and `work_folder_unusable` follows the counts like the others (every command, the `-D` step included, uses the work
folder); `job_folder_unusable` is only looked at before any job starts and says "Nothing was changed."

### D. The keyring card

For a signature the keyring cannot trust, the card explains and shows Arch's documented fix as a Copy row:
`sudo pacman -Sy --needed archlinux-keyring && sudo pacman -Su`, then "try again in Tidewise". Never a button that runs it
(golden rule 4: Tidewise never runs `-Sy` on the real lists). A damaged download gets no command; it says the file was
removed (measured).

## Consequences

- The wire grows one variant and one enum; the helper's allow-list of **actions** does not change. The helper sends less
  text, not more: its fixed sentences are not in the protocol any more, so nothing in an event line can be a path.
- A new pacman message is `Other` until measured; nothing is guessed. Expired and revoked keys, a key a key server knows
  (no network in the container) and a reworded pacman message are the known gaps (fixtures README).
- The update words for a half-written package say "update again in Tidewise, then reinstall the package the technical
  details name (sudo pacman -S <name>)": a lone `-S` after the failed update refreshed the lists would be a partial
  upgrade (review R-03, the human's decision).
- `pacman_not_started` and `command_not_built` say "Check Apps" because the `-D` step after a real run cannot be told
  from an early failure by the code. The `-D` step could get its own code later.
- Not in this task (6.7b): pkexec exit codes and `pam_faillock`, the body of `CannotProtectJob`, the unknown-result card,
  the troubleshooting document. (Done in 6.7b: decisions 0012 and 0016.)
