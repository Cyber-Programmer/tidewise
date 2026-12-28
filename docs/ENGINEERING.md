# Engineering practices (v2, Arch-only rebuild)

`CLAUDE.md` holds the short rules; this file holds the detail and the reasons.

## 1. Test-driven development

Every behaviour change: **red → green → refactor**.
1. Write the test, run it, show it failing for the right reason (an assertion, not a compile error).
2. Write the smallest code that passes. 3. Clean up with tests green.

Two commits per change: `test(scope): … (red)` then `feat|fix(scope): …`.

| Layer | What | Where |
|---|---|---|
| Unit (most) | Parsers from fixtures, size maths, view models, helper validation | `#[cfg(test)]` next to code |
| Integration | Real pacman in an Arch container; helper end to end as root in a container | `tests/container/` |
| Visual | Screens checked against the design | design check (set up in M2) |
| Manual | Things a test can't open, e.g. a real window on the desktop | recorded in `docs/progress.md` as a bent rule |
| End to end (few) | Install the PKGBUILD on a clean Arch VM, run the main flows | manual checklist |

Rules: deterministic tests (no clock/network/randomness without a fixed seed); a flaky test is a bug;
never weaken or delete a failing test to get green. **Never run real destructive pacman commands on the host** —
use fixtures or the container.

UI rule: keep logic out of `.slint` files and out of `main.rs`. Put it in `core`/`pacman` or a view model,
where it can be tested; the window then only displays tested values.

## 2. Security

Based on Microsoft's SDL: threat modelling, static analysis, fuzzing, independent review, pen testing.

- **Threat model** `docs/security/threat-model.md` (STRIDE), updated whenever a milestone adds a privileged
  action, a file write, a parser of outside data or a network call. Each threat: defence + the test proving it.
- **Static analysis every CI run:** clippy `-D warnings` and `cargo deny check` (RustSec advisories — the same
  database `cargo audit` uses — plus licences, bans and sources; config in `deny.toml`).
  `#![forbid(unsafe_code)]` in `crates/helper*`.
