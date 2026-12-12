# pacman fixtures from the test VM: **VM, Plasma 6.8.4** (WBS 7.6 and 7.1 research)

Real package names, which the offline test container does not have. Captured 12 Dec 2026 by the human, running a
read-only script over ssh as an ordinary user (no sudo, nothing installed or written), with `LC_ALL=C`.

- pacman 7.1.0.r9.g54d9411-4; `plasma-workspace` and `plasma-desktop` 6.8.4-1; `pipewire` 1:1.6.12-1;
  `wireplumber` 0.5.21-1; `networkmanager` 1.58.1-3; `systemd` 262.2-1 (`versions.stdout.txt`).
- The VM has two desktops (Plasma and Xfce) and its display manager is **`plasma-login-manager`**, not SDDM.
- **No test pins these files.** They record one machine on one day.

| File | Command (exit code) |
|---|---|
| `holdpkg` | `pacman-conf HoldPkg` (0) |
| `pkgbase-files`, `pkgbase-owners` | `ls /usr/lib/modules/*/pkgbase`, `pacman -Qoq` on them (0) |
| `owner-*` | `pacman -Qo` on the session, window manager, audio and network binaries (0) |
| `session-files` | `ls` of `/usr/share/wayland-sessions` and `/usr/share/xsessions` (0) |
| `dm-*` | `readlink -f /etc/systemd/system/display-manager.service`, its owner, `ExecStart` and that binary's owner (0) |
| `boot-files.stderr` | `find` under `/boot` and `/efi` (1): **permission denied, so nothing is known about the boot files** |
| `boot-packages` | `pacman -Qq grub systemd efibootmgr refind limine syslinux` (1): `systemd` and `efibootmgr` installed |
| `rs-print-*` | `pacman -Rs --print --print-format '%n %v' -- <name>` (1): refused, the `breaks dependency` lines on stdout |
| `required-by` | `pacman -Qi` "Required By", "Optional For" and "Install Reason" of those packages (0) |

Two things the script did not get: the boot files (above), and whether `/boot` is a mount (a wrong `findmnt` call in
the script; not saved).
