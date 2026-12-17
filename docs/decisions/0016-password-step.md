# 0016 — What the app says when pkexec refuses

- Status: **Accepted** (3 Dec 2026)
- Decided by: Bahauddin Hassan (human), on the plan and at gate 2 of WBS 6.7b (words: board M4ErrorStates)
- Task: WBS 6.7b (golden rules 1, 3; threat model T-15, T-16, question 32)

## Context

Every `pkexec` exit 127 showed "Tidewise did not get permission to make this change. Nothing was changed." It covered a
wrong password, an account locked by `pam_faillock` (question 32) and a session with no polkit agent.

## Measured first (VM, KDE Plasma, 3 Dec 2026; `tests/fixtures/pkexec/README.md`)

- A cancel, a wrong password, a locked account and an SSH session give the same exit code (127) and the same stderr.
- **A cancel counts as a failed try.** Three Cancels, nothing typed, locked the account for 10 minutes; the KDE screen
  lock refused the password too. 126 ("window closed") was never seen with `polkit-kde-agent` 6.8.3.
- With no agent, stderr is one line of its own: `Error executing command as another user: No authentication agent found.`
- The user can read their own `faillock` record and, in `wheel`, the journal's `pam_faillock` lines. The user can also
  reset the count without sudo.
- A restart clears the lock (VM check, the same day; the guide says so).

## Options

1. **Detect a lock** from `faillock --user` or the journal. Both need a new program start, and the first would have to
   repeat `pam_faillock`'s rules (`deny`, `fail_interval`, `unlock_time`, `faillock.conf`, module arguments). A user
   outside `wheel` is asked for an administrator's password, whose record is not theirs.
2. **One honest card for every 127,** and a separate one for the no-agent line.

## Decision

Option 2. The app compares stderr with that one whole line and parses nothing. Its words say that closing the window
counts and that on a standard Arch setup 3 tries lock the account for about 10 minutes, the screen lock included. No
card and no document suggests resetting the count or any command that needs sudo for it. 126 keeps its handling
(`PromptClosed`), for agents that report a closed window.

## Consequences

- On KDE, Cancel shows the 127 card, not the quiet return to the review: the app cannot tell them apart.
- A user whose `faillock.conf` differs reads numbers that are not theirs; the card says "on a standard Arch setup".
- If pkexec rewords the no-agent line, the general card is shown (fail safe).
- Not measured: `sudo` while locked, a user outside `wheel`, GNOME's agent. Seen once, unexplained: a second prompt
  started around the time another was open ended at once with 127.
- The rest of 6.7b: `CannotProtectJob` has exit code 3 (decision 0012), the unknown-result card says not to restart yet
  (review 6.18 R-01), and `docs/troubleshooting.md` is installed with the package. After the 6.7b review (R-01): only a
  `fuser` answer that the lock file does not exist means pacman finished; no output means it was cut off.

## Note, 17 Dec 2026 (WBS 8.10)

The Cleaner shows the same card for a 127, with one addition: **Review again**, which scans and opens the same review.
It does not open the password window; that still needs the review's red button. The no-agent card keeps its one button.
The 8.8 VM runbook had expected the quiet return to the review (126) after a Cancel on KDE, against this decision, by
mistake; its checks C5 and C15 are corrected.
