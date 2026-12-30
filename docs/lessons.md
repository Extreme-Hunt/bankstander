# Lessons

Patterns learned on this project, to avoid repeating its mistakes.

## Toolchain

- **Use rustup's cargo, on the GNU host (2026-12-15).** Visual Studio and its Build Tools
  are gone for good. `rustup set default-host x86_64-pc-windows-gnu` makes the pinned
  `1.100.1` resolve to `1.100.1-x86_64-pc-windows-gnu`; `rustup show active-toolchain`
  in the repo must say so. `docs/building.md` has the setup.
- **Link with MSYS2's GCC, named by path.** `~/.cargo/config.toml` sets
  `[target.x86_64-pc-windows-gnu] linker = "C:/msys64/mingw64/bin/gcc.exe"`.
  llvm-mingw's `gcc.exe` (also on PATH) is a clang wrapper without `libgcc`, which Rust's
  GNU target links (`-lgcc`, `-lgcc_eh`): never rely on PATH order for the linker.
- **In Git Bash, put MSYS2's `mingw64/bin` first.** Git Bash's own `/mingw64/bin` comes
  first and holds its own builds of `libgmp`/`libzstd`/`libwinpthread`, so GCC's `cc1.exe` dies
  silently and `ring`'s build script fails ("Compiler family detection failed").
  `export PATH="/c/msys64/mingw64/bin:$PATH"` fixes it; PowerShell needs nothing.
- **A `cdylib` on the host can break the Windows GNU link.** With `crate-type = ["lib",
  "cdylib"]` every host build also linked the app as a DLL, and in debug GNU ld failed
  with "export ordinal too large" (PE allows 65,535 exports). The `cdylib` now lives in
  `bankstander-android`, which is empty off Android.
- **Check the exe's DLL imports after toolchain changes.**
  `objdump -p target/release/bankstander.exe | grep "DLL Name"` must list only Windows
  system DLLs (MinGW's runtime and libgcc are linked statically; no `libgcc_s_seh-1.dll`,
  `libwinpthread-1.dll` or `libunwind.dll`).
- **`ANDROID_SDK_HOME`, where an older adb setup left it,** makes sdkmanager and cargo-apk
  write there. Unset it and set `ANDROID_USER_HOME` (`scripts/android-env.sh` does both).
- **cargo-apk builds `bankstander-android`.** The APK's settings and the `cdylib` live
  in that crate (2026-12-15); bankstander is only a library and the desktop binary.
  (Before, `cargo apk build -p bankstander` needed `--lib`, or cargo-apk built the
  desktop binary too and panicked after signing.)
- **A rustc internal compiler error during const evaluation** (seen in `crc32fast` and
  `moxcms`) went away on a rerun. Retry once before digging.
- **Desktop tests don't compile the Android code.** Moving code out of a module dropped
  an import only `#[cfg(target_os = "android")]` code used, and every desktop test
  still passed. After touching Android paths, run `cargo apk check -p bankstander-android`
  (the build environment from `docs/building.md`) before committing.
- **Commit before building the APK.** The build label is the commit, with `-dirty`
  for uncommitted changes; an APK from a dirty tree can't be traced back.

## Editing files

- **Python on Windows writes CRLF** unless the file is opened with `newline=''`. Read
  and write with `open(p, encoding='utf-8', newline='')`, and check `grep -c $'\r'`
  before committing. Git normalises the commit, but the working copy then shows as
  changed.
- **Generated text files keep LF:** `cargo about generate … | tr -d '\r'`.

## Git and worktrees

- **Stage only the paths you mean.** A commit the worktree guard refused left its files
  staged, and the next commit swept them in under the wrong message (2162e88). After a
  refused commit, check `git status` before the next one.
- **Commands must name the worktree plainly.** The guard refuses a command that `cd`s to
  a computed path before running git; run git from the worktree root.
- **Never commit Jagex data or private files** (real game files, the alt account's
  `preferences2.dat`). Fixtures under `osrs-formats/tests/fixtures/` are the only game
  files in the repo.

## Testing

- **Desktop tests can't see the phone's sizes.** `min_touch()` is 28 on the desktop and
  `TOUCH` on Android, so a change to `TOUCH` is only checked on a device.
