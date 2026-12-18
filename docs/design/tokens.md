# Design tokens — Hybrid (light-first)

Source: the "Tokens & components (Hybrid handoff)" board on the Tidewise design canvas, approved by the human in
Nov 2026 (Hybrid direction: Apple-like calm grouping + datasheet-style numbers). Transcribed 2026-11-09 (task 2.7).

- **In code, use token names, never raw hex.** Light values live in `crates/app/ui/theme.slint` (`Theme` global).
- Dark values are recorded here for later (milestone M9); the app is forced to light until then.
- Contrast is a test: `crates/app/tests/theme_contrast.rs` reads `theme.slint` and fails CI if any text pair
  below drops under 4.5:1.

## Rules

- **60-30-10.** Off-white page (60), ink, greys and white panels (30), one teal accent (under 10). Status colours
  sit outside the budget.
- **Amber = warning, red = permanent action.** Never decoration.
- **Teal = reversible** (Trash, turn off, stop). **Red = permanent** (delete, uninstall, end process). Neutral =
  cancel, details, navigation. Every red button names what it removes.
- **No shadows, blur, glow or gradients.** Depth comes from panel outlines and hairlines (keeps the software renderer cheap).
- **Every number in IBM Plex Mono.** Big numbers lead rows and panels, like a datasheet.
- Rows sit in one white panel separated by hairlines, never one card per row. Number first, then words, then one action.
- Settings accent choice (later) is limited to teal, blue and graphite, so it never collides with amber or red.
- The tide gauge is the only decorative element, and it carries data: level = sum of fixed points per problem
  (0 = perfect); under 30 calm, 30–60 choppy, over 60 rough.

## Colour tokens

| Token | Light | Dark | Used for |
|---|---|---|---|
| `bg` | `#F6F6F3` | `#141516` | Page background · the 60 |
| `surface` | `#FFFFFF` | `#1C1D1F` | Panels, lists, dialogs |
| `surface-2` | `#F2F1EC` | `#26272A` | Selected row, inset notes |
| `chip` | `#EFEEE9` | `#2A2B2E` | Neutral chips, letter tiles |
| `border` | `#E2E1DC` | `#2C2D30` | Panel outline |
| `rule` | `#ECEBE6` | `#2A2B2E` | Hairlines between rows |
| `control-border` | `#DAD9D3` | `#3A3B40` | Inputs, segmented controls, ghost buttons |
| `text` | `#18191C` | `#ECECE8` | Headings, values |
| `text-2` | `#3D4047` | `#C9CBCF` | Body text |
| `text-3` | `#5E636B` | `#A3A6AB` | Labels, help text, units |
| `accent` | `#0E6A6D` | `#4FB3B0` | Reversible actions, selection, tide · the 10 |
| `accent-hover` | `#0A5759` | `#6CC4C1` | Accent hover |
| `on-accent` | `#FFFFFF` | `#0B1414` | Text on accent buttons |
| `tide-fill` | `#D3E6E5` | `#1F3D3C` | Water in the tide gauge |
| `warning` | `#8A4F00` | `#E0A64A` | Warnings only (not decoration) |
| `warning-bg` | `#F6EBDA` | `#3A2C14` | Warning chip background |
| `note-bg` | `#FBF6EE` | n/a until dark mode (M9) | The keep-on and slow-connection notes (6.17) |
| `note-border` | `#F0E2CB` | n/a until dark mode (M9) | Their border |
| `danger` | `#B3261E` | `#C2362E` | Buttons for permanent actions |
| `danger-text` | `#B3261E` | `#F08A82` | Red text (permanent-action notes) |
| `on-danger` | `#FFFFFF` | `#FFFFFF` | Text on red buttons |
| `switch-off` | `#8C8B85` | `#6A6C71` | Switch track when off |
| `nav-active` | `#E6E5DF` | `#2A2B2E` | Current sidebar item |
| `data-indigo` | `#3F4FC0` | `#5A62DD` | Storage: your files · bar and its labels only |
| `data-teal` | `#00A59C` | `#00A59C` | Storage: apps and system · bar and its labels only |
| `data-plum` | `#B04A92` | `#B04A92` | Storage: caches, logs and Trash · bar and its labels only |

**Data colours** (`data-indigo`, `data-teal`, `data-plum`, added 18 Dec 2026, WBS 9.2a) are for the bar of Storage and
the squares and labels that name its parts. **Never for buttons**, and always with a name and a size beside them, so
colour is never the only way to tell the parts apart. They are separate from the accent so that a part of the bar is
never mistaken for an action. The bar's other parts use existing tokens: Counted so far `switch-off`, Still looking
`chip` with a `control-border` outline, Kept for the system `control-border`, Available `surface` with a
`control-border` outline, and Not counted stripes (below).

