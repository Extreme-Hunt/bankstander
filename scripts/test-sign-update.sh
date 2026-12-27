#!/usr/bin/env bash
# Tries update-key.sh and sign-update.sh with keys that are made here and thrown away.
# scripts/check.sh runs it first; needs OpenSSL 3.
#
#   bash scripts/test-sign-update.sh
#   bash scripts/test-sign-update.sh --fixture <dir>
#
# --fixture also writes the files the app's tests read into <dir>: pub.raw (the raw public
# key), good.txt (a signed list of 1.2.3), other-version.txt (of 1.2.4, the same key) and
# other-key.txt (of 1.2.3, another key). No private key is written there.
set -euo pipefail
usage="usage: scripts/test-sign-update.sh [--fixture <dir>]"
fixture=
case "$#:${1:-}" in
    0:) ;;
    2:--fixture) mkdir -p "$2"; fixture="$(cd "$2" && pwd)" ;;
    *) echo "$usage" >&2; exit 2 ;;
esac
SCRIPTS="$(cd "$(dirname "$0")" && pwd)"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
cd "$WORK"
say() { echo "ok    $*"; }
fail() { echo "WRONG $*" >&2; exit 1; }
PREFIX=302a300506032b6570032100
hex() { od -An -v -tx1 "$@" | tr -d ' \n'; }

export UPDATE_KEY_PASSWORD='with spaces, "quotes" and $'
for key in right other; do
    openssl genpkey -algorithm ED25519 -aes-256-cbc -pass env:UPDATE_KEY_PASSWORD -out "$key.pem"
    openssl pkey -in "$key.pem" -passin env:UPDATE_KEY_PASSWORD -pubout -outform DER -out "$key.der"
    [ "$(head -c 12 "$key.der" | hex)" = "$PREFIX" ] || fail "the public key's prefix"
    tail -c +13 "$key.der" > "$key.raw"
done
export UPDATE_PUBLIC_KEY="$WORK/right.raw"
UPDATE_KEY="$(cat right.pem)"
export UPDATE_KEY
mkdir files
echo one > files/bankstander-1.2.3-linux-x86_64.AppImage
echo three > files/bankstander-1.2.3-linux-x86_64.tar.gz
echo sums > files/SHA256SUMS.txt

sign() { bash "$SCRIPTS/sign-update.sh" "$@"; }
signed=files/bankstander-1.2.3-update.txt
# verified <signed list> <public DER>: openssl agrees with the first line's signature.
verified() {
    head -n 1 "$1" | openssl base64 -d -A > signature
    tail -n +2 "$1" > list
    openssl pkeyutl -verify -rawin -pubin -keyform DER -inkey "$2" -in list -sigfile signature >/dev/null
}

# Twice: a release can be tried again.
for _ in 1 2; do sign 1.2.3 files >/dev/null || fail "it doesn't sign"; done
verified "$signed" right.der || fail "the signature"
expected='{"version":"1.2.3","files":['
expected+='{"name":"bankstander-1.2.3-linux-x86_64.AppImage","size":4,"sha256":"2c8b08da5ce60398e1f19af0e5dccc744df274b826abe585eaba68c525434806"},'
expected+='{"name":"bankstander-1.2.3-linux-x86_64.tar.gz","size":6,"sha256":"f6936912184481f5edd4c304ce27c5a1a827804fc7f329f43d273b8621870776"}]}'
[ "$(cat list)" = "$expected" ] || { cat list; fail "the list"; }
[ "$(wc -l < "$signed" | tr -d ' ')" = 1 ] || fail "more than the signature's line and the list"
say "it signs every file"

