#!/usr/bin/env bash
# Tidewise 6.18 measurement (threat model 46). Run in a throwaway KDE VM only. No pacman transaction: only
# `pacman -Q` for the versions.
#
# Stand-ins are `/usr/bin/sleep` with a marker duration:
#   61801  pkexec sleep                                   today's helper
#   61802  pkexec systemd-run --scope sleep               scope, no inhibitor
#   61803  pkexec systemd-run --scope systemd-inhibit sleep   the planned shape
#   61804  pkexec systemd-run --pipe --wait sleep         transient service
#
# Phases, in the order to run them:
#   observe-start (SSH) | start (Konsole) | facts (SSH) | inhibit-check (Konsole) | report (SSH)
#   | pipe (Konsole) | cleanup
set -u

SELF=$(readlink -f "$0")
MARKS="61801 61802 61803 61804"
# A systemd service has no HOME, and observe-loop runs as one.
START_LOG="${HOME:-/root}/tw-measure-start.log"
INHIBIT=(/usr/bin/systemd-inhibit --what=shutdown:sleep --mode=block --who=Tidewise-measure)
SCOPE=(/usr/bin/systemd-run --scope --quiet --collect --no-ask-password)

pid_of() { pgrep -f "^/usr/bin/sleep $1\$" | head -n1; }

# Whether a process we started is still there. `kill -0` cannot be used: it fails on a root process.
running() {
  local state
  state=$(ps -o stat= -p "$1")
  [ -n "$state" ] && [ "${state#Z}" = "$state" ]
}

# One stand-in through pkexec, then wait until its sleep exists (its password prompt was answered).
# `setsid`: no controlling terminal, like the app. Without it, Konsole closing at logout would send SIGHUP and
# we would measure the terminal, not systemd.
launch() {
  local mark=$1 pid
  shift
  echo "== sleep $mark: answer the password prompt"
  setsid /usr/bin/pkexec --disable-internal-agent "$@" </dev/null >>"$START_LOG" 2>&1 &
  pid=$!
  until [ -n "$(pid_of "$mark")" ]; do
    if ! running "$pid"; then
      echo "sleep $mark did not start; see $START_LOG" >&2
      exit 1
    fi
    sleep 0.5
  done
  echo "   running, pid $(pid_of "$mark")"
}

# PASS only if the list of descriptors could be read and holds nothing but 0, 1 and 2.
fd_check() {
  local pid fds extra
  pid=$(pid_of 61803)
  if [ -z "$pid" ]; then
    echo "FD CHECK 61803: FAIL (not running, nothing checked)"
    return
  fi
  if ! fds=$(sudo ls "/proc/$pid/fd"); then
    echo "FD CHECK 61803: FAIL (could not read /proc/$pid/fd)"
    return
  fi
  extra=$(grep -vxE '[012]' <<<"$fds" | tr '\n' ' ')
  if [ -z "$extra" ]; then
    echo "FD CHECK 61803: PASS (no descriptor beyond 0, 1, 2)"
  else
    echo "FD CHECK 61803: FAIL (extra descriptors: $extra)"
  fi
}

facts() {
  local mark pid action
  echo "== versions"
  pacman -Q systemd polkit plasma-workspace
  echo "== logind.conf (a line starting with # is the built-in default, not a setting)"
  systemd-analyze cat-config systemd/logind.conf |
    grep -E '^\s*#?\s*(KillUserProcesses|KillOnlyUsers|KillExcludeUsers|HandlePowerKey|InhibitDelayMaxSec|UserStopDelaySec|LidSwitchIgnoreInhibited|PowerKeyIgnoreInhibited)='
  echo "== KillUserProcesses in effect"
  busctl get-property org.freedesktop.login1 /org/freedesktop/login1 org.freedesktop.login1.Manager KillUserProcesses
  loginctl show-user "$USER" -p Linger
  loginctl list-sessions --no-pager
  echo "== polkit defaults"
  for action in reboot reboot-ignore-inhibit power-off-ignore-inhibit suspend-ignore-inhibit inhibit-block-shutdown inhibit-block-sleep; do
    pkaction --verbose --action-id "org.freedesktop.login1.$action" | grep -E 'implicit|^org'
  done
  echo "== polkit rules files"
  sudo ls /etc/polkit-1/rules.d /usr/share/polkit-1/rules.d
  echo "== inhibitors"
  systemd-inhibit --list --no-pager
  for mark in $MARKS; do
    pid=$(pid_of "$mark")
    echo "== sleep $mark pid=${pid:-none}"
    [ -z "$pid" ] && continue
    sudo cat "/proc/$pid/cgroup"
    sudo grep -E '^(PPid|Uid|SigIgn|SigBlk|Umask)' "/proc/$pid/status"
    echo "parent: $(ps -o pid=,user=,args= -p "$(awk '/^PPid/{print $2}' "/proc/$pid/status")")"
    echo "oom_score_adj=$(sudo cat "/proc/$pid/oom_score_adj")"
    sudo grep -E 'open files|processes' "/proc/$pid/limits"
    echo "fds:"
    sudo ls -l "/proc/$pid/fd"
    echo "env:"
    sudo cat "/proc/$pid/environ" | tr '\0' '\n'
    echo "argv:"
    tr '\0' ' ' <"/proc/$pid/cmdline"
    echo
  done
  fd_check
  echo "== units"
  systemd-cgls --no-pager -u tw-measure-job.scope
  systemctl status --no-pager tw-measure-svc.service
}

