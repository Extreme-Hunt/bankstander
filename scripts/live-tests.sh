#!/usr/bin/env bash
# Runs the tests that download real data, from the repo root (live.yml runs it weekly):
#   bash scripts/live-tests.sh            all of them
#   bash scripts/live-tests.sh --list     only names them
# They are the ignored tests whose own name starts with `live_` (matched whole, as libtest's
# own filter only finds a name containing it), run one at a time so no two ask a server at
# once. Extra arguments go to cargo test (--locked, say). The whole-map download
# (whole_map_download_by_hand) is not one of them.
set -euo pipefail
cd "$(dirname "$0")/.."

list=false
args=()
for a in "$@"; do
    if [ "$a" = --list ]; then list=true; else args+=("$a"); fi
done
names=$(cargo test --workspace ${args[@]+"${args[@]}"} -- --ignored --list | tr -d '\r' | sed -nE 's/^((.*::)?live_[A-Za-z0-9_]*): test$/\1/p' | sort -u)
if [ -z "$names" ]; then
    echo "live-tests.sh: no live_ tests found" >&2
    exit 1
fi
if $list; then
    echo "$names"
    exit 0
fi
# shellcheck disable=SC2086 # one argument per name
cargo test --workspace ${args[@]+"${args[@]}"} -- --ignored --exact --test-threads=1 $names
