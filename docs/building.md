# Building Bankstander

How to build, check, package and release the app. What it is and how to install it is in
the [README](../README.md); how it works is in the [manual](manual.md).

- [Crates](#crates)
- [Desktop](#desktop)
- [Android](#android)
- [The gate](#the-gate)
- [Screenshots and video](#screenshots-and-video)
- [Bundled fonts](#bundled-fonts)
- [Packages and releases](#packages-and-releases)
- [Release signing](#release-signing)
- [Notices and dependencies](#notices-and-dependencies)

## Crates

- `osrs-formats`: readers/writers for `preferences2.dat`, `entryswaps*.dat`.
- `osrs-sync`: file layout, save, copy settings, backups and restore, remove and delete,
  root (`su`) file access on Android.
- `osrs-items`: OSRS Wiki item list, and item icons from RuneLite.
- `osrs-js5`: reads the game's JS5 cache from OpenRS2 (containers, reference tables).
- `osrs-menus`: the game menus (item, NPC and object options) built from that cache.
- `osrs-fonts`: the RuneScape fonts built from that cache, as TTFs.
- `osrs-map`: the Highlights map drawn from that cache (no egui).
- `osrs-mutate`: seeded mutations of valid inputs for the parsers' never-panic tests (a
  dev-dependency only, never shipped).
- `bankstander`: the egui app (the desktop binary, and the library `bankstander_app` the
  phone app runs).
- `bankstander-android`: the Android native library (`cdylib`) and the APK's settings;
  empty on other targets, so desktop builds never link the app as a DLL.

The icon is in `crates/bankstander/assets/icon/` (`bankstander.ico`, which `build.rs`
links into the Windows exe with MinGW's `windres`; `window.png` for the window and its
taskbar button; the SVG) and `crates/bankstander-android/res/` (the launcher's adaptive
icon, with a one-colour layer for themed icons). [`docs/icon/`](icon/) shows where it came from.

## Desktop

Build with rustup's `cargo`: `rust-toolchain.toml` pins Rust 1.100.1 (bump it on
purpose; rustup installs it on first use, with the Android target the file names).
The same commands build, test and run on every desktop OS:

```sh
cargo test --workspace     # about a minute warm
cargo run -p bankstander   # starts on the Accounts screen
cargo run -p bankstander -- <folder>   # or open a folder of game files
```

Windows is the OS the app is used and tested on. CI builds, lints and tests it on Linux
too for every push to `main` and every pull request (GitHub's runners, headless); on macOS clippy and the
tests run for a release and by hand only (see [The gate](#the-gate)). It has not been run
on a real Linux desktop or Mac yet.

### Windows

The build uses the GNU toolchain with MSYS2's MINGW64 GCC as the
linker and C compiler; no Visual Studio or MSVC Build Tools are needed.

One-time setup (the first two steps once per PC, the rest per user):

1. Install [MSYS2](https://www.msys2.org/) to `C:\msys64` and update it (`pacman -Syu`,
   as often as it asks).
2. In the MSYS2 shell: `pacman -S mingw-w64-x86_64-gcc`. It brings `libgcc`, which
   Rust's GNU target links (llvm-mingw's `gcc.exe` is a clang wrapper without it, so
   never let that one link).
3. Make rustup resolve the pinned version to the GNU host, and install it:

   ```sh
   rustup set default-host x86_64-pc-windows-gnu
   rustup toolchain install 1.100.1 -t aarch64-linux-android -c clippy -c rustfmt
   ```

4. Name the linker by its full path in the user-level `%USERPROFILE%\.cargo\config.toml`
   (not in the repo: the path differs per PC), so no `gcc.exe` elsewhere on PATH is used:

   ```toml
   [target.x86_64-pc-windows-gnu]
   linker = "C:/msys64/mingw64/bin/gcc.exe"
   ```

C code in the dependencies (`ring`) is compiled by the `gcc.exe` found on PATH, and
GCC's own programs load their DLLs from PATH, so `C:\msys64\mingw64\bin` must be on
PATH ahead of any other `gcc.exe` (such as llvm-mingw's; Windows searches the machine PATH
before the user's). PowerShell and cmd then work as they are.
Git Bash puts its own `/mingw64/bin` first, whose older DLLs break GCC's `cc1.exe` (it
exits without a message, and cc-rs reports "Compiler family detection failed"), so in
Git Bash put MSYS2's first, per shell or in `~/.bashrc`:

```sh
export PATH="/c/msys64/mingw64/bin:$PATH"
```

`rustup show active-toolchain` should then say `1.100.1-x86_64-pc-windows-gnu`. The
release exe links the MinGW-w64 runtime and libgcc statically: it imports only Windows
system DLLs (`objdump -p target/release/bankstander.exe | grep "DLL Name"`).

### Linux

1. Install rustup (https://rustup.rs) and a C compiler (the `ring` crate compiles C):
   on Debian or Ubuntu `sudo apt install build-essential`, on Fedora
   `sudo dnf install gcc`.
2. `cargo run -p bankstander` from the repo root.

At run time the app needs a Vulkan or OpenGL driver (wgpu draws the window), an X11 or
Wayland session (libX11 / libxkbcommon or libwayland-client are loaded when the app
starts) and, for the folder pickers, the desktop's file chooser portal
(xdg-desktop-portal, standard on GNOME and KDE), else `zenity`. The official client runs
under Wine or Proton on Linux; see
[Where the app finds the game](manual.md#where-the-app-finds-the-game).

### macOS

1. Install the Xcode Command Line Tools (`xcode-select --install`: the linker and a C
   compiler) and rustup (https://rustup.rs).
2. `cargo run -p bankstander` from the repo root.

Where the official macOS client keeps its accounts is not confirmed; if Auto finds no
game folder, choose it under Settings › Game folder.

## Android

Packaging: **cargo-apk** (NativeActivity, no Gradle). The APK holds one
`arm64-v8a` library, `libbankstander_android.so`. Accounts lists every account on both
profiles and opens one for editing; all
file access goes through `su` (grant the root prompt), one root shell per job, in the
global mount namespace (`su --mount-master` where the root manager has it). Tested with
KernelSU Next. A root command that never answers ends the job after the su timeout, even
when the root manager refuses the app's kill; the stuck shell is left to exit by itself. Saving
into a game folder also updates that account's snapshot in `current/`. The item list and icons are cached in the app's
cache dir (`/data/user/0/dev.bankstander.app/cache`); the settings (in the backups
folder) and the drafts are kept apart from it (see
[Where things are kept](manual.md#where-things-are-kept)).

### One-time toolchain setup (user-level, no admin)

The steps below are Windows' (Git Bash). On Linux or macOS the same five steps apply,
with the platform's downloads (`commandlinetools-linux-…` / `commandlinetools-mac-…`,
`sdkmanager` without `.bat`, a JDK 17 from the package manager or Temurin) and these
places, which `scripts/android-env.sh` looks in: the SDK in `~/Android/Sdk` (Linux) or
`~/Library/Android/sdk` (macOS), unless `ANDROID_HOME` or `ANDROID_SDK_ROOT` says
otherwise; the JDK from `JAVA_HOME`, else `/usr/lib/jvm/*17*` (Linux) or
`/usr/libexec/java_home -v 17` and `/Library/Java/JavaVirtualMachines` (macOS); the
signing folder in the app's own folder (`~/.local/share/bankstander/signing`, or under
`$XDG_DATA_HOME`; `~/Library/Application Support/bankstander/signing`).
`scripts/build-apk.sh` also needs `unzip`. Not yet tried on Linux or macOS.

Nothing here changes system settings; on Windows everything lives under `%LOCALAPPDATA%`.
You need a JDK because `crates/bankstander/build.rs` compiles a small Java helper,
`java/dev/bankstander/app/AndroidUi.java` (the phone's own text field laid over the
app's text fields for typing in place, the add dialog, the keyboard's height and the
window insets), into a dex with `javac` and the SDK's `d8`. cargo-apk packages no Java code,
so the dex is embedded in the `.so` and loaded at run time with
`InMemoryDexClassLoader`. Desktop builds skip this.

Git Bash:

```sh
# 1. Android SDK command-line tools -> %LOCALAPPDATA%\Android\Sdk\cmdline-tools\latest
mkdir -p /tmp/dl-cmdline && cd /tmp/dl-cmdline
curl -sSfL -o cmdline.zip https://dl.google.com/android/repository/commandlinetools-win-13114758_latest.zip
SDK="$LOCALAPPDATA/Android/Sdk"
mkdir -p "$SDK/cmdline-tools"
unzip -q cmdline.zip -d x && mv x/cmdline-tools "$SDK/cmdline-tools/latest"

# 2. JDK 17 (Temurin zip, the newest 17) -> %LOCALAPPDATA%\Programs\jdk-17.<version>,
#    where scripts/android-env.sh looks for it; sdkmanager (step 3) needs it too
mkdir -p /tmp/dl-jdk && cd /tmp/dl-jdk
curl -sSfL -o jdk.zip "https://api.adoptium.net/v3/binary/latest/17/ga/windows/x64/jdk/hotspot/normal/eclipse"
unzip -q jdk.zip -d x && mkdir -p "$LOCALAPPDATA/Programs" && mv x/jdk-17* "$LOCALAPPDATA/Programs/"
export JAVA_HOME=$(ls -d "$LOCALAPPDATA"/Programs/jdk-17* | tail -n 1)

# 3. Platform, build-tools and NDK (answering "y" accepts only these packages' licenses)
unset ANDROID_SDK_HOME   # see the note below
yes y | "$SDK/cmdline-tools/latest/bin/sdkmanager.bat" --sdk_root="$SDK" \
    "platforms;android-34" "build-tools;34.0.0" "ndk;26.3.11579264"

# 4. Rust target and packaging tool (cargo-apk pinned: see below)
rustup target add aarch64-linux-android
cargo install cargo-apk --version 0.10.0 --locked

# 5. A local signing key for release APKs (kept outside the repo; reuse it so
#    `adb install -r` can upgrade the app). Back up this signing folder: a phone only
#    takes an update signed with the same key.
D="$LOCALAPPDATA/bankstander/signing"; mkdir -p "$D"
PW=$(head -c 18 /dev/urandom | base64 | tr -d '/+=')
printf '%s' "$PW" > "$D/release.password"
keytool -genkeypair -keystore "$D/release.keystore" -storepass "$PW" -keypass "$PW" \
    -alias bankstander -keyalg RSA -keysize 2048 -validity 10000 \
    -dname "CN=Bankstander (local sideload)"
```

cargo-apk is pinned to 0.10.0: `scripts/build-apk.sh` refuses another version before
its gate runs (and `scripts/android-env.sh` says so); one installed from git or a path is
refused too, because a different one may pass the 16 KB page flag
or the manifest settings on differently. Upstream (checked 2026-12-17): 0.10.0
(2023-11-30) is still its newest release; the repository (rust-mobile/cargo-apk) is not
archived and says nothing of deprecation, and still gets commits. If it is ever retired,
xbuild (rust-mobile/xbuild) is the way on.

Note: with `ANDROID_SDK_HOME` set (some older adb setups do), sdkmanager and cargo-apk write
caches and keys to `.android` in that folder, so the build shell unsets it and uses
`ANDROID_USER_HOME` instead (below).

### Build

Git Bash, from the repo root:

```sh
export PATH="/c/msys64/mingw64/bin:$PATH"   # MSYS2's GCC first (see "Desktop › Windows"); once per shell
source scripts/android-env.sh               # the Android env; once per shell
scripts/build-apk.sh                        # the gate (check.sh --strict), then the signed release APK
```

`scripts/android-env.sh` sets `ANDROID_HOME`, `ANDROID_NDK_ROOT`, `JAVA_HOME` (a JDK:
build.rs runs javac; a JRE there is replaced), `ANDROID_USER_HOME` (Windows only) and
the release keystore and its password from the signing folder
(`%LOCALAPPDATA%\bankstander\signing\` on Windows; see the setup above for Linux and
macOS), each unless already set, and unsets `ANDROID_SDK_HOME`. With no NDK it sets
nothing and says so. It picks its defaults by `uname -s` (`OSRS_HOST_OS` stands in for
it).
`scripts/build-apk.sh` first runs `scripts/check.sh --strict` and stops if it fails;
`--skip-check` leaves that out, only right after a green strict run of the same tree. It
then sources the env, builds the `bankstander-android` crate (not
`bankstander`: it holds the APK's settings, `[package.metadata.android]`, and is the
library cargo-apk packages) and checks that every native library in the APK loads on
16 KB-page devices (each LOAD segment aligned to 0x4000; an APK with none fails, "No
native library in …"). It ends with the version and size, and keeps a copy for a
rollback: `dist/bankstander-<version>-<commit>.apk` (the commit as the build label
shows it, with `-dirty` for uncommitted changes; `dist/` is git-ignored, and nothing
deletes from it). `dist/` is per checkout: a build in a worktree keeps its copy in that
worktree's `dist/`, not in the main checkout's. It warns when `dist/` already holds another build of the same version:
bump the version before putting that APK on the phone.

Output: `target/release/apk/bankstander.apk`, and its copy in `dist/`.

If rustc reports an internal compiler error during const evaluation
(seen twice, in `crc32fast` and `moxcms`, never when re-run), run the same
command again; the crates build fine on retry.

### Install your own build

Bump the patch version (`version` in the root `Cargo.toml`) for each APK you put on the
phone: it is the build label and the APK's versionName and versionCode, so each APK is
told apart and `adb install -r` takes it as an update. Then, with `adb` from the SDK's
`platform-tools` on PATH:

```sh
adb install -r target/release/apk/bankstander.apk
```

To roll back to an earlier build, install its copy from `dist/` (`-d` lets a lower
version replace a higher one; the app's data, settings and drafts stay):

```sh
ls -t dist/                                    # newest first: bankstander-<version>-<commit>.apk
adb install -r -d dist/bankstander-0.1.1-abc1234.apk
```

The copies in `dist/` are signed with the same key, so the phone takes any of them. An
APK built before `dist/` existed is not there: check out its commit and rebuild it.

### Not covered by the tests

- The Android-only code (`android.rs`, `AndroidUi.java`, `RootFs` over `su`) is never run
  by a test: the gate lints its Rust code for the phone's target (`cargo apk -- clippy`),
  and desktop tests cover its pure parts (scripts, parsing).
- Device checks: not yet recorded (see [`device-checklist.md`](device-checklist.md)).

## The gate

`scripts/check.sh` is the gate, locally and in CI (`.github/workflows/ci.yml` runs
`--strict` on Linux, with the Android NDK, cargo-apk, cargo-deny and cargo-about, and clippy and the
tests on Windows, with the GNU host, for every push to `main` and every pull request; `main`
requires both). On macOS, clippy and the tests run for a release (`release.yml`) and by hand
(`gh workflow run ci-macos.yml --ref <branch>`), because GitHub often has no macOS runner
free; the job is then cancelled (rerun it with `gh run rerun <id> --failed`). The gate runs its own
test first (`scripts/test-check.sh`: which steps run and what the summary says, with a
stand-in cargo), the update signing scripts' test (`scripts/test-sign-update.sh`, with
throwaway keys; needs OpenSSL 3), then clippy (warnings are errors) and the tests, both
with `--locked` as the packaging builds (a `Cargo.lock` that doesn't match `Cargo.toml`
fails), the root-script tests (with
`--strict` or `--full`, or when the staged change touches `rootfs.rs` or `rootshell.rs`;
they need a POSIX sh, `sh` or `dash`, which Git Bash has), `cargo deny check`, the notices
check (`scripts/notices.sh --check`, needs cargo-about: see "Notices and dependencies") and
clippy of the Android build, `cargo apk -- clippy -p bankstander-android`: cargo under the
NDK's environment for the phone's target, so the `cfg(target_os = "android")` code the
desktop clippy never sees is linted too (the Android env comes from
`scripts/android-env.sh`, see "Android › Build"). A
check it can't run (no OpenSSL 3, no POSIX sh, cargo-deny or cargo-about not installed, no NDK) or doesn't run (the
root-script tests with nothing of theirs staged) is skipped and named in the summary at
the end ("Checks passed (skipped: …)"); only "All checks passed." means every check ran.
No check signs anything, so the gate unsets the release key's path and password
(`CARGO_APK_RELEASE_KEYSTORE`, `CARGO_APK_RELEASE_KEYSTORE_PASSWORD`, which android-env.sh
exports): the build scripts and proc macros it runs don't get them.

- `--quick`: clippy and the tests, plus the root-script tests when the staged change
  touches `rootfs.rs` or `rootshell.rs` (the pre-commit hook); no cargo deny, notices
  check or Android clippy. Its summary names what it did not run.
- `--strict`: the root-script tests always run (about 3 minutes more), and a skipped check
  fails the run, so a green strict run is the whole of CI's Linux gate. **Run `scripts/check.sh --strict` before each fast-forward of `main` and
  each APK build** (`scripts/build-apk.sh` runs it itself).
- `--full`: the root-script tests run whatever is staged (with no POSIX sh they are
  skipped, and the summary says so, not failed), without failing on other skipped checks.

`scripts/install-hooks.sh` turns on the pre-commit hook: it sets `core.hooksPath` to the
tracked `scripts/hooks`, for the main checkout and every worktree, and the hook runs
`scripts/check.sh --quick`. Each ignored test says in its `#[ignore = "…"]` why it is left
out of the usual run: the root-script tests under bash (the phone's own shell is not), the
benchmarks, a check against a real file, the screenshot and video tests (see "Screenshots and video" below), the
dump of the root scripts for the device checklist (`dump_root_scripts`, into
`target/root-scripts/`), and the eight `live_` tests that download real data (the game's
cache from archive.openrs2.org, the item list from the OSRS Wiki, the latest release from
GitHub). `scripts/live-tests.sh` runs those, one at a time and picked by a name that
starts with `live_` (libtest's own filter would take any name containing it; `--list` only
names them); `.github/workflows/live.yml` runs it weekly (Thursdays, after the game's
Wednesday update) and by hand (`gh workflow run live.yml`). The GitHub test asks without a
token (the app's updater has none): one request. GitHub allows 60 an hour an address, and
CI's runners share addresses, so a rate-limit answer (a 429, or a 403 while GitHub's
`/rate_limit` says none are left; any other 403 is a real failure) is asked again once a
minute later; if it is still there the test passes without checking anything and the run
shows a warning annotation saying so (any other failure still fails it). The whole-map
download test (`whole_map_download_by_hand`, about 3,000 requests to OpenRS2) is named apart so the live tests never include it; run it only by its
name:

```sh
scripts/check.sh --strict
cargo test -p osrs-sync -- --ignored sh_            # needs a POSIX sh (Git Bash) and /tmp, and a GNU-style stat (not macOS's)
OSRS_TEST_SHELLS='sh dash mksh' cargo test -p osrs-sync -- --ignored sh_   # as CI: mksh is Android's sh
cargo test --release -p bankstander bench_ -- --ignored --nocapture
OSRS_PREFS_CHECK=<a real preferences2.dat> cargo test -p osrs-formats -- --ignored local_file
bash scripts/live-tests.sh                                   # downloads real data, as live.yml
cargo test -p osrs-map -- --ignored whole_map_download_by_hand --nocapture   # the whole map, by hand only
cargo test -p osrs-sync -- --ignored dump_root_scripts      # writes target/root-scripts/*.sh
```

## Screenshots and video

UI tests drive the real screens headless with `egui_kittest` (synthetic input in the
app's own event queue, on the `osrs-formats` test fixtures; no test reads the repo's
`current/`). Review screenshots are rendered with wgpu by the ignored `*screenshots`
tests, all run by one filter: `cargo test -p bankstander screenshots -- --ignored`. They
write `*.png` into `.superpowers/shots/<group>/` (made if missing; two of them need the
cached item list). The shots in the RuneScape fonts are left out of that filter: they
need `BANKSTANDER_FONTS` set to a scratch folder outside the repo, and build the fonts
there from archive.openrs2.org when it has none (with it set, the other shots use those
fonts too):

```sh
BANKSTANDER_FONTS=<folder> cargo test -p bankstander font_shots_needs_env -- --ignored
```

The README's pictures (`docs/screenshots/`) come from their own ignored test, drawn as on
the phone with the item icons the app has cached (open it once first) and in Noto, the
Highlights map the game's own, fetched from archive.openrs2.org into `target/demo/cache`
(as for the video below): only the PNGs are committed, never the icons, the map data or the
RuneScape fonts:
`cargo test -p bankstander readme_shots -- --ignored`, with `BANKSTANDER_FONTS` unset.

The README's video comes from another ignored test, which needs `ffmpeg` on PATH and
the network: it fetches the item icons the app hasn't cached, and builds the game menus
(for the place names and NPCs) and fetches the Highlights map from archive.openrs2.org
into `target/demo/cache` (kept for the next run; never committed). `cargo test -p
bankstander --lib demo_video -- --ignored` writes `target/demo/bankstander.mp4`: menu
swaps, bank tags, ground items, Highlights and its map, the map symbols setting, then
Save, on made-up accounts. The phone's status bar, keyboard and touches are drawn over
the app; a map is filmed only once fully drawn. GitHub plays only videos uploaded
through its website, up to 10 MB on a free account, so the README's is not in the repo. To
renew it, make the new file small enough (for 2.5 minutes 30 fps at 495 kbit/s gives 9.5 MB;
a longer video needs a lower `-b:v`), drag `demo-small.mp4` into a comment on a pull request,
post it, and put its link on a line of its own under the README's introduction:

```sh
cd target/demo
x264="-an -vf fps=30 -c:v libx264 -preset slow -tune animation -b:v 495k -pix_fmt yuv420p"
ffmpeg -y -i bankstander.mp4 $x264 -pass 1 -f null - &&
    ffmpeg -y -i bankstander.mp4 $x264 -pass 2 -movflags +faststart demo-small.mp4
```

The root `.gitignore` ignores `.superpowers/`: the PNGs show game art, so they are never
committed.

## Bundled fonts

The bundled fonts (Noto Sans, Noto Emoji, Noto Sans Symbols 2, and Material Icons'
gear) are subsets, to keep the APK
small: each keeps the symbols the app's sources use, and Noto Sans also Latin-1, Latin
Extended, the game's Windows-1252, punctuation and arrows. Any other character (a Greek
or Cyrillic folder name, say) shows as "◻". When the sources start using a new symbol,
`crates/bankstander/tests/glyph_coverage.rs` fails until the subsets are written again
from the full files in `crates/bankstander/assets/fonts/full/` with
`scripts/subset-fonts.sh`, which needs [uv](https://docs.astral.sh/uv/) (it fetches fontTools
itself) or a Python that has fontTools.

## Packages and releases

The scripts in `packaging/` build the release and package it, each on its own OS, into
`dist/release/`:

| OS | Script | Packages |
|---|---|---|
| Windows x64 | `pwsh packaging/windows/package.ps1` (needs WiX 5: `dotnet tool install --global wix --version 5.0.2`) | `bankstander-<version>-windows-x64.msi`: installs for the current user only (no admin rights) into `%LOCALAPPDATA%\Programs\Bankstander`, with a Start menu shortcut and an entry in Apps; a newer one, or a rebuild of the same version, replaces it. `…-windows-x64-portable.zip`: the exe, to run from anywhere |
| Linux | `packaging/linux/package.sh` (downloads appimagetool once, pinned by SHA-256) | `bankstander-<version>-linux-<arch>.AppImage` (one file: `chmod +x` and run) and `.tar.gz` (`bin/` and `share/`: `tar -xzf <file> -C ~/.local --strip-components=1`) |
| macOS | `packaging/macos/package.sh` | `bankstander-<version>-macos-universal.dmg`: Apple silicon and Intel, ad hoc signed only, so macOS asks once (System Settings → Privacy & Security → Open Anyway) |

`.github/workflows/release.yml` runs all three on GitHub's runners (Linux on Ubuntu 22.04,
so the binary runs on any distro with glibc 2.35 or newer), and builds the APK with
`scripts/build-apk.sh`, signed with the release key from the repository's secrets
([Release signing](#release-signing)). Each package job runs the tests first (`--locked`;
macOS clippy too), and the APK is signed only once the Linux job's tests passed. So a flaky
test can now fail a package job (the Windows UI tests' scratch folder has once been refused
with "Access is denied"): rerun the failed job (`gh run rerun <id> --failed`). To release: bump `version` in `Cargo.toml`, then push that commit to the
`release` branch (`git push origin main:release`) once main's own CI run on it has
finished: the `release` ruleset refuses a commit whose required checks are still running; the workflow makes a draft release
`v<version>` with the packages, `bankstander-<version>-android-arm64.apk`,
`bankstander-<version>-update.txt` (the signed list of those files with their sizes and
SHA-256, for the app to check an update against before installing it) and
`SHA256SUMS.txt`, each with a build provenance attestation
(`gh attestation verify <file> --repo Extreme-Hunt/bankstander`). Then publish the draft
(`gh release edit v<version> --draft=false --latest`). A pull request that changes `packaging/`, the workflow, `scripts/sign-update.sh` or the Android build's own
files (`scripts/build-apk.sh`, `scripts/android-env.sh`, `crates/bankstander-android/`; not the app's
crates, which CI covers) runs it as a dry run for Windows,
Linux and Android, signed with throwaway keys (the packages are kept as the run's artifacts; GitHub's macOS runners are often too
busy for every pull request; after changing `packaging/macos/`, start the workflow by hand on the
branch: `gh workflow run release.yml --ref <branch>`).

## Release signing

The Release workflow signs with two keys, each from secrets of the GitHub environment
`release`, which only the `release` branch may use. Set them in PowerShell.

Whoever can push to `release`, or takes over the GitHub account, can sign with both: keep
two-factor sign-in on, and look at what goes to `release`.

### The APK key

The workflow signs the APK with the same key as the build PC: `ANDROID_KEYSTORE` (the
keystore, base64) and `ANDROID_KEYSTORE_PASSWORD`. The key never meets the build: the job
`android` builds the APK with no secrets and no environment (cargo-apk signs it with a
throwaway key), as the build runs every crate's build script and proc macros; the job
`android-sign`, the only one with the key, checks out nothing and compiles nothing. It
downloads the built APK and runs only `apksigner` (which replaces the throwaway signature)
and `zipalign -c` from build-tools 34.0.0. It refuses an APK whose certificate is not the
pinned one alone (`ANDROID_CERT_SHA256` in the workflow), as no phone would take it as an
update. The update key, below, is likewise only in the job `release`, which compiles
nothing either. The split protects the key, not what is signed: a compromised crate in
the build could still change the APK, which then gets the real signature. Against that
there is only the review of what goes into `main` (Actions updates by hand, crates after
a 7-day cooldown). The workflow takes CRs and line ends out of both secrets, so the line end
PowerShell adds is harmless. Set them once (the second asks for the password; paste it from
the password manager):

```powershell
[Convert]::ToBase64String([IO.File]::ReadAllBytes("$env:LOCALAPPDATA\bankstander\signing\release.keystore")) |
    gh secret set ANDROID_KEYSTORE --env release --repo Extreme-Hunt/bankstander
gh secret set ANDROID_KEYSTORE_PASSWORD --env release --repo Extreme-Hunt/bankstander
```

Whoever has this key can sign an APK every phone with the app takes as an update. It can't
be replaced, so the backup of the signing folder stays the copy that matters.

### The update key

The workflow signs `bankstander-<version>-update.txt` with an Ed25519 key: `UPDATE_KEY`
(the text of `update-key.pem`) and `UPDATE_KEY_PASSWORD`. Its public half is built into the
app (`crates/bankstander/assets/keys/update-ed25519.pub`), and the workflow refuses a key
that doesn't belong to it. Whoever has the key and its password can sign an update that
every copy installs.

The key now lives only in the password manager and in GitHub: the local copy was deleted.
To set the secrets again, restore the two files from that backup into the signing folder,
then delete them after:

```powershell
$dir = "$env:LOCALAPPDATA\bankstander\signing"
Get-Content "$dir\update-key.pem" -Raw | gh secret set UPDATE_KEY --env release --repo Extreme-Hunt/bankstander
Get-Content "$dir\update-key.password" -Raw | gh secret set UPDATE_KEY_PASSWORD --env release --repo Extreme-Hunt/bankstander
```

**Don't run `scripts/update-key.sh` to get the files back.** It makes a NEW key, which
breaks updating for every installed copy: each one refuses what the new key signs, until
someone installs a release with the new public key by hand. It refuses while the repo has
a public key; `--replace` is only for a key that is lost for good.

## Notices and dependencies

`THIRD-PARTY-NOTICES.txt` holds every notice the app must carry: the code derived
from other projects, the embedded fonts (Noto Sans, Noto Emoji and Noto Sans Symbols 2,
OFL 1.1, and Material Icons' gear, Apache 2.0; egui's own default fonts are not built in), the MinGW-w64 runtime that the
GNU toolchain links into the Windows app, and the licences of all the Rust crates the
Windows, Linux, macOS and Android builds are made from (`about.toml` and `deny.toml`
list those targets). The app embeds it and shows it under **Licences**
beside the build label at the foot of Settings (on the phone too). After a
dependency change, regenerate it from the repo root (cargo-about 0.9;
`about.toml` and the template `about.hbs` hold the settings and the hand-written
part):

```sh
bash scripts/notices.sh        # cargo about generate, LF only, each crate once; --check: check.sh and CI
cargo deny check    # deny.toml: licences mirror about.toml; the advisories it accepts are listed there, each with its reason
```

Dependabot (`.github/dependabot.yml`) opens update pull requests every Monday: the crates
(minor and patch grouped; egui's crates always together) and the pinned GitHub Actions,
each version only once it is 7 days old (`cooldown`: a hijacked release is usually yanked
by then; security updates don't wait). `cargo deny check advisories` also runs every Monday on its own
(`.github/workflows/advisories.yml`, or by hand: `gh workflow run advisories.yml`), so a new
RustSec advisory against the unchanged `Cargo.lock` shows up the same week. GitHub turns
off a public repository's scheduled workflows (this one and `live.yml`) after 60 days
without activity in it; turn them on again under Actions.
Crate patch updates, and minor ones at 1.0 or later, merge themselves once CI's required checks
pass (Linux's strict gate, which also checks that the notices are current, and Windows'
tests; `dependabot-automerge.yml`). The notices list crates by name, so an update leaves them as
they are; one that adds a crate fails the check until `bash scripts/notices.sh` is run on
its branch. Majors and 0.x minors (0.21 to 0.22: breaking in Rust's semver) wait for a
person; skrifa only gets patches (its minor follows egui's). GitHub Actions updates always
wait for a person, whatever their kind: an action runs in the release jobs beside the
signing keys (`download-artifact` in `android-sign`, `checkout` in `release`), so read what
the new SHA brings before merging.
