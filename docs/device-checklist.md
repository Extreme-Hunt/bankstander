# Device checklist

The checks no automated test here can make: the rooted phone (mksh, toybox, the root
manager, the Android lifecycle) and the real Windows window. Carry them out once per
release candidate, fill in the boxes, and record the outcome (see the end).

Before you start:

- Build the APK with `scripts/build-apk.sh`: it runs `scripts/check.sh --strict` first
  and stops if that fails (`--skip-check` leaves the gate out, only right after a green
  strict run of the same tree).
- Write the root scripts with `cargo test -p osrs-sync -- --ignored dump_root_scripts`
  (they land in `target/root-scripts/`).
- Write the review PNGs with `cargo test -p bankstander screenshots -- --ignored`
  (they land in `.superpowers/shots/`, git-ignored).

| | |
|---|---|
| Device | |
| Android version | |
| Root manager and version | |
| Date | |
| APK `BUILD_LABEL` (Settings, bottom) | |
| Desktop: Windows version, monitors | |

Each item says what to do, then what you should see. Tick the box when it matches; when
it doesn't, write what you saw under the item.

## Phone

1. **The APK starts with 16 KB pages.** Install the APK on a 16 KB-page device, or on a
   phone with the developer option "16 KB page size" turned on, and start it. Then
   install it on your own phone and start it there.
   *Expected:* both start to the Accounts screen; no "not 16 KB compatible" warning.
   - [ ] 16 KB-page device or option: ________
   - [ ] Your own phone

   Then roll back once: install the previous build's copy from `dist/` (building.md ›
   Install your own build: `adb install -r -d dist/bankstander-<version>-<commit>.apk`), start it, then
   install this build again.
   *Expected:* both installs succeed (same key); Settings' build label names each
   build's version and commit; accounts, settings and drafts are kept.
   - [ ] Rolled back and forward: ________

2. **The root scripts parse under mksh.**
   `adb shell rm -rf /data/local/tmp/osrs-scripts` (a second push would nest the folder),
   `adb push target/root-scripts /data/local/tmp/osrs-scripts`, then
   `adb shell 'for f in /data/local/tmp/osrs-scripts/*.sh; do sh -n "$f" || echo BAD "$f"; done'`.
   *Expected:* it prints nothing.
   - [ ] Nothing printed

3. **stat speaks as the app expects.**
   `adb shell su -c 'touch /data/local/tmp/e; stat -c %F /data/local/tmp/e; stat -c %F /data/local/tmp/none'`.
   *Expected:* "regular file" or "regular empty file", then a line ending in
   "No such file or directory" (in English).
   - [ ] As expected. Exact lines: ________

4. **The flush is found once per run.** `adb logcat | grep "root writes flush with"`,
   then save one file in the app.
   *Expected:* one line per app run (and again after Check again), "root writes flush
   with …" naming a per-file method (an `fsync` or `dd`), not "sync (no per-file flush
   found)". The same line appears in Settings › Results ›
   Copy log. After the rename each write also flushes its folder (an `fsync` opens a
   folder; with `dd` or none, `sync`): no line "written, but its folder could not be
   flushed" in the log.
   - [ ] One line, method: ________
   - [ ] No "could not be flushed" line.

5. **Drafts flush on pause.** Open an account, make an edit, press Home, then
   `adb shell am kill dev.bankstander.app` and reopen the app.
   *Expected:* the draft of the edit is offered.
   - [ ] Offered

6. **A hung root command times out.** Clear the app's root grant in the root manager,
   start a job (Check again), and leave the root manager's prompt unanswered.
   *Expected:* the job ends with the timeout text, and the app stays usable.
   - [ ] Timeout text shown: ________
   - [ ] One grant prompt only: with the grant cleared, start the app and leave the root
     manager's prompt for more than 15 s before granting. The first shell is retried once
     then (A2), so a second prompt may stack on the first (final review M-6). Note
     whether it does: ________

7. **The listing works under mksh and toybox.** Open Accounts.
   *Expected:* both profiles (u0 and u10) are listed, with their accounts' names.
   - [ ] Both profiles listed

8. **Keep my edits after playing.** Open an account, make an edit, play the game
   (change a setting there too), quit it, come back and press Save; choose "Keep my
   edits".
   *Expected:* the toast "The game changed … too. Your edits are kept; the game's other
   changes are kept as well.", and the game file holds both the game's change and your
   edit.
   - [ ] Merged toast; file correct

