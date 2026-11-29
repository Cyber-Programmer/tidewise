#!/usr/bin/env bash
# PreToolUse hook for Bash: refuse one command that both commits and runs a check, so a check's
# result is read before the commit (CLAUDE.md "Known traps": a pipe hides the exit code).
# Input: the hook's JSON on stdin. Exit 0 = allow, exit 2 = refuse (stderr is the reason).
# jq, not grep: the command arrives JSON-escaped (quotes, newlines, \u sequences).
# This matches command text. It catches slips; it is not a security boundary.
set -euo pipefail

# Fail closed: no jq, bad JSON or no command string means refuse.
if ! command=$(jq -er '.tool_input.command | strings'); then
    echo "blocked: the commit hook could not read the command (is jq installed?)" >&2
    exit 2
fi

# One shell word, which may hold quoted parts: dir, "a dir", user.name="A B".
word="(\"[^\"]*\"|'[^']*'|[^[:space:]\"'])+"
# git, any options (-C and -c take the next word), then the commit subcommand.
git_commit="(^|[^[:alnum:]_.-])git([[:space:]]+(-[Cc][[:space:]]+$word|-$word))*[[:space:]]+commit($|[^[:alnum:]_-])"
# cargo, an optional +toolchain and flags, then a gated subcommand; or the container tests.
cargo_check="(^|[^[:alnum:]_.-])cargo([[:space:]]+[+-][^[:space:]]+)*[[:space:]]+(test|clippy|fmt|deny|build)($|[^[:alnum:]_-])"
container_check="tests/container/run\.sh"

if [[ $command =~ $git_commit ]] && [[ $command =~ $cargo_check || $command =~ $container_check ]]; then
    echo "blocked: run the check on its own, read its result, then git commit -F <file> (CLAUDE.md, Known traps)" >&2
    exit 2
fi
exit 0
