# 0011 — pacman itself says whether it has a question (rule 10), and no downgrades

- Status: **Accepted** (28 Nov 2026)
- Decided by: Bahauddin Hassan (human)
- Task: WBS 6.20a (golden rules 2, 4, 5, 9, 10). The app half is 6.20b.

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

- Install: `pacman -Sw --dbpath /run/tidewise-helper-lists/ --cachedir /run/tidewise-helper-lists/check-cache/
  --logfile /dev/null -- repo/name…`, after copying the real lists into the private `sync/` (timestamps kept).
- Update: `pacman -Suw` with the same options, after the private `-Sy`, before the lists move.
- The cache folder is root's, mode 0700, made empty, refused if not empty afterwards, removed with `rmdir`.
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
- Until 6.20b the app can say Ready where the helper then refuses, and still asks the `mesa` question (Y-02).
- Where only one package can meet a need, pacman asks nothing, and an install no longer requires the request to name
  it (updates already allowed this, decision 0009). Golden rule 10 was reworded to match (human, 29 Nov 2026).
- **Open (review R-01, verified):** with `DBPath` moved in `pacman.conf` and the old folder left behind, the check reads
  the old installed packages and lists, and a provider nobody named gets installed. Awaiting a decision.
- Option 2 stays possible later.