9. **Save, Copy settings and Restore on the root listing.** Save one account. Copy its
   settings to another (untick one of the files under "Copy:"). Restore a backup.
   *Expected:* Settings › Results shows each run with the files it wrote; a backup was
   taken before each write (Backups list); the unticked file was not copied.
   - [ ] Save
   - [ ] Copy settings, per-file ticks honoured
   - [ ] Restore

9b. **Back up now and a partial restore.** On an account's card, ⋯ › Back up now; then
    open its Backups list, press Back up now at the top, tap the newest time, untick
    `entryswaps.dat` and Restore. Try Back up now once with the game running.
    *Expected:* "Backed up (N files)" each time (N = the files the account has): a toast
    from ⋯; in the list, which stays open, under the button, with the new set at the top; the restore puts back only the ticked files (Results
    lists them) after a set of all the game files; with the game running, "Not backed up:
    the game is running" and no new set.
    - [ ] Back up now (⋯ and list)
    - [ ] Restore of the ticked files only
    - [ ] Refused while running

10. **Copy log.** Settings › Results › Copy log, then paste into a messenger or a notes
    app.
    *Expected:* the button says "Copied the last N lines." and the paste holds the log's
    last lines, newest last.
    - [ ] Pasted; note said: ________

11. **The phone's log file.** After a run, `adb shell su -c 'ls -l /data/user/0/dev.bankstander.app/no_backup/log.txt'`
    and `adb logcat | grep -i osrs`; then Clear cache (as in 12) and list it again.
    *Expected:* `log.txt` exists and grows, and is still there after Clear cache; logcat
    still shows the app's lines.
    - [ ] log.txt there, and kept by Clear cache
    - [ ] logcat still works

12. **Settings survive "Clear cache" and a reinstall.** With a removed account, Keep
    backups set, a font and an Interface size picked, install this APK over the last one
    and start it once. Then
    `adb shell su -c 'cat /storage/emulated/0/Documents/bankstander/settings.txt; ls /data/user/0/dev.bankstander.app/no_backup'`.
    Change the font, wait two seconds, then Android Settings › Apps › Bankstander ›
    Storage › Clear cache, and reopen. Then uninstall the app, install the APK again and
    open it (grant root).
    *Expected:* `settings.txt` holds `keep_backups`, the `removed_account` lines and the
    `phone.` Display keys; `no_backup/settings-start.txt` (the start-up copy) holds only
    the `phone.` Display keys. After Clear cache the very first
    frame already has your font and Interface size (Clear cache keeps the start-up copy);
    only after the reinstall may the first frame show the default font for a moment,
    until the accounts are read. Afterwards the font, the Interface size, Keep backups
    and the removed accounts are as you set them, and the last account opens.
    - [ ] In settings.txt
    - [ ] Start-up copy present, `phone.` Display keys only
    - [ ] Kept by Clear cache, no flash of the default font
    - [ ] Kept by a reinstall
    - [ ] Exit timing: change the font, then within one second swipe the app away from
      Recents. No "isn't responding" dialog; reopened, the new font is in use (the pause
      started the write, which finishes after the window is gone).

13. **Interface size 125 % on the phone.** Settings › Display › Interface size 125 %,
    then visit Accounts, Swaps (a line open), Bank, Ground items and Settings.
    *Expected:* no clipped or overlapping controls; every button reachable. Interface
    size offers 100, 110 and 125 % (the steps that leave at least 320 pt wide). Turned to
    landscape it offers the same (no step that leaves under 270 pt tall: 150 % would
    leave about 245 pt under the status and navigation bars), and 125 % stays: the size
    never jumps on turning or at start, not even for a moment. On the open account's card
    the name is whole ("editing" and the change pill under it when there is no room).
    - [ ] No clipping
    - [ ] Landscape offers the same steps and keeps 125 %, no jump while turning
    - [ ] Licences (Settings, at the foot) opens without a visible stall (under 0.5 s)
      and scrolls smoothly to the end

14. **A drag on the ≡ handle.** Open a swap line's editor, hold an option's ≡ still for
    a moment (the default hold, 250 ms; the handles have no setting of their own), then
    move it.
    *Expected:* the row lifts once the hold is reached and follows the finger at once,
    with no further delay; moving before the hold scrolls instead; held and let go
    without moving, it opens the option's menu; a quick tap only closes a menu that is
    open.
    - [ ] Drag starts once held: ________

