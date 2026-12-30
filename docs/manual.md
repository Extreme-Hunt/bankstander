# Bankstander manual

How the app works, in detail. What it is and how to install it is in the
[README](../README.md); how to build it is in [building.md](building.md).

- [How editing works](#how-editing-works)
- [Accounts](#accounts)
- [Settings](#settings)
- [What the app sends over the network](#what-the-app-sends-over-the-network)
- [Where the app finds the game](#where-the-app-finds-the-game)
- [Where things are kept](#where-things-are-kept)
- [The log](#the-log)
- [Known limits](#known-limits)

## How editing works

- **Open an account.** The app starts on **Accounts**: one card per account (on the phone
  the Personal and the Work profile, on the PC the PC client). Tap a card to open that
  account's game files. The app opens the account you edited last, and the bar at the top
  of every screen says which account is open and how many changes it has.
  A session that is not the game's own files says so on that bar, in amber: an account's
  snapshot in `current/` (opened with Open folder…, or from a draft) reads "Copy 17 Dec
  12:58" (when its files were last written) over "Test Main · Personal · not the live
  game", and its card says "copy open"; another folder reads its name ("mine/") over
  "Folder · not the live game". Where that can't be read whole beside Undo (a phone),
  the chip has a full-width row of its own under the bar's buttons (still too narrow:
  the account goes first, then the profile); so has an account's own chip on a screen
  too narrow for even its profile beside Undo and a count, from the start, so an edit
  never moves it. The bar's menu then starts with **Back to
  the live game**,
  which opens the account itself (a folder that is no account's closes), asking first
  about unsaved changes.
- **Edit.** **Swaps**, **Bank**, **Ground items** and **Highlights** edit the open account.
  **Undo** (the
  bar's button, or Ctrl+Z; Ctrl+Shift+Z redoes) takes back an edit. On a touch screen,
  with a hold above 0 (Settings › Display), scrolling never moves anything: hold an item
  still for a moment to drag it.
- **Bank: 10 rows.** The game shows a bank tag's layout only in its first 10 rows of 8
  (an item further down breaks the tag's scrolling in the game), so the Bank grid has
  exactly 10 rows: moves, drops and added items land only there, and a full tag refuses
  another item ("This tag is full: the game shows 10 rows of 8. Remove an item first.").
  The grid's hint says what to do in the platform's words, at body size: on the phone
  "Tap: bank swaps. Hold and move: drag. Hold: more.", on the desktop "Click an item for
  its bank swaps; right-click a tag or item for more." (every hint says Tap and hold on
  the phone, Click and right-click on the desktop).
  The count over the grid reads "49 / 80" (cells used, of the game's 80); the add dialog's
  title says how many are free ("Add items to farming · 31 free"), and on a full tag it says
  so before anything is typed. Add items marks (✓) the items the tag already has, on the
  phone as on the desktop; a tap on one adds another copy. A tap on an empty cell adds
  there: while the tag has a free cell a line under the grid's hint says so ("Tap an empty
  cell to add an item there.", on the desktop "Click an empty cell to add an item
  there."), and the cell shows a gold "+" when hovered or pressed. The add dialog opens
  titled by the cell ("Add to row 4, col 6 of farming · 31 free"; on a wide window the inspector's search takes the focus,
  the cell named under it), the first item picked lands in that cell and the next ones in
  the free cells after it, row by row. An added or duplicated item is scrolled into view.
  **+ Add items…** still adds at the first free cell. The refusal is a warning (on a
  wide window, under the inspector's search field) and goes when another tag is opened or
  the search changes.
  A tag that already has items below row 10 says so above the grid ("2 items are below
  row 10, where the game can't show them.") and lists them under it, where they can be
  dragged up, removed or duplicated; **Move them up** puts them into the first free cells
  (one edit, one Undo), and says how many still don't fit when the tag is too full. A
  listed item dragged onto an item of a full tag swaps with it, and the toast says that
  item is now below row 10. Copy and Save never move items by themselves. Held near the
  top or bottom edge of the grid (or of the tag strip), a dragged item (or tag) scrolls
  it, faster nearer the edge, so any item reaches any of the 10 rows in one move.
  On a touch screen the dragged item is drawn just above the finger, so the cell it drops
  in (under the finger, outlined) stays in sight. The tag strip's slots are the grid's
  cells (at least 40 pt on the phone, each still a 48 pt tap target there), so the strip
  takes no more width than it needs and the grid gets the rest.
- **Bank on the desktop.** The cells are sized so all 10 rows fit the window's height
  under the tag's header (down to 40 pt cells; a lower window scrolls the grid), and the
  tag strip's slots shrink with them, so more tags show. On a wide window the inspector
  (**Add items** and **Bank swaps**) sits right beside the grid instead of at the
  window's edge, and the tags, grid and inspector are centred in the window.
- **Empty panes.** On a wide window, Swaps with no line open says "Pick a line, or start
  a new one." with its own **+ New swap…**; Accounts with no account open says "No account
  open." and how to open one ("Click an account to edit it." on the desktop).
- **Swaps on the phone.** Upright (Compact), each line is one row, a tap high: its name
  (and where it applies), and under it its options in the game's order, the left-click
  in gold (one per menu on a mixed bank line), the rest muted, hidden ones struck through.
  Tap a row to open the line's editor, where the options are reordered, hidden and
  removed; hold it for the line's menu. Wider (Medium) each line stays a card of option
  chips, and at Expanded one dense row.
- **Swaps: nothing found.** A search with no results says so (`No lines match "zzzz".`,
  naming the filter in use too) and offers **Clear search** (**Show all** when only a
  filter is on) and **+ New swap for "zzzz"…**, which opens New swap with that name. A
  file with no lines reads "No swaps yet." with **+ New swap…**. The buttons that open the
  add dialog end in "…" (**+ New swap…**, **+ Add items…**, **+ Hide items…**); **+ New
  swap for "zzzz"** opens the form at once, so has none. New swap's dialog closes on the
  name tapped, so its button is **Cancel** (Bank's and Ground items' stay open over one
  add after another and end with **Done**).
- **New swap: why Add swap is off.** A name with a comma (the file's separator) says `A
  name can't contain ",".`; a second withdraw (or deposit) line for a name says "Ranarr
  weed already has a deposit swap:" with **edit it**, which opens that line in place of
  the form. A line break or tab (pasted with a name, say) says "A line break, tab or other
  control character can't be used.", as it does in a bank tag's or a ground item's name
  (Highlights refuses them too). A custom option of just "-" (a dash hides an option, so
  nothing would be left) says `An option can't be just "-".`
- **Names the game doesn't know.** With the game menus built (Settings), New swap warns
  under a name that is no item, NPC or object ("Not a known item, NPC or object: check
  the spelling."); Add swap stays available. Without the menus nothing is flagged, as
  NPC and object names can't be checked then.
- **Ground items: exact or containing.** The game hides a ground item by its name, in any
  case, with `*` for any text. **+ Hide items…** lists the matching items first, then
  `Hide exactly "ranarr"` (the typed name itself, unless an item has it; flagged as above
  when the game doesn't know it) and `Hide all containing "ranarr" (*ranarr*)`, which hides
  every name with "ranarr" in it. Typed text with a `*` is one row, `Hide "Rune *"`. A name
  already hidden in another case is marked ✓ and isn't added again.
  The list reads A–Z, down each column on a wide window (the file keeps its own order). A
  name just added is scrolled into view and highlighted for a moment; a search that would
  hide it is cleared.
- **Ground items: hidden or highlighted.** Two tabs, **Hidden · 96** and **Highlighted · 3**
  (each with its count), list the names the game hides and those it highlights on the
  ground (both kept in `preferences2.dat`). The Highlighted tab works as the Hidden one:
  its own search and count, ✕ and the hold menu's Remove on each row, and **+ Highlight
  items…**, the same add dialog (`Highlight exactly "ranarr"`, `Highlight all containing
  "ranarr" (*ranarr*)`, ✓ on the names already highlighted). A name can be hidden or
  highlighted, not both, as a line under the list says: highlighting a hidden name (in any
  case) takes it off the hidden list, and the reverse; the Undo toast says so ("Moved
  "Gold ring" from Hidden to Highlighted"), and the change sheet names it with where it
  went ("Ground items: 1 change (Gold ring to Highlighted)"). A name moved and moved back
  is at the end of its list (the file keeps its order), which the sheet calls "order
  changed". If the game put a name in one list while you added it to the other, Save
  asks first, naming it, as for a tag both sides changed; **Keep my changes** keeps yours. Switching tabs clears the search.
- **Highlights.** The **Highlights** screen (after Ground items; Ctrl+5) shows the
  open account's `Highlights/` folder in two tabs, each with its count and its search
  (switching tabs clears it; a search that matches nothing says so and keeps its text).
  **NPC highlights · 6** lists the NPCs tagged with Tag-all in the game, by name, each with
  its menu options under it ("Talk-to · Bank · Collect", or "no menu options"); the same
  name with other options is a row of its own. A line under the list says the highlighted
  ground items are on **Ground items**. **Tile markers · 4** lists the marked tiles grouped
  by place, each place with its count ("3 tiles") and each tile as its position and floor
  ("2934, 3282", "Ground", "Floor 1"). Once the game menus are built, a place is named
  after the nearest place name on the game's world map within 48 tiles,
  preferring one on the marker's floor; markers near the same label are one place, and
  two places named alike get the label's position added ("… (near 3200, 9600)"), and
  its floor too where one name is at one spot on two floors. The
  world map's large names (kingdoms, oceans) never name a place. A marker with no name
  near is placed by the middle of its map square ("Around 2912, 3296"). Named places are
  listed first, by name (in any case), then those by position. While the game menus
  aren't built a line says so and where to build them (Settings). Place names are missing when the menus were
  built by an older version or the cache's map couldn't be read: a line says so, and
  **Refresh menus** tries again (a Refresh that can't read them keeps the names the menus
  had for the same cache; with none to keep, Results says "Place names couldn't be read;
  Refresh menus tries again."). Places are grouped when the tab opens:
  menus built, refreshed or losing their names while it shows change the list (and the
  line) the next time it opens. The search on this tab
  looks in the places' names.
- **The map.** A tapped tile marker is shown on a map of the game world, north up, on its
  floor: on a phone the map opens as a page (Back or Escape returns to the list as you left
  it, the marker still selected), on a window 840 pt or wider it sits beside the list and a
  tapped row centres it (with none tapped it shows the first place; with no markers it says
  "Pick a marker to see it on the map."). Above the map are the place, the marker's position
  and floor ("2934, 3282 · Ground") and the four floors, each with how many of the place's
  markers are on it ("2 here", "none here"); a floor switch keeps the map where it is.
  Markers on the floor shown are filled cyan, those on other floors dashed, the one tapped
  outlined in light cream. The wheel or a pinch zooms about the pointer, a drag pans, **+**
  and **−** zoom (48 pt buttons on the phone, a full tap target each). Once the map has the
  keyboard the + and - keys zoom too, and the arrow keys pan. With a mouse the position of
  the tile under the pointer shows at the bottom left. Zoomed fully out a tile is a point
  (about 6 × 12 regions on a phone; a larger window stops a little closer), to get across
  the world and zoom in elsewhere. The map's symbols (trees, rocks, ladders
  and other small drawings; Settings › Map › **Show map symbols**, on by default, can
  switch them off) are drawn only where the screen shows more than 4 pixels a
  tile (they would be specks), walls and doors only
  where it shows more than 1; a marker is never drawn smaller than 4 points a side. Lines
  between the tiles show from close zoom. The app draws the map itself from the game's own map data
  (as RuneLite reads it): the ground's colours blended as the game does, floor shapes,
  walls and doors as lines a quarter of a tile wide (doors red), and the map's symbols;
  sharp at every zoom, each part drawn for the scale it is shown at. An upper floor is
  drawn over a darkened copy of the floors below. The data is fetched while the map shows
  and kept (see [What the app sends over the network](#what-the-app-sends-over-the-network)),
  or all of it at once with Settings › Map › **Download the whole map**, so the whole world
  draws offline:
  a region still coming is the plain map and its grid until it is in, and only when
  nothing on screen has been drawn for a second and a half (a first open on a slow
  network) does a strip say "Loading map…", gone as soon as anything is drawn or one of
  the strips below takes its place. Offline
  the strip says "The map can't be fetched (offline): your markers on a grid." and
  they are asked again every half minute (what was fetched before is drawn offline too);
  a region with no map data (open sea, or data this version can't read) says "No map
  picture for part of this area: your markers on a grid.". When the game has updated and
  this version can't read the new data yet, the map is drawn from the last game version
  it could, and a strip says "Map from an older game version: the newest can't be drawn
  yet.". These strips show once what they say has lasted a second, and stay a second
  after it ends, so none flashes on and off while you pan. The markers are always
  drawn. Tapping the map of a marker changes nothing. Left (for the list or another
  screen, or on the phone for the game), the map drops what it had queued to fetch and
  draw, and keeps only about a screenful of its pictures (16 MB) and the regions around
  them, so coming back shows the last view at once. On the phone that is done as the app
  loses focus to another app, in the frame it draws then (the log says "the app went to
  the background"); if Android takes the screen before that frame, the pictures stay
  until the app's process is ended.
  What the folder has that isn't shown is listed muted under the lists, with why: a file
  the app doesn't read, one it can't (not JSON, say), one over 1 MiB, or lines of another
  shape ("2 lines not shown"); all of it is carried as it is. When a tab's own file holds
  lines of a shape this version can't show (after a game update, say), the tab says so
  ("groups_hl.json has 12 lines this version can't show; they're kept as they are.")
  rather than "none yet". A folder that can't be read says so and why, never "none", and
  says that nothing there can be changed until it can be read. On the phone a file over
  16 MiB in a Highlights folder (a stray copy, say) is never read, as no game file comes
  near that size, so it can't be carried either: until it is moved out, that folder reads
  as unreadable ("46_51_thl.json is too large to read (over 16 MiB). Move it out of the
  folder.") and a job that reads it (a pull, a push, Copy, a backup, a Save of
  Highlights) fails on that folder with "it is too large to read" rather than carry it
  in part. A file of 1 to 16 MiB is carried as it is and listed as over 1 MiB. Most often the game was
  writing a file as it was read (the file is named: "46_51_thl.json changed while it was
  being read"); such a file is read again (up to twice, after a short pause), and **Try
  again** reads the folder again. A file the game is just making anew (gone when read,
  even after one more try) drops out of view until the next read; your edits to it stay
  and go over it once it reads again. The full path and the error's words are in the log.
- **Highlights: editing.** Edits here are changes like any other: the change count, Undo
  and a toast with **Undo** for each, and **Save** writes them (into the game's
  `Highlights/` folder, made if it is missing). Under each tab is its button: **+ Tag
  all…** on NPC highlights, **+ Mark a tile…** on Tile markers (at the bottom of the
  screen on a phone, above the navigation).
  - **Tag all…** opens a list of the NPCs in the game menus, found by name as you type,
    each with its menu options under it. Tapping one tags every NPC of that name with
    those options, as Tag-all does in the game, and ticks it; the list stays open for the
    next one, and **Done** closes it. A name tagged already is ticked, and tapping it
    does nothing. Names are shown and found without the game's colour codes (a line
    break in a name shows as a space), and kept with them. While the game menus aren't built, or were built by a version without NPC
    names, the tab says so and where to build or refresh them (Settings), and **Tag
    all…** can't be pressed.
  - **Untagging and removing.** Each tag and marker has a **✕**; holding a row (or
    right-clicking it) offers **Untag** (a tag) or **Remove** (a marker) too, and the
    toast says "Untagged" or "Removed". A marker selected on the map goes with
    **Remove** under the map, or Delete on a keyboard.
  - **Mark a tile…** opens the map where you last looked when marking, on the floor you
    last looked at (else at the tile you marked last, else Lumbridge on the Ground
    floor), with **Search places** above it
    once the game menus have place names: a result centres the map there. Tapping the map
    picks a tile (outlined in light cream; switching floor lets it go); **Mark x, y** under the map
    marks it on the floor shown, and the map stays open for the next one. A mark or a move
    made under the map offers its **Undo** there, in place of the hint, rather than in a
    toast over the map; picking another tile or leaving the map ends it. A tile marked on that floor already can't
    be marked again (a line says so). **Done**, Back or Escape closes it (Escape lets a
    picked tile go first). On a window 840 pt or wider the map marks beside the list.
  - **Moving.** A selected marker's map has **Move…**: tap the tile it should go to
    (switch floor first to move it up or down), then **Move to x, y**. The old place is
    shown faded until then. **Cancel**, Back or Escape stops the move without changing
    anything; a move is one change, which one Undo takes back.
  - **What can't be changed.** Files listed muted under the lists (kept as they are)
    have no **✕**. A file that can't be read can't be edited: a tag or a marker in it is
    refused with a line saying why. Edits are never made over a folder that can't be read.
- **Shift-click swaps: none yet.** The game makes `entryswapsalt.dat` with the first
  Shift-click swap, so an account may have none. Its **Shift-click swaps** tab then offers
  **Start Shift-click swaps**, which opens New swap; Save creates the file once it has a
  line (until then there is nothing to save). This needs the account's `entryswaps.dat`
  in the version the app knows, whose format the new file takes; without it the tab says
  to set a Shift-click swap in the game first.
- **Swaps: mixed bank lines.** A line holding both deposit and withdraw options (e.g.
  `Bird nest,Deposit-All,Deposit-1,Withdraw-14,Withdraw-All`) orders both bank menus: it
  reads "Bank · Deposit + Withdraw", shows under both the Deposit and the Withdraw filter,
  marks the left-click of each menu (the first shown option of each), and its editor
  lists the options under "Deposit" and "Withdraw". The file is never rewritten for it.
- **Swaps: ✕ in a line's editor.** ✕ takes an option out of the line, so it keeps the
  game's order, after the listed ones: the toast says so (`"Drop" back to the game's
  order`, with Undo), and the option is offered again under "Not listed (game's order)".
  Taking out a line's only option deletes the line.
- **Save.** Save writes the changed files into the game's own folder. It first backs up
  all of the account's game files (a snapshot, see Backups… below), in
  `osrs_backups/<place>-<id>/`, and says so in a toast with **Restore…** (which asks, then
  puts back the files the save wrote).
  It refuses while the game runs ("Not saved: the game is running", with **Retry**, and on
  the phone **Force close game…**, which asks first), because
  the game would overwrite the files when it exits. Ctrl+S on the desktop. Save also keeps
  the account's snapshot in `current/<place>-<id>/` in step. The app's own snapshot is
  never backed up, but changes saved into it (that folder opened with Open folder…) are: a
  Save there backs up what it overwrites, and whenever the app brings the snapshot in
  line (a Copy's refresh, a Save or Restore to the game) it first backs up a file that
  differs from what the last sync left there (`synced.txt`; one that is damaged is moved
  aside once as `synced.txt.damaged` and a new record started). Such a backup shows in the
  account's Backups list like any other set, as a set of just those files; restoring it
  puts your saved changes into the game.
- **When the game changed the files meanwhile.** On return to the app, files you haven't
  edited are read again quietly. If you edited a file the game also changed, Save asks:
  **Keep my changes** keeps yours and the game's other changes (it asks about a tag, list or
  line only when both sides changed that very one), **Use the game's** drops your changes to
  that file. A backup is made first.
- **Files in a newer version.** A game update can write a file in a version this build
  doesn't know. Such a file opens read only, and the app asks ("Unknown file version",
  naming the file and both versions) once per run, each run until you choose Continue:
  **Continue** makes every account's file of that kind in that version editable, now and
  in later runs (kept in `settings.txt`, see below); **Not now** leaves it read
  only until you choose **Edit anyway…** (on the screen's read-only strip, or on the toast
  an edit shows), which asks again.
  While the open account has a read-only file, Save never writes it, and Copy settings
  and Restore on that account are refused.
- **Unsaved changes.** Tap "• N changes" on the bar for the changes sheet ("3 unsaved
  changes"): one line per area naming what changed ("Bank tags: 2 changes (farming,
  pvm)", "Swaps: 1 change (Bird nest)"; the tags, swap lines or ground items that differ
  from the files as read, at most five, then "…"). A line takes you to its screen
  (Shift-click swaps to that file on Swaps). **Save** saves, as the bar's Save does;
  **Discard** drops every unsaved change at once (the sheet is the confirmation).
  Every question about unsaved changes (opening another account, closing, a copy, a
  restore, a draft) names them by these areas; the file names are folded under "Files".
- **Drafts.** Unsaved changes are kept as a draft in the app's private storage (every 30 s
  while there are some, and when the app closes or goes to the background). At the next
  start the app offers them back on the same account. If the game changed a file since,
  Restore merges the draft's changes with the game's newer version as Keep my changes does,
  and asks only where both changed the same tag or menu (drafts from before this
  version go back whole, and the question says so). Save and Discard remove the draft.
  A drafted file that can't go back yet (read only, or in a version not accepted) stays
  in the draft until it goes in; your own changes to that file meanwhile are not drafted
  (a message says so once): Save keeps them. A draft that doesn't read (damaged, or from
  an earlier version) is moved aside once as `<name>.damaged` in the drafts folder, with
  one log line, and not offered.
- **Layout.** One app, three sizes: **Compact** (a phone upright: the screens are in a
  bottom navigation), **Medium** (tabs along the top) and **Expanded** (a desktop window or
  a tablet: the lists and their editors sit side by side). Settings is the gear, the last tab. The
  desktop window opens at 1280×800 (Expanded), smaller where the monitor hasn't room,
  and after that keeps the size you give it.
- **Desktop keys.** Ctrl+S saves, Ctrl+1 to Ctrl+5 pick a screen, Ctrl+, shows
  Settings, Ctrl+F searches, Ctrl+Z undoes and Ctrl+Shift+Z redoes, Ctrl+= / Ctrl+- /
  Ctrl+0 make the interface bigger, smaller or 100 %, Escape closes the innermost open
  thing, and Shift+F10 opens the focused thing's menu (⌘ for Ctrl on macOS). Save, Undo,
  the screen tabs (the gear too) name their key when hovered. In **Swaps** at Expanded, ↓
  and ↑ move through the lines, Enter opens the selected line and Delete deletes it
  (with Undo). In the **Bank**, with an item selected, the arrow keys select the next
  item that way, Alt+arrow moves it one cell and Delete removes it (with Undo). Tab
  moves the focus, shown by a light ring a little outside the control; a screen reader
  is told of each message as it shows.

## Accounts

A card's menu (the three dots) is headed by the account's name (the bar's account menu
by the open session's), not "Choose Option" as a game object's is; its entries that open
a dialog end in "…", as the same buttons beside the cards do on a wide window. A card says
which game files are missing, but not `entryswapsalt.dat`: an account without Shift-click
swaps has none. On the phone without root, only **Check again** is offered (no
**Refresh**). With no account open the bar's chip has no arrow: it goes to Accounts.
Opening another account or folder, from the chip, a card or Back to the live game, starts
Bank and Highlights afresh (the first tag, no search, the map showing the markers);
Discard or a re-read of the same account keeps what is open there.
Whatever is refused because the game runs says so one way, in its toast and in Results:
"Not saved: the game is running" ("Not copied", "Not backed up", "Not restored", "Not
deleted"), on the phone with **Force close game…**, and **Retry** for a save.

- **Copy settings to accounts…**: copies the files you tick (**Swaps**,
  **Shift-click swaps**, **Bank tags, ground items and client settings**, and
  **Highlights** (see [Highlights](#highlights)); all four at
  first) over those of the accounts you tick (none at first; until one is, Next is off and
  "Tick at least one account." says so). Its confirm folds the files under "Files", by
  account: each account's name, then what it gets ("Swaps (entryswaps.dat)"). It refreshes the source's snapshot from its
  game files first, backs up the game files it replaces, refuses while the game runs, and warns before
  replacing a game file that changed since the last copy (each Save, Restore and Copy records, per
  account, a hash of every file in `current/<place>-<id>/synced.txt`). If the account it
  copies from is open with unsaved changes, it offers "Save and copy" or "Copy without them"
  (the changes stay open, unsaved); if a ticked account is open with unsaved changes, it asks "Save
  first" or "Discard" before copying over them.
- **Back up now**: backs up the account's game files as they are, straight from the game,
  as one set, the Highlights folder with them; a toast says "Backed up (N files)". When the newest set already holds the
  same files with the same bytes it makes none and says "Already backed up (same as
  17 Dec 21:40)", so tapping it while nothing changed never pushes older backups out under Keep
  backups; when Keep backups deletes older ones, the toast adds "; N older backups
  removed". It refuses while the game runs. It is also at the top of the Backups list,
  which stays open: "Backing up…" beside the button while it runs, then the new set at
  the top and the outcome under the button (no toast; on the phone with **Force close game…**
  under it when the game runs). An account's card says when its newest backup was made
  ("Last backup 17 Dec 21:40").
- **Backups…**: the account's backup sets, newest first. Each set is a snapshot: before
  Save, Copy settings or Restore writes to the game, every game file the account has
  (`preferences2.dat`, `entryswaps.dat`, `entryswapsalt.dat`; one it lacks is left out) is
  backed up together with the files of its `Highlights/` folder (recorded as none when it
  has none), unless the newest set already holds exactly those files with the
  same bytes. Older sets may hold fewer files; they show just those, with their sizes.
  Each row says when the set was made and, on its first line, what made it ("17 Dec 12:58
  · Before Save", "· Back up now", "· Before Copy from Test Alt · Work" ("from this
  account" for the account's own copies, backed up when a copy from it starts), "·
  Before restore of 17 Dec 12:58"; a set of an earlier build says only its time); then
  its files, a line for each game file and one for the whole Highlights folder
  ("Highlights (3 files)", "Highlights (none)"), each that holds exactly what the game has
  now marked "· same as now" (the
  newest 20 sets are compared, and a backup file is read only when its size is the game
  file's, so opening the list stays a few reads on the phone). The list closes with
  **Close**. A row's **Restore…** shows the same lines as ticks, all ticked except
  "Highlights (none)": **Restore** puts back only the ticked ones (the current game
  files are snapshotted first, so a restore can itself be restored), and refuses while the
  game runs. Each set is one folder in `osrs_backups/<place>-<id>/`, named for the second
  it was made in UTC, `YYYY-MM-DD_HH-MM-SSZ` (e.g. `2026-10-25_01-30-00Z/`; a second set in
  the same second gets `_2`, then `_3`), so the hour that comes twice when clocks go back
  keeps them in order. Its files keep the game's own names (`preferences2.dat`,
  `entryswaps.dat`, `entryswapsalt.dat`, and the Highlights files in a `Highlights/`
  folder). A set is written into a hidden folder
  (`.<name>.osrs-tmp`), marked complete (an empty `.complete` in it, which is no backup
  file) and renamed in one step, so it is there whole or not at all; one left by a crash
  is never listed; a later backup of that account finishes it (renames it to its set's
  name) when it is marked complete, and removes it when it is not. In the same step the
  set records what made it, in another empty file, `.origin-<what>` (`save`,
  `back-up-now`, `copy-from-<place>-<id>`, or `restore-<time of the restored set>`); a
  set made by an earlier build has none.
  Only folders named in that form are listed (and counted by Keep backups); anything else
  there is left alone, including the single-file backups of earlier builds
  (`entryswaps_20261025_013000Z.dat`): the app no longer reads them. To list one again,
  move it into a folder named for its time and rename it to the game's name:
  `entryswaps_20261025_013000Z.dat` becomes `2026-10-25_01-30-00Z/entryswaps.dat`
  (files of one time go into one folder). Times are shown in local time, in one short
  form everywhere (backups, drafts, copies, Results): "17 Dec 12:58", with the year when
  it isn't this year's ("17 Dec 2025 12:58"); the Backups list adds the seconds only to
  sets that share a minute, and Results always shows them.
- **Remove from list**: hides the account (listed in the backups folder's
  `settings.txt`); **Bring back** under "Removed accounts" undoes it. Nothing is
  deleted. Under "Custom" backups, bringing back an account that has more backups than that
  number first asks before its oldest backups are deleted.
- **Delete…**: deletes the account's game folder on this device, its snapshot and its
  backups, after listing exactly those folders and a tick. In the backups folder only the
  app's own folders go (each set's, and a set's leftover hidden folder); from a set's
  folder only its game files (those in its `Highlights/` too), `.complete` and `.origin-…` go, so a file you put there (an old
  single-file backup not renamed yet) stays, with its folder; anything else in it (a
  folder of old single-file backups, say) is kept, and the folder itself goes only
  when nothing else is left. Its line says both ("30 backups, … . 2 other files and
  folders are kept."), and so do the Results.

### Highlights

The game keeps your NPC highlights and tile markers in the `Highlights/` folder of each
account's folder (the Ground items screen's highlighted items are something else: they are
in `preferences2.dat`). The **Highlights** screen shows and edits them (see
[How editing works](#how-editing-works)), and **Copy settings to accounts…**, the
app's copy in `current/<place>-<id>/`, backups and **Restore…** carry them.

- **Which files.** Those in `Highlights/` ending `.json`, `.hl`, `.thl`, `.lhl` or `.ohl`.
  Any other file there is left alone: never copied, never removed.
- **Copies mirror the folder.** A Copy makes each ticked account's Highlights the same as
  the source's: files the source lacks are removed from the target, after the target's
  backup. The confirm says "Highlights replace each target's (a target keeps its own if
  <from> has none)." With Highlights unticked, the source's Highlights aren't read at all.
- **The app's copy follows the game.** Each Copy first brings the source's copy in
  `current/` in line with its game, Highlights too: files the game no longer has go from
  the copy. When the game has no Highlights files left, the copy's are all removed (after a
  backup that holds them).
- **A source with none is skipped.** When the source has no Highlights files (or its copy
  was made by an earlier version and has no such folder), the targets keep their own.
  Copying never empties a target's folder.
- **All or nothing.** If a file in the game's folder can't be read or looks damaged, the
  app's copy of the folder stays as it was and Results says why.
- **Restore is exact.** Restoring "Highlights (3 files)" leaves the game with exactly
  those files, removing any made since (the current ones are backed up first). While it is
  ticked the dialog says "Highlights not in this backup are removed from the game."
  "Highlights (none)" means the account had none then: restoring it removes them all, so
  it starts unticked.
- **Older backups.** A backup made by a version without Highlights has no Highlights line,
  and restoring it leaves the game's highlights alone.
- **The game rewrites them.** On closing, the game may write `groups_hl.json` and the
  `*_thl.json` files again in another order. The app doesn't count that as a change.
- **Same version on both devices.** When the phone and the PC share a backups folder, run
  the same Bankstander version on both: an earlier one restores only the three game files
  and can't remove a backup set's `Highlights/` folder.

### Copy your phone's settings to the PC

On the desktop, the phone's accounts (their copies in `current/u0-<id>/` and
`current/u10-<id>/`, synced from the phone) have cards saying "Not found in the game on this
device". Their menu has **Copy settings to accounts…** too: it copies the phone's copy to the
PC client's accounts you tick, the PC entry of the same game account included (same id,
`pc-<id>`). The dialog says where the files come from and how fresh ("From the phone's
copy, last synced 17 Dec 21:40": the newest time the copy's files were written, which
a sync tool such as Syncthing keeps), and ticks only the files the copy has. Everything else
is as any Copy settings: each PC account is backed up whole first, keeps its own account
name, never gets a file in another version than its own, and the game must be closed. The
phone's copy and its `synced.txt` are never changed by it (it is copied as it is, not
refreshed: sync the phone first for its newest settings). On the phone it works the same
way the other way round: a PC account's copy goes to the phone's accounts.

## Settings

- **Game folder** (desktop): where the PC client keeps its accounts, the
  `Old School Runescape` folder holding `users/<id>/`. **Auto** (the default) uses the
  first folder it finds (see "Where the app finds the game") and says which, or "Auto:
  no game folder found"; others it found are named under it. **Choose game folder…** picks
  one instead: the client's folder, its `users/` folder or an account folder in it, or
  the folder holding `Jagex/`. It must hold an account folder with a game file (log in
  once with the client first), else it is refused with why and nothing changes. The
  choice is kept in `settings.txt` as `pc.game_folder.<os>` (`windows`, `linux`,
  `macos`), so PCs of different kinds sharing a backups folder each keep their own. A
  chosen folder that is gone or no longer holds an account is said in red and is not
  replaced by Auto's: the PC accounts are not listed until you choose again or **Use
  Auto**. Each account read with names (start, Refresh) looks for the folder again, in
  its job, off the UI thread. When the settings file says another folder than the one
  in use (another run on the same OS chose one, or the line is gone: Auto), Results
  says so and the accounts are read again with it. Choosing a Wine prefix, its
  `drive_c` or a Windows user's folder in it finds the client inside.
- **Backups folder** and **Open folder…** (desktop): where the backups live, and an
  advanced way to edit any folder holding files with the game's names (its backups go to
  `osrs_backups/<folder name>/` of the backups folder). A PC client account's own folder
  (`users/<id>` of the client) opens as that account: its Save takes the account's
  snapshot and keeps `current/pc-<id>/` in step, as from its card. A folder given on the
  command line opens once the game folder has been looked for, so this holds for it too.
  Any folder shaped like an account's (`users/<id>`) is saved only with the game closed,
  whether or not it is the client in use. A folder in `osrs_backups/` (a backup set) is
  never opened, as a Save would write over that backup: "This is a backup folder. Use
  Backups › Restore to bring a backup back." Any other opened folder is named on the
  session bar by its own name, as not the live game (see Accounts above).
- **Display**: **Font** (RuneScape, the default, or Noto Sans for every text; until the
  RuneScape fonts are built Noto Sans is used either way; where the pixel font can't be
  crisp at the size in use, a note names the sizes at which it is, or says that at your
  display scaling, such as Windows' 125 % or 150 %, it is crisp at none), **Interface size** (the steps
  of 100/110/125/150/200 % that leave the screen at least 320 pt wide and 270 pt tall: on
  the phone of its shorter side, the same steps either way up (a 360 or 384 dp phone
  100/110 %, a 412 dp phone up to 125 %, a tablet more); on the desktop of the monitor's
  size, so all five on a usual monitor, also Ctrl+= / Ctrl+- / Ctrl+0; with only 100 %
  room a note says so; on the phone default 100 %; a size the screen has no room for now
  is shown at the largest step offered under it and kept for later), **Item labels** (herb
  labels on item slots and their length), **Bank: / Swaps: hold before dragging (ms)**
  (touch screens): how long a touch is held still before it drags instead of scrolling,
  0 to 1000 ms (default 250; 0 drags at once). On the desktop,
  until a size is picked, the default Interface size comes from the monitor's width in
  points at the system's scale (its pixels over Windows' scale, never over the app's own
  size): 2200 pt or more starts at 125 %, else 100 %. Without a monitor size the window's
  width is used. The default is decided once at start; resizing never changes it.
- **Map**: **Show map symbols** (on by default): trees, rocks, ladders and other small
  drawings on the Highlights map; switching it draws the map again, the old drawing shown
  until the new one is in. **Download the whole map** fetches every region of the game version the map is
  drawn from (about 12 MB; "About 12 MB. Wi-Fi recommended."), so the whole world draws
  offline at every zoom. It runs in the background while you use the rest of the app: a
  gold progress bar, how many regions are in ("1 240 of 2 964 regions") and **Stop**
  (on a device that never showed the map, first "Getting the map's list of regions…"
  while what lists them is fetched). Regions
  already on the device cost no download: they are read last, to check the game version
  reads them, and the count takes each in as it is read. The map you look at goes first: the download
  takes one of the map's two fetch workers only while the other is idle, so a region the
  map asks for always finds one free. Nothing is drawn by it, so memory doesn't grow.
  Offline (or when a region's request fails, as offline does) it stops: "Stopped: offline.
  What was downloaded so far is kept." (just "Stopped: offline." with nothing in yet);
  tapped again, that region is asked for last, so one region
  OpenRS2 can't serve never holds back the rest. A region whose data comes back broken
  while the network is up is tried once more at the end, then left out: the rest comes
  in, the count stays short by the regions left out and the map isn't called whole. When a file can't be
  written (the storage full), "Stopped: couldn't save the map files." Tapping again goes
  on from what is on the device, as after Stop, without reading again the regions it
  already read, also after a restart. How much is in is counted from what is on the device, so it is
  right after a restart too. Done, the line says "The whole map is on this device (game
  version 2807)." and everything that version doesn't use is deleted: the older game
  versions' reference tables and the region files they alone used (a region unchanged
  between versions is one file). A region the new version can't read yet keeps the old
  version's file and is drawn from it, offline too, with the "older game version" strip.
  If the app is closed before that clean-up is done, the next start finishes it. When the game
  updates and a newer version adds or changes regions, the line says "Some regions
  changed: download again", and a tap fetches only those.
- **Item list, fonts and menus**: a row each, with its status and its own button:
  **Refresh** the item list (OSRS Wiki), the fonts (the RuneScape fonts) or the menus (the
  game menus, from the newest OpenRS2 cache; the button reads **Update** when a newer cache
  is out, offered on a line under the row, and **Build** while the menus were never built).
  The menus load at start-up and are
  checked against OpenRS2 at most once a week, as the game updates weekly (asking whether
  its cache list changed, when the server says how; OpenRS2 does not yet, so the ~1.4 MB
  list is fetched); **Refresh** or **Update** works any time. A newer cache is never
  downloaded unasked. The newest complete cache is used.
- At start, while the RuneScape fonts aren't built and the offer was never answered, a
  toast offers to build the fonts and game menus (about 3 MB download): **Build** or
  **Not now**; either answer is kept.
- **Updates**: **Tell me when there is a new version** (on by default; kept in
  `settings.txt` as `pc.update_notify` / `phone.update_notify`, so each device kind
  decides). While it is on, once a day (on the phone once the first account read has read
  the settings) the app asks GitHub for the newest release's number, and nothing else
  (see "What the app sends over the network"); off, nothing is sent unasked. When a newer
  version is out, a banner, the last row of the top bar on every screen, says
  "Bankstander 0.1.7 is out." with **Download**, which opens the release page
  (`https://github.com/Extreme-Hunt/bankstander/releases/latest`, always that page) in
  the system's browser, and **✕**, which hides it until a version newer than that one is
  out. The **Version** row says what the last check found ("Not checked yet", "0.1.5 is the
  newest (checked 27 Dec 14:02)", "0.1.7 is out (you have 0.1.5)" with **Download**, or
  "Couldn't check: offline", "…: GitHub refused for now; trying again in an hour",
  "…: GitHub's answer had no version"; once a newer version is known, the row keeps saying
  it is out, with **Download**, and a failed check adds "Last check failed: …" under it),
  with **Check for updates**, which asks at once whatever the setting (with the setting off,
  the answer shows here only, never as the banner). A failed check is quiet (no message) and
  tried again 5 minutes later when there was no answer (offline), an hour later when GitHub
  answered without a version (a rate limit, an error). The release page's address is under
  it, as text to copy, for when the browser can't be opened (a message says why). Nothing is
  installed from here yet: Download is how to update.
- **Keep backups**: "Forever" (the default: no backup is ever deleted) or "Custom", a
  number of backups to keep (5 or more, digits only), kept in the backups folder's
  `settings.txt` so the phone and the PC share it. The number counts backups per account,
  a backup being a set (the files one Save, Copy settings, Restore or Back up now backed
  up together, of whatever kinds): a set is kept or deleted whole, never split. The newest
  backup of each file (preferences2, entryswaps, entryswapsalt) is always kept too, so a
  run of saves of one file never deletes the last backup of another (the same holds for
  the newest backup with Highlights files). Choosing a
  smaller number lists what it would delete (per account how many backups, from which
  date) and deletes only that after "Delete old backups". After that, Save, Copy
  settings, Restore and Back up now delete the oldest sets beyond that number of the
  accounts they backed up; never a set holding a backup the run made, nor the set a
  restore came from (also the files you left unticked), never a removed account's, and
  none of an account whose fresh set is named older than the ones kept (a clock set
  back). A backup that can't be deleted is a failed line in Results, but the run itself
  still succeeded: its message says so too ("…; some old backups could not be deleted"),
  with **Details**.
- **Results** (last, closed at first; a message's **Details** opens it, as does a finished
  run that has no message of its own): **Copy log**, and the last runs, with every line of
  what they did. While it holds failures not yet seen open, its header counts them
  ("Results · 1 failed").
- **Licences**: the third-party notices and where the item data comes from,
  beside the build label.

## What the app sends over the network

Only HTTPS GETs of public files, without cookies, an account or anything about you, your
accounts or your settings; never a plain-http URL. Each request carries ureq's own headers
(`Host`, `Accept: */*`, `Accept-Encoding: gzip`) and a `User-Agent` naming the app's
version and the project's public repository (no one's name), and nothing else unless said
below:

- **OSRS Wiki** (`oldschool.runescape.wiki`), when the item list isn't cached yet (or its
  file can't be read) and on Settings › Refresh item list: `GET
  /api.php?action=bucket&format=json&query=…`, a page of items at a time, the query naming
  the item infobox's fields (page name, item id, item name), the page size and the
  page's offset. `User-Agent: bankstander/<version> (OSRS settings editor;
  +https://github.com/Extreme-Hunt/bankstander)`.
- **RuneLite** (`static.runelite.net`), for an item shown whose icon isn't cached: `GET
  /cache/item/icon/<item id>.png`, the same User-Agent. An item RuneLite has no icon for
  is asked about again after a week. After a request gets no answer (offline) no icon is
  asked for half a minute, then one each half minute, whichever icons are shown; once one
  gets through the rest are asked at once. An error answer for one icon (403, 503, too
  big) holds back only that icon, for half a minute.
- **OpenRS2** (`archive.openrs2.org`), when the fonts or the game menus are built
  (Refresh, Build, Update, the first start's Build) and at the menus' weekly check: `GET
  /caches.json`, the list of caches (the weekly check adds `If-None-Match` and
  `If-Modified-Since` from the last list's answer, when it had them), and the cache's
  files, `GET /caches/runescape/<cache>/archives/<archive>/groups/<group>.dat`, the same
  User-Agent. A menus build fetches seven of these: the config index's reference table and
  its item, NPC and object groups, then for the world map's place names (about 56 KB) the
  world map index's reference table, the config index's map-element group and the world
  map's area group. If the place names can't be read the menus are built without them.
- **GitHub** (`api.github.com`), once a day while Settings › Updates › "Tell me when there
  is a new version" is on, and on Check for updates: `GET
  /repos/Extreme-Hunt/bankstander/releases/latest`, `User-Agent: Bankstander/<version>
  (+https://github.com/Extreme-Hunt/bankstander)`. Only the answer's `tag_name` is read (at most 1 MiB of it); a redirect is not followed.
- **OpenRS2** (`archive.openrs2.org`) again, only while a Highlights map is shown (leaving
  it drops the requests not yet made) or Settings › Map › Download the whole map runs, for
  the game's map data not cached yet,
  the same User-Agent, at most two requests at a time. Once per game version (about 750 KB, kept): the reference tables of the config,
  map, sprite and texture indexes (`GET /caches/runescape/<cache>/archives/255/groups/<index>.dat`)
  and the groups the map needs from them (`GET /caches/runescape/<cache>/archives/<archive>/groups/<group>.dat`:
  the ground, floor and object definitions, the textures and the map symbols). Then per
  region shown, and its neighbours (the ground blends across region edges): its map group,
  `GET /caches/runescape/archives/5/groups/<group>/versions/<version>/checksums/<crc>.dat`
  (about 4 KB each; the region's number, version and checksum, nothing else). Download
  the whole map asks for every region of the game version not on the device this way, one
  at a time (about 3,000 requests, about 12 MB, for a first download; the checksum URL is
  the one OpenRS2 asks clients fetching many groups to use), after the map's own requests,
  and stops at the first that fails for want of the network (that region asked for last
  at the next tap). A game
  update fetches again only the regions that changed. Which version is the
  newest is what the menus' weekly check last found, however long ago, with nothing asked.
  Only with no check ever made (a fresh install) does the map ask for `/caches.json`
  itself, as the weekly check does (its answer is then the weekly check's record); if that
  fails it asks again no sooner than 5 minutes later. After a failure (offline) nothing is
  asked for half a minute, then one request each half minute (even while an earlier one
  still hangs on a network that went away, as after turning mobile data off by hand);
  once one gets through the rest are asked at once. A region not in the map data is not
  asked again that run. The data is the game's, fetched by the app and kept only in its cache,
  never shipped with it.
- **Download** sends nothing from the app: it hands
  `https://github.com/Extreme-Hunt/bankstander/releases/latest` to the system (Windows
  Explorer, `xdg-open` on Linux, `open` on macOS, a browser on the phone), whose browser
  then opens the page as any other.

## Where the app finds the game

The PC client keeps one folder per account, `users/<id>/`, in its folder
`Jagex/Old School Runescape` (the letter case is not relied on). Settings › Game folder
"Auto" looks for it here, the first found is used, and only a folder holding `users/`
counts:

- **Windows**: `%LOCALAPPDATA%\Jagex\Old School Runescape` (else the profile's
  `AppData\Local`). Confirmed on a real install.
- **Linux**: the client runs under Wine, so the folder is in a Wine prefix, at
  `drive_c/users/<name>/AppData/Local/Jagex/Old School Runescape`. In order:
  `$WINEPREFIX`; Steam's Proton prefix of Old School RuneScape (app 1343370,
  `steamapps/compatdata/1343370/pfx`) in `~/.local/share/Steam`, `~/.steam/steam`,
  `~/.steam/root`, `$XDG_DATA_HOME/Steam`, the Flatpak (`~/.var/app/com.valvesoftware.Steam`)
  and Snap Steam, and every Steam library their `libraryfolders.vdf` names; `~/.wine`
  and the prefixes in it; Lutris's `~/Games` (two folders deep); Bolt's
  `~/.var/app/com.adamcake.Bolt` and `~/.local/share/bolt-launcher`. Each search looks
  into no more than 300 folders and checks no more than 300 names; a
  `libraryfolders.vdf` over 64 KB is not read; nothing on a network mount (NFS, SMB,
  sshfs, autofs and the like, from `/proc/self/mounts`), nor through a symlink that
  leads into one (links are read, not followed), is looked into, since a gone server can
  block for minutes (choose such a folder under Game folder instead). The Steam and Wine
  paths follow the usual prefix layout; Lutris and Bolt are guesses, not checked on a
  real install.
- **macOS**: not confirmed. `~/Library/Application Support/Jagex/Old School Runescape`,
  then the same under `~`, `~/Library/Caches` and `~/Library/Preferences`.

Wherever the client is, Settings › Game folder can point at it. Desktop accounts are
`pc-<id>` on every OS. The app refuses to write while the client runs: on Windows it asks
`tasklist` for `osclient.exe`; on Linux it reads `/proc` (a process named
`osclient.exe`, or running it under Wine); on macOS it lists the programs with `ps`
(`osclient`, `osclient.exe` or `Old School RuneScape` as the program, or as the program a
Wine, CrossOver or Whisky loader runs; never a mere argument, and never the app itself;
a guess until checked on a Mac). If that check fails, the app runs in a sandbox that
can't see the game (a Flatpak: `/.flatpak-info`, or `bwrap` as process 1), or `/proc`
shows no process but the app's own, the app can't tell: nothing is written to the game,
and the refusal says why ("Whether the game is running can't be told (…)"). toolbox,
distrobox and podman containers share the host's processes, so the check works there.

## Where things are kept

The sync folder (`bankstander`) holds one folder per account, `osrs_backups/<place>-<id>/`
and a hidden snapshot `current/<place>-<id>/` (see [`sync-folder.md`](../sync-folder.md)).
Both hold an account's Highlights in a `Highlights/` folder, and the snapshot records their
hashes in `synced-highlights.txt`.

**Every setting is in one file, `settings.txt` in the backups folder** (the sync folder:
`/storage/emulated/0/Documents/bankstander/` on the phone, the folder you chose on the
desktop). So the settings survive a cleared cache and a reinstall, and the phone and the
PC share the backups folder's. It is plain text, one `key=value` per line:

```
# bankstander settings: one key=value per line. A line this build doesn't read is kept as it is.
keep_backups=last 20
removed_account=u0-5555555555555555555
edit_version.entryswaps=2
phone.font=noto_sans
phone.ui_scale=150
phone.last_account=u0-5555555555555555555
pc.ui_scale=125
```

- Shared by the phone and the PC: `keep_backups` (Keep backups), `removed_account` (one
  line per removed account) and `edit_version.<file>` (the file versions you chose to
  edit with Continue).
- Each device kind's own, under `phone.` or `pc.`: the Display settings and
  `last_account` (the account the next start opens).
- A line the app doesn't read (a newer build's, a comment) is kept when it writes the
  file; a value it can't read counts as that setting's default and changes nothing else.
  The app writes the whole file at once (never half of it), a second after your last
  change, and never over a file it couldn't read or that isn't UTF-8 text (an editor's
  ANSI save): save it as UTF-8 and the next change is written.
- On the phone the file is read with the first account read, and saved, through root,
  as every other file in the backups folder: without root a change is kept only until
  the app closes. So that the first frame already has your font and interface size, the
  phone keeps a start-up copy of its own Display settings (the `phone.` ones) in
  `no_backup/settings-start.txt`, refreshed after every read and write of
  `settings.txt`. It is only read at start: `settings.txt` wins as soon as it is read,
  and the copy is never written into it.
- On the desktop, until you choose a backups folder, the settings are kept in the app's
  `settings\settings.txt` and move into the backups folder's file once you choose one.
  Choosing another backups folder later keeps your `pc.` settings and the
  `edit_version` answers: they go into the new folder's file where it lacks them.
- The `edit_version` lines are one list both devices add to: a save adds this device's
  answers to the file's and never drops the other device's.

The backups folder on the desktop is the one you choose (the app suggests none); the
app's own folder is `%LOCALAPPDATA%\bankstander\` on Windows,
`$XDG_DATA_HOME/bankstander` (else `~/.local/share/bankstander`) on Linux and
`~/Library/Application Support/bankstander` on macOS. In it:

- `cache\`: the Wiki item list (`items.json`), item icons (`item-icons/<id>.png`, and
  `<id>.none` for an item RuneLite has no icon for, kept a week), the Highlights map's
  data (`map/`: the reference tables of each game version, the groups by their checksum,
  `version.txt`, the last game version drawn and the one before, and `whole.txt`, the game
  version of the last whole-map download and the regions it couldn't read, and `read.txt`,
  the regions a whole-map download read of the game version drawn, so a later one needn't
  read them again; once a run the
  files neither of those two versions needs are deleted, then the least recently used
  past 40 MB, but never a file those two versions need (even when the one before can't be
  opened offline), nor those of a newer version refused this run (tried again next run),
  so a downloaded map stays whole (a whole map is about 12 MB, and a game update adds at most about as much again), the
  built RuneScape fonts (`fonts/`) and the game menus (`menus/`: the index and when it
  was last checked). Deleting it is safe: each is fetched or built again.
- `settings\`: the settings while no backups folder is chosen (see above).
- `drafts\`: the drafts of unsaved changes.
- `update\`: the update check's `state.txt` (when a check last worked, the newest version
  it found, and the version whose banner was closed). Kept apart from the backups
  folder, which PCs may share. Deleting it is safe: the next start checks again (if the
  setting is on) and a closed banner shows again.
- `log.txt` (see "The log" below).

On the phone the cache is the app's cache dir (`/data/user/0/dev.bankstander.app/cache`);
the drafts, `log.txt`, `settings-start.txt` (the start-up copy above) and `update/` are
in `no_backup/` of the app's data folder: never cleared with
the cache, and left out of Auto Backup and device transfer.

## The log

The app writes its log (its own lines at Info and above, the libraries' only warnings and
errors; never text you typed, account ids cut to their last 4 digits and your home folder
written `~`) to `log.txt`: on the
desktop in the app's own folder (Windows `%LOCALAPPDATA%\bankstander\log.txt`), on the phone beside the drafts
(`/data/user/0/dev.bankstander.app/no_backup/log.txt`, which Clear cache keeps). At 1 MB it becomes `log.old.txt` and
a new file starts. **Copy log** (Settings › Results) puts the log's last 200 lines on the
clipboard, so a log reaches any messenger without adb (on the phone, a clipboard that
doesn't answer in 5 seconds is a "Could not copy the log" toast). On the phone logcat still has the
lines: `adb logcat -s bankstander:*`.

Closing the window while a job runs waits for the job: the top bar says "Will close when
this finishes: <job>" and the window closes when it is done.

## Known limits

- Root is required on the phone: the game keeps these files in its private folder
  (`/data/user/<profile>/com.jagex.oldscape.android/files/`), which only the game itself
  or root can read and write. Checked on 2026-12-26 with game 243.3 on Android 17, the
  other ways in are closed: the game turns backups off (no `ALLOW_BACKUP`, so
  `adb backup` gets nothing, and Android 12+ leaves app data out of it anyway), it is not
  a debug build (no `run-as`), Shizuku and the ADB shell run as a user that can't open
  other apps' private folders, and no file picker shows internal storage. Rebuilding the
  game in debug mode or running it inside a container app would work, but both change
  Jagex's client or how it runs, which risks the accounts. The PC client needs no root.
- No screen reader on the phone: accesskit's Android adapter needs Java classes
  cargo-apk can't package, so TalkBack sees only the native text fields and the add
  dialog. The accessible names in the UI serve the desktop screen readers (Narrator,
  NVDA; Orca on Linux and VoiceOver on macOS through AccessKit too, untried).
- Linux and macOS: built, linted and tested in CI only, never run on a real Linux
  desktop or Mac (see [building.md](building.md#desktop)); the macOS game folder and process name are unconfirmed.
- No cloud backup: the backups folder is plain files, so for an off-device copy point a
  folder-sync app at `Documents/bankstander/` on the phone.
- The backups folder holds account names and bank tags, and any app with storage access
  can read and change it. A changed copy is still format- and version-checked before
  the app writes it into the game.