- **Banned calls (`clippy.toml`, from 5.4):** `std::process::Command::new`, `std::fs::remove_file`, `remove_dir`,
  `remove_dir_all` and (5.4b) `std::fs::rename` and rustix's `fs::unlink`, `unlinkat`, `rmdir`, `rename`, `renameat`,
  `renameat_with` (a rename deletes the file it replaces) are `disallowed-methods` for the whole workspace, so a new program start or
  deletion fails clippy until a person reads it. Allowed only in: the two functions that build the pacman command
  (`pacman_command` in `crates/pacman/src/run.rs` and in `crates/helper/src/runner.rs`), the app's start of the
  helper (`helper_command` in `crates/app/src/helper_run.rs`: `/usr/bin/pkexec`, 6.4b), the app's start of the file
  manager's call (`open_folder_command` in `crates/app/src/open_folder.rs`: `/usr/bin/busctl --user`, 9.8, T-39), the helper's one deletion
  point (`remove_work_file` in `crates/helper/src/removal.rs`), its one removal from a package cache folder (`unlink_seen` in
  `crates/helper/src/cache_folder.rs`: rustix `unlinkat` of a regular package file, `.sig` or archived journal file,
  relative to a folder opened with `openat2` and no link followed; decision 0022), the helper's start of its own job scope (`launch_command`
  in `crates/helper/src/protect.rs`: `/usr/bin/systemd-run`, decision 0012), the journal reader's `journal_command`
  (`crates/journal/src/read.rs`: `/usr/bin/journalctl --file <f> --header`, empty environment but `LC_ALL=C`, no input,
  5 s limit; run by the app's reader as the user and by the helper's trim as root; decision 0022), the app's one deletion point (`remove_stale_lock` in
  `crates/pacman/src/private_lists.rs`: only the locked private folder's own `db.lck`, under its `flock`; the folders
  are `tidewise/lists/` and, from 6.20b, `tidewise/check/`; decisions 0008 and 0011), the app's removal of one entry of an
  open folder under `~/.cache` or a Trash (`unlink_entry` in `crates/core/src/delete.rs`, WBS 8.2, decision 0022; as the
  person, never root), the app's one move of a person's item to a Trash (`rename_into_trash` in
  `crates/core/src/trash_move.rs`, WBS 9.6, decision 0023: rustix `renameat_with` with `RENAME_NOREPLACE`, between
  folders held open, as the person), the helper's two renames
  (`replace_list` in `crates/helper/src/lists.rs`, decision 0007, the real `sync/` only since 6.22 / decision 0014; `replace_status_file` in
  `crates/helper/src/job_status.rs`, decision 0013), the app's one rename (`replace_shown_file` in
  `crates/app/src/shown_store.rs`, WBS 6.25b), each
  crate's test `TempDir`, a few named test
  functions, `crates/helper/tests/release_pkgbuild.rs` (WBS 6.9: its `run`, which starts bash, tar and sha256sum, and
  its temporary folder's `drop`), and the container-test crate (one crate-wide allow in its `Cargo.toml`). Each
  exception is `#[expect(clippy::disallowed_methods, reason = "…")]` on one function: `expect`, not `allow`, so an
  exception that no longer matches anything fails clippy too. The read side's `pacman_command` starts `pacman`,
  `pacman-conf`, `vercmp` (6.20b) and `setpriv` (which becomes `fakeroot` and pacman), all by absolute path. **Trap:** clippy answers from its cache after
  `clippy.toml` changes and reports nothing; `touch` a source file in each crate (or `cargo clean -p <crate>`) and use
  `cargo clippy --keep-going` to see every hit at once.
- **Fuzzing:** `cargo fuzz` targets for the helper's JSON request and every pacman / `/proc` parser.
  ≥ 10 minutes each before a milestone closes; crashes become regression tests (needs nightly).
- **Hostile-input table for the helper:** `--force`, `--`, `../`, `*`, absolute paths, NUL bytes, unicode
  look-alikes, empty, 10 000 names, deeply nested JSON, oversize request, package names starting with `-`.
- **Privilege tests (container):** refuses unknown actions, never runs a shell, clears env, leaves files outside
  its allow-list untouched, re-checks the confirmed list (TOCTOU), refuses symlinked cache paths.
- **pacman-specific:** no partial upgrades (golden rule 4) has a test; lock file never touched; protected
  packages refused in the helper, not only the UI.
- **Adversarial review:** before helper/polkit work is done, a fresh subagent reviews the diff against the threat
  model and writes findings to `docs/security/reviews/`. The human still reviews every line.
- **Before v1.0:** human runs `docs/security/pentest-checklist.md` on a VM; ask for an outside review of helper + polkit.
- **Supply chain:** every new dependency needs the human's OK and a decision record if it's big (e.g. Slint);
  `Cargo.lock` is committed; GitHub Actions pinned to commit SHAs, least-privilege tokens, `SECURITY.md`, signed tags.

## 3. Small, reviewable changes

One task = one focused change; each commit understandable in a few minutes. Conventional Commits with scope.
Each commit builds and passes tests, except a `(red)` test commit. Never mix refactor with behaviour change.
Review every change with `git --no-pager diff` (local) or the pull-request diff (GitHub) before it lands.

## 4. Decisions, docs, history

Decision records in `docs/decisions/` (context, options, decision, consequences). `CHANGELOG.md` (Keep a
Changelog), SemVer. Blameless postmortems in `docs/postmortems/` when something goes wrong.

## 5. Budgets (they are tests)

| Budget | Limit |
|---|---|
| Idle memory (software renderer) | ≤ 40 MB PSS |
| Idle CPU on Home | < 2 % of one core |
| Live stats refresh | ≤ 1 per second, paused when window hidden |

## 6. Accessibility and plain language

Real buttons and labels, full keyboard use, 4.5:1 contrast, reduced motion honoured, plain language first,
technical detail behind the switch. Every screen has empty, loading and error states.
