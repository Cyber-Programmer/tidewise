# Storage fixtures (WBS 9.3, decision 0023)

Taken on 17 Dec 2026 from the test VM (kernel 7.3.9-arch1-1, udisks2 2.12.1) on disk images made for the task.
Labels are made up. The user name is replaced by `u` and two folder names are made up; nothing else is changed.

- `mountinfo-drives.txt`: `/proc/self/mountinfo` lines for `/`, drives mounted by udisks (exfat, ext4, btrfs, vfat,
  ntfs3), one btrfs subvolume also mounted by itself, and a bind mount of a subfolder.
- `udev-sysfs.txt`: `removable`, the sysfs path and udev properties of the virtio disk and the USB test disks.
- `errors.md`: the errors each case gave.
