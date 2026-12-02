# 0011 — pacman itself says whether it has a question (rule 10), and no downgrades

- Status: **Accepted** (28 Nov 2026)
- Decided by: Bahauddin Hassan (human)
- Task: WBS 6.20a (golden rules 2, 4, 5, 9, 10); the app half, 6.20b, is the last section.

## Context

Golden rule 10, as reworded on 29 Nov 2026: pacman must never choose for the user: whenever pacman would ask which
package to use, the request names the answer. The helper judged this with
its own rules (`provider_picks`, `real_choices`, shared-library matching, `-Ss` counts). Decision 0010 records five
review rounds, each finding a place where those rules and pacman differ (U-02, U-03, V-02, W-01, X-02, Y-02).

## Measured (throwaway containers, pacman 7.1.0.r9.g54d9411-3, `--network=none`)

- `-Sw` / `-Suw` with stdin at its end and no `--noconfirm`: pacman prints its provider questions, takes the default,
  answers **no** to "Proceed with download?" (exit 1) and fetches nothing.
- With `--ask <any value>` the same input answers **yes** and installs. A check must never carry it.
- `-Sw` on the real database takes `db.lck`; SIGTERM and SIGKILL leave it. A private `--dbpath` never takes it.
- Group, conflict, replacement, ignored-target, unresolvable and key-import prompts are all answered "no" or stop at
  end of input. `-Sw` does not check conflicts, and does not ask "Install anyway?" for an ignored target.
- **No downgrade warning** under `-Sw` / `-Suw`; under `-S` only for a target named directly. pacman downgrades a
  dependency without asking.

## Options

1. A separate check in the helper's private folder (chosen).
2. Drive the real run through its prompts: one lock window, no gap, but an interactive reader inside root code and a
   rewrite of rule 10 and decision 0006.
3. `-Sw --noconfirm` first: downloads before it can refuse (268 MiB for `firefox`).

## Decision

- **Database location first** (human, 29 Nov 2026; review R-01): every job runs `/usr/bin/pacman-conf DBPath`
  (`LC_ALL=C` only, stdin null) and stops with `unsupported_database_location` unless it names `/var/lib/pacman/`.
  Measured: a configured path comes back resolved and without the trailing slash (symlinks followed), the default with
  it; `RootDir` changes it; a folder that does not exist makes `pacman-conf` fail.
- Install: `pacman -Sw --dbpath /run/tidewise-helper-lists/check-<pid>-<n>/ --cachedir
  /run/tidewise-helper-lists/check-<pid>-<n>/cache/ --logfile /dev/null -- repo/name…`, in a new folder whose `sync` and
  `local` are links to pacman's real ones (**changed by 6.22, decision [0014](0014-lock-leftovers.md)**: until then the
  real lists were copied into the private `sync/` first, timestamps kept).
- Update: `pacman -Suw --dbpath /run/tidewise-helper-lists/ --cachedir /run/tidewise-helper-lists/check-cache-<pid>-<n>/
  --logfile /dev/null`, after the private `-Sy`, before the lists move.
- Each job gets a **new cache folder** (human, 29 Nov 2026; review R-03): root's, mode 0700, made with `mkdir`, so an
  existing one is never reused, and refused if not empty afterwards. Nothing removes it; `/run` is wiped at boot. An
  install's cache is inside its own check folder (6.22).
- **The check's package list must be the confirmed list** (human, 29 Nov 2026; review R-01, R-02): the table's
  `repo/name version` rows, or the one-line form's `name-version` words; otherwise `transaction_changed`.
- **Fail closed:** every line must be a known kind (`crates/pacman/src/check.rs`); otherwise
  `unrecognised_output`, with pacman's lines under Technical details.
- **No downgrades:** `/usr/bin/vercmp <installed> <new>` for each listed package installed at another version;
  empty environment, stdin null, version character allow-list, no leading `-`. `downgrade_not_supported`.
- The check has **no time limit** (like the private sync): killing it would leave the private lock.
- Removed from the helper: the provider and soname rules and the `-Ss` commands. Kept: `listed_replacements` (and its
  `-T`), and "the chosen package provides the dependency".
- pacman's version is not pinned in packaging.

## Consequences

- The check runs on a copy of the lists, the real run on the real ones. Another root process could change them in
  between; this is the same gap the dry run already has (threat model T-09).
