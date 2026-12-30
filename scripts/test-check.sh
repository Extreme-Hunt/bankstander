#!/usr/bin/env bash
# Tests scripts/check.sh's choices (which steps run, what the summary says) with a stand-in
# cargo, git and cargo-deny: nothing is built. scripts/check.sh runs it first.
#
#   bash scripts/test-check.sh
set -euo pipefail
unset OSRS_TEST_SHELLS STUB_OPENSSL
cd "$(dirname "$0")/.."

stubs=$(mktemp -d)
trap 'rm -rf "$stubs"' EXIT
log="$stubs/cargo.log"

# The tools check.sh uses, from this PATH, each through a wrapper in $stubs/bin; sh only
# in $stubs/sh, openssl only in $stubs/ssl and cargo-about only in $stubs/about (the PATH
# has each or not).
mkdir -p "$stubs/bin" "$stubs/sh" "$stubs/ssl" "$stubs/about"
for t in dirname grep sed; do
    printf '#!/bin/bash\nexec %q "$@"\n' "$(command -v "$t")" > "$stubs/bin/$t"
done
printf '#!/bin/bash\nexec %q "$@"\n' "$(command -v sh)" > "$stubs/sh/sh"
# Each command is noted with a mark when the release key's variables reach it.
printf '#!/bin/bash\necho "$*${CARGO_APK_RELEASE_KEYSTORE:+ [keystore in env]}${CARGO_APK_RELEASE_KEYSTORE_PASSWORD:+ [password in env]}" >> %q\n' \
    "$log" > "$stubs/bin/cargo"
