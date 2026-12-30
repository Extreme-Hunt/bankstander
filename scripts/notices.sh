#!/usr/bin/env bash
# Writes THIRD-PARTY-NOTICES.txt from about.hbs (cargo-about 0.9), from the repo root:
#   bash scripts/notices.sh           regenerate it
#   bash scripts/notices.sh --check   fail if it is out of date (check.sh, CI)
# The crates are listed by name, not version, so updating a crate leaves the file as it is.
# A crate shipped in two versions would be listed twice, one line under the other: the
# second line is dropped (only crate lines, "- name (repository)"; licence texts are kept).
set -euo pipefail
cd "$(dirname "$0")/.."

generate() {
    cargo about generate about.hbs | tr -d '\r' | awk '!(/^- / && $0 == prev) { print } { prev = $0 }'
}

case "${1:-}" in
    "")
        generate > THIRD-PARTY-NOTICES.txt
        ;;
    --check)
        fresh="$(mktemp)"
        trap 'rm -f "$fresh"' EXIT
        generate > "$fresh"
        if ! diff -u THIRD-PARTY-NOTICES.txt "$fresh"; then
            echo "THIRD-PARTY-NOTICES.txt is out of date: run bash scripts/notices.sh" >&2
            exit 1
        fi
        ;;
    *)
        echo "usage: $0 [--check]" >&2
        exit 2
        ;;
esac