# refused <version> <what it says> [folder]
refused() {
    local dir="${3:-files}"
    if sign "$1" "$dir" 2>error.log >/dev/null; then fail "it signs: $2"; fi
    grep -qF "error: $2" error.log || { cat error.log; fail "it doesn't say: $2"; }
    [ -z "$(ls "$dir" | grep -e '-update\.txt$' || true)" ] || fail "a signed list stays behind"
}
rm "$signed"
refused 1.2.4 "bankstander-1.2.3-linux-x86_64.AppImage isn't a file of 1.2.4"
UPDATE_KEY="$(cat other.pem)" refused 1.2.3 "this key doesn't belong to the one in Bankstander"
UPDATE_PUBLIC_KEY="$WORK/other.raw" refused 1.2.3 "this key doesn't belong to the one in Bankstander"
# Where it keeps the key while it signs: nothing stays there when signing fails.
mkdir tmp
TMPDIR="$WORK/tmp" UPDATE_KEY_PASSWORD=wrong refused 1.2.3 "the key or its password is wrong"
[ -z "$(ls -A tmp)" ] || fail "a temporary file stays behind (the key?)"
UPDATE_KEY="" refused 1.2.3 "UPDATE_KEY or UPDATE_KEY_PASSWORD is empty"
UPDATE_KEY_PASSWORD="" refused 1.2.3 "UPDATE_KEY or UPDATE_KEY_PASSWORD is empty"
touch files/notes.txt
refused 1.2.3 "notes.txt isn't a file of 1.2.3"
rm files/notes.txt
touch files/.hidden
refused 1.2.3 ".hidden isn't a file of 1.2.3"
rm files/.hidden
mkdir files/bankstander-1.2.3-linux-x86_64.dir
refused 1.2.3 "bankstander-1.2.3-linux-x86_64.dir isn't a file of 1.2.3"
rmdir files/bankstander-1.2.3-linux-x86_64.dir
mkdir empty
refused 1.2.3 "there is no file of 1.2.3 to sign in empty" empty
for bad in 0.2.0-rc1 '1.2.3"' 01.2.3 1.2 v1.2.3; do
    refused "$bad" "$bad isn't a version X.Y.Z"
done
say "it refuses another key, a wrong password, other files and other versions"

# update-key.sh, in a copy of the scripts, so that its public key lands here and not in
# the repo. Every place it could look for the data folder is in $WORK.
mkdir -p repo/scripts
cp "$SCRIPTS/update-key.sh" "$SCRIPTS/sign-update.sh" repo/scripts/
make_key() {
    BANKSTANDER_DATA_DIR="${DATA:-$WORK/data}" LOCALAPPDATA="$WORK/elsewhere" HOME="$WORK/elsewhere" \
        XDG_DATA_HOME="$WORK/elsewhere" bash repo/scripts/update-key.sh "$@"
}
made="$WORK/data/bankstander/signing"
public=repo/crates/bankstander/assets/keys/update-ed25519.pub

# Stand-ins on the PATH: an openssl that writes another DER prefix, and an mv that fails for
# one file. Either way nothing is made, so the next run isn't refused.
REAL_OPENSSL="$(command -v openssl)" REAL_MV="$(command -v mv)"
export REAL_OPENSSL REAL_MV
mkdir stub-openssl stub-mv
cat > stub-openssl/openssl <<'STUB'
#!/usr/bin/env bash
"$REAL_OPENSSL" "$@" || exit
case " $* " in
    *" -pubout "*)
        while [ "$1" != -out ]; do shift; done
        printf '1' | dd of="$2" bs=1 count=1 conv=notrunc 2>/dev/null ;;
esac
STUB
cat > stub-mv/mv <<'STUB'
#!/usr/bin/env bash
case "${!#}" in */"$STUB_FAIL_MV") echo "mv fails here" >&2; exit 1 ;; esac
exec "$REAL_MV" "$@"
STUB
chmod +x stub-openssl/openssl stub-mv/mv
nothing_made() {
    [ ! -e "$made/update-key.pem" ] && [ ! -e "$made/update-key.password" ] && [ ! -e "$public" ] ||
        fail "$1: it leaves a part of a key"
    [ -z "$(ls -A "$made")" ] || fail "$1: it leaves files in the signing folder"
}
if PATH="$WORK/stub-openssl:$PATH" make_key > made.log 2>&1; then fail "it takes another DER prefix"; fi
grep -qF "error: the public key isn't Ed25519's" made.log || { cat made.log; fail "it doesn't say the prefix is wrong"; }
nothing_made "another prefix"
for name in update-key.pem update-key.password; do
    if PATH="$WORK/stub-mv:$PATH" STUB_FAIL_MV="$name" make_key > made.log 2>&1; then
        fail "it succeeds without $name"
    fi
    nothing_made "$name can't be moved in"
done
say "update-key.sh makes both files of a key or neither"

