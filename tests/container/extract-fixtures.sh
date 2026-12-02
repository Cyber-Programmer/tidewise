#!/usr/bin/env bash
# Cuts the output of a measurement run (`run.sh measure_failures --nocapture > run.txt`) into one file per
# "=== FIXTURE name ===" block. Nothing is typed by hand: the file is what the test printed, minus the one
# new line `println!` added.  Usage: extract-fixtures.sh run.txt tests/fixtures/pacman-failure
set -euo pipefail
input=$1
out=$2
mkdir -p "$out"
python3 -I - "$input" "$out" <<'PY'
import re, sys, os
text = open(sys.argv[1], encoding="utf-8", errors="replace").read().replace("\r\n", "\n")
count = 0
for m in re.finditer(r"=== FIXTURE (\S+) ===\n(.*?)\n=== END ===$", text, re.S | re.M):
    name = m.group(1)
    assert "/" not in name and not name.startswith("."), name
    with open(os.path.join(sys.argv[2], name), "w", encoding="utf-8") as f:
        f.write(m.group(2))
    count += 1
print(f"{count} fixtures written to {sys.argv[2]}")
PY
