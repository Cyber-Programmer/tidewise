# Storage fixtures (WBS 9.3, decision 0023)

Taken on 17 Dec 2026 from the test VM (kernel 7.3.9-arch1-1, udisks2 2.12.1) on disk images made for the task.
Labels are made up. The user name is replaced by `u` and two folder names are made up; nothing else is changed.

- `mountinfo-drives.txt`: `/proc/self/mountinfo` lines for `/`, drives mounted by udisks (exfat, ext4, btrfs, vfat,
  ntfs3), one btrfs subvolume also mounted by itself, and a bind mount of a subfolder.
- `udev-sysfs.txt`: `removable`, the sysfs path and udev properties of the virtio disk and the USB test disks.
- `errors.md`: the errors each case gave.

## `mountinfo/` (WBS 9.4)

Inputs of the drive list, the scan plan and the groups (`crates/core`). `host.txt` is the real
`/proc/self/mountinfo` of the development machine on 18 Dec 2026 (kernel 7.3.8, ext4 `/`, vfat `/boot`; only the
cgroup lines are left out). **Every other file is written by hand in the kernel's format, not taken from a real
machine** (the btrfs, LUKS, bind and USB layouts follow the lines of `mountinfo-drives.txt`):
`home-separate`, `var-separate`, `btrfs` (`@`, `@home`, `@snapshots` and the top level mounted as well),
`bind` (a bind mount of a subfolder and of `/srv/data`), `bind-covered` (a bind mount whose original folder is hidden
by another drive), `home-bind` (`/home` is a bind mount of `/data/home`), `same-root-twice`, `luks` (`/dev/mapper`
and `/dev/dm-0` are one device), `two-usb` (two drives, one name apart), `unusual` (squashfs, iso9660, fuseblk,
sshfs, overlay), `container` (an overlay `/`), `broken` (lines that are not the kernel's shape).

## user-dirs.dirs (WBS 9.6)

- `user-dirs-stock.dirs`: the file as `xdg-user-dirs` 0.20-1 writes it on this machine (header included).
- `user-dirs-translated.dirs`, `user-dirs-broken.dirs`: written by hand, after the format the header describes.