make_key > made.log 2>&1 || { cat made.log; fail "update-key.sh"; }
[ -s "$made/update-key.pem" ] && [ -s "$made/update-key.password" ] || fail "no key or password"
grep -q 'ENCRYPTED PRIVATE KEY' "$made/update-key.pem" || fail "the key isn't encrypted"
[ "$(wc -c < "$public" | tr -d ' ')" = 32 ] || fail "the public key isn't 32 bytes"
if grep -qF -- "$(cat "$made/update-key.password")" made.log; then fail "it prints the password"; fi
# commands <log> <signing folder as PowerShell quotes it> <as Git Bash has it>
commands() {
    local pair name file set
    for pair in UPDATE_KEY:update-key.pem UPDATE_KEY_PASSWORD:update-key.password; do
        name="${pair%:*}" file="${pair#*:}"
        set="gh secret set $name --env release --repo Extreme-Hunt/bankstander"
        grep -qF -- "$set --body (Get-Content '$2/$file' -Raw)" "$1" || fail "no PowerShell command for $name"
        grep -qF -- "$set < \"$3/$file\"" "$1" || fail "no Git Bash command for $name"
    done
}
commands made.log "$made" "$made"
# Without the override, the repo's public key is what it checks against.
(
    unset UPDATE_PUBLIC_KEY
    UPDATE_KEY="$(cat "$made/update-key.pem")" UPDATE_KEY_PASSWORD="$(cat "$made/update-key.password")" \
        bash repo/scripts/sign-update.sh 1.2.3 files >/dev/null
) || fail "the made key doesn't sign against its public key"
rm "$signed"
say "update-key.sh makes a key that signs"

sum_before="$(cat "$made/update-key.pem" "$made/update-key.password" "$public" | sha256sum)"
if make_key > made.log 2>&1; then fail "update-key.sh overwrites a key"; fi
grep -qF "error: there is a key already" made.log || { cat made.log; fail "it doesn't say there is a key"; }
[ "$(cat "$made/update-key.pem" "$made/update-key.password" "$public" | sha256sum)" = "$sum_before" ] ||
    fail "the refused run changed a file"
say "update-key.sh keeps a key that is there"

# The private key gone (restored from the backup is the way), the repo's public key there.
mkdir gone && mv "$made/update-key.pem" "$made/update-key.password" gone/
public_before="$(sha256sum < "$public")"
if make_key > made.log 2>&1; then fail "update-key.sh replaces the repo's public key"; fi
grep -qF "error: the repo has an update key already" made.log || { cat made.log; fail "it doesn't say the repo has a key"; }
[ "$(sha256sum < "$public")" = "$public_before" ] || fail "the refused run changed the public key"
[ -z "$(ls -A "$made")" ] || fail "the refused run left files in the signing folder"
make_key --replace > made.log 2>&1 || { cat made.log; fail "update-key.sh --replace"; }
[ "$(sha256sum < "$public")" != "$public_before" ] || fail "--replace kept the old public key"
if make_key --other > made.log 2>&1; then fail "it takes an unknown option"; fi
say "update-key.sh keeps the repo's public key unless told --replace"

# A quote in the folder's name is doubled for PowerShell.
rm "$public"
# As Windows names it (C:/...): Git Bash doesn't translate a /tmp path with a quote in it.
here="$WORK"
if command -v cygpath >/dev/null; then here="$(cygpath -m "$WORK")"; fi
DATA="$here/o'brien" make_key > quoted.log 2>&1 || { cat quoted.log; fail "update-key.sh in o'brien"; }
commands quoted.log "$here/o''brien/bankstander/signing" "$here/o'brien/bankstander/signing"

if [ -n "$fixture" ]; then
    mkdir fix
    echo msi > fix/bankstander-1.2.3-windows-x64.msi
    echo apk > fix/bankstander-1.2.3-android-arm64.apk
    sign 1.2.3 fix >/dev/null
    cp fix/bankstander-1.2.3-update.txt "$fixture/good.txt"
    UPDATE_KEY="$(cat other.pem)" UPDATE_PUBLIC_KEY="$WORK/other.raw" sign 1.2.3 fix >/dev/null
    cp fix/bankstander-1.2.3-update.txt "$fixture/other-key.txt"
    rm fix/*
    echo msi > fix/bankstander-1.2.4-windows-x64.msi
    echo apk > fix/bankstander-1.2.4-android-arm64.apk
    sign 1.2.4 fix >/dev/null
    cp fix/bankstander-1.2.4-update.txt "$fixture/other-version.txt"
    cp right.raw "$fixture/pub.raw"
    say "the fixtures are in $fixture"
fi
