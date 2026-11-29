#!/usr/bin/env bash
# Table test for no-commit-with-checks.sh. Exit 0 = every row got its expected exit code.
set -uo pipefail

hook="$(dirname "${BASH_SOURCE[0]}")/no-commit-with-checks.sh"
failed=0
total=0

# check <expected exit> <label> <stdin text>
check() {
    local want=$1 label=$2 input=$3 got
    total=$((total + 1))
    printf '%s' "$input" | "$hook" >/dev/null 2>&1
    got=$?
    if [[ $got -ne $want ]]; then
        printf 'FAIL %s: expected exit %s, got %s\n' "$label" "$want" "$got"
        failed=$((failed + 1))
    fi
}

# row <expected exit> <command> : wraps the command in the hook's JSON input.
row() {
    check "$1" "$2" "$(jq -n --arg c "$2" '{tool_name: "Bash", tool_input: {command: $c}}')"
}

# Blocked: a commit in the same command as a gated check.
row 2 'cargo test --all && git commit -m x'
row 2 'cargo clippy --all-targets -- -D warnings; git commit -m x'
row 2 $'cargo fmt --all --check\ngit commit -m x'
row 2 'cargo test --all | tail -5 && git commit -m x'
row 2 'cargo +nightly fmt --check && git commit -m x'
row 2 'cargo -q test && git commit -m x'
row 2 'cargo deny check && git commit -F /tmp/msg'
row 2 'cargo build --release -p tidewise-app && git commit -F /tmp/msg'
row 2 'tests/container/run.sh && git commit -F /tmp/msg'
row 2 './tests/container/run.sh; git commit -F /tmp/msg'
row 2 'cargo test && git -C /tmp/repo commit -m x'
row 2 'cargo test && git -C "/tmp/Creative Chaos/repo" commit -m x'
row 2 'cargo test && git -c user.name=x commit -m x'
row 2 'cargo test && git -c user.name="A B" --no-pager commit -m x'
row 2 'git commit -m x && cargo test'
row 2 '/usr/bin/git commit -m x && cargo test'

# Allowed: only one of the two, or neither.
row 0 'git commit -F /tmp/msg'
row 0 'git commit -m x'
row 0 'git -C /tmp/repo commit -F /tmp/msg'
row 0 'cargo test --all'
row 0 'tests/container/run.sh'
row 0 'git log --oneline && cargo test --all'
row 0 'git log --grep commit && cargo build'
row 0 'git commit-graph write && cargo build'
row 0 'cargo tree && git commit -F /tmp/msg'
row 0 'git status'

# Fail closed: input the hook cannot read is refused.
check 2 'not JSON' 'cargo test'
check 2 'no command field' '{"tool_name":"Bash","tool_input":{}}'
check 2 'empty input' ''

printf '%s checks, %s failed\n' "$total" "$failed"
[[ $failed -eq 0 ]]