15. **The keyboard suggests and learns nothing.** Type a misspelt word in Swaps' search,
    a tag name and a dialog's field (with Gboard's suggestions and personalisation on).
    *Expected:* no suggestion strip words and no autocorrect; the hold-before-dragging
    field keeps the number keyboard; the word is not offered later in other apps.
    - [ ] No suggestions or autocorrect
    - [ ] Number field numeric

16. **The update banner and Download.** Make the app believe a newer version is out:
    close it, then
    `adb shell su -c 'd=/data/user/0/dev.bankstander.app/no_backup; mkdir -p $d/update && printf "checked=%s\nlatest=99.0.0\n" $(date +%s) > $d/update/state.txt && chown -R $(stat -c %u:%g $d) $d/update && restorecon -R $d/update'`
    (the app's own owner and label, so that it can write the file), and open it (the next
    real check is a day later). Visit every screen, then tap
    Download, come back and tap ✕; close and reopen the app.
    *Expected:* "Bankstander 99.0.0 is out." with Download and ✕ is the last row of the top
    bar on every screen (Settings too), nothing clipped, both buttons easy to hit;
    Download opens the release page in the phone's browser (Back returns to the app);
    ✕ hides the banner, and it stays hidden after the restart; Settings › Updates still
    says "99.0.0 is out (you have …)" with Download. Afterwards delete the file
    (`adb shell su -c 'rm /data/user/0/dev.bankstander.app/no_backup/update/state.txt'`).
    - [ ] Banner on every screen, last row of the top bar
    - [ ] Download opens the release page
    - [ ] ✕ hides it for good

17. **Highlighted items show in the game.** Three parts, with the game closed while the
    app saves:
    - (a) *An account that hides items.* Ground items › Highlighted, **+ Highlight
      items…**, pick an item you can drop (e.g. Bones), Done, then Save. Open the game on
      that account and drop the item.
      *Expected:* the tab reads "Highlighted · 1" before Save; in the game the item on
      the ground is highlighted, and the items hidden before are still hidden.
    - (b) *An account that has never hidden an item* (Hidden · 0: the file gets a
      highlighted list and no hidden one). Highlight one item as in (a), Save, open the
      game and drop it. Then, in the game, hide another item; close the game and open
      it again.
      *Expected:* the item is highlighted; after the restart the game still highlights
      it and still hides the other one; the app then shows both (Hidden · 1,
      Highlighted · 1) with nothing to save.
    - (c) *A wildcard.* Highlight `*seed*` (type "seed", then **Highlight all containing
      "seed" (\*seed\*)**), Save, open the game and drop a seed (or find one on the
      ground).
      *Expected:* the seed on the ground is highlighted. If it isn't, write so: the
      wildcard rows on the Highlighted tab would then have to go.
    - [ ] (a) Highlighted, hidden items still hidden: ________
    - [ ] (b) Highlighted on a never-hidden account, both kept after a restart: ________
    - [ ] (c) `*seed*` highlights a seed: ________

18. **Highlights on the phone.** You need an account with NPC highlights or tile markers
    and one without a `Highlights/` folder. Close the game while the app writes.
    - (a) *A missing folder is made.* Copy settings from the first to the second, then
      `adb shell su -c 'ls -lnZ "<users folder>/<id>"'` (the folders are under
      sync-folder.md > Paths) and the same on its `Highlights/`.
      *Expected:* `Highlights/` has the uid, gid, mode and SELinux context of the account's
      folder; the game shows the tags and markers.
    - (b) *The game can write there.* On that account, tag an NPC and close the game.
      *Expected:* the file in `Highlights/` is updated.
    - (c) *Exact Restore.* Press **Back up now** on the account first, so a backup without
      the new region's file exists. Then mark a tile in a region that had none, close the
      game, and restore that backup's "Highlights (N files)".
      *Expected:* that region's file is removed and the game no longer shows the marker.
    - (d) *Phone to PC.* Copy settings on the phone (which refreshes the source's copy in
      `current/`), sync the folder, then copy from that copy to a PC account on the desktop.
      *Expected:* the PC client shows the same tags and markers.
    - (e) *An older version on the other device.* With Keep backups on "Custom", let an
      earlier version delete backups that hold Highlights.
      *Expected:* one failure line per set it can't remove; no Highlights file is lost.
    - (f) *Refresh time.* With four accounts that have Highlights, refresh Accounts. Then,
      on an account with many marked regions (20 or more region files), time a Copy to
      another account and a Restore of a backup with them.
      *Expected:* no noticeably longer than without them (write down the times).
    - [ ] (a) Owner, mode and context match; the game shows them: ________
    - [ ] (b) The game updates the file: ________
    - [ ] (c) Exact Restore, marker gone: ________
    - [ ] (d) Shown on the PC: ________
    - [ ] (e) Failure lines only, nothing lost: ________
    - [ ] (f) Refresh, Copy and Restore times: ________