**Not counted stripes** are drawn as one thin diagonal `Path` stroke (`text-3`, 1.5 px, 45°) per stripe, 6 px apart,
on a `chip` ground, clipped to the part's rectangle (`clip: true`). Nothing is animated and no timer runs, so an idle
screen redraws nothing. They are the same Path code in the software and the GPU renderer (the sidebar icons are
Paths already), and the data comes from the layout's width and height only.

**`browse-row-height` (52 px, 9.2b)** is the height of one row of a browsed folder. The model scrolls by it (`ROW_HEIGHT` in
`storage_browse.rs`), so a layout test keeps the two equal. The browsing screen is not inside the page's scroll area: the
list scrolls on its own, shows at least three rows (156 px) and the actions bar (88 to 132 px, scrolling inside itself) is
always whole, from 928x480 up. Row text, the path parts and the bar have `min-width: 0` and the scroll areas use
`content-width: self.visible-width`: a long unbroken name is cut with … in a row and wraps in the bar, and never widens
either (found in 9.2b: before this it widened both past the window).

Dark mode keeps the same structure; the accent lightens to stay readable, teal buttons get dark text, red buttons
keep white text.

## Type

One family, two cuts: **IBM Plex Sans** and **IBM Plex Mono** (SIL Open Font License 1.1, embedded in the app,
unmodified; see `crates/app/ui/fonts/OFL.txt`). No other fonts.

| Role | Font · weight · size | Example |
|---|---|---|
| Page title | Sans 600 · 28 · tracking -0.015em | Clean up |
| Hero sentence | Sans 500 · 28 | Running well. |
| Dialog title | Sans 600 · 22 | Remove 12.0 GB for good? |
| Row title | Sans 600 · 15 | Old package downloads |
| Body | Sans 400 · 14 · line-height 1.55 | Nothing changes until you review it. |
| Label | Sans 400 · 13 · `text-3` | Selected to remove |
| Big number | Mono 400 · 32–42 · tracking -0.02em | 12.6 GB |
| Inline number | Mono 400 · 13–16 | 2.1 GB · 14% · 18.4 s |

## Shape and space

- Radius: **12** panels · **8** buttons, inputs, tiles · **4** chips · **99** switches.
- Spacing scale: **4 · 8 · 12 · 16 · 24 · 32**. Page padding **32 / 40**, gap between sections **24**.
- Touch targets at least **44 px**.
- Small icon buttons (e.g. clear search) draw a **28 px** square (`size-icon-button`, radius 4) inside a 44 px target.
- One list row is **64 px** (`row-height`); the app reads it to scroll the selected row into view.
- The install screens' list rows are fixed: **44 px** checkbox rows (`choice-check-row`), **64 px** radio rows
  (`choice-radio-row`), plus a 1 px separator between rows; the app reads both to keep the focused row in view.
- A review list row is **52 px** (`review-row`) plus its separator; the app reads it to scroll by one line.
- Content stretches to **1000 px** (`content-max-width`, tested to stay between 960 and 1040) and is centred beyond it.

## Layout rules

Decided 19 Nov 2026 after the 6.2 manual checks for the install screens; WBS 6.14 (4 Dec 2026) took them to the
update screen, Apps and Search. **Not for v0.1 (decided 6 Dec 2026):** rule 2 on Apps and Search, which stay full
width on wide windows.

1. **A button is never narrower than its text** plus its padding (`min-width` = the label's width + 2 × `space-l`,
   at least 44 px). A row that is too narrow moves things onto another line; it never squeezes a button.
2. **Content stretches up to a maximum width, then is centred** with equal margins (`content-max-width`). Things that
   belong to the content's right edge (the step indicator) line up with it, not with the window.
3. **Lists take the spare height.** Long lists sit in their own bounded boxes, direct children of the card's layout:
   each starts at a minimum (3 rows, or 96 px for a secondary list), the spare height is shared by `vertical-stretch`
   (65 for the main list, 35 for the secondary one), and no box grows past its content, so a short list stays short.
   The card's height comes from the layout, never from a subtraction of guessed sizes.
4. **Rows wrap instead of squeezing.** A summary line that does not fit beside its buttons stacks above them (compared
   with measured widths, no fixed breakpoint); long text wraps; a one-line description is cut with "…" only where the
   row height is fixed.
