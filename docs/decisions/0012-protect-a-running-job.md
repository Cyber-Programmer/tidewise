# 0012 — Protect a running job from logout, reboot and suspend

- Status: **Accepted** (29 Nov 2026). Built and checked with a real transaction in the VM (see below).
- Decided by: Bahauddin Hassan (human)
- Task: WBS 6.18, a v0.1 release blocker (threat model 46)

## Context

`pkexec` runs the helper in its caller's cgroup, so the root helper and its pacman lived inside the app's systemd user
unit. On 27 Nov a reboot SIGKILLed a helper there (job 2065326). During a real `-Su` that would stop a transaction
halfway and leave `db.lck`. The whole job must survive: the real run, `-D --asdeps`, the `pacman -Q` removal check,
the `finished` journal entry and the final line.

## Measured

KDE VM, 29 Nov 2026: systemd 262.2-1, polkit 128-1, plasma-workspace 6.8.3-1, Plasma Wayland. Stand-ins were
`/usr/bin/sleep` and `/usr/bin/yes`, never pacman (`tests/vm/6.18-measure.sh`).

- Started through `pkexec` from Konsole, a root process sat in
  `user@1000.service/app.slice/flatpak-session-helper.service` (not a Konsole scope).
- **Logout:** when `user@1000.service` stopped (10 s after the last session ended, `UserStopDelaySec`), it SIGKILLed
  the plain `pkexec` child and the waiting `systemd-run --pipe --wait` client. The processes moved to `system.slice`
  (two scopes and one service) survived with the same pids; the one under `systemd-inhibit` kept its block lock.
- `KillUserProcesses=no` (built-in default; logind reports `b false`), `Linger=no`, `LidSwitchIgnoreInhibited=yes`,
  `PowerKeyIgnoreInhibited=no`.
- `systemctl reboot` and `suspend` as the user: refused, no password prompt. Plasma's Sleep was refused silently.
- **Plasma's Restart, Shut Down and Log Out dialogs showed no inhibitor warning** (opened and cancelled).
- Restart and Log Out confirmed while blocked: see "Checked with the built package" below.
- `systemctl reboot -i`: polkit `org.freedesktop.login1.reboot-ignore-inhibit` (`auth_admin_keep`); after the password,
  systemd stopped the job's scope normally and rebooted.
- The inner program under `systemd-run --scope` and `systemd-inhibit` held only descriptors 0, 1 and 2, and wrote
  straight into the caller's pipe. An exit code passed through unchanged (7 → 7). A program killed by a signal became
  exit 1 with "'/usr/bin/yes' terminated by signal PIPE." on stderr.
- Inherited state: `oom_score_adj=200`; signals ignored 0x1006 before `systemd-inhibit`, none after it.

## Checked with the built package

The package of `a6051df` in the KDE VM, same versions, 29 Nov 2026. The job was a Tidewise install of `extra/go`
(42 MiB), started from the app menu; both choices were confirmed while it was downloading.

- **During the job:** the outer helper (1574) in `app-io.github.tidewise@….service`; the inner helper (1602),
  `systemd-inhibit` (1601) and pacman in `/system.slice/tidewise-job-1574.scope`; a Tidewise `block` lock on
  `shutdown:sleep`; `OOMPolicy=continue`.
- **Log Out confirmed: the job survived.** "Stopped User Manager" at 20:40:02, the transaction ran 20:40:21 to
  20:40:22 and installed `go`. No `db.lck`. Journal: `accepted` with `TIDEWISE_PROTECTED=yes`, `finished` with
  `ok`, no `job_scope` entry (the outer helper was killed).
