# Changelog

All notable changes to Tidewise are written here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/).

## [Unreleased]

### Added

- **Clean up**, a new screen: old package versions, installers of apps you uninstalled and app caches, with a review of
  everything before anything is removed; emptying the Trash; and removing old system logs.


## [0.2.0] - 2026-12-13

Removing apps: see what goes with a package before you uninstall it, and tidy up what nothing needs any more.

### Added

- **Uninstall**, with a review first: what you chose, what else is removed because nothing else needs it, and a
  warning when another app can use one of them optionally. If other packages need it, Tidewise says which ones and
  removes nothing.
- **Not needed tab** in Apps: packages that were installed for something that is gone. You tick the ones to remove.
- **Protected packages** have no Uninstall button, and Tidewise's root helper refuses them too: kernels, firmware
  and microcode, the bootloader, the desktop and sign-in screen, sound, network, `pacman`, `systemd` and `base`,
  and anything on pacman's `HoldPkg` list.
- **After-check notices:** after a removal Tidewise compares what pacman changed with the list you confirmed, and
  says so if something else was removed, something was left, or it could not check.

### Changed

- The helper protocol is now 3, and the job status format is 3.
- The password window's description and the reason shown for holding back shutdown now name removing too.
- When the check after a job is skipped, the done card says "pacman finished" and claims no result.
- Fixed after testing on a virtual machine: the gap above "Show all" on the Needed by card, the focus ring on the
  Not needed tab, Tab and Escape on the removal review, and when the Apps search says "It is installed, just not in
  this tab".

### Security

- The rules for removals are written down and enforced in the helper
  ([decision 0021](docs/decisions/0021-removal-rules.md)). Golden rule 10, that pacman never chooses for you, now
  covers removals.
- The removal job was reviewed before release ([7.4](docs/security/reviews/7.4-remove-job.md),
  [7.10](docs/security/reviews/7.10-group-name.md)).

### Known limits

Not in this release: cleaning junk, disk usage, performance and processes; AUR, Flatpak, Snap and AppImage
packages; an AUR package of Tidewise itself; dark mode and languages other than English.

- Settings files you edited stay behind as `.pacsave` files. Tidewise does not clean them up.
- The "Things to know" under 0.1.0 still apply.

## [0.1.0] - 2026-12-11

The first release: see your apps, find and install new ones, and update the system, on Arch Linux (x86_64).

### What works

- **Apps:** the installed packages with their sizes and whether you installed them or something else needed them.
- **Search and install** from the official repositories, including package groups (you pick the members) and the
  choice of provider when several packages can do the same job.
- **Update system:** a full update, never a partial one.
- **Show before change:** the exact list of packages is shown before anything happens, checked again just before
  it happens, and one password prompt covers the whole job. The app itself never runs as root.
- **Live progress** while a job runs. Shutdown and sleep are held back until it finishes.
- **Close and reopen:** a running job goes on when you close the window, and Tidewise shows it again when reopened.
- **Keyboard and screen readers:** the screens work with the keyboard, and lists, rows, details and buttons have
  names a screen reader can say.
- Plain words first, with technical details when you want them. If something fails, Tidewise says what happened
  and what you can do.

### Known limits

Not in this release:

- Removing apps, cleaning junk, disk usage, performance and processes.
- AUR, Flatpak, Snap and AppImage packages.
- An AUR package of Tidewise itself.
- Dark mode, and languages other than English.

Things to know:

- Installing from old package lists means two steps: update the system first, then install.
- You can pick at most 100 packages for one install. A larger group is installed in parts.
- Some updates need you to choose or confirm something that only pacman can ask: a package replacement, a package
  to remove, or a choice between providers. Tidewise then changes nothing and tells you to run
  `sudo pacman -Syu` in a terminal. A package that marks itself as a replacement blocks updates in Tidewise while
  it is installed.
- "Update system" cannot fetch the package lists when nothing is newer. On a system with no lists at all, Search
  shows the terminal command to get them.
- Arch news is not read for you: the update review shows its address.
- After you change packages in a terminal, Apps and Search notice when you switch screen, tab or sort order. A change
  of only "installed by you / as a dependency" is not noticed until a job or a restart.
- A screen reader does not announce that a job has finished, and the moving progress bar ignores the
  "reduce motion" setting.
- Closing the password window three times locks your account's password for about 10 minutes (an Arch default).
- On KDE Plasma, choosing Restart while a job runs can leave a black screen while the job goes on. Do not switch the
  computer off: see the troubleshooting guide, installed at `/usr/share/doc/tidewise/troubleshooting.md`.
- After a restart, why pacman failed is no longer recorded.

[Unreleased]: https://github.com/Cyber-Programmer/tidewise/compare/v0.2.0...HEAD
[0.2.0]: https://github.com/Cyber-Programmer/tidewise/releases/tag/v0.2.0
[0.1.0]: https://github.com/Cyber-Programmer/tidewise/releases/tag/v0.1.0
