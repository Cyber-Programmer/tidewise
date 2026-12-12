# 0021 — Removal rules

- Status: **Accepted** (12 Dec 2026)
- Decided by: Bahauddin Hassan (human)
- Task: WBS 7.6, and the research half of 7.1 (golden rules 5, 8, 10)

## Context

M5 adds removing apps and orphans. Rule 8 forbids removing protected things, and rule 10, as worded before this record, allowed
`--noconfirm` only for a transaction with **no removals**, so no removal could run at all. Before any code, real pacman
was measured (test container, pacman 7.1.0, `tests/container/tests/pacman_removal.rs` and `pacman_protected.rs`,
fixtures in `tests/fixtures/pacman/container/`), and real package names were read on the test VM (**VM, Plasma 6.8.4**,
`tests/fixtures/pacman/vm/`, read-only, ordinary user).

## Measured

"Dry run" is `pacman -Rs --print --print-format '%n %v'` as an ordinary user.

1. The dry run works without root and changes nothing. It ignores a `db.lck` in the database folder it is given
   (tried on a private folder; pacman's real lock was never made).
2. A needed target: exit 1, one `:: removing X breaks dependency 'D' required by Y` line per dependent on stdout, the
   `error:` line on stderr. `D` can be a `provides` name, or versioned (`pipewire=1:1.6.12-1`, VM). **`-Qi`
   "Required By" is not the same list:** it also names dependents whose need another installed package still meets (VM:
   `wireplumber` lists `kwin` and `pipewire-pulse`, the refusal names neither; reproduced with dummies).
3. `-Rs` takes dependencies nothing else needs and keeps explicitly installed ones. It **also removes a dependency that
   another package needs only optionally**. The dry run does not say so; only the real run does.
4. `HoldPkg` is `pacman glibc` here. `-R pacman` fails on dependencies first. A held package in the list: the dry run
   itself stops at `HoldPkg was found in target list. Do you want to continue? [y/N]` (stdout, exit 1, no list), and
   `--noconfirm` answers No, removing nothing.
5. A group name removes every member, with no question about which. A package of the same name wins over the group.
   Without `--noconfirm`, end of input is not a yes.
6. `-Rs` saves an edited `backup=` file as `.pacsave` and warns on stderr; an unedited one is removed. `-Rns` would
   delete the edit.
7. `-Qdtq` leaves out an optionally required package, `-Qdttq` lists it. `-Qdtq` also leaves out an orphan's own
   dependency, which `-Rs` then removes too.
8. A real `-Rs --noconfirm` removed exactly the printed list, and the helper's `removed_names` counts the same set.
9. Two targets, one needing the other, go in one transaction, in either order.
10. Every dependent gets its own line.
11. A target that is not installed: `error: target not found: X`, nothing on stdout even if other targets exist, exit 1.

On the VM: `linux` owns `/usr/lib/modules/7.3.8-arch1-1/pkgbase`; the display manager is `plasma-login-manager` (not
SDDM), found through `/etc/systemd/system/display-manager.service`; `plasma-workspace`, `plasma-desktop`, `pipewire`,
`wireplumber`, `networkmanager` and the display manager are each refused by pacman because something installed needs
them; `/boot` cannot be read without root.

## Options

**The command.** `-Rs` (chosen) or `-Rns`, which also deletes edited settings files (against rule 7's spirit). `-c`
removes whatever depends on the target and `-d` skips dependency checks: never.

**An optionally required dependency (finding 3).** Warn and name the app (chosen), or refuse the removal, which would
block many ordinary removals.

## Decision

**The human's, 11 Dec 2026**

- Remove with `-Rs`, never `-Rns`.
- A target that another installed package needs is refused, and the card names who needs it. Never `-c`, never
  `-d`/`-dd`.
- Orphans are `pacman -Qdtq`.
- The protected check runs on the **full** list pacman prints: the targets and what `-s` pulls in.

**The human's, 12 Dec 2026, from the measurements**

- **Targets** are installed package names, each checked against `pacman -Qq` before the dry run; never a group. A name
  that is both a package and a group is allowed, because pacman takes the package (5). A name that is not installed
  gets its own card, because pacman would print no list at all (11). *(Changed 12 Dec 2026, WBS 7.10: a name that is
  also an installed group's is now refused; see the dated note below.)*
- **The "needed by" card** names the dependent packages (all of them), never only the dependency name, which may be a
  `provides` name (2, 10). They come from the refusal's lines, not from "Required By".
- **Optional use** (3): for **every** package on the dry-run list, picked or pulled in, read `-Qi` "Optional For",
  leave out apps that are themselves being removed, and warn on the review with the app's name, in different words for
  "you picked it" and "it goes too". The same applies to removing orphans.
- **HoldPkg** (4): `pacman-conf HoldPkg` is part of the protected set, matched as the shell patterns pacman allows, so
  the app refuses those names before pacman's dry run. A dry run that stops at the HoldPkg question (exit 1, no list)
  is a **refusal**, not a parse failure.
- **Settings files** (6): the review says in general that edited settings files are kept as `.pacsave`. The dry run
  does not know which.
- **Orphans** (7): the confirm list is the `-Rs` dry run of the chosen `-Qdtq` names, never the `-Qdtq` list itself; a
  protected orphan is shown without a tick and is never sent. *(Changed 12 Dec 2026, the human's decision: option A,
  design board card 10. Before, it was the dry run of all the `-Qdtq` names, where one protected orphan refused the
  whole orphan removal.)*

**The shape of a removal (design for 7.2 and 7.3; nothing is built)**

- The app: `-Qq` check, `-Qg` check (no target is an installed group's name, 7.10), protected check on the targets, dry run, protected check on the full list, review.
- The helper repeats all of it as root, immediately before acting, and refuses unless the dry run equals the confirmed
  list (rule 5). Then exactly `pacman -Rs --noconfirm -- <targets>`, one password prompt. No `--ask`: the only question
  a removal was seen to ask besides the final one is HoldPkg, and it must stay No.
- Reading the dry run, failing closed: a list (exit 0); "breaks dependency" lines (needed); the HoldPkg question
  (held); `target not found` (not installed); anything else is a failure.
- Afterwards the helper's `pacman -Q` check expects **exactly the confirmed set** to be gone (today it counts any
  removal).

## Protected families

The set is computed by the helper itself (never taken from the request) and by the app for the review, from one shared
list. **Every name on the dry-run list** is checked; one protected name refuses the whole removal.

**Why only top-level packages need listing** (measured): without `-d`, pacman refuses to remove what an installed package
needs, so the dependencies of a protected package are guarded already. **Why the full list is checked** (measured): `-s`
can pull an unneeded protected package (a kernel installed as a dependency) into the list. The guard does not cover
**optional** dependencies (finding 3): a protected app's optional helper can go, with the warning.

| Family | How it is detected | Measured |
|---|---|---|
| Core | Fixed: `base`, `pacman`, `systemd`, `glibc`, plus `pacman-conf HoldPkg` (shell patterns). The journal, `systemd-boot` and `systemd-networkd` are inside `systemd` | container |
| Kernels | Every package that owns a `/usr/lib/modules/*/pkgbase` file (`-Qoq`, one file at a time; a file no package owns is a leftover and is skipped; any other failure refuses the removal) | container, VM |
| Bootloader | Fixed: `grub`, `refind`, `limine`, `syslinux`, `efibootmgr` (and `systemd`) | only `efibootmgr`, `systemd` installed in the VM |
| Desktop session | See below | VM (Plasma only) |
| Audio | Fixed: `pipewire`, `pipewire-audio`, `pipewire-pulse`, `pipewire-alsa`, `pipewire-session-manager`, `wireplumber`, `pulseaudio` | VM, except `pipewire-alsa`, `pulseaudio` |
| Network | Fixed: `networkmanager`, `iwd`, `dhcpcd`, `wpa_supplicant` | `networkmanager` only (VM) |
| Kernel firmware and microcode (in the Kernels family) | Fixed: `amd-ucode`, `intel-ucode`, `linux-firmware`, plus the pattern `linux-firmware-*` | names only (sync databases) |

*(Added 12 Dec 2026, the human's decision after review R-05 of WBS 7.4.)* Nothing depends on the microcode packages or on
`linux-firmware`, so pacman would let them go, and the next start could fail or come up without hardware (not measured:
what `/boot` holds is still unknown, question 52). They belong to the Kernels family; the card words them as "your
kernel's firmware or microcode". The pattern covers the split packages (19 in `core` on 12 Dec 2026) and later ones, and
uses the same matcher as `HoldPkg`. `sof-firmware` and other `*-firmware` packages were not decided and stay removable.

**Kernels: ownership, not names.** A dummy kernel without "linux" in its name was found by ownership; a `linux*` name
match missed it and caught `linux-api-headers`, which is not a kernel.

**Bootloader: names, not detection.** Finding the loader in use means reading `/boot`, which the app cannot (VM:
permission denied). A name can only ever match an installed package. Cost: an unused loader cannot be removed here.
What `/boot` holds is not known (threat model question 52; a check is planned for WBS 7.9).

### Desktop session

- **A. Fixed list, plus the display manager found on the machine (chosen).** Protected: the session packages of the known
  desktops (`plasma-workspace`, `plasma-desktop`, `kwin`; `gnome-shell`, `gnome-session`, `mutter`; `xfce4-session`,
  `xfwm4`, `xfce4-panel`, `xfdesktop`; `cinnamon`, `cinnamon-session`, `muffin`; `mate-session-manager`, `marco`,
  `mate-panel`; `lxqt-session`; `budgie-desktop`; `sway`; `hyprland`), the known display managers (`sddm`,
  `plasma-login-manager`, `gdm`, `lightdm`, `greetd`, `ly`, `lxdm`), and whatever package owns the unit behind
  `/etc/systemd/system/display-manager.service`. No environment is trusted and the answer is the same in the app and in
  the helper. Cost: a second desktop nobody uses (the VM's Xfce) cannot be removed with Tidewise, and a desktop not on
  the list is protected only by what needs it.
- **B. Detect the running session** (logind, then the session's processes and their owners). Lets an unused desktop go,
  but is much more parsing of outside data in root code, and finds only who is logged in now: another user's desktop
  would be removable.
- **C. A in the helper, plus the app's `XDG_CURRENT_DESKTOP`** to word the card ("this is your desktop"). The
  environment is the caller's, so it may change words, never the decision. Can be added to A later.

**Accepted (12 Dec 2026): A.** C is an idea for M9.

**The protected-desktop card** explains why the package is protected and shows the removal command as a **Copy row**,
never a button, like the lock card: a person who really means it can run it themselves.

Only the Plasma names and `plasma-login-manager` were measured. The GNOME, Xfce and all other desktop and display-manager
names stay **unmeasured** until 7.1 checks them against the package database.

## Golden rule 10, as amended (12 Dec 2026)

Before, `--noconfirm` needed "no removals", so no removal could run. `CLAUDE.md` and `docs/PLAN.md` §3 now say:

> **`--noconfirm` only for a transaction the helper has verified:** that rule holds and a `--print` dry run equals the
> confirmed list; then either there are **no removals** (install, update), or it is a **removal**: `-R` with exactly one
> `-s` (never `-ss`, `-c`, `-n`, `-u`, `-d`/`-dd`), every target the name of an installed package (a name that is also
> an installed group's is never a target), and no package on the list protected (rule 8, decision 0021).

- **Exactly one `-s`** (`pacman(8)`): given twice it also removes dependencies the user installed explicitly. `-u`
  removes only the targets nothing needs, so a needed target would be dropped silently instead of refused.
- **Targets** are installed package names, none of them the name of an installed group (dated note below).
- **"Rule 8, decision 0021"**: HoldPkg is protected by this record, not by rule 8's own list.
- **A transaction is either "no removals" or a removal, never both.** Replacements during an update (WBS 7.5) both
  install and remove, so they need their own later decision; this one does not allow them.

**Dated note, 12 Dec 2026 (WBS 7.10, review 7.4 R-03; the human's decision, option B).** This reverses one consequence
of finding 5: a name that is both an installed package and an installed group is now **refused**, by the app's dry run
and the helper's alike, before the protected check and pacman's dry run. pacman takes the package, but if another process
removed that package between the helper's dry run and its real run, `-Rs` would take every member of the group, which
nothing had checked; `local/<name>` does not prevent it (measured).

Measured cost, 12 Dec 2026: of 107 group names in the sync database, 2 are also package names (`kdevelop`, `rhvoice`);
none of the groups installed on the development machine or in the test image is. Someone with one of those two installed
removes it in a terminal (`sudo pacman -Rs <name>`). A group that is not installed does not count: `-R` reads the local
database only.

Still open (review 7.10 R-05): after the helper has read `-Qg`, the target's name can become an installed group while the
target itself goes away, and `-Rs` then takes every member. It can be two changes by another root process, or one
transaction that installs a package in a group of that name and removes the target (not measured). It is reported only
afterwards, and no unprivileged caller can cause it.

## Consequences

- A removal is one transaction however many packages it holds (9).
- The optional-use warning needs one `-Qi` read for the listed packages (`-Qi` takes several names in one call).
- A held package that `-s` pulls in cannot be named on the card: the refusing dry run prints no list.
- The user's edited settings files stay behind as `.pacsave` files that Tidewise does not clean up.
