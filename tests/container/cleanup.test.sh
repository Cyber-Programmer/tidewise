#!/usr/bin/env bash
# Test for cleanup.sh, with a fake `podman` on PATH that logs what it was asked to do and removes nothing.
# Exit 0 = cleanup.sh asked for exactly the removals below and nothing else.
set -uo pipefail

script="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/cleanup.sh"
tmp=$(mktemp -d)
trap 'rm -r "$tmp"' EXIT
failed=0

cat >"$tmp/podman" <<'FAKE'
#!/usr/bin/env bash
echo "$*" >>"$FAKE_LOG"
case "$1" in
images)
    [ -z "${FAKE_IMAGES_FAIL:-}" ] || exit 125
    printf '%s\n' \
        localhost/tidewise-test:latest \
        localhost/tidewise-test:f609e9da30cd \
        localhost/tidewise-package-test:latest \
        localhost/tidewise-package-test:dba3c2929878 \
        localhost/tidewise-package-build:latest \
        localhost/tidewise-package-build:old \
        localhost/tidewise-layer:65 \
        localhost/tidewise-testing:old \
        localhost/other/tidewise-test:old \
        docker.io/library/tidewise-test:old \
        docker.io/library/archlinux:base \
        docker.io/library/ubuntu:26.04 \
        '<none>:<none>'
    ;;
rmi)
    # One image "in use": cleanup.sh must go on to the others.
    [ "$2" != localhost/tidewise-test:f609e9da30cd ] || exit 2
    ;;
esac
FAKE
chmod +x "$tmp/podman"

# expect <label> <expected text> <actual text>
expect() {
    if [ "$2" != "$3" ]; then
        printf 'FAIL %s\n--- expected\n%s\n--- got\n%s\n' "$1" "$2" "$3"
        failed=1
    fi
}

export FAKE_LOG="$tmp/log"
: >"$FAKE_LOG"
PATH="$tmp:$PATH" bash "$script" >/dev/null 2>&1
expect "exit status" 0 "$?"

# Every call, in order. Anything else (system, prune -a, rmi --force, a foreign image) makes this differ.
expect "podman calls" "images --format {{.Repository}}:{{.Tag}}
rmi localhost/tidewise-test:f609e9da30cd
rmi localhost/tidewise-package-test:dba3c2929878
rmi localhost/tidewise-package-build:old
image prune --force --filter label=io.github.tidewise.test=1" "$(cat "$FAKE_LOG")"

# If the list cannot be read, nothing is removed and the script says it failed.
: >"$FAKE_LOG"
FAKE_IMAGES_FAIL=1 PATH="$tmp:$PATH" bash "$script" >/dev/null 2>&1
status=$?
expect "failed listing: exit is not 0" yes "$([ "$status" -ne 0 ] && echo yes || echo no)"
expect "failed listing: only the listing" "images --format {{.Repository}}:{{.Tag}}" "$(cat "$FAKE_LOG")"

[ "$failed" -eq 0 ] && echo "ok"
exit "$failed"