- **No fixed sleeps in tests.** Background work runs on real threads: wait with a
  bounded poll (`test_support::wait_until`), and hold "still running" states with a gate
  the test opens, not a timer.
- **`pub` in a binary's library hides dead code.** Keep modules `pub(crate)` so rustc
  reports what nothing uses; put test-only helpers under `#[cfg(test)]`.
- **Watch the test fail first.** A test written after the fix once passed without it
  (a vacuous assert in `app_bank_tests.rs`); run it against the old code.

## Deleting the user's files (R8, R9)

- **List strictly before deleting.** A listing or check that fails is an error, never
  "nothing there": a preview that read a failed listing as empty skipped its confirm,
  and the next run deleted backups nobody was shown. Tell "missing" only from `info`
  (on the phone, the script's marker), never from a failed `list_dir` or `is_dir`.
- **A confirm deletes only what it showed.** Pass the listed paths along and delete
  their intersection with a fresh strict listing; whatever else would go waits for the
  next prune.
- **Read a setting strictly where a guess could skip a question.** "Unreadable means
  Forever" is safe for pruning, but bringing back a removed account on that guess
  skipped its confirm, and the next run read the real setting and pruned.
- **Clean-up failures must not fail the operation.** A locked old backup made a good
  Save count as failed: the session wasn't read back, its draft stayed, and "Save and
  push" stopped. Count prune failures apart (`Report::prune_failures`) and decide
  success by `op_failures()`.
- **Names carry the device's clock.** A clock set back names a fresh backup older than
  the ones kept; never prune a group whose fresh backup isn't among the newest N.
- **Store instants in UTC, show local.** Local-time backup names misordered the hour
  that comes twice when clocks go back (P10). Names hold UTC with a `Z`; old local names
  are converted once, on parse (repeated hour: the earlier instant); only the display
  converts back to local. Test zone logic with a hand-built zone, never the machine's.

## Android lifecycle (R8)

- **Never block the activity's thread.** A restart that slept while waiting for a job
  starved android-activity's lifecycle handshake (ANR). Wait by polling events
  (`poll_events`), drain input after the poll (not inside its callback, which would
  re-enter the activity's lock), and stop restarting once a poll says Destroy: the user
  left, so the wait goes on by sleeping, bounded, and the app ends.
- **Pause and stop are the last safe moments.** Drafts are written from Java's
  `onActivityPaused`/`onActivityStopped` through a native method registered at start-up
  (guarded against `UnsatisfiedLinkError`, wrapped in `catch_unwind`). Desktop builds
  don't compile this path: check it with `cargo apk check` and on a device.

## The game's files

- **Data is per Jagex account, not per phone profile.** Logging into another account on
  u0 showed none of the swaps or tags: every file lives in `users/<account id>/`.
  Check such assumptions with the user before building on them.
- **Custom withdraw-X lines are separate menus.** `Deposit-14` and `Deposit-X` lines
  are distinct and must never be folded or pruned as duplicates.
- **A fresh account's `preferences2.dat` has no tail sections** (`00 00`); the parser
  once assumed a fixed head and called it truncated.
- **Check process names on the real machine.** The PC client is `osclient.exe`; a
  review claim otherwise was a misread.
- **The user may run an old APK.** When phone feedback shows UI that no longer exists,
  check the installed build label before debugging.

## Build environment (2026-12-15)

- **A pinned toolchain downloads on first use.** rustup treats `channel = "1.100.1"`
  as a separate toolchain from `stable`, even when the versions match. In scripted runs,
  set `RUSTUP_AUTO_INSTALL=0` and name the toolchain (`+…` or `RUSTUP_TOOLCHAIN`) so
  nothing is installed behind the user's back.
- **No stand-in toolchains.** The llvm-mingw linker with empty `libgcc` stubs, used while
  MSVC was missing, is obsolete: the GNU host with MSYS2's GCC runs everything
  (tests, clippy, the release exe, `cargo apk`). If a step can't run, say so.

## Root shells (2026-12-15)

- **A `su` child may ignore kill.** KernelSU can leave the root shell alive after
  `Child::kill`. Never wait on it inline: give it a short bounded wait, then hand it to
  a reaper thread, and treat the session as hung.
- **Shell loops that grow `"$@"` are quadratic.** `set -- "$@" "$f"` per file took 21 s
  for 5,000 files. Pass a glob's matches as arguments to a single `printf` and a single
  `stat`, then pair the outputs in Rust.

## Git hooks (2026-12-22)

- **A git hook has its own PATH.** Git for Windows puts its `git-core` folder first, and
  its DLLs win over MSYS2's: GCC's preprocessor (`cc1`, also run by `windres`) then fails
  without a message. A build step that runs a GCC tool puts that tool's folder first, and
  is tried through a real commit, not only through `check.sh`.

- **Android's sh is mksh, not dash.** mksh reads a bare `|` in a `${v##pattern}` as "or",
  so `${e##*|}` emptied every phone read's size while sh and dash passed the tests. Escape
  `|` in such patterns, and try a new root script once in the phone's own `sh` (over adb)
  before blaming the game for what it prints.
- **Push only on a green build.** Chain the push to the build with `&&`, never after `;`:
  a push after a failed strict run put a clippy failure on main.
- **Push the commit CI tested, by hash.** `git push origin HEAD:main` after a CI wait pushed a
  commit another agent made in the same worktree meanwhile. Push `<sha>:main` with the sha
  CI ran on.
- **mksh `set -n` is not a dry run.** It still makes a redirection's file and misreports
  `&&` lists. Check a script parses by defining it as a function body that's never called.
- **The game saves Highlights when it chooses.** Clearing NPC highlights in its settings
  changed only its memory; it deleted `groups_hl.json` later. Tile markers it rewrote empty
  at once. The app shows the files, so a lag there is the game's.

## Own map drawing (2026-12-29)

- **No migration, in code or in words.** The user is the app's only user while it is a
  prototype: no code that removes or converts old files or settings, and no "you may
  delete the old folder" notes in the manual, README or release notes. Clean-up comes later.
- **Check worked examples in a brief against its own rule.** A brief said "ppt 0.4 → bucket
  1" next to the rule "smallest bucket at or above px per tile"; 0.4 × 2.625 = 1.05 gives
  bucket 2. Compute every example before handing a brief over.
- **A network request needs a bound on every step.** ureq's connect timeout starts only
  after the name lookup, so a lookup on a dead network waited up to the whole 300 s
  deadline and held the map offline after a manual mobile-data toggle. Set a resolve
  timeout too, and test a request that hangs, not only one that fails at once.

## Whole-map download (2026-12-30)

- **The push to main must depend on CI's result, in the same chain.** A command printed CI's
  outcome, then fast-forwarded main whatever it was; main went to a commit whose Linux job
  had failed. Gate the push on `gh run watch --exit-status` (or the conclusion being
  `success`) with `&&`, never on a separate line or after `;`.
- **A test that waits for a held request must first see it held.** A test pressed Stop once
  the progress count moved, but the next request might not have been asked yet; Stop then
  rightly kept it from ever being asked, and the test waited for it in vain. Wait for the
  gate to be reached (`Gate::reached`) before acting on what is behind it.

## Review round 4 (2026-12-30)

- **A deadline counted in harness frames is not a deadline for a worker thread.** The
  harness steps egui's clock 0.1 s a frame, so "offline within 10 s" meant "within 100
  frames", a fraction of a second on a busy CI runner. Bound waits on worker results with
  `wait_until` (real time); time only what the app itself times (a strip's settle) in
  frames, and only once the workers are idle or held at a gate.
- **The glyph check reads every `\u{…}` in the app's sources, tests too.** A test string with
  U+0085 failed `glyph_coverage` ("no bundled glyph") although nothing draws it: the
  per-crate test runs before a commit don't include `tests/`. Use ASCII control characters
  in test text, and run the whole `cargo test -p bankstander` before committing.
- **A press aims at the last frame's layout.** `press_label` clicks where the widget was
  drawn; a line that lands from a worker in between (a count shown above the button) moves
  it, the click misses, and the test waits on something never started. Wait for the
  worker's result to be shown before pressing below it.
- **Whoever deletes a shared cache file must hold the slot that writes it.** Deleting a
  corrupt file on first sight let a second reader delete the good file another had just
  written. Read again with the slot held, and delete only then.
- **A recount and a run must count the same way.** The run counted refusals it read; the
  recount after it counted only those saved in `whole.txt`, so the number dropped a frame
  later. When two paths compute one number, test the number after both have run.
