# 0019 — The helper reports the download total; the card says how long is left

- Status: **Accepted** (6 Dec 2026, built 7 Dec 2026 on branch `feat/time-left-6.26`)
- Decided by: Bahauddin Hassan (human), chat decisions of 6 Dec 2026
- Task: WBS 6.26 (time left and speed, also on a reopened job)

## Context

Step 1 of 6.26 (read only) measured two things.

- A reopened job showed no speed. The card was built with a download total of 0, and `job_view.rs` trusts byte
  figures only when `total > 0` (shown with a scratch crate: `live.speed()` was `Some(420000)`, the card dropped it).
  Decision 0013 had accepted this: "No download total" (the helper's dry run asked for names and versions only).
- pacman's `%s` in `--print-format '%r/%n %v %s'` is **bytes still to download**, not package size (pacman 7.1.0,
  container): not in the cache 201526; after `-Sw` 0; a finished file in the cache 0 whatever its state (damaged or
  half); a top-level `<file>.part` of 100763 gives 100763 (size minus the part). After a SIGINT pacman moves the
  `.part` to the cache folder and the next run resumes it inside a new `download-*` folder, so the helper's byte
  figure (file sizes there) starts at the old part size, while `%s` had already taken it off. After a SIGKILL the
  `.part` stays in the old `download-*` folder and the next run starts at 0 (so `%s` is the full size and agrees).
  Today that makes the bar wrong and then switches it off, on the fresh card too.

## Decision

1. The total rides in the reading: `Activity::Packages { bytes, files_done, current, total: Option<u64> }`, repeated
   with every reading, so a dropped event heals at the next one and the status file carries it without a new field.
   `total` is absent from the JSON when it is `None`, so a reading without one is byte-identical to the old one.
   `STATUS_FORMAT` goes 1 → 2. The new app reads 1 and 2 (1 means no total). An old app meeting format 2 shows the
   busy card ("starting a job", then "Tidewise is changing packages"): accepted, it only happens when Tidewise is
   updated in the middle of a job.
2. The helper's dry runs ask for `%s` too (`--print-format '%r/%n %v %s'`, the allow-list change of golden rule 2,
   approved by the human) and sum it. The total is the one of the last dry run before the real run (an update: the one
   on the real lists; an install: its dry run). Nothing else in the argv changes. Names and versions are still
   what the confirmed list is compared with.
3. `DownloadWatch` records, before pacman starts, the sizes of the confirmed packages' top-level `<file>.part` files
   and reports `size − that baseline`, so the bytes of a job count only what arrives in it, and agree with `%s`.
4. One source: the running card, fresh or reopened, uses the helper's total once a reading carries it; until then a
   fresh card uses the review screen's figure. The review card keeps its own.
5. The card's total is `Option<u64>`. `speed_ok` (total unknown, or bytes ≤ total) allows the speed and the slow
   note; `bar_ok` (total known and bytes ≤ total) allows the bar, the percentage and the time left. Bytes above a
   known total switch all of them off.
6. Time left (board M4TimeLeft), in the status line after the speed, only while packages download:
   after at least 10 s of speed readings; hidden while the slow or no-data note shows, when `bar_ok` is false, when
   the time would be over 24 hours, and from installing on; recalculated at most every 10 s from the 30 s speed
   window; it may drop at once and goes up only on a change of more than 20 %. Words: "Less than a minute left to
   download", "About N min left to download" (1–59), "About N h M min left to download", "About N h left to
   download" for whole hours. Never seconds. A reopened card with format 1 shows the moving bar, "68.0 MB so far",
   the speed, and no time left; with no sizes it says "Downloading packages", never "N of M".

## Consequences

- One number more in `status.json` and in each package reading; one more column in the helper's dry-run output
  (strictly parsed: digits only, fits a `u64`, else the same refusal as any malformed line).
- The helper reads the cache folder once more before the real run (names and sizes, same caps, nothing opened).
- Fixed on the way: a resumed download no longer pushes the bytes above the total.
- The review figure and the running figure can differ (the cache changed in between). The running one is the closer
  to the truth and is what the card shows.
- Decision 0013's lines "No download total" and "What a reopened job does not have" are superseded by this record.

## Built (7 Dec 2026)

The helper reads the size column strictly (`parse_print_sized`, commit `265bcb1`), the total reaches the watch
(`344c5e1`) and the baseline of top-level `.part` files is subtracted (`0b3b1b5`). Review and security note:
`docs/security/reviews/6.26-download-total.md` (no High or Medium finding). One thing found while building: a
`.part` of another arch or extension of the same name and version also counts as the baseline; cosmetic.
