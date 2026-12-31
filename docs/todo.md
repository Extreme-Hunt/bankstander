# Todo

Active: the whole-codebase review's round 5 is fixed ([report](reviews/2026-12-30-full-review-5.md),
under Open below), and [Download the whole map (2026-12-29)](plans/2026-12-29-download-whole-map.md),
whose phone check is left (the updater's phases 2–3 wait: [plan](plans/2026-12-27-updater.md)).
The last finished plan: [Own map drawing (2026-12-29)](plans/2026-12-29-own-map-drawing.md).
Plans from 2026-12-27 on are in `plans/`, the earlier ones in `superpowers/plans/`; the
reviews' reports are in `reviews/`, earlier rulings in `superpowers/rulings/`. The
per-task ledgers (briefs, reports, reviews) are in `.superpowers/sdd/`, which git ignores.

## Review round 3 fixes (2026-12-17)

- [x] I3 The sync folder's `settings.txt` git-ignored (db0a255)
- [x] T1 Backups and retention
- [x] T2 Durability (the rename made durable on both paths)
- [x] T3 Editor logic and phone robustness
- [x] T4 UI and accessibility
- [x] T5 Network and formats
- [x] T6 Linux and macOS desktop support (built and checked on Windows only)
- [x] T7 Verification, docs and DX (the menus check weekly; perf budgets; the gate runs
  the root-script tests under `--strict`; `.gitattributes`; `dist/` APKs; cargo-apk pinned)
- [x] T8 Copy settings from a phone copy on the desktop (user-approved): 5c8b9de, a114626,
  21c905f; manual.md "Copy your phone's settings to the PC"
- [x] Final whole-branch review, and its small findings (I-1 898f072, I-2/M-1/M-2 66fe6d6,
  M-4 21c905f, M-6 8028304)

## Review round 2 fixes (2026-12-17)

- [x] T1 osrs-sync write path: the version rule checked at the write
- [x] T2 Version gating and the save flow in the editor
- [x] T3 Settings out of the cache folder (`settings/`, Android `no_backup/settings`)
- [x] T4 Drafts and logging (Copy log, the phone's `log.txt`)
- [x] T5 Android build scripts and the check gate (`--quick`, `--strict`, `--full`)
- [x] T6 Tests and the device checklist
- [x] T7 UI and accessibility (Copy ticks, the build offer, Android 125 %)
- [x] T8 Docs, todo, specs, and structure-only refactors

## Cleanup (2026-12-17)

- [x] No migrations or old paths left: settings files before `settings.txt`, the menus'
  move out of `cache/fonts`, the old drafts folder, `draft.bin` and draft format 1, the
  old icon cache, backup names without the `Z` (no longer backups); dead code removed
- [x] Writes to the game (Save, Copy settings, Restore) back up only the game's files, never the snapshot in `current/`; a Copy's refresh of its source's snapshot backs up nothing

## Snapshots (2026-12-17)

- [x] Backups are snapshots: before Save, Copy settings or Restore writes to the game,
  every game file of the account is backed up as one set (none when the newest set holds
  the same files); "Back up now" in ⋯ and the Backups list always makes one; a restore
  puts back only the ticked files of a set
- [x] Cleanup review: a Copy's refresh backs up a copy file edited since its last sync;
  the open helpers flush the settings writer; the small findings fixed

## Open

- [x] Highlights ([plan](plans/2026-12-28-npc-highlights.md), [design](superpowers/specs/2026-12-27-highlights-design.md)), approved 2026-12-28:
  - [x] Phase 1: highlighted ground items on Ground items (reviewed twice; device checklist step 17 before the next release)
  - [x] Phase 2: a file kind can be many files (no visible change; task and whole-phase reviews; Phase 3 notes in the plan)
  - [x] Phase 3: the Highlights kind travels (task, whole-phase and fix-wave reviews; before the next release: device checklist steps 18 and 23, and the release notes say to run the same version on both devices)
    - Known limit: on a landscape phone the Backups list is shorter than one row; the last row's Restore needs a small scroll (header too tall). `backups_list_fits_and_scrolls` (app_layout_tests.rs) works around it with a scroll-back-up loop: remove that loop when row sizing or the header is fixed.
  - [x] Phase 4: viewing (screen, place names from the game map, map pictures fetched and cached, the map) — task, whole-phase and fix-wave reviews; before the next release: the plan's Phase 4 device checks (PC and phone, incl. pinch zoom and hover hidden on touch)
    - Known: the ignored wgpu screenshot test `layout_tests::compact_288_screenshots` panicked at app_bank_tests.rs:53 when run by accident; not run by check.sh, not yet looked into (it never opens Highlights, so not the 288 tab overflow)
  - [x] Phase 5: editing (tag and untag NPCs, mark, move and remove tile markers; Save writes only touched files; drafts format 3; held edits when Highlights can't be read; backup sets written in one root command) — task, whole-phase and fix-wave reviews; before the next release: device checklist 18b and 18c, above all the NPC name with markup (decides `shown_npc_name`) and a Back up now and a Highlights save with many region files on the phone
    - Known: copy and folder chips still move the screen down a row on their first edit at 288 pt (game-account chips reserve room; widening the rule to them broke landscape and autoscroll tests)
    - Known: a game-account chip reserves room for a two-digit change count; at 100+ changes in a tight fit it may touch Undo
    - Known (rare): a remove pending for a Highlights file the game has since truly deleted writes nothing and lingers as a hidden edit: the start-up restore question keeps offering its draft until "Discard draft" or a save, and reopening the account without restoring drops it
    - Torn reads on the phone (0.1.7, a4a8263): a file the game is rewriting is read again after 200 ms; one gone by then is absent, with its pending removes kept. To try on the phone: switch to the game and back while it writes markers.
    - Known (rare): if a marker moved off a tile to another region and another marker is then moved onto that tile, the two halves of the first move are no longer paired; if one file is then kept, the other is saved alone
- [x] Own map drawing ([plan](plans/2026-12-29-own-map-drawing.md), [design](superpowers/specs/2026-12-29-own-map-drawing-design.md)), approved 2026-12-29:
  - [x] Task 1: gate: OpenRS2's terms (STOP point; phone fetch times are checked at Task 9)
  - [x] Task 2: raw containers and paletted sprites in osrs-js5
  - [x] Task 3: the osrs-map crate and region groups
  - [x] Task 4: definitions and colours
  - [x] Task 5: drawing the ground of a chunk
  - [x] Task 6: walls, doors and map scenes
  - [x] Task 7: store and versions
  - [x] Task 8: the app's drawn map (workers, chunks, textures)
  - [x] Task 9: the Highlights map on the drawn map (device STOP point)
  - [x] Task 9b: zoom out to about a tile a point
  - [x] Task 9c: the Show map symbols setting (on by default)
  - [x] Task 9d: calm status strips while panning
  - [x] Offline recovery: the map recovers after a network switch
  - [x] Task 10: mejrs pictures removed
  - Review (2026-12-29): every task reviewed (spec and quality) with its fix rounds; a
    whole-branch review found 3 must-fix (map symbols cut at chunk edges at close zoom, an
    unbounded allocation from a corrupt symbol sheet, the backoff comment) and they were
    fixed and re-reviewed. Phone (0.1.10 test builds): sharp walls at the closest zoom,
    pinch and pan, floors, the cache in airplane mode, mobile data, recovery after a
    network switch, zoom out, the symbols switch: all good. Still to try on the phone: the
    calm status strips (18d h) and the symbols fix at chunk edges.
    - Known: any HTTP error from OpenRS2, a 404 included, counts as offline, so a region
      that is permanently missing keeps the map retrying every 30 s while in use.
    - Known: the fonts' sprite reader still accepts unread bytes; refusing them needs a
      live check of the real font data first.
    - Known: with symbols on, a chunk is redrawn when its region's south neighbour
      arrives (a symbol can stand up to 64 tiles north of its loc).
- [ ] Download the whole map ([plan](plans/2026-12-29-download-whole-map.md)), approved 2026-12-29:
  - [x] Settings › Map: Download the whole map (~12 MB), progress, Stop, resume
  - [x] Old game versions removed after a full download (kept only for regions the new one can't read)
  - [x] Version-aware pruning (files no version in use needs go first)
  - [ ] Phone check: download, airplane mode, pan anywhere (device checklist 18e)
    - Known: after a whole download, adopting a game update fetches every changed region inside one versions job (holding the map files' lock), with no Stop or progress, on mobile data too.
- [x] Whole-codebase review, round 4 ([report](reviews/2026-12-30-full-review-4.md)): 0 Critical, 4 Important, 33 Minor; rounds repeat until one finds no Critical or Important and every Minor is fixed or ruled on
  - [x] A. Release, CI and supply chain (I1, FD-5, ST-4, ST-5, ST-6) (branch review-4, 2026-12-30)
    - [x] The new release flow ran for real: v0.1.13 (run 52869488102, 2026-12-31), every
      job green at the first try; the APK has one signer, the release key, and its
      attestation verifies.
    - [x] Protect `release` on GitHub: ruleset `release` (no deletion or force push, no
      bypass; the commit must have passed CI's two required checks), and main's ruleset
      requires branches to be up to date (2026-12-31). Both
      `android-sign` and `release` use the environment `release`, so a required reviewer on
      it would mean two approvals per release.
    - [ ] build-apk.sh: build with a throwaway key and sign after with apksigner (password
      by `env:`), as release.yml does, so no local build script sees the release key's
      password (check.sh already unsets it; a same-user build script could still read the
      signing folder).
  - [x] B. Sync, root and network clients (I2, SC-2..5, AS-2, AS-3, FD-2..4) and D. Editor (EL-1..3) (branch review-4, 2026-12-30)
    - Known (ruling): a set holding only an empty `Highlights/` (a folder save that took a
      kind from some files to none) is never counted or pruned by Keep backups, though the
      Backups list shows it: few such sets are made and they hold no data (SC-3).
    - Known (ruling): the change sheet lists two bank tags of one name as one (it compares
      tags by name); display only, and duplicate names stay allowed (EL-2).
    - Known (ruling): a Highlights file over 16 MiB is refused unread on the phone, so it
      can't be carried; its folder reads as unreadable and jobs fail on it until it is moved
      out (carrying it would mean a root-side copy that never reads it) (M1).
  - [x] C. The map (I3, MP-1, MP-2, PR-2..4, UI-2..4, the 40 MB cap question) and E. Tests (I4, ST-2, ST-3) (branch review-4, 2026-12-30)
  - [x] F. UI, docs and housekeeping (UI-1, UI-5..8, ST-7..9, EL-4, and Settings › Map's
    Download no longer moved by the region count) (branch review-4, 2026-12-30)
    - Not done (ST-9): the finished plans (2026-12-21 batches, own map drawing) still show
      their task boxes unticked; this list is the record of what was done.
  - [x] Round 5 ([report](reviews/2026-12-30-full-review-5.md)): 0 Critical, 0 Important,
    10 Minor, 8 nits; all but ST-1 and ST-2 (done on GitHub, and a GitHub setting for the
    maintainer) fixed in one batch (branch review-4, 2026-12-30).
- [ ] Self-updater ([plan](plans/2026-12-27-updater.md)), approved 2026-12-27:
  - [x] Phase 1: signing in the release workflow; the daily check, the banner, Settings ›
    Updates, Download everywhere (PR #13, main 175ba7b, 2026-12-27; reviewed, 7 findings
    fixed; first shipped in the next release, whose update list is the first signed one)
  - [ ] Phase 2: one-click Update on Windows and Linux
  - [ ] Phase 3: one-click Update on Android
  - [ ] Phase 4 (later, optional): macOS
- [x] RUSTSEC-2026-0724 (zbus): the advisory now counts 5.19.1 and later as patched, and
  Cargo.lock has 5.19.2, so its ignore in `deny.toml` is gone (2026-12-30).
- [ ] Device checks: run [`device-checklist.md`](device-checklist.md) on the phone
  (KernelSU Next) and the Windows desktop, and record the outcome in building.md › Not
  covered by the tests (it says "not yet recorded" until then). Round 3 added device-only checks:
  the durable rename's flush line, the APK rollback from `dist/`, the Interface size
  steps and landscape on the phone, the keyboard's no-suggestions flags, the Licences
  dialog's speed, and the Game folder setting on Windows.
- [ ] Linux and macOS desktops: built and checked on Windows only (cross `cargo check`
  and clippy); run the checklist's "Desktop (Linux, macOS)" part on a real machine.
- [ ] Parked (2026-12-31): Flatpak through [FlatPark](https://flatpark.org/docs/), a
  community remote that wraps our own Linux release (`extra-data`, no build of ours):
  a package PR to github.com/flatpark/flatpark (id `io.github.extreme_hunt.Bankstander`,
  metainfo, icon), then their `flatpark/publish-action` in release.yml. Needs first: in a
  Flatpak, the game check asks the host (`flatpak-spawn --host`, a red permission they
  review; home is amber), as the sandbox's `/proc` can't see the game and every save is
  refused today; and a run on a real Linux desktop, which their submission requires.

## Done

- Copy settings from an account whose `current/` copy is open with unsaved edits (Open
  folder…): the confirm names them and offers Save and copy, as for its game folder (703fa9c).
- Drafts that don't read (damaged, or an earlier format), 2026-12-27 (e5368ec): moved aside once
  as `<name>.damaged`, with one log line; later starts neither offer nor log them.
- Copy log on the phone gives up after 5 seconds without an answer (500a98f), 2026-12-27:
  the button is on again, a failed answer's toast shows, and a late answer is ignored.
- emoji-icon-font's glyph provenance (review 2, Safe-S2), 2026-12-27: the upstream repo
  lists no source per glyph and its own metadata says "license: To be determined", so the
  font is gone: ⏷ and ⌘ come from Noto Sans Symbols 2 (OFL 1.1), and ⚙ from Material
  Icons' "settings" gear (Apache 2.0), both with their notices. (v0.1.3 still shipped it.)
- A private remote for the repo: the repo is on GitHub (Extreme-Hunt/bankstander).

Earlier plans, all complete (their plans are in `superpowers/plans/`): the UI/UX review's
six batches (2026-12-21, [review](reviews/2026-12-21-ui-ux-review.md); shipped as 0.1.2,
bf878a8), bank layouts within the game's 10 rows and one folder per backup (2026-12-18;
its Task 3, converting old backups, dropped by ruling), review round 2
fixes (2026-12-17, T1 to T8), the settings unification (2026-12-17), Bankstander
(2026-12-02), review fixes 2026-12-09 (R1 to R9), 2026-12-14 (T1 to T15) and 2026-12-16
(T1 to T5), and the UX overhaul's steps 1 to 6 (2026-12-15 and 2026-12-16; step 6,
density, is done: its ledger in `superpowers/rulings/2026-12-16-ux-step6-ledger.md` ends
"Plan complete"). Later follow-ups without a plan of their own (fonts and Noto Sans,
Interface size, file versions, the hold-before-dragging settings, the root speed-ups) are
covered by review round 2. The specs describe the app as built, with the Superseded
notes.
