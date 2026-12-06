# 0018 — The sidebar shows icons only in a narrow window

- Status: **Accepted** (6 Dec 2026)
- Decided by: Bahauddin Hassan (human), design board M4CollapsedSidebar, decisions of 4 and 6 Dec 2026
- Task: WBS 6.14 (layout pass)

## Context

A 1366 × 768 laptop at 125 % scaling has about 1093 logical pixels of width. The window's minimum width was 1100 px
(220 px sidebar + 864 px for the smallest Apps and Search + the margin of 16), so it did not fit.

## Options

1. **Lower the minimum** and let Apps and Search be squeezed. Rejected: layout rule 1 and 4 (nothing squeezed).
2. **A sidebar that collapses to icons only** on narrow windows (chosen).
3. A toggle button with a saved setting. Rejected for v0.1: more state, and the width decides well enough.

## Decision

- Below **1120 px** of window width the sidebar is **64 px** (10 + a 44 px target + 10); from 1120 px it is 220 px.
  1120 = 220 + 864 + 36 spare. The 864 is the smallest Apps and Search, as the 928 px test measures it. One switch
  width, both ways; no animation, no in-between width, no toggle, no saved setting.
- Collapsed, the "Tidewise" word and "Arch Linux" hide; the logo stays. Every item is a 44 × 44 target with an 18 px
  icon. Accessible label, role (`tab`), checked state and Tab order are the same in both states.
- Collapsed, an item shows its name beside it when the pointer has rested on it for about 500 ms (a timer per item,
  reset when the pointer leaves), and when it holds the keyboard focus. Hover and focus are the same chip,
  `NavLabelChip`, in the same place: `text` ground, `bg` words, radius 4, 13 px (board M4CollapsedSidebar, card 3). If
  both apply to different items, the hovered one is named. The contrast pair `bg` on `text` is 16.23 and is in the
  contrast test.
- The chip is a child of `MainWindow`, drawn after the screen, so it is above it and not clipped by the narrow
  sidebar. It has no accessible role: each name is read once, from the item.
- **Changed on 6 Dec 2026, the same day:** the first build used Slint's `Tooltip`. It places the chip at the pointer,
  over the icon it names, and cannot be placed beside the item, so it was replaced by the timer and the shared chip.
- The window's minimum becomes **928 × 480** (64 + 864).
- **Apps and Search stay full width on wide windows for v0.1** (layout rule 2 does not apply to them yet).

## Consequences

- Slint's built-in `Tooltip` is not used. The timer runs on Slint's animation clock, so the tests move a mock clock
  (300 ms: nothing; 700 ms: the chip).
- The sidebar's state follows the window only: resizing across 1120 px changes widths and words, nothing else, so the
  current screen, focus and any open card stay (tested).
- Window sizes between 928 and 1119 px have 64 px of sidebar; tests for the laptop (1093 × 541) now run with it.