- A new or reworded pacman message, or any warning not on the list (an unknown `pacman.conf` directive, for
  example), stops installs and updates until the list is extended. The container test that pins pacman's wording runs
  against a frozen package snapshot, so it fails only when the image is refreshed.
- A downgrade is refused even when it is what the user wants (a package from testing, or built by hand).
- Each version comparison costs one program start; an update of hundreds of packages spends several seconds in
  "checking" (estimated from the runner's 20 ms poll, not measured).
- ~~Until 6.20b the app can say Ready where the helper then refuses, and still asks the `mesa` question (Y-02).~~ Closed
  by 6.20b.
- Where only one package can meet a need, pacman asks nothing, and an install no longer requires the request to name
  it (updates already allowed this, decision 0009). Golden rule 10 was reworded to match (human, 29 Nov 2026).
- Tidewise does not work with a moved `DBPath`. That includes a `RootDir` with `DBPath` unset, and a `DBPath` that
  names `/var/lib/pacman` while it is a symlink elsewhere. A `RootDir` with an explicit `DBPath = /var/lib/pacman` is
  accepted: the database is the same one (re-review S-03).
- The one-line package list names no repository, so the same `name-version` from another repository would compare
  equal there; the table compares the repository too (re-review S-02). From 6.20b the app compares the same way.
- **R-04, kept fail-closed** (human, 29 Nov 2026): any warning not on the list stops installs and updates. WBS 6.8
  collects real warnings from real systems for the accept list.
- A leftover cache folder no longer blocks anything. ~~The two other leftovers of review R-03 still do, until a
  restart: a stale `<repo>.db.sig` in the private `sync/` and a private `db.lck` left by a killed job.~~ **Closed for
  installs by 6.22 (0014):** an install reads neither, so a stale private `.sig` and a private or killed check's
  `db.lck` cannot stop it. For updates both stay: the private `db.lck` refuses with "An earlier update was interrupted…,
  restart the computer" (right: `/run` is tmpfs); a stale private `.sig` is an accepted limit (threat model question 38 a).
- Empty cache folders add up, one per job (an install's inside its check folder, with two links), until the next boot.
- Option 2 stays possible later.

## The app's half (6.20b, accepted 29 Nov 2026)

- The app asks pacman the same way, as the user: `setpriv --no-new-privs fakeroot -- pacman -Sw` for an install, on
  `$XDG_RUNTIME_DIR/tidewise/check/` (`local` and `sync` linked to the real database, its own empty `cache/` and
  `db.lck`); `-Suw` for an update, on the private lists of 0008. Measured (`app_private_check.rs`): the user's check
  prints byte for byte what root's prints on a copy; the real lists are not written; the real `db.lck` is neither made
  nor needed.
- One judgment for both (`tidewise_pacman::judge_check`, `Listed::holds_exactly`, the `vercmp` steps).
- pacman's questions are the app's questions: its candidates, order and default, one at a time. Keeping the default
  shows the next printed question; another answer runs the check again (the later questions were asked under the
  default). At most 20 rounds. Shared libraries get the same card, worded by what they are for. Where one run asks
  about one name twice, only the first is shown.
- Gone from the app: `provider_picks`, `real_choices`, the candidate and fit search, the soname block, naming the only
  provider, the two-versions guess. A request names only what the user answered. Two questions about one name still
  block (the protocol holds one answer per name).
- Before the password: no downgrade (`vercmp`), unknown lines, a moved `DBPath`.
- **Where pacman cannot be asked** (no usable `XDG_RUNTIME_DIR`, no `fakeroot`, something planted in the folder, an
  update review on the real lists) the review says so. The helper asks in any case.
- **Known limit:** the app's `flock` cannot be handed to pacman as in 0008, because the check's stdin must be
  `/dev/null` (anything else could be read as an answer). If the app is killed in the middle of a check, a pacman still
  resolving could have its `db.lck` removed by the next app. A check downloads nothing and changes nothing, and ends
  at end of input as soon as it has resolved, so the window is small and harmless to the system. The same holds for
  the update check in `lists/` (review R-05).
- **Open (review R-03):** a default the user kept, made redundant by a later pick, is still named: an extra package on
  the review, or, if the two conflict, a real run that aborts with nothing installed.
- A request names no provider the user did not pick, and a provider candidate that is already installed is not named.
- An update review whose check fails or does not finish shows the failure; it does not fall back to older lists.

