#!/usr/bin/env bash
# Signs the list of a release's files, which the app checks before it installs one. For
# release.yml, which has the key:
#
#   UPDATE_KEY=<text of update-key.pem> UPDATE_KEY_PASSWORD=<its password> \
#       scripts/sign-update.sh <version> <folder with the files>
#
# Adds bankstander-<version>-update.txt to the folder: on the first line the base64 Ed25519
# signature of everything after it. It is checked against the public key in the repo
# (crates/bankstander/assets/keys/update-ed25519.pub, 32 raw bytes); UPDATE_PUBLIC_KEY
# names another such file, for tests and dry runs only. Needs OpenSSL 3.
set -euo pipefail
export LC_ALL=C   # one order of the files everywhere
fail() { echo "error: $*" >&2; exit 1; }
[ $# -eq 2 ] && [ -d "$2" ] || fail "usage: scripts/sign-update.sh <version> <folder with the files>"
[ -n "${UPDATE_KEY:-}" ] && [ -n "${UPDATE_KEY_PASSWORD:-}" ] ||
    fail "UPDATE_KEY or UPDATE_KEY_PASSWORD is empty"
version="$1"
# The name of the list and its text are made from it: X.Y.Z, as the app reads versions.
[[ "$version" =~ ^(0|[1-9][0-9]*)(\.(0|[1-9][0-9]*)){2}$ ]] || fail "$version isn't a version X.Y.Z"
repo="$(cd "$(dirname "$0")/.." && pwd)"
public="${UPDATE_PUBLIC_KEY:-$repo/crates/bankstander/assets/keys/update-ed25519.pub}"
[ -f "$public" ] && [ "$(wc -c < "$public" | tr -d ' ')" = 32 ] ||
    fail "no 32-byte public key at $public"
public="$(cd "$(dirname "$public")" && pwd)/$(basename "$public")"

umask 077
work="$(mktemp -d "${TMPDIR:-/tmp}/sign-update.XXXXXX")"
trap 'rm -rf "$work"' EXIT
cd "$2"
signed="bankstander-$version-update.txt"
rm -f "$signed"

entries=()
shopt -s nullglob dotglob   # hidden files too: nothing in the folder is passed over unsaid
for file in *; do
    [ "$file" != SHA256SUMS.txt ] || continue
    [ -f "$file" ] || fail "$file isn't a file of $version"
    [[ "$file" =~ ^bankstander-"$version"-[A-Za-z0-9_-]+(\.[A-Za-z0-9]+)+$ ]] ||
        fail "$file isn't a file of $version"
    # Not stat -c or sha256sum: macOS has neither.
    size=$(wc -c < "$file" | tr -d ' ')
    hash=$(openssl dgst -sha256 -r < "$file" | cut -d' ' -f1)
    entries+=("{\"name\":\"$file\",\"size\":$size,\"sha256\":\"$hash\"}")
done
[ ${#entries[@]} -gt 0 ] || fail "there is no file of $version to sign in $2"
(IFS=,; printf '{"version":"%s","files":[%s]}' "$version" "${entries[*]}") > "$work/list"

export UPDATE_KEY_PASSWORD
printf '%s\n' "$UPDATE_KEY" > "$work/key.pem"
openssl pkeyutl -sign -rawin -inkey "$work/key.pem" -passin env:UPDATE_KEY_PASSWORD \
    -in "$work/list" -out "$work/signature" 2>/dev/null || fail "the key or its password is wrong"
# With another key nobody could update to this release. The raw key behind Ed25519's fixed
# DER (SPKI) prefix is what openssl reads.
{ printf '\x30\x2a\x30\x05\x06\x03\x2b\x65\x70\x03\x21\x00'; cat "$public"; } > "$work/public.der"
openssl pkeyutl -verify -rawin -pubin -keyform DER -inkey "$work/public.der" \
    -in "$work/list" -sigfile "$work/signature" >/dev/null 2>&1 ||
    fail "this key doesn't belong to the one in Bankstander"
{ openssl base64 -A -in "$work/signature"; printf '\n'; cat "$work/list"; } > "$work/signed"
# Only a whole, checked list gets the name; readable like the files beside it.
chmod 644 "$work/signed"
mv "$work/signed" "$signed"
echo "Signed ${#entries[@]} files of $version"
