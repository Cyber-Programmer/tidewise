# Tidewise

A safe, plain-language PC manager for **Arch Linux**: install and update apps, remove what you don't need,
clean up junk, see what uses your disk, and watch your system's performance — all in one window, with the
technical details one switch away.

> **Status:** working now: the apps list, search, install, system updates, removing apps and, from v0.3.0, **Clean up**
> (old package files, app caches, the Trash and old system logs). Disk usage and performance come later: see
> [`docs/PLAN.md`](docs/PLAN.md). What works and what does not is in [`CHANGELOG.md`](CHANGELOG.md).
> The previous multi-distro version is kept under the git tag `archive/old-v1` for reference only.

## Install

For Arch Linux on x86_64. You build the package on your own computer from the release's `PKGBUILD`. That needs
`base-devel` and `cargo` (the `rust` package, or `rustup` with the stable toolchain):

```bash
sudo pacman -Syu --needed base-devel rust    # with rustup instead: leave out rust
```

Then, in a new, empty folder:

```bash
mkdir tidewise && cd tidewise
curl -LO https://github.com/Cyber-Programmer/tidewise/releases/download/v0.2.0/PKGBUILD
less PKGBUILD     # read a PKGBUILD before you build it
makepkg -si
```

`makepkg` downloads the source of that release and checks its checksum, downloads the Rust crates, builds, runs the
tests and installs the package (`-s` installs the other dependencies first). It takes several minutes. Start
Tidewise from your application menu or with `tidewise`. To remove it: `sudo pacman -R tidewise`.

**AUR package: coming.**

## Why another one?

Arch already has GUI package managers (pamac, Octopi, KDE Discover, GNOME Software). Tidewise aims to be the
**all-in-one** tool for people new to Arch, with **plain language** and **safety first**:

- It never does anything riskier than the correct command-line way would.
- It always shows exactly what will change before changing it.
- It refuses known-dangerous patterns (for example partial upgrades or removing your kernel).

The full safety rules are in [`CLAUDE.md`](CLAUDE.md) ("Golden rules").

## Build from source (developers)

Requirements: Rust (stable, via `rustup`) on Arch Linux.

```bash
git clone https://github.com/Cyber-Programmer/tidewise.git
cd tidewise
cargo run -p tidewise-app
```

On Debian/Ubuntu (used by CI) you also need `libfontconfig-dev` and `libxkbcommon-dev`.

Checks that must pass before any change is merged (CI runs the same ones on every pull request):

```bash
cargo fmt --all --check
cargo clippy --all-targets -- -D warnings
cargo test --all
cargo deny check
```

## How the project works

- Plan, decisions and milestones: [`docs/PLAN.md`](docs/PLAN.md); decision records in [`docs/decisions/`](docs/decisions/)
- Engineering practices (tests first, security testing): [`docs/ENGINEERING.md`](docs/ENGINEERING.md)
- Every change reaches `main` through a pull request with green CI.
- Parts of the code are written with the help of Claude Code; every change is reviewed by a human.

## Security

Please **don't** open a public issue for security problems. See [`SECURITY.md`](SECURITY.md).

## Licence

Copyright © 2026 Bahauddin Hassan.

Tidewise is free software: you can redistribute it and/or modify it under the terms of the
**GNU General Public License as published by the Free Software Foundation, either version 3 of the License,
or (at your option) any later version.** It is distributed in the hope that it will be useful, but WITHOUT ANY
WARRANTY; without even the implied warranty of MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.
See [`LICENSE`](LICENSE) for the full text.

Tidewise uses [Slint](https://slint.dev) under its GPLv3 licence option.