# Runs as root inside tw-measure-observe.service, outside every session. Writes a line only when something
# changed, so the logout is still in the journal however long it takes to come back.
observe_loop() {
  local state last="" mark pid
  while :; do
    state=""
    for mark in $MARKS; do
      pid=$(pid_of "$mark")
      if [ -n "$pid" ]; then
        state+=" $mark:alive:$(cut -d: -f3 "/proc/$pid/cgroup")"
      else
        state+=" $mark:gone"
      fi
    done
    state+=" inhibitors=$(systemd-inhibit --list --no-pager --no-legend | grep -c Tidewise)"
    if [ "$state" != "$last" ]; then
      echo "$state"
      last=$state
    fi
    sleep 1
  done
}

case "${1:-}" in
observe-start)
  sudo systemd-run --unit=tw-measure-observe --collect -p Type=exec /usr/bin/bash "$SELF" observe-loop
  ;;
observe-loop) observe_loop ;;
start) # from Konsole inside the KDE session: four password prompts, one after another
  for mark in $MARKS; do
    if [ -n "$(pid_of "$mark")" ]; then
      echo "sleep $mark is already running: run '$0 cleanup' first" >&2
      exit 1
    fi
  done
  launch 61801 /usr/bin/sleep 61801
  launch 61802 "${SCOPE[@]}" --unit=tw-measure-scope -- /usr/bin/sleep 61802
  launch 61803 "${SCOPE[@]}" --unit=tw-measure-job -- "${INHIBIT[@]}" "--why=measuring 6.18" \
    -- /usr/bin/sleep 61803
  launch 61804 /usr/bin/systemd-run --pipe --wait --quiet --collect --no-ask-password --unit=tw-measure-svc \
    -E PKEXEC_UID="$(id -u)" -- /usr/bin/sleep 61804
  echo "All four are running. Leave this window open."
  wait
  ;;
facts) facts ;;
inhibit-check) # from Konsole while 61803 runs. Neither command should reboot or suspend.
  echo "== systemctl reboot (as $USER, no -i)"
  systemctl reboot
  echo "exit=$?"
  echo "== systemctl suspend"
  systemctl suspend
  echo "exit=$?"
  ;;
pipe) # does the job write straight into the caller's pipe, and does its end come back through both wrappers?
  /usr/bin/pkexec --disable-internal-agent "${SCOPE[@]}" --unit=tw-measure-pipe \
    -- "${INHIBIT[@]}" --why=pipe -- /usr/bin/yes | head -n1
  echo "PIPESTATUS=${PIPESTATUS[*]}"
  echo "The first number, if 1: systemd-inhibit saw its program killed by a signal and turned that into exit 1"
  echo "(look for \"terminated by signal PIPE\" above). Measured on systemd 262.2."
  echo "The first number, if 141 (128 + 13): the SIGPIPE death came back through both wrappers unchanged."
  ;;
report)
  echo "== observer (only changes)"
  sudo journalctl -b --no-pager -u tw-measure-observe
  echo "== user manager"
  sudo journalctl -b --no-pager -u "user@$(id -u).service" | grep -iE 'kill|stopp' | tail -n 40
  echo "== logind"
  sudo journalctl -b --no-pager -t systemd-logind | tail -n 30
  ;;
cleanup)
  sudo systemctl stop tw-measure-scope.scope tw-measure-job.scope tw-measure-svc.service tw-measure-observe.service
  sudo pkill -f '^/usr/bin/sleep 6180[1-4]$'
  ;;
*)
  echo "usage: $0 observe-start|start|facts|inhibit-check|report|pipe|cleanup" >&2
  exit 2
  ;;
esac
