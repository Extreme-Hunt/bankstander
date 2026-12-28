# Highlights: implementation plan (2026-12-28)

Spec: [`superpowers/specs/2026-12-27-highlights-design.md`](../superpowers/specs/2026-12-27-highlights-design.md),
approved by the user 2026-12-28. Mockups: the canvas "Bankstander highlights mockups".

Five phases, each a PR from its own branch to `main`, releasable alone. TDD for every
behaviour; `scripts/check.sh --strict` before each merge; egui_kittest for UI, never the GUI
or OS input; no migration code; game files written only while the game is closed.

1. Highlighted ground items (this file, detailed below).
2. A file kind can be many files (no visible change).
3. The Highlights kind travels (backup, copy, push/pull, restore, sync record, phone mkdir).
4. Viewing (the screen, map labels, the map).
5. Editing (remove, Tag all…, Mark a tile, Move; device checks before release).

Phases 2–5 get their detailed tasks when the previous phase is merged.

## Phase 1: highlighted ground items

The game keeps highlighted ground items in `preferences2.dat` as tail section kind 4: item
names, NUL-terminated, the same shape as kind 3 (hidden). `Prefs` already keeps the section
untouched (test `unknown_tail_section_kept`). Phase 1 makes it editable on the Ground items
screen, exactly as the hidden list is.

### Global constraints
- Names compare as the hidden list does today (`ground_state::hidden_as`: whatever case rule
  it applies applies to highlighted names too).
- A name is never in both lists. Highlighting a hidden name takes it off the hidden list and
  the reverse; the change list names the move.
- A section the file as read didn't have, and that is empty again, is left out of the bytes
  (as `Session::prefs_bytes` does for kind 3), so adding and removing a name is no edit.
- A new kind-4 section goes after kind 3 in the tail (the order the game wrote it in: count
  2, kind 3 then kind 4).
- Wording follows the app: the tab names "Hidden" and "Highlighted", the button
  "+ Highlight items…", change lines in the style of the hidden ones.

### Task 1.1: kind 4 in `osrs-formats`
- `crates/osrs-formats/src/prefs.rs`: `pub const HIGHLIGHTED_GROUND_ITEMS: u16 = 4;`
  `highlighted_ground_items(&self) -> &[String]` and `highlighted_ground_items_mut(&mut self)
  -> &mut Vec<String>` (adds the section, after kind 3, when missing), mirroring the kind-3 pair;
  export from `lib.rs`.
- `Prefs::merge`: kind 4 merged per name as kind 3 is (an add or remove on one side wins; both
  the same is no conflict).
- Tests: a fixture with kind 3 and 4 parses, both lists read, round-trips to the same bytes;
  `_mut` on a file without kind 4 puts the new section after kind 3; merge cases as kind 3's.

### Task 1.2: the edits in `ground_state.rs` and `session.rs`
- `ground_state.rs`: highlight and unhighlight by name and by index, the twins of hide/show,
  with the exclusivity rule; change descriptions for each, including the move between lists.
- `session.rs`: `prefs_bytes` drops an empty kind-4 section the file as read didn't have;
  the Ground items area counts and detects changes to either list; "keep my changes" merges
  kind 4 per name (where kind 3 is merged today, ~`session.rs:573`).
- Tests: the twins of the existing hidden tests (add, remove, no-edit round trip, conflict
  merge), plus exclusivity both ways.

### Task 1.3: the Ground items screen
- `crates/bankstander/src/ui/ground.rs`: underline tabs (`widgets::nav::underline_tabs_named`)
  "Hidden · N" and "Highlighted · N"; the highlighted tab has the hidden tab's search, rows
  with item icons, ✕ and the hold menu's Remove, the count line and the bottom button
  "+ Highlight items…" opening the same add picker (`AddDialog`, native on the phone) with ✓ on
  names already highlighted. One muted line under the list: a name can be hidden or
  highlighted, not both.
- Tests (kittest): switching tabs; highlight through the picker; ✕ and hold-menu Remove;
  highlighting a hidden name moves it and the change sheet says so; the wording sweep and
  layout tests cover the new tab on phone and desktop widths.
- Docs: `docs/manual.md` (Ground items), `docs/device-checklist.md` (one step: highlight an
  item, Save, open the game, see it highlighted).

## Phase 2: a file kind can be many files

No visible change. Every existing test stays green with its assertions unchanged (only the
types it builds may change); old backups, sync records and drafts read exactly as before;
no migration code.

### Design
- A new `Kind` (crates/osrs-sync/src/kind.rs) is used only by the code that carries files
  (backup, copy, push/pull, restore, status, retention). `FileKind` and everything keyed by
  it in the session, drafts, versions and damage checks stay as they are; Phase 3 adds
  `Kind::Highlights` without touching `session.rs`.
