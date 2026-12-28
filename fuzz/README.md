# Fuzzing the pacman parsers and the helper protocol

cargo-fuzz (libFuzzer) targets. The Cleaner's (WBS 8, decision 0022): `cache_name`, `cache_dirs`, `vercmp`,
`keep_plan` (`tidewise-pacman`), `proc_status`, `mountinfo`, `trashinfo` (`tidewise-core`) and `journal_name`,
`journal_header`, `journal_plan` (`tidewise-journal`). Storage's (WBS 9.4, `tidewise-core`): `mount_details` (mountinfo as Storage reads it: `parse_mount_details`, `reachable`, `plan_drives` and `plan_scan`; every mount of a drive is scanned or "Same files as" once) and `udev_data` (`parse_udev_data`, `parse_dev_number` and `clean_text`: what a stick's label can make the screen show). Move to Trash's (WBS 9.6): `user_dirs` (`main_folders`, the person's `user-dirs.dirs`: no panic, every folder absolute, no NUL, no `..`; seeds in `tests/fixtures/storage/`). The others: `check` (`parse_check`, what the root helper reads from pacman's download-only check; stdout and stderr split at the first NUL byte; an accepted output must end at the download question and one added unknown line must refuse it), `qi` (`parse_qi`), `qq` (`parse_qq`), `ss` (`parse_ss`), `si` (`parse_si`), `qu` (`parse_qu`), `print` (`parse_print`: the dry-run list, checked to write back to its input), `sg` (`parse_sg`, same check),
`print_failure` (`parse_print_failure`; the input is stdout and stderr split at the first NUL byte) and `request` (`tidewise-helper-protocol`: `parse_request`, `validate`, `summary`, `parse_event`, `Details::from_raw`),
`output` (`tidewise-helper`: `parse_print` and `parse_print_sized` (the `%s` size column, WBS 6.26: both readers must agree), `same_transaction`, `is_lock_failure`, `count_not_installed`, the parsers of pacman's output as the root helper reads it), `progress` (`tidewise-helper`: `ProgressTracker`) and `gate` (`tidewise-helper`: `summary_arg`, `caller_uid` and `decide`: what the caller chooses besides the request, argv and `PKEXEC_UID`) and `update` (`tidewise-pacman`: `update_plan`, its reader of `Provides` and `Conflicts With` from `-Qi` included, and `held_block`; the input is four pacman texts split at NUL bytes). and `event` (`tidewise-helper-protocol`: `parse_event` as the app reads the helper's lines, `OutputLine` and
`Details` cleaning; WBS 6.17). Also `downloads` (`tidewise-helper`: `parse_cache_folders`, `package_file`, `list_file`, and since WBS 6.26 a real `DownloadWatch` over a folder in `fuzz/target/` whose file names are the input, with go's own `.part` as the resumed baseline: a reading counts no more than the download folder holds and carries the given total: the `CacheDir` lines and
the file names of a download folder; WBS 6.17), and `status` (`tidewise-helper-protocol`: `parse_status` and `status_json`, what the app reads from
`/run/tidewise-job/status.json`; WBS 6.25a) and `locks` (`tidewise-core`: `parse_locks`, what the app reads from
`/proc/locks`; WBS 6.25b) and `boot` (`tidewise-core`: `parse_boot_time`, the `btime` line of `/proc/stat`; WBS 6.22). They only call
parsers and pure functions on bytes or text; they never run pacman or touch the system. Needs **nightly**, used only through `cargo +nightly`
(the default toolchain stays stable). `fuzz/` is its own workspace, so the root fmt/clippy/test/deny and CI do
not see it.

Seeds: `tests/fixtures/pacman/` is used directly as the read-only seed folder (no copies, so they can't drift);
`print_failure` has its four seeds in `fuzz/corpus/print_failure/` (made from the fixtures with a NUL between the streams; the corpus is gitignored, so recreate them when needed);
`request` uses `tests/fixtures/helper-protocol/` (four valid requests, one of them a removal); `output` and `progress` use
`tests/fixtures/helper-jobs/` (real saved pacman output; for `progress` the first byte is the confirmed total); `gate` uses
`tests/fixtures/helper-gate/` (byte 0 = length of the argv text, byte 1 = length of the id text, then the argv text, the id text and the request).
`update` has its seeds in `fuzz/corpus/update/`, made from `tests/fixtures/pacman/container/update-*` (`-qu`, `-print`, `-si`, `-qi`
joined with NUL bytes; recreate them when needed).
`failure` (`judge_failure`, WBS 6.7a: what a failed pacman run printed on stderr; promises: a kind needs a measured word, a stage needs pacman's closing line, `Other` and `WriteFailed` claim no stage, a harmless line in front changes nothing) has its seeds in `tests/fixtures/pacman-failure/` (the measured stderr and the helper's lines) and `tests/fixtures/pacman/container/` (the 6.5 downloads).

`check` has its seeds in `fuzz/corpus/check/`, made from `tests/fixtures/pacman-check/` (each `.out`, a NUL, its `.err`;
recreate them when needed).
`event` uses `tests/fixtures/helper-events/` (`packages-with-total.jsonl`: readings that carry a total, 6.26); `status` uses `tests/fixtures/helper-status/` (format 1 files and `running-v2.json`); `locks` uses
`tests/fixtures/proc-locks/`; `boot` uses `tests/fixtures/proc-stat/`.
New inputs libFuzzer finds go to `fuzz/corpus/<target>/`; crashes go to `fuzz/artifacts/<target>/`.
Both are gitignored.

Run from the repo root (10 minutes each):

    mkdir -p fuzz/corpus/qi fuzz/corpus/qq fuzz/corpus/ss fuzz/corpus/si fuzz/corpus/qu fuzz/corpus/print fuzz/corpus/sg fuzz/corpus/print_failure fuzz/corpus/request fuzz/corpus/output fuzz/corpus/progress fuzz/corpus/gate fuzz/corpus/update fuzz/corpus/check fuzz/corpus/event fuzz/corpus/downloads fuzz/corpus/status fuzz/corpus/locks fuzz/corpus/boot fuzz/corpus/failure
    cargo +nightly fuzz run qi fuzz/corpus/qi tests/fixtures/pacman -- -max_total_time=600; echo "exit: $?"
    cargo +nightly fuzz run qq fuzz/corpus/qq tests/fixtures/pacman -- -max_total_time=600; echo "exit: $?"
    cargo +nightly fuzz run ss fuzz/corpus/ss tests/fixtures/pacman -- -max_total_time=600; echo "exit: $?"
    cargo +nightly fuzz run si fuzz/corpus/si tests/fixtures/pacman -- -max_total_time=600; echo "exit: $?"
    cargo +nightly fuzz run qu fuzz/corpus/qu tests/fixtures/pacman -- -max_total_time=600; echo "exit: $?"
    cargo +nightly fuzz run print fuzz/corpus/print tests/fixtures/pacman -- -max_total_time=600; echo "exit: $?"
    cargo +nightly fuzz run check fuzz/corpus/check -- -max_total_time=600 -max_len=65536; echo "exit: $?"
    cargo +nightly fuzz run sg fuzz/corpus/sg tests/fixtures/pacman -- -max_total_time=600; echo "exit: $?"
    cargo +nightly fuzz run print_failure fuzz/corpus/print_failure -- -max_total_time=600; echo "exit: $?"
    cargo +nightly fuzz run request fuzz/corpus/request tests/fixtures/helper-protocol -- -max_total_time=600; echo "exit: $?"
    cargo +nightly fuzz run output fuzz/corpus/output tests/fixtures/helper-jobs -- -max_total_time=600; echo "exit: $?"
    cargo +nightly fuzz run progress fuzz/corpus/progress tests/fixtures/helper-jobs -- -max_total_time=600; echo "exit: $?"
    cargo +nightly fuzz run gate fuzz/corpus/gate tests/fixtures/helper-gate -- -max_total_time=600; echo "exit: $?"
    cargo +nightly fuzz run update fuzz/corpus/update -- -max_total_time=600 -max_len=65536; echo "exit: $?"
    cargo +nightly fuzz run event fuzz/corpus/event tests/fixtures/helper-events -- -max_total_time=600 -max_len=65536; echo "exit: $?"
    cargo +nightly fuzz run downloads fuzz/corpus/downloads -- -max_total_time=600 -max_len=8192; echo "exit: $?"
    cargo +nightly fuzz run failure fuzz/corpus/failure tests/fixtures/pacman-failure tests/fixtures/pacman/container -- -max_total_time=600 -max_len=8192; echo "exit: $?"
    cargo +nightly fuzz run status fuzz/corpus/status tests/fixtures/helper-status -- -max_total_time=600 -max_len=65536; echo "exit: $?"
    cargo +nightly fuzz run locks fuzz/corpus/locks tests/fixtures/proc-locks -- -max_total_time=600 -max_len=65536; echo "exit: $?"
    cargo +nightly fuzz run boot fuzz/corpus/boot tests/fixtures/proc-stat -- -max_total_time=600 -max_len=65536; echo "exit: $?"

No crashes: the output ends with `Done <N> runs in 600 second(s)`, `exit: 0`, and `fuzz/artifacts/` has
nothing in it. A crash prints `panicked at …` or `deadly signal`, then `Test unit written to
fuzz/artifacts/<target>/crash-<hash>`; replay it with `cargo +nightly fuzz run <target> <that file>`.
Turn every crash into a normal unit test (in `crates/pacman` or `crates/helper-protocol`) before fixing it.

The `request` target also checks promises, not only absence of panics: whatever `parse_request` accepts passes `validate`
again; `summary` is printable ASCII and at most 200 bytes for anything serde accepts; an event that parses prints back to a
line that parses to the same event; `Details` has no control characters (except a new line) and at most 4096 bytes.

Check the fuzz code itself (root commands don't cover it):

    cargo fmt --manifest-path fuzz/Cargo.toml --check
    cargo +nightly fuzz build