18b. **Editing Highlights on the phone.** Build the game menus first (Settings).
    - (a) *Tag all.* Highlights › NPC highlights › **+ Tag all…**, type part of an NPC's
      name. *Expected:* the native dialog lists each name with its menu options on a
      muted second line; two rows of one name (other options) are told apart, and tapping
      the second tags that one (check the options line in the list). A name the game
      writes with a colour code shows without it. A tagged row is ticked.
    - (b) *Mark and move.* Tile markers › **+ Mark a tile…**, tap a tile, **Mark x, y**;
      then tap a marker row, **Move…**, tap a tile, **Move to x, y**. Save and open the
      game. *Expected:* the bar's buttons stay above the navigation and the keyboard; the
      map doesn't move as the bar's line changes; the game shows the marker at its new
      place; the bar's **Undo** works before Save.
    - (c) *Large text.* With the phone's font size at its largest, repeat (a) and (b).
      *Expected:* nothing runs off the screen; the bar's buttons are all reachable.
    - [ ] (a) Second line shown, same names told apart, colour codes hidden: ________
    - [ ] (b) Marker moved in the game, bar above navigation: ________
    - [ ] (c) Large text fits: ________

18c. **Highlights edits against the game.** On the PC and on the phone unless a part
    says which. Close the game while the app writes; the files are in the account's
    `Highlights/` folder (`groups_hl.json`, `<x>_<y>_thl.json`).
    - (a) *The same line as the game's.* Pick an NPC with a "Hidden" option or fewer than
      five options. Tag it in the game, close it, and copy its line from
      `groups_hl.json`; untag it there, tag it in the app, Save, and copy the app's line.
      *Expected:* the two lines are equal byte for byte, empty slots and slots 6–10 too.
    - (b) *A name with markup.* Tag in the game an NPC whose name carries a colour code
      (`<col=…>…</col>`), close it, and read its line in `groups_hl.json`.
      *Expected:* write down the name as the game wrote it. If it keeps the markup,
      `shown_npc_name` must make that same form before release; the app's list and
      change sheet show the name without it either way.
    - (c) *A conditional option* (only if one is found: an NPC whose menu option is
      there only sometimes, cache opcodes 252/253). Compare the game's line with the
      app's as in (a). *Expected:* equal, or write down how they differ.
    - (d) *An emptied region file.* Remove in the app every marker of one region, Save,
      open the game, then close it. *Expected:* the game shows none there; the app wrote
      the file `{"6":null}`, as the game writes a region it cleared (seen on the phone);
      write down whether the game deletes the file or leaves it.
      NPC tags differ: when the game clears its last NPC highlight it deletes
      `groups_hl.json`, while the app, untagging the last NPC,
      writes `{"6":[]}`; both read as no tags.
    - (e) *A game change survives a Save.* Open the account in the app, then in the game
      tag one more NPC and close it; in the app mark a tile and Save. *Expected:* the
      game shows both: the app wrote its edit on the game's new version.
    - (f) *Phone: a new folder's and file's owner.* On an account without `Highlights/`,
      mark a tile and Save, then `adb shell su -c 'ls -lnZ "<users folder>/<id>"
      "<users folder>/<id>/Highlights"'`. *Expected:* `Highlights/` and the new region
      file have the uid, gid and SELinux context of `users/<id>` (modes as the game's
      own folder and files).
    - (g) *Phone: a draft after a force-stop.* Tag an NPC and mark a tile without saving,
      force-stop the app (Android Settings › Apps), open it again and Restore the draft.
      *Expected:* both edits are back, unsaved; Save writes them.
    - (h) *Save refused while the client runs.* With a Highlights edit unsaved, start the
      game and Save. *Expected:* "Refused: The game is running; close it first"; nothing
      in `Highlights/` changes; the edit stays unsaved.
    - (i) *Phone: the picker without icons.* In Tag all…'s native dialog. *Expected:* no
      empty space where an icon would go, at the left of the rows.
    - [ ] (a) Lines equal byte for byte: ________
    - [ ] (b) The game's form of a name with markup: ________
    - [ ] (c) Conditional option (NPC, or none found): ________
    - [ ] (d) Emptied file deleted or left: ________
    - [ ] (e) Both changes shown: ________
    - [ ] (f) Owner and context match: ________
    - [ ] (g) Draft restored after a force-stop: ________
    - [ ] (h) Save refused, nothing written: ________
    - [ ] (i) No empty icon space: ________