- **Restart, then "Restart Now": no reboot, but the user is stranded.** logind logged no refusal for Plasma's
  request. Plasma stopped plasmashell, ksmserver and kwin 25 s after the dialog; the Tidewise window died ("Broken
  pipe") after its close dialog had appeared. The user was left on a **black text console with no login screen and no
  message**, the session still listed. The job finished (transaction 20:47:37 to 20:47:39, `ok`) and, the user
  manager still being alive, the outer helper wrote its `job_scope` entry with exit code 0 (in the old words,
  "protected job started").
- **Power button with the lock held: refused.** The hypervisor's "Reboot" (an ACPI power button) while on that black
  console: logind logged "Power key pressed short" and "Refusing poweroff operation, shutdown is inhibited by UID
  0/root, PID 1504/systemd-inhibit".

## Options

| Option | Result |
|---|---|
| Scope around pacman only | Rejected: the helper still dies, so no `-D --asdeps`, check, `finished` entry or event |
| **B1: the helper runs itself again in a transient scope** | **Chosen** |
| B2: the same as a transient service (`--pipe --wait`) | Rejected: its waiting client is killed at logout too, so it gains nothing, and it has more moving parts |
| Inhibitor over D-Bus from the helper | Rejected: a large new dependency or hand-written fd passing in root code |

## Decision

After its start checks, and before it reads stdin, the helper that `pkexec` started (the **outer** one) starts this,
waits, and exits with its code. It reads no request and prints nothing.

```
/usr/bin/systemd-run
  --scope --quiet --collect --no-ask-password
  --expand-environment=no
  --unit=tidewise-job-<outer pid>
  --description=Tidewise package job
  --property=OOMPolicy=continue
  --
  /usr/bin/systemd-inhibit
  --what=shutdown:sleep --mode=block --who=Tidewise
  --why=Installing, updating or removing packages. Please wait until it has finished.
  --
  /usr/lib/tidewise/tidewise-helper
  <the summary argument, the same bytes>
```

Arguments as a list, no shell. Environment cleared, then `LC_ALL=C`, `TIDEWISE_JOB=1` and, if it was a plain number,
`PKEXEC_UID`. Working directory `/`, own process group, stdin, stdout and stderr inherited. The **inner** helper runs
every start check again and then the job.

- `--expand-environment=no` (added while building, approved 29 Nov 2026): `systemd-run` rewrites `${…}` and `$$` in
  its arguments by default, scopes included (`systemd-run(1)`). Tried with a user scope on 262.2: the summary
  `update system (3 packages)${only a harmless check}` arrived as `update system (3 packages)`, so the password dialog
  would have shown text the helper's comparison never sees. With the flag, `${X}`, `$$` and `$` arrived unchanged.
  **It needs systemd 254 or newer.** An older `systemd-run` starts and exits with "unrecognized option": nothing runs
  (fails closed), but it is **not** `CannotProtectJob`: the outer helper cannot tell that exit from a failed job, so
  the app says the result is unknown and the journal has a `job_scope` entry with a non-zero code and no `accepted`.
- `OOMPolicy=continue`: scopes default to `DefaultOOMPolicy=` (`stop`) unless `Delegate=` is on
  (`systemd.scope(5)`). With `stop`, one install hook running out of memory would stop the whole scope, pacman
  included.
- `TIDEWISE_JOB=1`: a guard against starting scopes without end if the inner helper does not recognise its cgroup. It
  can only cause a refusal; it never skips the protection.
- `systemd-inhibit` is inside the scope, so it is not killed at logout.

### Where the helper finds itself, in this order

| `/proc/self/cgroup`, marker, system | What it does | Journal |
|---|---|---|
| exactly `0::/system.slice/tidewise-job-<digits>.scope` | runs the job | `accepted` with `TIDEWISE_PROTECTED=yes` |
| any other cgroup, marker set | refuses (`CannotProtectJob`) | `start_refused` |
| no marker, `/run/systemd/system` is a folder | starts the scope | one `job_scope` entry, below |
| no marker, no systemd, `/run/.containerenv` exists | runs the job in place (the test container) | `accepted` with `TIDEWISE_PROTECTED=no` |
| anything else | refuses (`CannotProtectJob`) | `start_refused` |

If `systemd-run` cannot be started at all: `CannotProtectJob` too.

### Journal line of the outer helper

When the scope ends, the outer helper writes one entry: `TIDEWISE_STAGE=job_scope`, `TIDEWISE_UNIT`,
`TIDEWISE_EXIT` ("job scope ended: <unit>, exit code <n>"). A non-zero code with **no `accepted`, `finished`
or `start_refused` entry from that job** means the helper in the scope never got that far (systemd could not make the
scope or take the lock). A refused request has a `finished` entry, an inner start refusal has `start_refused`, and a
failed job has `accepted` and `finished`. The
inner entries carry no unit name, so two jobs at the same time cannot be paired by it. After a logout the outer
helper is gone and this line is never written; the inner entries remain.

## Exit codes and events

- The outer returns its child's code (0, 1, 2 and, from 6.7b, 3 unchanged); a child killed by a signal is 1.
- An inner helper killed by a signal reaches the app as exit 1 plus `systemd-inhibit`'s line on stderr. The app needs
  no change: only a `finished` line is a result, so this is "no result", and stderr is technical detail, never parsed.
  The journal has `accepted` without `finished`.
- The inner helper's stdout **is** the app's pipe; the outer relays nothing. If the app is gone, writes return EPIPE
  (Rust ignores SIGPIPE), the lines are lost, and the job, journal and exit code are unaffected. pacman's stdout and
  stderr are root-only files, never the pipe (0006).
- OOM score and resource limits: nothing new. `main` already resets them in every helper process. Signals: nothing
  reset; `systemd-inhibit` leaves none ignored and the SIGCHLD check runs again.

## What the user sees on `CannotProtectJob`

No protocol change: it is a refusal to start. **From WBS 6.7b (3 Dec 2026, the human's OK) it has an exit code of its
own, 3**; every other start refusal keeps 2. The app reads the code, not the sentence.

- Title: "Tidewise couldn't install {name}" or "Tidewise couldn't update your system".
- Body: "Tidewise couldn't keep this job safe from a logout or restart, so it didn't start it. Nothing was changed.
  Tidewise needs systemd running the computer, as Arch Linux has by default. Restart the computer, then try again. If
  it happens again, report it." and the line naming the troubleshooting guide.
- Technical details: "tidewise-helper: could not protect this job from a logout or restart, so it did not start.
  Nothing was changed."

If `systemd-run` starts but cannot make the scope, or logind refuses the lock, the exit is not 3: the app shows its
"result is unknown" card although nothing ran. The `job_scope` journal entry tells the two apart.

## Known limits

- Plasma gives no warning on Restart, Shut Down or Log Out; Sleep is refused silently.
- **A confirmed Plasma Restart during a job ends the desktop and then does not reboot:** the user is left on a black
  text console with no explanation. The job goes on, but someone who now holds the power button, or cuts the power,
  would stop pacman halfway. Not fixed: only a warning beforehand is planned (WBS 6.17).
- A block lock does not stop a logout. The scope is what carries the job through it.
- Closing a laptop lid still suspends (`LidSwitchIgnoreInhibited=yes`). We do not take `handle-lid-switch`.
- **The lock lives as long as the inner helper, not as long as pacman** (review 6.18 R-01). If the helper or
  `systemd-inhibit` dies (OOM kill, a crash, an administrator's `kill`), pacman carries on but the lock is gone, a
  normal Restart is then allowed and would stop pacman, and the app says the result is unknown. `-D --asdeps`, the
  removal check and the `finished` entry are lost. Not fixed here.
- A lock that logind refuses (a shutdown or sleep is already pending, or logind is down) or a scope that cannot be
  made: nothing runs, and the app says the result is unknown (R-03). Noted for WBS 6.7.
- The lock also covers the checks and the download, which have no time limit, and the app has no stop button (R-06).
- A background process left by an install hook stays in the scope, now outlives a logout, and is stopped only at
  shutdown (R-05).
- An administrator's `systemctl reboot -i` (also `--force`, `--check-inhibitors=no`), or a forced power-off, still
  stops the job. A scheduled `shutdown` and a critical-battery action were not measured (R-07).
- A short press of the power key is refused while the lock is held (measured). A long press that the firmware
  or hypervisor treats as a forced off cannot be refused.
- After a logout the app cannot show the job's progress or result.
- The test container has no systemd: the real `systemd-run` chain is checked by hand in the VM only.

## For WBS 6.17 (the app)

On the job screen, for the whole real run: "Keep this computer on until this finishes. Don't restart, shut down or log
out; your desktop may not warn you. Leave a laptop lid open."

The warning must be on the job screen **before** the user can pick Restart: Plasma then leaves a black screen with no
explanation. It should also say what to do there: wait, and do not hold the power button.

**6.17 (the human's decision):** the advice for the black screen stays out of the note. **Written in 6.7b:**
`docs/troubleshooting.md` (Ctrl+Alt+F2, `sudo fuser`, wait, reboot; never hold the power button) and the
unknown-result card ("Don't restart your computer yet").

## Open question for WBS 6.9

The PKGBUILD names no systemd version (systemd comes with `base`). Should it, for `--expand-environment` (254)?
`packaging/aur` is not changed here.

## Consequences

- One new program start in root code (`/usr/bin/systemd-run`, which starts `/usr/bin/systemd-inhibit`); both are in
  `systemd`. No new crate, no change to `crates/helper-protocol`.
- The helper reads one more environment variable (`TIDEWISE_JOB`).