- `enum Kind { File(FileKind) }`, `Kind::ALL: &[Kind]` (a slice), `shape() -> Shape`
  (`One(name)` or `Folder { dir, accepts }`), `single() -> Option<FileKind>`,
  `finds_account()` (One only), `owning(&RelName) -> Option<Kind>`, `order()`.
- `RelName`: a file relative to an account folder or a set, at most two parts, each
  `[A-Za-z0-9._ -]+` with no leading '.', never "..". So `.complete`, `.origin-*` and temp
  folders can never be read as a kind's file.
- `FileSet = BTreeMap<RelName, Vec<u8>>` (empty: the kind has no files). `names_in`
  (a missing folder is empty, a folder that can't be listed is an error), `read_set`,
  `stat_sets`. Tests run the folder paths with a made-up `Shape::Folder`, never a test-only
  variant.

### Task 2.1: the kind model and discovery
`kind.rs` with the API above; `layout.rs` `current_rel`; `accounts.rs` discovery and
`accounts_with_copies` through `Kind::ALL` filtered by `finds_account` (no position-based
chunks); `pc_client.rs:360`. Tests: RelName rejects `..`, absolute, `.complete`, three parts;
accepts the three game names and `Tst/50_50_thl.json`; `names_in` for One present and
missing, Folder filtered, missing folder empty, unreadable folder an error; `read_set` equals
the fs read; a folder-shaped kind alone doesn't make an account.

### Task 2.2: the sync record keyed by name
`synced.rs`: `Record = HashMap<RelName, Synced>`; a `RecordFile { name, accepts }` with
`SYNCED` accepting only the three names (Phase 3 adds `SYNCED_HIGHLIGHTS`);
`read/read_strict/write/parse/format` take it. `ops.rs` `record_synced` and `CopyEdits`
copies as `(RelName, PathBuf)`. Tests: today's `synced.txt` text parses identically and
formats byte for byte (order by `Kind::order`, then name); an unknown name (`other.dat`,
`Tst/x.json`) still marks the record damaged; a damaged record is moved aside unchanged.

### Task 2.3: backup sets of named files
`backup.rs`, `retention.rs`, `delete.rs`, `restore.rs::check_set`; `fs.rs`/`rootfs.rs`
`list_set_tree(dir, sub)` (a third level only for named subfolders, one root command on the
phone, refuses links). `BackupFile { kind, name: RelName, path, size }`;
`BackupSet { files: Vec<BackupFile>, recorded: Vec<Kind> }`; `back_up` takes
`&[(RelName, &[u8])]`; `take_snapshot` compares sets as name maps, not by position;
`write_set` creates the subfolders a name needs inside the temp folder;
`parse_backup_path -> Option<(Kind, RelName, DateTime, u32)>`. Tests: a golden listing of an
old backup tree (rounds `_2`, `.complete`, `.origin-*`, an unparsable origin, a stray file, an
old flat backup file, a non-set folder, a leftover temp folder) is exactly as before; same-set
check independent of order; a synthetic folder-shaped set written, listed, parsed; a failure on
a nested file leaves no set and no temp folder; retention keeps the newest set per kind; the
set check refuses a name twice and a foreign path; `own_folder` unchanged for flat sets.

### Task 2.4: the operations on Kind
`ops.rs` (`status_for`, `pull_one`, `read_copies`, `push_data`, `push_to`, `copy_conflicts`,
`target_conflicts`, `write_to_game`, `back_up_now`), `restore.rs`, `report.rs`, `versions.rs`.
`push`, `push_pc`, `copy_conflicts`, `restore_kinds_to_game` take `&[Kind]`;
`StatusRow { kind: Kind, info: Result<Vec<(RelName, FileInfo)>, String> }` (empty = missing);
`End::Game` keeps the whole `RelName`; damage and versions through `Kind::single()`; One kinds
with no source file are skipped as today. Tests: every existing ops/restore/report test with
types only changed; status rows one per kind in the same order; push, pull and restore report
texts byte for byte; an old set restores only the kinds it holds.

### Task 2.5: the app at the carrying boundary
`controller/{ops,prompts,poll,mod,jobs,report,versions}.rs`, `ui/accounts/{mod,dialogs}.rs`,
`app.rs`; `session.rs` and `drafts.rs` unchanged. `CopyDialog.files: Vec<(Kind, bool)>`,
`copy_words(Kind)`, `SyncOp::Copy { kinds: Vec<Kind> }`, `Restore { only: Vec<Kind> }`,
`game_files_now -> Vec<(Kind, FileSet)>`, `written_kinds` through `Kind::owning`, session
reloads through `Kind::single`. Tests: every kittest unchanged; the Copy dialog still has the
same three ticks; written kinds found by name.

### Left for Phase 3 (found while mapping)
- A missing `Highlights/` on the phone: a new `Fs::create_game_dir` (owner from the parent,
  `restorecon`, else `chcon`, no links); never plain `create_dir_all` under `/data/`.
- Removing a game file inside a set (exact restore, copy): a separate `remove_game_file`
  guarded like writes; `remove_file` stays backups-only.
- An older version keeps a backup set with a subfolder (`own_folder`), which is safe: don't
  change that.
- Drafts reject unknown names, so editing Highlights (Phase 4/5) needs a new draft key line
  or MAGIC 3.
- `read_set` reads one file per root command: add `Fs::read_many` (default per file, `RootFs`
  one command) before a Folder kind ships.
- `stat_sets` adds one listing per folder set: batch it (or use 2.3's `list_set_tree`).
- Refuse a set holding two names equal ignoring case (they become one file on Windows).
- Two record files (from the Task 2.2 review): `CopyEdits::of`, `target_conflicts` and
  `record_synced` read and write only `SYNCED` today. With `SYNCED_HIGHLIGHTS` they must merge
  both records (keys are already `RelName`), or an edited Highlights copy is taken as the app's
  own and overwritten unbacked; `record_synced` splits by record file, one failing must not skip
  the other, an empty part creates no file. Add a test where kind order and name order disagree.
- Nothing writes an empty kind folder yet (`back_up`/`take_snapshot` take files, not "this kind
  has none"): decide what an empty `Highlights/` means for backup and restore (a set recording
  the kind empty, so a restore removes the game's highlight files, or no record at all).
- `take_snapshot`'s same-as-the-newest-set check compares files only and ignores `recorded`: a
  newest set with an empty kind folder and one without compare equal.
- On the phone a named subfolder root can't read lists as empty (`list_set_tree` matches names
  by pattern), so its set records the kind as complete and empty: refuse to restore a kind from
  such a set, or add a readability check to the script, before a Folder kind ships.
- Whole folder kinds in every backup caller (from the Task 2.3 re-review): `back_up` records a
  folder kind as complete, so each caller must pass all of its files. `take_snapshot` does;
  `CopyEdits::ready` (ops.rs) passes only the edited copies and must pass the whole Highlights
  set when any of its files is edited, or an exact restore from that set removes the others.
  Also correct the `list_set_tree` doc (fs.rs): a set with nothing else readable isn't listed,
  and a prune still removes the set's other files (only the unreadable folder stays).
- Operations on a folder kind (from Task 2.4): the per-file paths are in place (`names_of`
  lists a folder kind's files in the game or copy folder, a listing that fails is a failed
  line or stops the target), but damage and version checks skip a file of no game file kind
  (`Kind::single` is None), and `Conflict`/`Unchecked` still name a `FileKind`, so
  `target_conflicts` skips such files (the record holds none of them yet either): give them a
  name before Highlights is pushed. `copy_conflicts` takes a folder kind's names from the
  source's copy, not its game folder (which the pull before the push refreshes the copy from):
  compare by the game folder's names. A push writes the copy's files but never removes a game
  file the copy lacks (see `remove_game_file` above). A pull's line for a file in a folder
  names the folder (`current/<key>/Highlights/`).
- The app on a folder kind (from Task 2.5): the Restore dialog ticks files but restores
  kinds, so ticking some of a folder kind's files restores all of them: tick a folder kind
  as one, or restore by name. `written_kinds` finds a kind by the written file's whole name
  for the game folder, but `End::Copy`/`End::File` name only the last part and
  `wrote_line_to` takes only files directly in an opened folder, so a folder kind's files
  saved to an opened folder are found by neither. The Backups list's row height counts one
  line per kind, not per file. The copy confirm lists a folder kind as its folder
  (`Highlights/`) and `copy_words` needs its words. `game_files_now` reads a folder kind
  through `read_set` (one root command per file: `Fs::read_many` above).
- Restore point (Phase 2 final review): `on_save_backup_listed` (controller/poll.rs ~519-533)
  narrows a set's files but keeps the whole set's `recorded`, and `game_backups` (jobs.rs ~456)
  picks backups by written file names; rebuild `recorded` from the kept files (a folder kind
  only if all its files are kept) or carry a written folder kind whole — ideally `BackupSet`
  derives `recorded` through a constructor instead of a public field.
- A pull never removes copy files the game no longer has (`pull_one` takes names from the game
  only); a pull of a folder kind mirrors the game exactly, backing up edited copies first
  through `CopyEdits` with the whole kind, or stale highlights come back through
  copy-from-copy and pushes.
- `record_synced` only adds lines; when a folder kind is synced, replace that kind's lines as a
  whole, or stale hashes give false or missing conflict prompts.
- Same-state checks ignore `recorded`: `collapse_same_state`/`same_as_now` (prompts.rs) compare
  files only and `grouped_in` (backup.rs ~610) drops a set that records an empty kind folder but
  holds no files; compare `(recorded, files)` and keep such sets — part of the
  empty-kind-folder decision.
- `write_target`'s (ops.rs ~258) "gone from the game; log in with it once first" is wrong for a
  missing `Highlights/`; reword alongside `create_game_dir`.