# A script check.sh runs with `bash` is only noted.
printf '#!/bin/bash\necho "bash $*" >> %q\n' "$log" > "$stubs/bin/bash"
# openssl version: what STUB_OPENSSL names, else a 3.
printf '#!/bin/bash\necho "${STUB_OPENSSL:-OpenSSL 3.0.13 30 Jan 2024}"\n' > "$stubs/ssl/openssl"
printf '#!/bin/bash\nexit 0\n' > "$stubs/bin/cargo-deny"
printf '#!/bin/bash\nexit 0\n' > "$stubs/about/cargo-about"
# git diff --cached --name-only: what STAGED names.
printf '#!/bin/bash\nprintf "%%s" "${STAGED:-}"\n' > "$stubs/bin/git"
chmod +x "$stubs"/bin/* "$stubs"/sh/* "$stubs"/ssl/* "$stubs"/about/*

failed=0
# check <name> <expected exit> <PATH> <STAGED> <check.sh args...>: runs check.sh, keeps
# its output in $out and the cargo commands it ran in $ran. STUB_NDK= stands for a machine
# without the NDK (android-env.sh then finds none either, unless STUB_NDK_HOME names one).
check() {
    local name=$1 want=$2 path=$3 staged=$4 got=0
    shift 4
    : > "$log"
    out=$(PATH="$path" STAGED="$staged" ANDROID_NDK_ROOT="${STUB_NDK-/ndk}" \
        ANDROID_NDK_HOME="${STUB_NDK_HOME:-$stubs/no-ndk}" CARGO_DENY= OSRS_CHECK_SELFTEST=1 \
        "$BASH" scripts/check.sh "$@" 2>&1) || got=$?
    ran=$(cat "$log")
    if [ "$got" != "$want" ]; then
        echo "FAIL $name: exit $got, wanted $want"$'\n'"$out" >&2
        failed=1
    fi
}
expect() { # expect <name> <yes|no> <text> <in>
    local hit=no
    case "$4" in *"$3"*) hit=yes ;; esac
    [ "$hit" = "$2" ] || { echo "FAIL $1: \"$3\" $( [ "$2" = yes ] && echo missing || echo present )"$'\n'"$4" >&2; failed=1; }
}
sh_run="test -p osrs-sync -- --ignored sh_"
with_sh="$stubs/bin:$stubs/sh:$stubs/ssl:$stubs/about"
no_sh="$stubs/bin:$stubs/ssl:$stubs/about"
no_ssl="$stubs/bin:$stubs/sh:$stubs/about"
no_about="$stubs/bin:$stubs/sh:$stubs/ssl"
sign_run="bash scripts/test-sign-update.sh"
notices_run="bash scripts/notices.sh --check"
android_clippy="apk -- clippy -p bankstander-android --locked -- -D warnings"

check "strict" 0 "$with_sh" ""  --strict
expect "strict runs the root-script tests" yes "$sh_run" "$ran"
expect "strict all passed" yes "All checks passed." "$out"
expect "strict runs the signing tests" yes "$sign_run" "$ran"
expect "strict names the signing tests" yes "==> scripts/test-sign-update.sh" "$out"
expect "strict: clippy is locked" yes "clippy --workspace --all-targets --locked -- -D warnings" "$ran"
expect "strict: the tests are locked" yes "test --workspace --locked" "$ran"
expect "strict checks the notices" yes "$notices_run" "$ran"
expect "strict lints the Android code" yes "$android_clippy" "$ran"

check "strict, no cargo-about" 1 "$no_about" "" --strict
expect "strict, no cargo-about: not run" no "$notices_run" "$ran"
expect "strict, no cargo-about: named" yes "FAILED (--strict): skipped notices check" "$out"

check "default, no cargo-about" 0 "$no_about" ""
expect "default, no cargo-about: named" yes "Checks passed (skipped: root-script tests, notices check)" "$out"

# android-env.sh exports the local release key's path and password: no build check.sh runs
# needs them, so none gets them.
CARGO_APK_RELEASE_KEYSTORE=/signing/release.keystore CARGO_APK_RELEASE_KEYSTORE_PASSWORD=secret \
    check "strict, release key in env" 0 "$with_sh" "" --strict
expect "strict, release key in env: still lints Android" yes "$android_clippy" "$ran"
expect "strict, release key in env: no keystore reaches cargo" no "[keystore in env]" "$ran"
expect "strict, release key in env: no password reaches cargo" no "[password in env]" "$ran"

# The same when check.sh sources android-env.sh itself, which finds a signing folder.
mkdir -p "$stubs/ndk" "$stubs/data/bankstander/signing"
: > "$stubs/data/bankstander/signing/release.keystore"
printf 'secret' > "$stubs/data/bankstander/signing/release.password"
STUB_NDK= STUB_NDK_HOME="$stubs/ndk" OSRS_HOST_OS=Linux XDG_DATA_HOME="$stubs/data" \
    check "strict, android-env.sh finds the release key" 0 "$with_sh" "" --strict
expect "strict, android-env.sh finds the key: still lints Android" yes "$android_clippy" "$ran"
expect "strict, android-env.sh finds the key: no keystore reaches cargo" no "[keystore in env]" "$ran"
expect "strict, android-env.sh finds the key: no password reaches cargo" no "[password in env]" "$ran"

STUB_NDK= check "strict, no NDK" 1 "$with_sh" "" --strict
expect "strict, no NDK: not run" no "$android_clippy" "$ran"
expect "strict, no NDK: named" yes "FAILED (--strict): skipped Android clippy" "$out"

check "strict, no openssl" 1 "$no_ssl" "" --strict
expect "strict, no openssl: not run" no "$sign_run" "$ran"
expect "strict, no openssl: named" yes "FAILED (--strict): skipped update signing tests" "$out"

STUB_OPENSSL="OpenSSL 1.1.1w  11 Sep 2023" check "strict, old openssl" 1 "$with_sh" "" --strict
expect "strict, old openssl: not run" no "$sign_run" "$ran"
expect "strict, old openssl: named" yes "FAILED (--strict): skipped update signing tests" "$out"

check "default, no openssl" 0 "$no_ssl" ""
expect "default, no openssl: named" yes "Checks passed (skipped: update signing tests, root-script tests)" "$out"

check "quick, no openssl" 0 "$no_ssl" "" --quick
expect "quick, no openssl: named" yes "not run: update signing tests, root-script tests, cargo deny, notices check, Android clippy" "$out"

check "strict, no sh" 1 "$no_sh" "" --strict
expect "strict, no sh: not run" no "$sh_run" "$ran"
expect "strict, no sh: named" yes "FAILED (--strict): skipped root-script tests" "$out"

check "default, nothing staged" 0 "$with_sh" ""
expect "default, nothing staged: not run" no "$sh_run" "$ran"
expect "default, nothing staged: named" yes "Checks passed (skipped: root-script tests)" "$out"

check "default, rootfs.rs staged" 0 "$with_sh" "crates/osrs-sync/src/rootfs.rs"
expect "default, rootfs.rs staged: run" yes "$sh_run" "$ran"
expect "default, rootfs.rs staged: all passed" yes "All checks passed." "$out"

check "full" 0 "$with_sh" "" --full
expect "full: run" yes "$sh_run" "$ran"

check "quick, nothing staged" 0 "$with_sh" "" --quick
expect "quick, nothing staged: not run" no "$sh_run" "$ran"
expect "quick runs the signing tests" yes "$sign_run" "$ran"
expect "quick, nothing staged: named" yes "not run: root-script tests, cargo deny, notices check, Android clippy" "$out"
expect "quick: no notices check" no "$notices_run" "$ran"
expect "quick: no Android clippy" no "$android_clippy" "$ran"

check "quick, rootshell.rs staged" 0 "$with_sh" "crates/osrs-sync/src/rootshell.rs" --quick
expect "quick, rootshell.rs staged: run" yes "$sh_run" "$ran"
expect "quick, rootshell.rs staged: named" yes "not run: cargo deny, notices check, Android clippy" "$out"

[ "$failed" = 0 ] || { echo "scripts/test-check.sh: FAILED" >&2; exit 1; }
echo "scripts/test-check.sh: check.sh's choices OK"
