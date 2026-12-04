# 0017 — Slint's testing backend for layout tests

- Status: **Accepted** (4 Dec 2026)
- Decided by: Bahauddin Hassan (human), on the plan and at gate 1 of WBS 6.14 step 2
- Task: WBS 6.14 (layout pass)

## Context

The layout faults (cards that cut off their content, long text that widens a card) could only be seen by hand. A test
needs the real window's sizes, measured with the app's own fonts, without a display.

## Options

1. **Manual checks only**, in the VM. No new dependency; every fault is found late, by a person.
2. **`i-slint-backend-testing`**, Slint's own headless backend, as a dev-dependency.

## Decision

Option 2: `i-slint-backend-testing = "=1.18.1"` under `[dev-dependencies]` of `tidewise-app`, default features. It is
pinned exactly, because it is an internal Slint crate that must match `slint` 1.18.1; the two move together.

`build.rs` writes a second copy of the UI with debug info (`main_with_debug.rs`), which only the tests include. It is
written in release builds too, because the package's `check()` runs `cargo test --release`.

## Measured (4 Dec 2026)

- `Cargo.lock`: 544 packages before and after. `cargo deny check` passes. Licence: the same choice as `slint`.
- Release build of the app: 47.5 s without the second UI compile, 49.4 s with it (averages, alternating runs). The
  binary has the same size, 38,899,544 bytes.
- Text is measured with the embedded Plex fonts: "Install dbeaver" button 129 px. The crate's README says it uses a
  fixed font size; in 1.18.1 that holds only for the family "FixedTestFont".

## Consequences

- The tests can't see: elements scrolled out of sight, the window's minimum size (read from `main.slint` instead),
  drawing, focus rings, the compositor, a screen reader. Those stay manual checks.
- A Slint upgrade now moves this crate too, and may move the pixel figures in the tests.
