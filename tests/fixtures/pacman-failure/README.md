# How pacman fails, measured (WBS 6.7a, 2 Dec 2026)

Real pacman 7.1.0, libalpm 16.0.1, as root, inside the Tidewise test container (`localhost/tidewise-test:f609e9da30cd`,
base image `archlinux:base@sha256:fcee73ea…`, `--network=none`, no new privileges). **Nothing here is typed by hand:**
`tests/container/tests/measure_failures.rs` prints every output between `=== FIXTURE <name> ===` markers and
`tests/container/extract-fixtures.sh` cuts them into these files.

```
tests/container/run.sh measure_failures --nocapture > run.txt
tests/container/extract-fixtures.sh run.txt tests/fixtures/pacman-failure
```

Environment of every command: `PATH=/usr/bin`, `LC_ALL=C`, stdin `/dev/null`, as the helper starts pacman. The packages are
built at test time (`bsdtar`, `repo-add`) into a repository `tidewise-fail`; `CheckSpace` is commented out in the image
(Docker's base image does it), so the disk cases switch it on or off on purpose. The small disk is a 64 KiB tmpfs that
`run.sh` mounts at `/opt/tidewise-small` for this test file only.

## Files

For each case `<case>`:

| File | What it is |
|---|---|
| `<case>.print.stdout` | `pacman -S\|-Su --print --print-format '%r/%n %v'` (the dry run) |
| `<case>.check.stdout`, `.check.stderr` | `pacman -Sw\|-Suw --cachedir <empty>` (the helper's check, without `--noconfirm`) |
| `<case>.real.stdout`, `.real.stderr` | `pacman -S\|-Su --noconfirm --ask 66 [-- targets]` (the helper's real run), run by hand |
| `<case>.helper.stdout`, `.helper.stderr` | the real `tidewise-helper` on a fresh copy of the same set-up: every event, the notices, the final line |
| `<case>.summary` | exit codes, what `pacman -Q` and the cache looked like afterwards, for both runs |
| `<case>.leaf-key` | what pacman's keyring says about the signing key (signature cases) |

An empty stream has no file.

## What the stages do (checked for every case)

- **The dry run (`--print`) succeeds in all 14 cases** (exit 0). It stops before the download, the integrity check, the
  space check and the file check.
- **The helper's check (`-Sw`, `-Suw`) ends the same way in all 14 cases:** exit 1 with the one line `:: Proceed with
  download? [Y/n] ` on stderr (it has no `--noconfirm`; stdin is `/dev/null`). That is the "Clear" verdict of
  `judge_check`: nothing is downloaded, so no class below can fail there. **Every failure below comes from the real run.**

## The cases

All real runs exit 1. `notices` are the helper's (`packages_not_installed` is the size of the confirmed list: the
helper counts what is not installed at the confirmed version afterwards).

| Case | Set-up | Closing line of pacman | Per-file / per-package lines | Helper notices | After |
|---|---|---|---|---|---|
| `disk-before` | `CheckSpace` on, 1 MiB file onto a 64 KiB disk | `failed to commit transaction (not enough free disk space)` | `Partition /opt/tidewise-small too full: 257 blocks needed, 16 blocks free`, `not enough free disk space` | `packages_not_installed: 1` | nothing installed |
| `disk-download-checked` | `CheckSpace` on, cache folder on the small disk, 200 KB package | `failed to commit transaction (not enough free disk space)` | `Partition /opt/tidewise-small too full: 51 blocks needed, 16 blocks free` | `packages_not_installed: 1` | nothing installed |
| `disk-download-unchecked` | `CheckSpace` off, same | `failed to commit transaction (failed to retrieve some files)` — **the same as a network failure** | `failed retrieving file '…' from disk : Failure writing output to destination, passed 16383 returned 4` | `packages_not_installed: 1` | nothing installed; a 64 KiB `.part` file in the cache |
| `disk-after` | `CheckSpace` off; package `first` installs, then `big` runs out of room while it is unpacked | `failed to commit transaction (transaction aborted)` | `could not extract /opt/tidewise-small/big.bin (Write failed)`, `problem occurred while installing tidewise-fail-big`, `could not commit transaction` | **none** | **`first` and `big` are both in `pacman -Q`** (the half-written `big` is registered), `big.bin` is left as a 1 MiB sparse file. Pacman's stdout still ends with `Errors occurred, no packages were upgraded.` |
| `conflict-unowned` | a file by hand where the package wants one | `failed to commit transaction (conflicting files)` | `<pkg>: <file> exists in filesystem` | `packages_not_installed: 1` | nothing installed |
| `conflict-owned` | the file is owned by an installed package | `failed to commit transaction (conflicting files)` | `<pkg>: <file> exists in filesystem (owned by <other>)` | `packages_not_installed: 1` | nothing installed |
| `conflict-two-new` | two new packages ship the same file | `failed to commit transaction (conflicting files)` | `<file> exists in both '<a>' and '<b>'` | `packages_not_installed: 2` | nothing installed |
| `update-conflict-owned` | `-Su`; a new version ships a file another package owns | `failed to commit transaction (conflicting files)` | `<pkg>: <file> exists in filesystem (owned by <other>)` | `packages_not_installed: 1` | nothing installed (the helper's lists were already moved in) |
| `signature-unknown-key` | signed by a key that is not in pacman's keyring (offline) | `failed to commit transaction (unexpected error)` | `required key missing from keyring`. stdout: `downloading required keys...`, `:: Import PGP key …, "<packager>"? [Y/n]` (declined by `--ask 66`) | `packages_not_installed: 1` | nothing installed; package and `.sig` stay in the cache |
| `signature-unknown-trust` | key added to the keyring, not signed locally | `failed to commit transaction (invalid or corrupted package (PGP signature))` | `<pkg>: signature from "<uid>" is unknown trust`. stdout: `:: File … is corrupted (…). Do you want to delete it? [Y/n]` | `packages_not_installed: 1` | nothing installed; **the cached package and its `.sig` are deleted** |
| `signature-marginal` | key vouched for by one marginally trusted key | same closing line | `<pkg>: signature from "<uid>" is marginal trust` | `packages_not_installed: 1` | same: **deleted** |
| `signature-damaged` | the package was replaced after it was signed (`TrustAll`, so trust is not the question) | same closing line | `<pkg>: signature from "<uid>" is invalid` | `packages_not_installed: 1` | same: **deleted** |
| `checksum-damaged` | a byte of the package changed after `repo-add` (`SigLevel = Never`) | `failed to commit transaction (invalid or corrupted package (checksum))` | none. stdout: `:: File … is corrupted (invalid or corrupted package (checksum)). Do you want to delete it? [Y/n]` | `packages_not_installed: 1` | same: **deleted** |
| `network-refused` | the server moved to `http://127.0.0.1:1/` after the lists were fresh | `failed to commit transaction (failed to retrieve some files)` | `failed retrieving file '…' from 127.0.0.1:1 : Failed to connect … Could not connect to server`, `warning: failed to retrieve some files` | `packages_not_installed: 1` | nothing installed |

## What this changes

1. **The closing line alone does not tell the cause.** `(invalid or corrupted package (PGP signature))` covers unknown
   trust, marginal trust and a damaged file; `(failed to retrieve some files)` covers a refused connection and a full disk;
   `(unexpected error)` is what a missing key ends with. The per-package or per-file line decides.
2. **Under `--noconfirm --ask 66`, pacman's "File … is corrupted … Do you want to delete it?" takes its default (yes):** the
   cached package and its signature are deleted. `--ask 66` does not touch that question.
3. **A failure can come after changes, and then the helper sends no notice:** in `disk-after` pacman registers the package
   whose unpacking failed, so the helper's count finds everything "installed". Pacman's own `Errors occurred, no packages
   were upgraded.` is printed in that case too. A "nothing was changed" can therefore only rest on a closing line that is
   printed before any package is touched: `not enough free disk space`, `conflicting files`, `invalid or corrupted package
   (…)`, `failed to retrieve some files` and a missing key.
4. The `Details` of the final line are exactly pacman's stderr (capped); nothing else of the real run reaches `PacmanFailed`.

## Not measured, said plainly

- **A key that a key server knows** (online): the import question appears and `--ask 66` declines it; the text then
  may differ from `signature-unknown-key`. The container has no network.
- **Expired or revoked keys and signatures** (`is expired`, `is revoked`): not set up; the judge treats them as unknown.
- **A disk that fills while the check downloads** — not applicable: the check never downloads (see above).
- **Dependency and package conflicts** (`failed to prepare transaction (…)`): measured earlier in `tests/fixtures/helper-jobs/conflict.err`.
- **A real `Operation too slow` or stalled mirror**: the 6.5 fixtures `tests/fixtures/pacman/container/download-*`.
