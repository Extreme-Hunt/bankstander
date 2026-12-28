# Highlights: carry, show and edit the client's highlights (design, 2026-12-27)

## Intent

The official client keeps highlights per account, on the device only (nothing syncs through
the Jagex account): tagged NPCs (tag-all), tile markers, highlighted ground items. The user
sets them up on one account (the PC's main) and wants them on the others and on the phone,
then to see and change them in Bankstander, "just like what the rest of the app allows to
customize": copy, back up, push/pull, restore, view, add, remove, with drafts, Undo, the
change sheet and the unsaved-changes guard.

## Where the client keeps them (found 2026-12-27; client strings and the user's files)

- **Highlighted ground items:** `preferences2.dat`, tail section kind 4: item names, the same
  shape as the kind-3 hidden-items list (`Clue scroll (hard)`). Already kept by `Prefs`.
- **`users/<id>/Highlights/`**, a folder of JSON files, names varying:
  - `groups_hl.json`: "tag-all" entries, by type: `{"<slot, 6 for the player's own tags>": ["<kind>|<name>|<op1>|…|<op10>"]}`.
    Kind 2 is an NPC (tested: changing Cirdan's 2 to 1 made the game drop the highlight);
    the game lets the player tag nothing else (below), so 2 is the only kind written.
  - `<rx>_<ry>_thl.json`: tile markers of map region (rx, ry):
    `{"<slot, 6>": ["<plane>,<x>,<y>", …]}`, x and y within the region (0–63); world
    position (rx·64+x, ry·64+y, plane).
  - Named in the client but not yet seen: `npc_hl.json`, `obj_hl.json`, `loc_hl.json`,
    `player_hl.json`, `<rx>_<ry>_lhl.json` (`%d,%d,%d,%d`), and older `.hl/.thl/.lhl/.ohl`.
  - Seen on the PC 2026-12-27 (the user tagging and untagging in the game): the game writes
    `Highlights/` when it closes. It rewrites a file whose contents didn't change (the tile
    file), so changes are found by content, never by time. Untagging removes the entry's line
    (Master Crafter). The menu options are the NPC's option slots in order, empty slots kept:
    `Talk-to||Exchange|History|Sets` (Grand Exchange Clerk), `Talk-to||Bank|Collect` (Banker),
    `Talk-to||Pickpocket` (Cirdan), so they can be filled from the cache's NPC definitions.
    The leading number is not a group the player picks: every entry the game wrote is under
    "6", and moving two tag-alls to "0" and "3" (2026-12-27, PC) made the game drop both
    highlights. The game's settings have one NPC highlight colour, text colour, display-name,
    tile and outline setting (Settings › Activities › NPC highlight), not groups. So the app
    writes new entries under "6", keeps any other key exactly as found, and offers no group
    choice; colours and styles are the client's settings, carried with preferences2 or the
    account as they are today, not by Highlights.
    When it closes, the game writes back only what it accepted: the entries under "0" and
    "3" were gone from the file afterwards. A tag-all is its name and its options together:
    two NPCs named Banker, one with `Talk-to||Bank|Collect` and one with no options, are
    two entries. The app's entry identity (merge, duplicates, Remove) is the whole line.
    An entry written from outside the game (the Grand Exchange Clerk line, put back by hand)
    survived a session. The name is the one the game shows, combat level included
    (`Goblin (level-5)`, options `|Attack|`: slot 1 empty); fishing spots are NPCs
    (`Rod Fishing spot`, `Lure||Bait`). The game writes the list in its own order, not the
    order tagged, so an entry list is compared as a set: a reorder is not a change (sync
    record, "changed since" warnings, the change sheet).
    Only NPCs can be tagged in the game (the user, 2026-12-27): an object can't be, only the
    tile under it marked. The NPC highlight colour (changed in the game the same day) is in
    neither `Highlights/` nor `preferences2.dat`: it is an account setting kept by Jagex, so it
    follows the account by itself and the app has nothing to carry for it.
  - Single-NPC highlights (not tag-all) don't survive a restart (the user saw this; none are
    on disk), so there is nothing of them to carry.
- The highlight colours and styles are client settings (Settings › Activities › NPC highlight), not part of `Highlights/`; not in scope here.

## Goals

1. **Highlighted items** (kind 4) are edited on the Ground items screen beside the hidden
   items: add, remove, with everything an edit there has today.
2. **A file kind can be many files.** The app's model changes from "a kind is one file of a
   fixed name" to "a kind is a set of files": the three current kinds are sets of exactly one
   file; **Highlights** is the set of files in `Highlights/` (any number, names varying).
   Every place that handles an account's files (layout, reading, writing, account discovery,
   backups and their sets, restore, the sync record, Copy settings, Push/Pull/status, jobs,
   drafts, the editor session, versions, change detection) works on sets.