5. **The screen scrolls only when nothing else fits.** The card's buttons stay at the bottom of the card; the screen's
   scroll view is the last resort for a window shorter than the smallest card, so nothing is unreachable.

### How the rules show up (WBS 6.14)

- **One card width.** Every card of the install flow and the update screen is `content-max-width` wide, or the whole
  column in a narrower window. The width never follows the card's words.
- **pacman's details box** is a list box: at least 96 px, it takes spare height and never grows past its text.
- **Stages of a running job** are a grid: the names share a column as wide as the widest, each status follows its name.
- **Long text** uses `LongText` / `LongLines` (`widgets/long-text.slint`): it wraps at spaces, and a stretch with none
  (a path, a URL) breaks at the end of the line. Command rows wrap too; Copy takes the command unchanged.
- **Loading skeletons** show as many rows as fit: at least 3, at most 8.
- **The window** opens at 1040 × 520 (WBS 6.28): with a title bar and frame that fits the 1093 × 568 a 1366 × 768
  laptop at 125 % has under its panel. It opens with the icons-only sidebar.
- **The window** is at least 928 × 480. 480 is for a 1366 × 768 laptop at 125 % (about 541 high under Plasma's panel,
  less the title bar). 928 = 64 (collapsed sidebar) + 864 (the smallest Apps and Search: list 420, gap 24, details 340,
  padding 80).
- **The sidebar** is 220 px with the names from 1120 px of window width, and 64 px with icons only below it
  (decision 0018). 64 = 10 + a 44 px target + 10; the logo is the only mark left; there is one switch width, no
  animation, no toggle and no saved setting. Collapsed, an item shows its name beside it
  when the pointer has rested on it for about 500 ms, and when it holds the keyboard focus: the same dark chip
  (`text` ground, `bg` words, radius 4, 13 px) in the same place, drawn by `MainWindow` above the screen. Never when
  the sidebar is expanded.
- **The install card's percentage** stands at the right end of the title row, as on the update card.

Two traps in Slint 1.18, found by `crates/app/tests/layout_window.rs`:

- Wrapped text written inline in a block under `if` can keep one line's height. Make the block a named component.
- A hand-written `min-height` replaces the minimum that wrapped words ask for, and a short window cuts them off. Don't
  give one to an element that holds wrapping text.

## Data colours (graphics, 3:1)

Checked on every CI run by `every_data_colour_reaches_3_to_1_on_the_panel`. The bar sits inside a white panel
(`surface`), because bright teal is only 2.83:1 on `bg`.

| Colour on surface | Light | Dark (on `surface` dark `#1C1D1F`) |
|---|---|---|
| `data-indigo` | 6.79 | 3.39 (`#5A62DD`) |
| `data-teal` | 3.06 | 5.51 |
| `data-plum` | 4.95 | 3.41 |

## Contrast pairs (text on the surfaces it actually appears on)

Ratios from the approved board. Light values are re-checked by the contrast test on every CI run; dark values
get the same test when dark mode is built.

| Pair | Light | Dark |
|---|---|---|
| text on bg | 16.23 | 15.44 |
| text on surface | 17.58 | 14.24 |
| text-2 on surface | 10.38 | 10.38 |
| text-3 on surface | 6.05 | 6.91 |
| text-3 on bg | 5.58 | 7.49 |
| text-3 on surface-2 | 5.35 | 6.12 |
| accent on surface | 6.36 | 6.75 |
| accent on bg | 5.88 | 7.32 |
| on-accent on accent | 6.36 | 7.48 |
| warning on surface | 6.56 | 7.81 |
| warning on warning-bg | 5.57 | 6.27 |
| danger-text on surface | 6.54 | 6.96 |
| danger-text on bg | 6.04 | 7.54 |
| on-danger on danger | 6.54 | 5.44 |
| text-2 on chip | 8.94 | 8.71 |
| text on nav-active | 13.93 | 11.95 |
| bg on text (the collapsed sidebar's name chip) | 16.23 | n/a until dark mode (M9) |
| text-2 on control-border (a disabled button) | 7.34 | n/a until dark mode (M9) |
| text on note-bg | 16.34 | n/a until dark mode (M9) |
| text-2 on note-bg | 9.65 | n/a until dark mode (M9) |
| warning on note-bg | 6.10 | n/a until dark mode (M9) |
| accent-hover on tide-fill (the "pacman's default" tag) | 6.44 | n/a until dark mode (M9) |

Every pair is at least 4.5:1 (WCAG 2.x AA for normal text).
