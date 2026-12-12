# pacman fixtures

Real pacman output saved for the parser tests (WBS 3.3, 4.3, 4.4, 4.5). This is a small hand-picked sample, not a machine's
full package list. Every package named here, including names in `Required By`, `Optional For` and
`Optional Deps`, comes from the official Arch repos (checked against `pacman -Slq`).

- Captured: 2026-11-11 (`qi`, `qq`), 2026-11-12 (`ss`), 2026-11-13 (`si`, `qu`), on Arch Linux
- pacman: **v7.1.0**, libalpm v16.0.1
- Environment: `LC_ALL=C` (English field names, `.` decimal point)
- Output went **to a file, not a terminal**, so pacman did **not** wrap long lines (base's `Depends On` is one
  261-character line). The app runs pacman through `std::process::Command`, which also isn't a terminal, so it
  sees the same layout. In a terminal you would see wrapped lines.
- Each `pacman -Qi` record ends with a blank line, so every `qi-*.txt` ends in `\n\n` (except the broken file).

| File | Command | Why it's in the sample |
|---|---|---|
| `qi-base.txt` | `LC_ALL=C pacman -Qi base` | Explicitly installed; meta package with many deps on one long line; `Installed Size : 0.00 B`; `Required By` / `Optional For` are `None` |
| `qi-zsh.txt` | `LC_ALL=C pacman -Qi zsh` | Explicitly installed; 8 optional deps on continuation lines, one marked `[installed]`, text with `'`, `(` `)` and a trailing `.`; `Install Script : Yes`; MiB size |
| `qi-linux-api-headers.txt` | `LC_ALL=C pacman -Qi linux-api-headers` | Installed as a dependency; almost every list field is `None` (`Provides`, `Depends On`, `Optional Deps`, …) |
| `qi-tzdata.txt` | `LC_ALL=C pacman -Qi tzdata` | Dependency; optional deps over 2 lines, both `[installed]`, one with a comma in its text; KiB size; version with a letter (`2026e-1`) |
| `qi-bc.txt` | `LC_ALL=C pacman -Qi bc` | Explicitly installed; `Conflicts With` and `Replaces` are not `None` |
| `qi-baobab.txt` | `LC_ALL=C pacman -Qi baobab` | Explicitly installed; `Groups` is not `None` (`gnome`) |
| `protected-names-si.txt` | `LC_ALL=C pacman -Si <every fixed name of decision 0021> \| grep -E '^(Repository\|Name\|Version) '` | WBS 7.1: all 50 fixed protected names are real packages in the official repositories (12 Dec 2026; `amd-ucode`, `intel-ucode` and `linux-firmware` added after review 7.4). That is all it shows; it says nothing about a running desktop |
| `qi-qt6-imageformats.txt` | `LC_ALL=C pacman -Qi qt6-imageformats` | The `Description` value itself contains `: ` — splitting each line on every colon breaks here |
| `qi-multi.txt` | `LC_ALL=C pacman -Qi base tzdata linux-api-headers` | Several records in one output, separated by blank lines |
| `qi-broken-truncated.txt` | *hand-made*: `head -n 13 qi-zsh.txt` plus the first 63 bytes of line 14 | **Deliberately broken.** Ends half-way through a word in `Optional Deps`, no final newline, and `Required By`, `Install Reason` etc. are missing. The parser must report an error, not panic or invent values |
| `qq-sample.txt` | `LC_ALL=C pacman -Qq \| grep -xE 'base\|zsh\|linux-api-headers\|tzdata\|bc\|baobab\|qt6-imageformats'` | A short `-Qq` list (one name per line, sorted as pacman prints it), filtered so the full list isn't published |
| `ss-sample.txt` | `LC_ALL=C pacman -Ss -- '^(baobab\|7zip\|alsa-card-profiles\|gnome-calculator\|zsh\|tzdata\|aalib)$'` (WBS 4.3) | Real `-Ss` output, official repos only, in pacman's own order. Has `[installed]`, `[installed: other-version]` (sync DB newer than the installed package on the capture day), a group `(gnome)` with and without `[installed]`, an epoch version (`1:1.6.11-1`), a plain not-installed package, and repos `core` and `extra`. Header line + one 4-space-indented description line per package |
| `ss-third-party.txt` | *hand-made* (not captured from pacman) | Made-up third-party repos `chaotic-aur` and `my repo.x` (a name with a space and a dot, which pacman's rules allow), a package with two groups and `[installed: x]`, mixed with official `extra` and `core` lines **in non-alphabetical order**, to prove the parser keeps pacman's order. The line layout copies the real output above; the names are invented |
| `ss-broken-truncated.txt` | *hand-made*: first 4 lines of `ss-sample.txt` plus the first 43 bytes of the next header | **Deliberately broken.** Ends inside `[installed: …]` with no final newline and no description. The parser must report an error, not panic |
| `ss-bad-byte.bin` | *hand-made*: `ss-sample.txt` with one byte of the `baobab` description changed to `0xFF` | A stray non-UTF-8 byte. `.bin`, not `.txt`, because it is not valid text. Tests read it with `include_bytes!` and decode lossily, as `run.rs` does |
| `si-zsh.txt` | `LC_ALL=C pacman -Si -- extra/zsh` (WBS 4.4) | Real `-Si` output, official repo. 8 Optional Deps lines on continuation lines; **no `[installed]` marker** even though `zsh-completions` is installed (`-Qi` marks it, `-Si` never does); `Groups`/`Provides`/`Conflicts With`/`Replaces` are `None`; MiB sizes |
| `si-dmd.txt` | `LC_ALL=C pacman -Si -- extra/dmd` | Epoch version `1:2.113.0-2`; `Provides : d-compiler=2.113.0` (version rule with `=`); two groups; 3 Optional Deps lines |
| `si-xf86-video-fbdev.txt` | `LC_ALL=C pacman -Si -- extra/xf86-video-fbdev` | `Conflicts With : xorg-server<21.1.1  X-ABI-VIDEODRV_VERSION<25  X-ABI-VIDEODRV_VERSION>=26`: the `<` and `>=` rules, three entries separated by two spaces |
| `si-iana-etc.txt` | `LC_ALL=C pacman -Si -- core/iana-etc` | Every list field is `None`; `Licenses : custom:none` (a colon inside a value); `4114.47 KiB` |
| `si-multi.txt` | `LC_ALL=C pacman -Si -- core/man-db core/less` | Two records, blank line between; man-db has a bare Optional Dep (`gzip`, no reason) and `GPL-2.0-or-later AND GPL-3.0-or-later`; less has an epoch and `GPL-3.0-or-later OR LicenseRef-Less` (a licence with single spaces) |
| `si-not-found.stderr.txt` | stderr of `LC_ALL=C pacman -Si -- extra/zsh extra/nosuchpkg` (exit code 1) | What pacman says about an unknown `repo/name`: `error: package 'extra/nosuchpkg' was not found`, quoted exactly as we passed it. stdout still has the zsh record. The exit code counts the misses (1, 2, 3, ...) so it is not trusted |
| `si-unknown-repo.stderr.txt` | stderr of `LC_ALL=C pacman -Si -- nosuchrepo/zsh` (exit code 2) | An unknown *repository*: two lines, `error: repository 'nosuchrepo' does not exist` and the not-found line. The first line is not a not-found line, so this is a real failure, not a partial result |
| `si-broken-truncated.txt` | *hand-made*: first 11 lines of `si-dmd.txt` plus the first 30 bytes of line 12 | **Deliberately broken.** Ends half-way through the `gcc-multilib` Optional Deps line, no final newline, and `Conflicts With` ... `Installed Size` are missing. The parser must report an error, not panic |
| `si-bad-byte.bin` | *hand-made*: `si-zsh.txt` with the `p` of `programmable` in the description changed to `0xFF` | A stray non-UTF-8 byte. `.bin` because it is not valid text. Tests read it with `include_bytes!` and decode lossily, as `run.rs` does |
| `qu-sample.txt` | `LC_ALL=C pacman -Qu \| grep -E '^(7zip\|alsa-card-profiles\|aom\|avahi\|bluez\|electron43\|python-sentry_sdk\|wpa_supplicant) '` (WBS 4.5) | Real `-Qu` output (exit 0), filtered to 8 lines so a whole machine's list isn't published. One `name old -> new` line per package: epochs on both sides (`1:1.6.9-1 -> 1:1.6.11-1`), an epoch that stays while only pkgrel changes (`2:2.12-1 -> 2:2.12-2`), `rc` in a version, digits and `_` in names |
| `qu-ignored.txt` | The same command, run with `--config` pointing at a **private copy** of `/etc/pacman.conf` that adds `IgnorePkg = 7zip aom` | Real output with the `[ignored]` marker: one space, then the literal `[ignored]` at the end of the line. Still exit 0. The system's config was only read |
| `qu-never-synced.stderr.txt` | `LC_ALL=C pacman -Qu` with `DBPath` pointing at a private folder whose `sync/` is empty | Real stderr. pacman exits **1** with nothing on stdout, so this is NOT "no updates": stderr is how to tell them apart |
| `qu-broken-truncated.txt` | *hand-made*: first 3 lines of `qu-sample.txt` plus the first 18 bytes of line 4 | **Deliberately broken.** Ends in the middle of the `->` arrow, no final newline. The parser must report an error, not panic |
| `qu-bad-byte.bin` | *hand-made*: `qu-sample.txt` with the `z` of `bluez` changed to `0xFF` | A stray non-UTF-8 byte inside a package name. `.bin` because it is not valid text. Tests read it with `include_bytes!` and decode lossily, as `run.rs` does, so the name must be refused |
| `pacman-conf-dbpath.txt` | `LC_ALL=C pacman-conf DBPath` (WBS 4.5) | Real output: one absolute path with a trailing `/` and a final newline. The sync databases are in its `sync/` folder |
| `pacman-conf-repo-list.txt` | `LC_ALL=C pacman-conf --repo-list` (WBS 4.5) | Real output: the configured repositories, one per line (`core`, `extra`, `multilib`). Each repo's list is `<DBPath>/sync/<repo>.db` |
| `print-cron.txt` | `LC_ALL=C pacman -S --print --print-format '%r/%n %v %s' -- cron </dev/null` (WBS 6.1; pacman 7.1.0.r9) | A **virtual name** (no package is called `cron`): pacman silently takes the first of two providers, `cronie`, and its dependency `run-parts` comes first. `%s` is the download size in bytes |
| `print-reinstall-zsh.txt` | the same with `zsh`, which is installed at that version | An installed package at the repository's version is listed like a new one (a reinstall). Nothing in the line says so |
| `print-plasma.txt` | the same with the group `plasma` | A **group** target: all 68 members plus dependencies (75 lines) with no question. `%s` is 0 for files already in this machine's cache |
| `print-not-found.stderr.txt` | stderr of the same with `no-such-pkg-zz` (exit 1) | `error: target not found: …`; stdout empty, also when mixed with a good name |
| `print-db-not-found.stderr.txt` | stderr of the same with `bogus/zsh` (exit 1) | An unknown repository in a `repo/name` target: `error: database not found: bogus` |
| `sg-plasma.txt` | `LC_ALL=C pacman -Sg plasma` | One `group member` line per member, a single space between them |
| `sg-not-found.stderr.txt` | stderr of `pacman -Sg no-such-group-zz` (exit 1) | `error: package group 'no-such-group-zz' was not found` |
| `ss-exact-cron.txt` | `LC_ALL=C pacman -Ss '^cron$'` | `-Ss` matches **Provides** too: `^cron$` finds `cronie` and `fcron`, which is how provider candidates are found |
| `ss-exact-java-runtime.txt` | `LC_ALL=C pacman -Ss '^java-runtime$'` | Eleven `jre*` and `jdk*` packages provide `java-runtime` (22 lines) |
| `si-java-runtime-providers.txt` | `LC_ALL=C pacman -Si extra/jre-openjdk extra/jre8-openjdk` | Versioned provides: `java-runtime=27` against `java-runtime=8` |
| `print-broken-truncated.txt` | *hand-made*: first 2 lines of `print-plasma.txt` plus the first 22 bytes of line 3 | **Deliberately broken.** Ends inside a package name, no final newline. The parser must report an error, not panic |
| `print-bad-byte.bin` | *hand-made*: `print-cron.txt` with the `i` of `cronie` changed to `0xFF` | A stray non-UTF-8 byte inside a name. `.bin` because it is not valid text; tests decode lossily, as `run.rs` does, so the name must be refused |
| `sg-broken.txt` | *hand-made*: two good `sg-plasma.txt` lines, a line with no member, a line with two spaces, one more good line | **Deliberately broken.** The parser must report the first bad line, not panic |
| `print-renamed-iptables-nft.txt` | `LC_ALL=C pacman -S --print --print-format '%r/%n %v %s' -- iptables-nft </dev/null` (WBS 6.1) | A **plain name that is no package any more**: pacman answers with `core/iptables` (which `Provides` and `Replaces` `iptables-nft`). A `repo/name` target for it would not come back under its own name |
| `si-iptables.txt` | `LC_ALL=C pacman -Si core/iptables` | The package that replaced it: `Provides : iptables-nft …`, `Replaces : iptables-nft` |
| `refresh-ok.txt` | stdout of `fakeroot -- pacman -Sy --disable-sandbox-filesystem --dbpath <private>/ --logfile /dev/null` as `nobody`, exit 0 (WBS 6.11) | A private refresh that worked; stderr is empty |
| `refresh-locked.stderr.txt` | stderr of the same with a `db.lck` already in `<private>/`, exit 1 | `unable to lock database` |
| `refresh-download-failed.stderr.txt` | stderr of the same with the repository's database missing, exit 1 | The old private list is kept. The repository is the test image's `file://` one, so the first line names that path; a real mirror words it differently |
| `refresh-landlock.stderr.txt` | stderr of the same **without** `--disable-sandbox-filesystem`, in a container started without `no-new-privileges`, exit 1 | Why the flag is needed |

The `refresh-*` files were captured on 2026-11-25 in the test container upgraded to the Arch Archive snapshot of
2026-11-23 (pacman 7.1.0.r9.g54d9411-4, fakeroot 2:1.37.2-1, repository `tidewise-test` only), by
`tests/container/tests/app_private_lists.rs`.

## Refreshing

Run the commands above again from this folder. Before committing, check that `Required By`, `Optional For` and
`Optional Deps` still name only official-repo packages (compare against `pacman -Slq`). The repo is public.
Expect tests to need updating: versions, sizes and dates change with every upgrade.
