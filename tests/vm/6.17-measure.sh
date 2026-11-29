#!/usr/bin/env bash
# Tidewise 6.17 measurement, step 0b. Run in the throwaway VM only, against a real mirror:
#
#   sudo bash tests/vm/6.17-measure.sh | tee tw-6.17-measure.txt
#
# What it does, all inside one new folder under /tmp that it removes at the end:
#   1. prints pacman's version and download settings
#   2. `-Sy` into a PRIVATE database folder, then `-Sy` again (lists already up to date)
#   3. `-Sw --noconfirm extra/go` (42 MiB) into an empty cache folder: download only
# and records, twice a second, what appeared on pacman's stdout and stderr and the files in the download folder.
#
# Nothing is installed or removed. The real package lists, the real cache, the real log and the real db.lck are not
# touched: the private database folder has its own lists and lock, and only reads the installed-package database
# through a symlink (as Tidewise's own checks do, decision 0008). No file outside the new folder changes owner or mode.
set -u

if [ "$(id -u)" -ne 0 ]; then
    echo "run it with sudo (pacman needs root): sudo bash $0" >&2
    exit 1
fi

tmp=$(mktemp -d /tmp/tw-6.17.XXXXXX) || exit 1
pid=""

cleanup() {
    if [ -n "$pid" ]; then
        kill "$pid" 2>/dev/null
        wait "$pid" 2>/dev/null
    fi
    # The link first, on its own, so that nothing below it can ever be reached by the recursive removal.
    rm -f -- "$tmp/db/local"
    case "$tmp" in
    /tmp/tw-6.17.*) rm -rf -- "$tmp" ;;
    esac
}
trap cleanup EXIT
trap 'exit 130' INT TERM

# pacman downloads as DownloadUser (alpm), which must be able to pass through these folders. mktemp made the top one
# private. Only these new folders are opened up; pacman hands its own download-* folders to alpm itself.
mkdir "$tmp/db" "$tmp/cache" || exit 1
chmod 755 "$tmp" "$tmp/db" "$tmp/cache" || exit 1
ln -s /var/lib/pacman/local "$tmp/db/local" || exit 1

echo "== versions and settings"
pacman -Q pacman curl
for key in ParallelDownloads DownloadUser DisableDownloadTimeout XferCommand CacheDir; do
    echo "pacman-conf $key: $(pacman-conf "$key" | tr '\n' ' ')"
done
echo "-- lines of /etc/pacman.conf"
grep -nE '^[[:space:]]*#?[[:space:]]*(ParallelDownloads|DownloadUser|DisableDownloadTimeout|DisableSandbox)' /etc/pacman.conf
echo "-- mirrors for extra: $(pacman-conf --repo extra Server | wc -l)"

now() { date +%s%3N; }

# New bytes of a file since the last look, each line stamped. $1 file, $2 label, $3 name of the offset variable.
show_new() {
    local -n offset=$3
    local size text at
    size=$(stat -c %s "$1" 2>/dev/null) || return 0
    if [ "$size" -gt "$offset" ]; then
        at=$(printf '%8d' "$(($(now) - start))")
        # cat -v shows carriage returns and escape sequences instead of obeying them.
        text=$(tail -c "+$((offset + 1))" "$1" | head -c "$((size - offset))" | cat -v)
        printf '%s\n' "$text" | sed "s/^/$at $2 | /"
        offset=$size
    fi
}

# $1 the folder pacman downloads into, the rest pacman's arguments.
measure() {
    local watch=$1
    shift
    local out="$tmp/out" err="$tmp/err" listing before="" at_out=0 at_err=0 status
    : >"$out"
    : >"$err"
    echo
    echo "== pacman $*"
    start=$(now)
    env -i PATH=/usr/bin LC_ALL=C /usr/bin/pacman "$@" </dev/null >"$out" 2>"$err" &
    pid=$!
    while :; do
        local running=1
        kill -0 "$pid" 2>/dev/null || running=0
        # Never put these two in a pipe: a pipe runs them in a subshell and the offset would be lost.
        show_new "$out" stdout at_out
        show_new "$err" stderr at_err
        listing=$(find "$watch" -maxdepth 2 -type f -printf '%P=%s\n' 2>/dev/null | sort | tr '\n' ' ')
        if [ "$listing" != "$before" ]; then
            printf '%8d files  | %s\n' "$(($(now) - start))" "$listing"
            before=$listing
        fi
        [ "$running" -eq 1 ] || break
        sleep 0.5
    done
    wait "$pid"
    status=$?
    pid=""
    printf '%8d end    | exit status %s\n' "$(($(now) - start))" "$status"
    if grep -qi 'permission denied' "$err"; then
        echo "NOTE: pacman said 'permission denied': DownloadUser may not be able to use $tmp. Tell Claude."
    fi
    return "$status"
}

common=(--dbpath "$tmp/db" --logfile /dev/null)

measure "$tmp/db/sync" -Sy "${common[@]}" || { echo "the sync failed; stopping"; exit 1; }
measure "$tmp/db/sync" -Sy "${common[@]}"
measure "$tmp/cache" -Sw --noconfirm "${common[@]}" --cachedir "$tmp/cache" -- extra/go

echo
echo "== done; removing $tmp"
