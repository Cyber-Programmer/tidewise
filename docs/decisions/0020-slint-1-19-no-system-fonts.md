# 0020 — Slint 1.19.1, so the app and the package's check() start with no system font

- Status: **Accepted** (9 Dec 2026, built the same day on branch `fix/6.27-check-without-fonts`)
- Decided by: Bahauddin Hassan (human), chat decision of 9 Dec 2026, after the read-only step 1 of 6.27
- Task: WBS 6.27 (the package's `check()` must pass without system fonts)

## Context

`tests/container/run.sh` with no filter failed while building the package image: the PKGBUILD's `check()` runs
`cargo test --release --locked`, which runs `crates/app/tests/layout_window.rs`, and all 44 of its tests panicked.
VM packages were built with `--nocheck`, which hid it.

Step 1 measured it (container image of the build stage, `fc-list` = 0 fonts):

- The panic is `fontique-0.11.1/src/backend/fontconfig.rs:685`, `config.font_sort(&pattern, true).unwrap()` answering
  `NoMatch`. It runs when Slint makes its per-thread context (`i-slint-common/sharedfontique.rs:21`, `system_fonts:
  true`, not switchable), i.e. in the first `set_platform` / `MainWindow::new()`, before any text is drawn.
- It is **not test-only**. The release app, started with a fontconfig that lists no font, exits 101 with the same
  panic at `MainWindow::new`. An Arch system with no font package could not start Tidewise.
- Upstream fixed it: parley PR #717 (28 Jul 2026), in fontique 0.12.0 (9 Oct 2026). Slint 1.19.1 (24 Nov 2026)
  depends on fontique 0.12.0. Slint 1.18.1 depends on 0.11.1, and there is no 1.18.2.

## Options

| Option | Fixes the test | Fixes the app | Cost |
|---|---|---|---|
| **1. Slint 1.18.1 → 1.19.1** | yes | yes | a dependency change; 58 lock entries move |
| 2. A font package in `checkdepends` (`ttf-bitstream-vera`, 232 KiB) | yes | no | PKGBUILD change; hides the crash |
| 3. Skip the layout tests when no font is found | no (they do not run) | no | loses 44 layout checks in the package build |
| 4. `FONTCONFIG_FILE` pointing at the embedded fonts, set in `check()` | yes | no | PKGBUILD change; hides the crash |

## Decision

1. Option 1: `slint`, `slint-build` and `i-slint-backend-testing` are pinned `=1.19.1` in `crates/app/Cargo.toml`.
   Features stay as decision 0002 chose them; `compat-1-18` stays (1.19.1 has no `compat-1-19`).
2. **The Slint edition is not raised.** Slint 1.19 adds editions: language behaviour changes only apply when the
   project opts in. Raising it is a change of how the UI is read and gets its own task and review. Until then the
   inline `slint!` component in `layout_window.rs` (`paste_target`) carries
   `#[expect(deprecated, reason = …)]`: the macro warns "no `#[edition]`", and `#[edition = "1.18"]` would still warn.
   It is `expect`, so the line fails clippy and gets deleted on the day the edition is raised.
3. A guard stays in CI (`.github/workflows/ci.yml`, step "Layout tests with no system fonts"): the layout tests run
   once with `FONTCONFIG_FILE=tests/fixtures/fontconfig/no-fonts.conf`, a fontconfig with no font folder. It goes
   through the same `SlintContext::new` path as the app's start-up, so it guards both.

## Consequences

- The check ran red on 1.18.1 (44 of 44 `NoMatch`) and green on 1.19.1 (44 of 44 pass), same fixture, same machine.
- No layout figure changed: all 1742 workspace tests pass with the same counts as before. Headless screenshots of
  seven states at 1093x541 and 1300x800 differ in 0.05 to 0.3 percent of the pixels, nearly all by 16 of 255 or
  less (antialiasing); nothing moved (sheets in `target/screenshots/before` and `after`, not committed).
- 1.19 finds system fonts in the background and warns when the embedded font differs from `default-font-family`;
  ours is the same family ("IBM Plex Sans"), and no such warning appeared.
- Text a font does not cover (CJK in a package description, say) still falls back to system fonts when there are
  any. With none, such text shows missing-glyph boxes instead of a crash. Accepted.
- `Cargo.lock`: 5 packages added, 6 removed, 47 changed (list in the commit message `4bb4a10`).
- `cargo deny check`: licences, bans and sources pass. **Advisories fail on `serde_json 1.0.154`** (RUSTSEC-2026-0649,
  0650, 0659), exactly as they do on `main` before this change; Slint does not bring that crate. Not touched here.
  The ignores in `deny.toml` that name Slint 1.18.1 still match (none became unused); their wording is not changed.
- Decision 0002's text says 1.18.1; the version now is 1.19.1, the choices it records are unchanged.
- MSRV: Slint 1.19 needs Rust 1.95. The host and the build container have 1.99.1; CI uses stable.