3. **Highlights travel** like the other kinds: backed up before every write, pushed and
   pulled, offered by Copy settings (a tick "Highlights"), restored from Backups, compared in
   the status and the conflict checks.
4. **Highlights are shown**: per account, tagged NPCs (by name, with their menu options), tile
   markers (a list by place, named by the game's own world-map labels; one marker on a map,
   see Decided), highlighted items; anything else in the folder listed as kept as is.
5. **Highlights are edited** (NPC tag-alls and tile markers, the only kinds the game keeps): remove a tag-all or a tile marker; add an NPC tag-all by name
   (menu options filled from the cache's NPC definitions, in slot order);
   mark, move or remove a tile marker on the map, on the floor shown. Unknown entries
   and unknown files are carried untouched.

## Non-goals

- The highlight colours and styles (client settings, not `Highlights/`).
- Single-NPC (instance) highlights.
- RuneLite's plugins' highlights.
- Restoring one highlight file out of a backup set on its own: Restore stays per kind, as
  Copy is (a kind's whole set of files).

## Anti-goals (a failure even if it works)

- Any highlight file lost or changed without a backup first; a file the game can't read or
  write afterwards (wrong owner, permissions or SELinux label on the phone).
- An older Bankstander on the other device misreading what a newer one wrote: a sync record
  taken for damaged, a backup set it deletes or restores wrongly.
- Reading old backups, old sync records or old drafts wrongly after the change.
- Touching game files while the game runs (the client writes `Highlights/` when it closes, from
  what it holds, so a write made while it runs is lost or overwritten).

## Constraints

- Data safety as everywhere in the app: backups before writes, atomic writes, never delete
  without a backup, refuse while the game runs, every doubt keeps data.
- **On-disk compatibility, both ways:**
  - A backup set made before this change (no `Highlights/`) means "Highlights not backed
    up", never "no highlights": restoring it leaves the game's `Highlights/` alone.
  - New data goes where an older version ignores it. The sync record's highlight lines go in
    a separate file (e.g. `current/<key>/synced-highlights.txt`) so an older version's
    `synced.txt` parser never meets an unknown line; a set's `Highlights/` subfolder is
    ignored by an older version's listing (its own-folder check then keeps the set, which is
    safe).
  - Drafts of the old format still read; a new draft format is versioned (unreadable ones
    are already moved aside once).
- Phone: a folder the app creates under `users/<id>/` must be owned and labelled as its
  parent (the game's user), like files are today; a script refuses symlinks as today.
- Account discovery: an account is found by its single-file kinds only; a `Highlights/`
  alone doesn't make an account.
- No new crates; JSON via serde_json (already in the tree). No migration code: nothing on
  disk is rewritten into a new format; old formats are read as they are.
- Tests: egui_kittest for UI; MemFs and the rootfs script tests for files; never OS-level
  input, never launching the GUI. `scripts/check.sh --strict` is the gate.

## Approaches (discussed with the user 2026-12-27)

- **A. A separate resource beside the three files:** its own backup/copy/restore path, its own
  editor. Medium cost; leaves the file machinery alone, but rebuilds drafts, Undo and the
  unsaved-changes guard separately: two ways of working in one app.
- **B. A file kind can be many files (chosen by the user):** rework the model so every part
  handles sets of files; Highlights is a kind with any number. The largest job and the most
  risk to the data-protecting code, but one general model that also fits any other folder
  the client adds.
- **C. The folder as one packed fourth kind:** translate the folder to one bundle at the edges.
  Same experience for less risk; whole-folder granularity.

The user chose **B**.

## Decided (theirs)

- Copying first, then viewing and editing with adding and removing, as the app's other
  customizations.
- Approach B.
- Restore puts Highlights back exactly as the backup had them: game files the set doesn't
  have are removed (after the backup Restore makes first). A set made after this change
  always records Highlights, also when there were none, so "none" and "not backed up" (a
  set from before) differ; a set from before leaves the game's Highlights alone.
- "Keep my changes" (a game change meeting an unsaved edit) merges per entry, as swaps and
  bank tags do: per tag-all line and per tile.
- Tile markers are shown and marked on a map, like runemarkers.net: the world-map images of
  mejrs' `layers_osrs` (`https://raw.githubusercontent.com/mejrs/layers_osrs/master/mapsquares/-1/<zoom>/<floor>_<rx>_<ry>.png`,
  256×256 per region at zoom 2, about 25 KB, one per floor 0–3; upper floors dim the ground
  and show that floor's rooms), fetched when the map is opened and kept in the app's cache
  as item icons are, never bundled in the app or the repo (the repository has no licence; the
  images show Jagex's game world). The map has a floor switch (0–3, each with its count of
  markers), opens on the floor with most of the region's markers, shows markers on other
  floors as dashed outlines, and a tap marks or unmarks the tile on the floor shown.
  Tile markers are first a list, grouped by place: each place named by the nearest of the
  game's own world-map labels (read from the cache the app downloads; where no label is near,
  the region's coordinates), each marker as its position and floor; a search over places.
  A tap on a marker opens the map on it, with Move (then a tap on the tile it should go to,
  on the floor shown; a move is the old line removed and the new one added) and Remove.
  "+ Mark a tile…" opens the same map with nothing selected and a search over the same
  world-map labels: picking a place moves the map there. Before a search it opens where the
  map was last looked at (kept in the app's own state, not in game files), else at the newest
  marker, else at Lumbridge (3222, 3218, ground floor). A tap marks the tile. The map is
  continuous (panning past a region's edge loads the next region's image) and zooms. Offline, or for a region with no image, a
  plain grid with the markers. The request names only the region and floor, and goes in
  the manual's "What the app sends over the network".

- The screen and its Copy tick are called **Highlights** (the user, 2026-12-28): a sixth
  screen beside Ground items, with two underline tabs (as Swaps has), "NPC highlights" and
  "Tile markers". Highlighted ground items stay on Ground items (a second list there, beside
  Hidden); under the NPC highlights list one muted line says "Highlighted ground items are
  on Ground items." (the user dropped a line about the game's colour settings as redundant).

## The screens (from the UI review, 2026-12-28; all applied by the user's choice)

Mockups: the canvas "Bankstander highlights mockups" (nine phone screens and a desktop note).

- Rows follow the app's lists: the name with a muted second line (a tag's menu options; a
  marker's floor), ✕ and the hold menu's Remove on every row, also tile markers (removing
  never needs the map). No "NPC" badge or heading: every tag is an NPC.
- Tag all… is the app's add picker (`AddDialog`, native on the phone): tapping a name tags
  it, ✓ marks the ones tagged, Done closes. Its rows carry the menu options on the second line.
- The map opens zoomed in so a tile is at least about 16 px (a finger is 7–8 tiles of a
  whole region). A tap on the map only picks a tile (outlined, its position in the bar); the
  bar's button commits it ("Mark 3095, 3241", "Move to 2936, 3284"). Nothing is removed by
  tapping the map.
- Move has its own state: the old tile faded, "Tap the tile it should go to", Cancel and the
  commit button in the bar; Back and Escape cancel the move before leaving the screen. After
  it, the title shows the new position and place.
- Mark a tile stays open to mark several in a row and closes with Done (not Cancel).
- The shared back button (`widgets::back_button`), the app's type scale (nothing under 12 px),
  one floor name everywhere ("Ground", "Floor 1"…), floor counts saying their scope
  ("2 here": in the place shown), no region numbers shown to players.
- States: nothing tagged or marked yet (with what the add button does); no match (the
  search box keeps its text); the game menus not built (names and labels missing, "Build
  them in Settings"; markers by position until then, never regrouped later); map pictures
  unavailable (offline, or a region without one) as a strip over the grid; "Loading map…"
  while a picture is fetched.
- Desktop: at wide windows the marker list and the map side by side (as Bank and its
  inspector); picking a row centres the map; the wheel zooms, drag pans, the hovered tile's
  position shows, Escape cancels a move. The build checks the six-tab nav at 360 dp with
  large text and the desktop's one-row top bar (Ctrl+5, `Screen::edits()`).

## Builder's calls (mine, to be checked)

- Phases, each releasable: 1) kind-4 items on the Ground screen; 2) the multi-file model
  (no behaviour change for the three kinds, every existing test green); 3) the Highlights
  kind carried everywhere (copy, push/pull, backups, restore, status); 4) viewing; 5) editing.
