# What pacman shows while it works, off a terminal (WBS 6.17, step 0a)

Captured on 29 Nov 2026 in the Tidewise test container (pacman 7.1.0, libalpm 16.0.1, `--network=none`) by
`tests/container/tests/measure_progress.rs` (`tests/container/run.sh measure --nocapture`). The "mirror" was an HTTP
server on 127.0.0.1 with a chosen speed and stall; the packages are throwaway ones the test builds. stdout and stderr
were files, stdin `/dev/null`. Not edited by hand; the port numbers are random.

For each run: `<run>.out` and `<run>.err` are pacman's own output. `<run>.timeline` is everything in order, in
milliseconds from pacman's start: `stdout`/`stderr` (new bytes, escaped), `files` (names and sizes in the download
folder; in `install-big`, the unpacked files), `A`/`B` (the two mirrors), `end` (exit status).

| Run | What it shows |
|---|---|
| `sync-slow`, `sync-stall` | `-Sy` of three lists; the same with one list stalling |
| `download-parallel` | `-Sw` of five packages, `ParallelDownloads = 3` |
| `download-very-slow` | one package at 500 B/s |
| `install-hooks`, `install-big` | a real install with hooks and a scriptlet; three big packages without |
| `stall-8s`, `stall-15s`, `stall-60s` | nothing sent for that long in the middle of a download |
| `stall-15s-next-mirror`, `stall-headers-next-mirror` | a second mirror; no response at all from the first |
| `drip-1-byte-per-5s`, `drip-2-bytes-per-s` | below and above pacman's 1 byte/s limit |
| `stall-one-of-three` | one of three parallel downloads stalls |

## `vm-real-mirror.txt`: a real mirror (step 0b)

Written by `tests/vm/6.17-measure.sh`, run by the human in the throwaway VM on 29 Nov 2026 (pacman 7.1.0.r9, curl
8.23.0, `ParallelDownloads = 5`, `DownloadUser = alpm`, one mirror for `extra`): `-Sy` twice into a private database
folder, then `-Sw` of `extra/go`. Sampled twice a second. Not edited by hand.

## Which `CacheDir` pacman downloads into

Not a saved output: asserted by `tests/container/tests/pacman_cachedir.rs`, first run on 29 Nov 2026 (pacman 7.1.0 in
the test container), with two `CacheDir` lines and a good second folder. The helper's folder picker rests on it.

| First folder | pacman |
|---|---|
| missing | creates it (`warning: no <dir> cache exists, creating...`) and downloads into it |
| missing, cannot be created (read-only filesystem) | warns, uses the second |
| exists on a read-only filesystem | uses the second, silently |
| exists with mode 555 (no write bit), pacman as root | uses the second, silently |
| exists but is a regular file | **fails** (exit 1, `failed to initialize download`); the second is not used |

`pacman-conf CacheDir` prints every line, in order, one per line.

## Who can write where the download folders sit

Asserted by `the_download_user_cannot_swap_a_live_download_folder` (`tests/container/tests/helper_progress.rs`), run on
30 Nov 2026 in the test container, `stat -c '%U %G %a %n'` while pacman was downloading:

    root root 755 /var/cache/pacman/pkg
    alpm alpm 700 /var/cache/pacman/pkg/download-SMomsB

As `alpm`, both moving that folder away and making a link beside it failed with `Permission denied`. The lists'
download folder sits in `/run/tidewise-helper-lists/sync`, `root root 711` (asserted in the same file). The
development machine's `/var/cache/pacman/pkg` is also `root root 755` (a read-only `stat`).