18d. **The drawn map on the phone.** Highlights › Tile markers, tap a marker (the map
    page opens); start on Wi-Fi with the app's `map/` cache folder empty (Clear cache).
    - (a) *Sharp at the closest zoom.* Tap **+** until it zooms no further (48 pt a tile).
      *Expected:* walls are thick bars (a quarter of a tile), doors red; the map's symbols
      and the edges of floor shapes are sharp, not blurred or stepped.
    - (b) *Pinch and pan.* Pinch out and in across the whole zoom range and pan around.
      *Expected:* as smooth as before; crossing a zoom step never flashes to the grid or
      "Loading map…" (the old drawing stays until the new one is in).
    - (c) *Floor 1.* Switch to Floor 1 where a building has an upper floor.
      *Expected:* the upper floor drawn over a darkened ground floor.
    - (d) *Offline from the cache.* After (a)–(c), turn on airplane mode, close and reopen
      the app, and open the same map. *Expected:* the same area draws fully from the cache,
      with no strip.
    - (e) *Mobile data.* Airplane mode off, Wi-Fi off, on mobile data: open the map in an
      area not seen before (pan a few regions away). *Expected:* it fills in without a long
      wait. Write down roughly how long a fresh screen takes. If it is slow, record it and
      tell the developer (the fix then: index 20 ground, to cut the neighbour fetches).
    - (f) *Zoom out fully.* Zoom out fully: about 6 × 12 regions on a phone; pan across and
      zoom in elsewhere; a fresh area fills in within a few seconds.
    - (g) *Map symbols setting.* By default symbols show (zoomed in past 4 px a tile).
      Settings › Map › Show map symbols off: they disappear without the map flashing; on again:
      they return.
    - (h) *No flashing strips.* Pan quickly across new areas: no message flashes; regions
      fill in. With airplane mode on in an unseen area, Offline appears after about a
      second and stays steady.
    - (i) *Trimmed in the background.* With the map shown after panning across many
      regions, switch to the game (Recents, or the home button and the game), come back
      and go to Settings › Results › Copy log. *Expected:* the log has "map: the app went
      to the background; kept N MB of map pictures" with N at most 16, and the map shows
      the last view at once on coming back.
    - [ ] (a) Thick walls, sharp symbols at 48 pt: ________
    - [ ] (b) Pinch and pan smooth, no flash: ________
    - [ ] (c) Floor 1 over a darkened ground floor: ________
    - [ ] (d) Drawn offline from the cache: ________
    - [ ] (e) Mobile data, time for a fresh screen: ________
    - [ ] (f) Zoomed fully out, panned and zoomed in elsewhere: ________
    - [ ] (g) Symbols by default; Show map symbols off and on, no flash: ________
    - [ ] (h) Panning flashes no strip; Offline steady after about a second: ________
    - [ ] (i) Trim logged on switching to the game, N at most 16: ________

18e. **Download the whole map on the phone.** On Wi-Fi, Settings › Map › **Download the
    whole map**.
    - (a) *Runs in the background.* The bar and "N of M regions" count up; switch to Bank
      and back: it went on. Write down how long the whole download takes.
    - (b) *Stop and offline.* Tap **Stop**: the button returns with the count. Tap again,
      then turn on airplane mode: "Stopped: offline. What was downloaded so far is kept." Airplane
      mode off, tap again: it goes on from that count, to "The whole map is on this device
      (game version N)."
    - (c) *Everything draws offline.* Airplane mode on, close and reopen the app, open a
      map and pan anywhere in the world at every zoom. *Expected:* everything draws, no
      Offline strip, no "Loading map…".
    - [ ] (a) Runs while elsewhere in the app; time for the whole map: ________
    - [ ] (b) Stop, offline stop, resumed to the done line: ________
    - [ ] (c) Whole world draws offline at every zoom: ________

## Desktop (Windows)

