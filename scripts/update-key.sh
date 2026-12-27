#!/usr/bin/env bash
# Makes the key that signs updates of Bankstander. Once, and only by its maker:
#
#   bash scripts/update-key.sh [--replace]
#
# The private key (update-key.pem, Ed25519, encrypted) and its random password
# (update-key.password) go into the signing folder, outside the repo, beside the Android
# keystore (found as scripts/android-env.sh finds it):
#
#   %LOCALAPPDATA%\bankstander\signing (Windows), ~/Library/Application
#   Support/bankstander/signing (macOS), $XDG_DATA_HOME/bankstander/signing, else
#   ~/.local/share/bankstander/signing (Linux)
#
# BANKSTANDER_DATA_DIR stands in for the data folder (the one holding bankstander/), and
# OSRS_HOST_OS (Windows, Darwin or Linux) for `uname -s`.
#
# It refuses when either of the two files is there, so it makes both or neither: a run that
# fails takes back what it moved in. (Only a run killed outright can leave one; delete that
# file by hand, as no release was signed with it.)
#
# The public key (32 raw bytes) goes into crates/bankstander/assets/keys/update-ed25519.pub;
# the app refuses every update that isn't signed with its private key. Needs OpenSSL 3.
#
# It also refuses while the repo has a public key: every copy out there trusts that one
# only, so a new key means no copy can update itself until it is installed by hand. Restore
# the key and its password from the backup instead; --replace is for a key lost for good.
set -euo pipefail
fail() { echo "error: $*" >&2; exit 1; }
replace=0
case "$*" in
    "") ;;
    --replace) replace=1 ;;
    *) fail "usage: scripts/update-key.sh [--replace]" ;;
esac
repo="$(cd "$(dirname "$0")/.." && pwd)"

data="${BANKSTANDER_DATA_DIR:-}"
if [ -z "$data" ]; then
    case "${OSRS_HOST_OS:-$(uname -s)}" in
        MINGW*|MSYS*|CYGWIN*|Windows*) data="${LOCALAPPDATA:-}"; data="${data//\\//}" ;;
        Darwin*) data="$HOME/Library/Application Support" ;;
        *)
            case "${XDG_DATA_HOME:-}" in
                /*) data="$XDG_DATA_HOME" ;;
                *) data="$HOME/.local/share" ;;
            esac
            ;;
    esac
fi
[ -n "$data" ] || fail "no data folder; set LOCALAPPDATA or BANKSTANDER_DATA_DIR"
signing="$data/bankstander/signing"
key="$signing/update-key.pem"
password="$signing/update-key.password"
public="$repo/crates/bankstander/assets/keys/update-ed25519.pub"
[ ! -e "$key" ] && [ ! -e "$password" ] || fail "there is a key already in $signing"
[ ! -e "$public" ] || [ "$replace" = 1 ] ||
    fail "the repo has an update key already, which every installed copy trusts: restore its private key and password from the backup into $signing; only if they are lost for good, run with --replace (no copy out there can then update itself until it is installed by hand)"

umask 077
mkdir -p "$signing" "$(dirname "$public")"
work="$(mktemp -d "$signing/new.XXXXXX")"
# Past the refusal above, the two files are this run's own: unless it gets to the end, they go.
made=
trap 'rm -rf "$work"; [ -n "$made" ] || rm -f "$key" "$password"' EXIT
UPDATE_KEY_PASSWORD="$(openssl rand -base64 32 | tr -d '\r\n')"
export UPDATE_KEY_PASSWORD
printf '%s' "$UPDATE_KEY_PASSWORD" > "$work/password"
openssl genpkey -algorithm ED25519 -aes-256-cbc -pass env:UPDATE_KEY_PASSWORD -out "$work/key.pem"
# Only now is it certain that the password opens it. The DER is a 12-byte prefix and the key.
openssl pkey -in "$work/key.pem" -passin env:UPDATE_KEY_PASSWORD -pubout -outform DER \
    -out "$work/public.der"
[ "$(head -c 12 "$work/public.der" | od -An -v -tx1 | tr -d ' \n')" = 302a300506032b6570032100 ] ||
    fail "the public key isn't Ed25519's"
tail -c +13 "$work/public.der" > "$work/public"
[ "$(wc -c < "$work/public" | tr -d ' ')" = 32 ] || fail "the public key isn't 32 bytes"
mv "$work/key.pem" "$key"
mv "$work/password" "$password"
cp "$work/public" "$public"
chmod 644 "$public"
made=1

# The paths as PowerShell's single quotes take them.
q="'"
ps_key="${key//$q/$q$q}" ps_password="${password//$q/$q$q}"

cat <<DONE
The key is in $signing
The public key is in $public (commit it).

Give the key to GitHub's environment release, in PowerShell:

  gh secret set UPDATE_KEY --env release --repo Extreme-Hunt/bankstander --body (Get-Content '$ps_key' -Raw)
  gh secret set UPDATE_KEY_PASSWORD --env release --repo Extreme-Hunt/bankstander --body (Get-Content '$ps_password' -Raw)

or in Git Bash:

  gh secret set UPDATE_KEY --env release --repo Extreme-Hunt/bankstander < "$key"
  gh secret set UPDATE_KEY_PASSWORD --env release --repo Extreme-Hunt/bankstander < "$password"

Back up that folder now. Without the key and its password no Bankstander that is out there
can update itself any more.
DONE
