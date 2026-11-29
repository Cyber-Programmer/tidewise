# 0012 — Protect a running job from logout, reboot and suspend

- Status: **Accepted** (29 Nov 2026). Not built yet.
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
- Restart/Log Out confirmed while blocked: TBD (VM)
- `systemctl reboot -i`: polkit `org.freedesktop.login1.reboot-ignore-inhibit` (`auth_admin_keep`); after the password,
  systemd stopped the job's scope normally and rebooted.
- The inner program under `systemd-run --scope` and `systemd-inhibit` held only descriptors 0, 1 and 2, and wrote
  straight into the caller's pipe. An exit code passed through unchanged (7 → 7). A program killed by a signal became
  exit 1 with "'/usr/bin/yes' terminated by signal PIPE." on stderr.
- Inherited state: `oom_score_adj=200`; signals ignored 0x1006 before `systemd-inhibit`, none after it.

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
  --unit=tidewise-job-<outer pid>
  --description=Tidewise package job
  --property=OOMPolicy=continue
  --
  /usr/bin/systemd-inhibit
  --what=shutdown:sleep --mode=block --who=Tidewise
  --why=Installing or updating packages. Please wait until it has finished.
  --
  /usr/lib/tidewise/tidewise-helper
  <the summary argument, the same bytes>
```

Arguments as a list, no shell. Environment cleared, then `LC_ALL=C`, `TIDEWISE_JOB=1` and, if it was a plain number,
`PKEXEC_UID`. Working directory `/`, own process group, stdin, stdout and stderr inherited. The **inner** helper runs
every start check again and then the job.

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
`TIDEWISE_EXIT` ("protected job started: <unit>, exit code <n>"). It separates "systemd could not make the scope" (a
`job_scope` entry with a non-zero code and no `accepted` entry) from "the job failed" (`accepted` and `finished`).
After a logout the outer helper is gone and this line is never written; the inner entries remain.

## Exit codes and events

- The outer returns its child's code (0, 1, 2 unchanged); a child killed by a signal is 1.
- An inner helper killed by a signal reaches the app as exit 1 plus `systemd-inhibit`'s line on stderr. The app needs
  no change: only a `finished` line is a result, so this is "no result", and stderr is technical detail, never parsed.
  The journal has `accepted` without `finished`.
- The inner helper's stdout **is** the app's pipe; the outer relays nothing. If the app is gone, writes return EPIPE
  (Rust ignores SIGPIPE), the lines are lost, and the job, journal and exit code are unaffected. pacman's stdout and
  stderr are root-only files, never the pipe (0006).
- OOM score and resource limits: nothing new. `main` already resets them in every helper process. Signals: nothing
  reset; `systemd-inhibit` leaves none ignored and the SIGCHLD check runs again.

## What the user sees on `CannotProtectJob`

No protocol change: it is a refusal to start (exit 2).

- Title: "Tidewise couldn't install {name}" or "Tidewise couldn't update your system".
- Body: "Tidewise's helper refused to start. Nothing was changed."
- Technical details: "tidewise-helper: could not protect this job from a logout or restart, so it did not start.
  Nothing was changed."

The body is generic: it does not say why or what to do. **Noted for WBS 6.7**, not changed here.

If `systemd-run` starts but cannot make the scope, the app shows its "result is unknown" card although nothing ran.
The `job_scope` journal entry tells the two apart.

## Known limits

- Plasma gives no warning on Restart, Shut Down or Log Out; Sleep is refused silently.
- A block lock does not stop a logout. The scope is what carries the job through it.
- Closing a laptop lid still suspends (`LidSwitchIgnoreInhibited=yes`). We do not take `handle-lid-switch`.
- An administrator's `systemctl reboot -i`, or a forced power-off, still stops the job.
- The power key with the lock held was not measured.
- After a logout the app cannot show the job's progress or result.
- The test container has no systemd: the real `systemd-run` chain is checked by hand in the VM only.

## For WBS 6.17 (the app)

On the job screen, for the whole real run: "Keep this computer on until this finishes. Don't restart, shut down or log
out; your desktop may not warn you. Leave a laptop lid open."

## Consequences

- One new program start in root code (`/usr/bin/systemd-run`, which starts `/usr/bin/systemd-inhibit`); both are in
  `systemd`. No new crate, no change to `crates/helper-protocol`.
- The helper reads one more environment variable (`TIDEWISE_JOB`).