19. **Default interface size and resizing** (egui-winit's monitor size; see `Display`
    and `Display::ui_scale` in `app.rs`). With Interface size never picked (no
    `pc.ui_scale=` line in the backups folder's `settings.txt`):
    - [ ] On a 2560 px wide monitor at Windows scale 100 %: the default is 125 %.
    - [ ] The same monitor at 125 %: the default is 100 %.
    - [ ] Start maximized: the default is the same as above (not decided from the
      restored size).
    - [ ] Drag the window's width across 2200 pt both ways: the size doesn't change, and
      no black band appears.
    - [ ] Maximize and restore: no black band; the size doesn't change.
    - [ ] Move the window to a second monitor (another scale if you have one): it redraws
      cleanly; the size doesn't change.

20. **Look at the review PNGs** in `.superpowers/shots/` (written as in "Before you
    start"). No test compares them: colours, fonts and icons are checked here only.
    *Expected:* nothing clipped, text in the chosen font, icons in place, colours as in
    the app.
    - [ ] Looked at; anything odd: ________

21. **Game folder on Windows** (Settings › Game folder). *Expected:* "Auto:" names
    `%LOCALAPPDATA%\Jagex\Old School Runescape`; the PC accounts are listed.
    - [ ] Auto names the client's folder; PC accounts listed
    - [ ] Choose game folder… on an empty folder: refused, says why; nothing changes
    - [ ] Choose game folder… on `users\<id>`: the client's folder is used; Use Auto goes back

22. **The update banner and Download on Windows.** Close the app, then in PowerShell
    `New-Item -ItemType Directory -Force "$env:LOCALAPPDATA\bankstander\update"; Set-Content "$env:LOCALAPPDATA\bankstander\update\state.txt" "checked=$([DateTimeOffset]::UtcNow.ToUnixTimeSeconds())`nlatest=99.0.0"`,
    and start it. Click Download, then ✕.
    *Expected:* "Bankstander 99.0.0 is out." is the last row of the top bar on every
    screen; Download opens the release page in the default browser, without a console
    window; ✕ hides the banner for good. Afterwards delete `state.txt`.
    - [ ] Banner on every screen; Download opens the page; ✕ hides it

23. **Highlights on the PC client.** Close the game, then copy settings from your main
    account to one without a `Highlights/` folder.
    *Expected:* the game shows the main account's tags and markers there (it reads files it
    didn't write); after closing the game the app reports no change, and a second Copy says
    "Unchanged". Press **Back up now**, then mark a tile in a new region and close the game;
    restore that backup (it lacks the region's file): that region's marker is gone. With the client running, Copy and Restore are refused.
    - [ ] Tags and markers shown after the Copy: ________
    - [ ] No change after closing; second Copy "Unchanged": ________
    - [ ] Older backup restored, marker gone: ________
    - [ ] Copy and Restore refused while the client runs: ________

## Desktop (Linux, macOS)

Not yet run on either (the builds are checked on Windows only). On each:

24. **Build and start.** `cargo run -p bankstander` (building.md › Desktop › Linux / macOS).
    *Expected:* the window opens and draws; Choose… opens the desktop's folder picker.
    - [ ] Linux (X11 or Wayland: ________)
    - [ ] macOS

25. **Game folder found.** With the official client installed and logged in once
    (Linux: Steam/Proton, Wine, Lutris or Bolt: ________). *Expected:* Settings › Game
    folder "Auto:" names it and the PC accounts are listed; if not, Choose game folder…
    on it works. Write down the real path for manual.md › Where the app finds the game.
    - [ ] Linux: found by Auto / chosen (path: ________)
    - [ ] macOS: found by Auto / chosen (path: ________)

26. **Writes refused while the client runs.** Start the client, then Back up now and
    Save on a PC account. *Expected:* "Refused: The game is running; close it first".
    Write down the process name (`ps -eo comm,args | grep -i osclient` on Linux,
    `ps -axo comm,args` on macOS) if it is not refused.
    - [ ] Linux refused (process name: ________)
    - [ ] macOS refused (process name: ________)

27. **Download.** Close the app, write `state.txt` in its folder's `update/`
    (`~/.local/share/bankstander/update/` on Linux, `~/Library/Application
    Support/bankstander/update/` on macOS):
    `printf 'checked=%s\nlatest=99.0.0\n' "$(date +%s)" > <that folder>/state.txt`, start
    it and click Download in the banner. *Expected:* the release page opens in the
    default browser (`xdg-open`, `open`). Afterwards delete `state.txt`.
    - [ ] Linux: the page opens
    - [ ] macOS: the page opens

## Record the outcome

Record the outcome in building.md › Not covered by the tests (device, Android, root manager, date).
