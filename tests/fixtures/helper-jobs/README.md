# Saved real pacman output (WBS 5.3b)

Captured on 15 Nov 2026 inside the Tidewise test container (pacman 7.1.0, libalpm 16.0.1, `LC_ALL` unset = the
container's C locale, stdout and stderr redirected to files, stdin `/dev/null`, no network), against a local test
repository `[spike]` of dummy packages. One `<scenario>.out` (stdout) and `<scenario>.err` (stderr) per run; the exit
code of each is in `exit-codes.txt`. Used by the helper's parser tests. Not edited by hand.

`print-*`: `pacman -S|-Su --print --print-format '%r/%n %v'` (a third column was added later, see the end). `real-*`: `--noconfirm --ask 66`. `lock-*`: run while
`/var/lib/pacman/db.lck` existed (created by the capture inside the throwaway container). `verify-partial`:
`pacman -Q` with one missing name. `conflict`: the real run that aborts. `real-update-declined`: a pending replacement
that `--ask 66` declined.

**7 Dec 2026 (WBS 6.26):** the helper now asks for `%s` too (`--print-format '%r/%n %v %s'`), so the four dry-run files
`print-install.out`, `print-update-replacement.out`, `print-update-still-lists.out` and `lock-print-works.out` have a
**third column added by hand** (2048, 4096: made up, the packages are dummies). Everything else in them is as captured.
Real `%s` output from pacman 7.1.0 is in `tests/fixtures/pacman/container/print-size-*.txt`.

`print-sized-after-sigint.out` (WBS 6.26): a copy of `tests/fixtures/pacman/container/print-size-after-sigint.txt`, real `%s` output, a seed for the `output` fuzz target.
