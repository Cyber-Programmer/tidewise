# pkexec's stderr, measured in the VM (WBS 6.7b, 3 Dec 2026)

pam 1.7.3-1, polkit 128-1, polkit-kde-agent 6.8.3-1, systemd 262.2-1, tidewise 0.1.0-1 (built 2 Dec), the default
`faillock.conf` (every line commented out). Command, run as a `systemd-run --user` service in the Plasma session:
`pkexec --disable-internal-agent /usr/lib/tidewise/tidewise-helper "measure 6.7b" </dev/null`. Both files are the
text of its stderr, copied from the measurement's saved output (the VM was off when the fixtures were made).

| File | Exit | When it was seen | Failures counted |
|---|---|---|---|
| `not-authorized.stderr` | 127 | Cancel or Esc; wrong passwords; a locked account; an SSH session | Cancel 1, wrong password and Cancel 2, locked: no new one, SSH 0 |
| `no-agent.stderr` | 127 | the desktop session with `plasma-polkit-agent.service` stopped | 0 |

Exit 126 was never seen.

| Other measurements | Result |
|---|---|
| Three Cancels in a row, nothing typed | 127 each, 3 counted, account locked |
| Correct password while locked | refused; the dialog asks again; the count stays 3 |
| Correct password after `unlock_time` | exit 1 (the helper refused the empty request), count cleared |
| The KDE screen lock while the account is locked | refuses the password too (`pam_faillock(kde:auth)`) |
| `faillock --user "$USER" --reset` as that user, no sudo | exit 0, count cleared, also on a locked account |
| Dialog while locked | "(10 minutes left to unlock)"; journal: "The account is locked due to 3 failed logins." |
| Restart while the account is locked | the right password was accepted after the boot, inside the lock window (below) |
| Journal as a `wheel` user | `pam_faillock` lines readable; file ACL `other::---` (not tried as such a user) |

Seen once and not explained: a second prompt started around the time another one was open ended at once with 127.
The restart (3 Dec 2026, evening, the VM check): third failure 21:18:29, restart requested 21:21:05, `uptime -s`
21:21:12, a password login over SSH accepted at 21:22:05, the window running to about 21:28:29. `/run/faillock` is on
tmpfs. The run was not clean: the human's `sudo ssh` logged in by password (one wrong try, then the right one) before
the count was read, and a success clears it, so the empty list afterwards proves nothing; the acceptance does.

Not measured: `sudo` while locked, a user outside `wheel`, GNOME.