- Copy settings replaces the target's whole Highlights set with the source's (files the
  source lacks are removed from the target, after the backup), as copying any kind replaces
  it today.
- A kind with no files on either side is "nothing to do", not a difference.
- Highlights are parsed into a model only for viewing/editing; carrying (copy, backup,
  restore) moves bytes untouched, so unknown files and shapes travel exactly.
- The sync record for Highlights: one line per file (name, game hash, copy hash) in the
  separate record file; a file present on one side only counts as a difference. A JSON
  file the app understands is hashed in a canonical form (its entries sorted per key), so
  the game's reordering is not a change; any other file is hashed as bytes.
- Adding writes only the shapes the game was seen to accept: `2|<name>|<10 options>` under
  "6", and `<plane>,<x>,<y>` under "6" in the region's `_thl.json`; anything else the game
  silently drops when it closes. A new region file is a first for the app: the device check
  for phase 5 confirms the game reads a `_thl.json` it didn't write.
- Older versions: the release notes say both devices should run the same version; the
  updater makes that easy.

## Left to the plan

The exact type (e.g. `FileKind` → a kind with `files(&Fs, base) -> Vec<FileName>`), how
backups list nested sets, how the session holds a set per kind, the draft format change, reading
the world-map labels from the cache (and how "nearest" is chosen), the map widget (egui: tiles as textures, pan and zoom), the order of the refactor commits.
