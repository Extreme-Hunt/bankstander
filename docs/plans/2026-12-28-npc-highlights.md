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

## Phase 3: the Highlights kind travels

Design from the architect's read of the code at 7f4fcbb; the calls below are mine (the
builder's), not the user's, and the user can overturn any of them.

### Decisions
- **Carried files:** in `Highlights/`, any valid `RelName` ending `.json`, `.hl`, `.thl`, `.lhl`
  or `.ohl`. Other files there (a `.bak`, `desktop.ini`, the app's `.osrs-tmp.<pid>` write temp)
  are never carried and never removed.
- **Case:** two names equal ignoring case are an `InvalidData` error from one place
  (`kind::folder_names`), so status, pull, push and restore all refuse alike.
- **Empty folder:** missing and empty both mean "no highlights". Every new set records the kind
  (`take_snapshot` writes an empty `Highlights/` when there are none). A set without the
  subfolder (made before this change) means "not backed up": restoring it leaves the game's
  highlights alone. A set holding no files is listed only with its `.complete` mark.
- **Pull mirrors the game exactly** (removing copy files the game lacks; always makes
  `current/<key>/Highlights/`), all or nothing: any unreadable, unlistable or damaged file
  leaves the copy's Highlights as they were. Edited copy files are backed up first, the whole
  kind as one set.
- **Push and Copy mirror** (removing target game files the source lacks) after the existing
  account snapshot, but only when the source copy has at least one file. A source with no files
  or no `Highlights/` folder (pulled by an older version) skips the kind; the target keeps its
  own. (So one Copy from an alt without highlights can't wipe the main's.)
- **Restore is exact**, "none" included: snapshot, write, remove the game files the set lacks,
  mirror the copy. Kinds restored come from `set.recorded`.
- **Canonical hash:** only `groups_hl.json` and `*_thl.json` that parse as an object of string
  arrays: keys sorted, each array sorted (duplicates kept), compact output, sorted explicitly
  (not relying on serde_json's map order). Everything else hashes as raw bytes; the three game
  files keep `content_hash`. Canonical equality in sync hashes, "Unchanged", conflict checks and
  backup dedupe.
- **Damage:** an understood file that is empty or not valid JSON "looks damaged" (mid-write if
  the game runs); unknown files never are.
- **Older versions:** they restore only the three files from new sets, keep a set with a folder
  on Delete…, and on prune fail once on the set folder leaving `Highlights/` behind (a correct
  backup the new version lists and prunes). `synced.txt` never gains a Highlights line. Release
  notes: run the same version on both devices.

### Task 3.1: filesystem primitives (no behaviour change)
`fs.rs`, `rootfs.rs`, `cache.rs`, `kind.rs`. New `Fs` methods: `create_game_dir(&Path)` (parent
must be a real folder; an existing real folder is fine; a file or link is an error; phone: owner
and mode from the parent, `restorecon`, else `chcon` to the parent's context, the folder removed
again if anything after `mkdir` fails; never `create_dir_all`); `remove_game_files(&[PathBuf]) ->
Vec<io::Result<()>>` (plain files only, links refused; phone one command per chunk; desktop
default `Unsupported`); `read_many(&[PathBuf]) -> Vec<io::Result<Vec<u8>>>` (`NotFound` only when
surely missing; phone one command, size-prefixed end-marked records); `list_entries_many`.
`list_set_tree` marks an unreadable named subfolder (an error, not empty); `read_set` uses
`read_many`, `stat_sets` uses `list_entries_many`; fix the `list_set_tree` doc. Tests:
`create_game_dir_takes_parents_owner_and_label`, `sh_create_game_dir_behaves`,
`remove_game_files_refuses_links_and_folders`, `read_many_is_one_command`,
`sh_read_many_behaves`, `read_set_and_stat_sets_batch`, `sh_set_tree_unreadable_subfolder_is_an_error`.

### Task 3.2: the kind, its hash and its sync record
`kind.rs`, `synced.rs`, `ops.rs` (record and `CopyEdits` only), `lib.rs`. `Kind::Highlights` (not
yet in `Kind::ALL`; `Folder { dir: "Highlights", accepts }`, `single()` None, `finds_account()`
false), `Kind::shown()` ("Highlights/"), `sync_hash(rel, data)`, `same_content(rel, a, b)`,
`highlights_damage`, `SYNCED_HIGHLIGHTS` (`synced-highlights.txt`), `record_file_for(rel)`,
`read_merged(fs, l, a)`; `record_synced(.., done, whole: &[Kind], rep)` split per record file (one
failing doesn't skip the other; an empty part makes no file; a whole-synced kind's lines
replaced); `CopyEdits` one record per record file and backs up a folder kind whole;
`Conflict.kind`/`Unchecked.kind` become `Kind`; the case check. Tests:
`canonical_hash_ignores_order_and_whitespace` (golden hex), `unknown_highlight_file_hashed_as_bytes`,
`highlights_name_rules`, `names_equal_ignoring_case_are_an_error`,
`records_merge_when_kind_and_name_order_disagree`, `one_record_failing_keeps_the_other`,
`whole_kind_lines_replaced`, `empty_part_writes_no_file`, `synced_txt_never_gets_a_highlights_line`,
`edited_highlights_copy_backs_up_whole_kind`.

### Task 3.3: backup sets with an empty folder
`backup.rs`, `retention.rs`, `delete.rs`, `restore.rs` (`check_set`). `write_set(.., files,
empty: &[&str], ..)`; `take_snapshot` records empty folder kinds; sameness compares `(recorded,
files)` through `same_content`; `grouped_in` keeps a no-file set only with `.complete`;
`BackupSet::with_files(&self, Vec<BackupFile>)` rebuilds `recorded` (a folder kind only if all its
files are kept and there is at least one); `check_set` accepts files or `recorded`. Tests:
`snapshot_records_no_highlights_as_empty_folder`, `old_set_without_folder_is_not_recorded`,
`newest_set_without_kind_is_not_same`, `reordered_highlights_make_no_new_set`,
`narrowed_set_drops_partial_or_empty_folder_kind`, `older_catalog_prune_never_deletes_highlights`,
`older_catalog_delete_keeps_set`, `half_pruned_leftover_without_complete_mark_not_listed_when_empty`.

### Task 3.4: operations that mirror, then the switch
`ops.rs`, `restore.rs`, `report.rs`, `kind.rs` (Highlights joins `Kind::ALL`, last).
`remove_kind_files(fs, base, names, before, rep) -> bool` (folder-kind names only, only after
`before.ready`); `write_to_game(.., files, exact: &[Kind], ..)`; pull, push and Copy mirror per the
decisions; `write_target` makes a missing `Highlights/` (`create_game_dir` in the game after the
backup, `create_dir_all` for copies; "{key}: Highlights/ could not be made: why"; "log in once
first" only for a missing account folder); `copy_conflicts` takes a folder kind's names from the
source's game folder; `target_conflicts` compares whole sets; Restore re-lists the set's
`Highlights/` before restoring and refuses on any mismatch; `Subject::Removed`; pull lines name the
file. Data-safety tests: `never_removes_a_game_file_without_a_backup` (every removed path is in the
snapshot with equal bytes, the set renamed into place before any removal),
`unlistable_game_folder_never_reads_as_empty` (push, restore, pull), `unlistable_set_folder_refuses_restore`,
`game_running_refuses_push_and_restore_with_highlights`, `damaged_highlight_skips_whole_kind_on_pull`.
Behaviour: `restore_puts_highlights_back_exactly`, `restore_of_empty_record_removes_all`,
`pre_change_set_leaves_highlights_alone`, `copy_replaces_target_set_after_backup`,
`copy_from_source_without_highlights_skips`, `copy_from_copy_without_folder_skips_with_line`,
`missing_highlights_folder_is_created`, `reordered_game_file_is_unchanged`,
`golden_reports_unchanged_without_highlights` (Phase 2's golden texts byte for byte). Existing
assertions may change only where they pin a new set's exact contents (gaining the empty
`Highlights/`), each listed in the report.
Required data safety (from the Task 3.1 review): a missing `su` makes `list_entries`,
`list_entries_deep`, `list_set_tree` and `remove_in_chunks` (rootfs.rs) return the spawn error's
NotFound; map spawn errors through `not_run` in those so a phone folder never reads as empty and a
removal never reads as already gone, and cover it in `unlistable_game_folder_never_reads_as_empty`
with a stand-in Fs whose listing returns a spawn NotFound.

Also required in 3.4 (from the Task 3.2 reviews): every mirror names the copy files it removed
in `record_synced`'s `gone` (pull, restore, push to the same account), with an end-to-end Copy and
pull test of it; an end-to-end test that an edited Highlights copy is backed up whole before a pull
overwrites or removes it; update the two `kinds_are_the_three_files_in_order` assertions when
Highlights joins `Kind::ALL`; pass each Highlights file's name to the damage check
(`kind_damage` takes only a Kind today) so `highlights_damage` is wired.

In the same commit as Highlights joins `Kind::ALL` or before it (from the Task 3.3 review):
`on_save_backup_listed` (controller/poll.rs) uses `BackupSet::with_files`, with
`restore_point_never_removes_highlights` moved here from 3.5; the Restore re-list of
`Highlights/` uses the files' own set folder (a restore point's files may sit in another set);
Delete… removes a folder kind's files in a second batch, as the prune does, so a failure part way
never leaves a set claiming Highlights with only part of it.

### Task 3.5: the app
`controller/{prompts,ops,poll,jobs}.rs`, `ui/accounts/{mod,dialogs}.rs`. `copy_words(Highlights)` =
"Highlights" and a confirm line that it replaces the target's; `RestoreDialog.ticks: Vec<(Kind,
String, bool)>`, one tick per kind ("Highlights (3 files)", "Highlights (none)"), replacing the
Restore dialog's per-file ticks; Backups rows one line per kind, rows sized by kind, not files
(3.4 keeps the row height on the game files); `same_as_now`/`collapse_same_state` compare `(recorded, files)` via `same_content`;
(`on_save_backup_listed` using `with_files` moved to 3.4); `game_files_now` via `read_many`; the card says
"Highlights unreadable" on an error row (a missing Highlights is never mentioned). Kittests:
`copy_dialog_has_four_ticks`, `restore_dialog_ticks_highlights_as_one`,
`backups_row_lists_highlights_once`, (`restore_point_never_removes_highlights` moved to 3.4),
`same_state_sets_differ_by_recorded`, the wording sweep, layout at 360 dp. Restoring
"Highlights (none)" can't go through `with_files` (it drops an empty kind by design): the Restore
dialog keeps the ticked kinds itself. 3.4 leaves the app on the three game files where 3.5 adds
Highlights (remove each `single().is_some()` filter): `every_file` and `open_copy` (the Copy
ticks), the Backups row height, `game_files_now`. Until then an app Copy may fail on a damaged or
unreadable Highlights it doesn't carry (accepted).

### Task 3.6: docs
`docs/manual.md` (what's carried: the extensions, mirroring, "none" vs not backed up, Copy
skipping a source with none); `docs/device-checklist.md` (the checks below); the release note
(same version on both devices).

### Deferred
- The draft format (draft key line or MAGIC 3) to Phases 4–5: nothing edits Highlights yet.
- `written_kinds` for a folder opened in the app, to Phase 5: only Save writes there, and Save
  writes no Highlights until then.

### Review focus
1. A source copy with no `Highlights/` (older version) or no files: skip, never wipe the target.
2. A restore point narrowed from a snapshot keeping Highlights in `recorded` with no files.
3. A phone `Highlights/` root can list but not read: an error, never "none".
4. A game file reordered or rewritten on close: unchanged everywhere.
5. A new phone `Highlights/` without the game's owner, mode and label: the game can't write.

### Device checks before release
- PC: Copy main to an alt without `Highlights/` (game closed), see the tags and markers in the
  game (the game reads a `_thl.json` it didn't write); close the game, no change reported, a
  second Copy "Unchanged"; restore an older backup lacking a region file, the marker is gone;
  Copy and Restore refused while the client runs.
- Phone: Copy to an account without `Highlights/`, `ls -lnZ` shows the folder's uid, gid, mode
  and context as `users/<id>`; tag an NPC in the game and close, the file updates; exact Restore
  removes a file and the game drops the marker; pull on the phone then push from the desktop;
  with an older version on the other device, prune Backups (one failure line, no lost files);
  time a status refresh with four accounts that have Highlights.

## Phase 4: viewing

Design from the architect's read of the code at d5469bc; calls are mine (the builder's).

### Decisions
- **Read path:** `Workspace.highlights: Arc<HighlightsRead>` filled by `read_set(fs, &Kind::Highlights.shape(), dir)` in `Workspace::load`; `Session` and drafts untouched (the draft format bump stays in Phase 5). Re-read on the coming-back disk check, the save check, and always in `OpenAtStart::after` (even with session edits); `wrote_line_to` counts files under `<dir>/Highlights/`.
- **Place names:** the game cache's world-map labels, stored in `MenuIndex` as `#[serde(default)] labels: Option<Vec<MapLabel>>` (no FORMAT bump: an older app ignores it, an older index reads as "labels not built"). Fallback name: "Around 3232, 3232" (the region's centre in world tiles), never a region number. Source decided by the Task 4.0 spike.
- **Map pictures:** `osrs_items::fetch_map_tile` (same agent and User-Agent as icons, 1 MiB cap, 404 = no picture), cached at `<cache>/map-tiles/2/<floor>_<rx>_<ry>.png` with a `.none` mark rechecked after a week; pruned to 40 MB by mtime once a run. Never bundled or committed.
- **Rendering:** one texture per region and floor, 4–48 points per tile, opening at 18; linear filtering; grid lines from 16 pt/tile; decoding on 2 workers; only 256×256 accepted (from the header); at most 24 textures (LRU); a tile no frame wanted for 2 frames dropped unloaded; markers drawn only for regions in view.
- **Desktop:** at ≥840 pt (not Compact) the Tile markers list (360–420 pt) and the map side by side, as Bank and its inspector; picking a row centres the map. Narrower: the map is its own page with `widgets::back_button`.
- **Phase 4 wording:** empty states can't mention Phase 5's buttons ("No tiles marked yet."); viewing one marker opens on its floor; "N here" without labels counts the position group.

### Task 4.0: spike (time-boxed, nothing merged)
Find where world-map labels live and what they cost. Belief to check: label texts are world-map elements (config group 35), objects carry a map-element id at object opcode 82 (`objdef.rs` skips it), positions are decorations in index 18 (unencrypted). Measure the newest cache's index 18 (groups, bytes, naming). Go if ≤ about 60 requests and 8 MB; else Phase 4 ships with the fallback names and Task 4.6 moves out.

### Task 4.1: the parsed model
`crates/osrs-formats/src/highlights.rs`: `TagAll { key, line, name, options }`, `TileMarker { key, line, plane, x, y }`, `KeptWhy { Unknown, Unparsable(String), TooLarge, OtherLines(usize) }`, `Kept { file, why }`, `Highlights { tags, markers, kept }` with `Highlights::from_files(files)`; `region_of(file)`, `floor_name(plane)` ("Ground", "Floor 1"), `options_line(options)` ("Talk-to · Bank · Collect" / "no menu options"). Tests: `groups_line_keeps_empty_slots`, `two_bankers_are_two_entries`, `other_keys_and_kinds_kept_not_shown`, `tile_world_position` (`50_50_thl.json` `1,3,5` → 3203, 3205, plane 1), `bad_tile_line_counted`, `unparsable_known_file_kept_with_reason`, `unknown_file_listed`, `region_of_rejects_bak_and_garbage`, `oversized_file_too_large` (>1 MiB kept unparsed).

### Task 4.2: the read path
`session.rs`, `controller/{save,jobs,poll}.rs`: `HighlightsRead { Read(Highlights), Unreadable(String) }` (a missing folder is `Read(empty)`), `read_highlights(fs, l, source)`, `Workspace::new(session, layout, copy_at)` (test sites move to it), `Reread` carries highlights. Tests: `workspace_reads_highlights_beside_files`, `missing_folder_reads_empty`, `unlistable_folder_is_unreadable_never_empty`, `return_check_refreshes_highlights`, `copy_into_edited_open_copy_refreshes_highlights_keeps_edits`, `wrote_line_to_sees_highlights_in_copy`, `drafts_unchanged_by_highlights`.

### Task 4.3: the screen and its lists
`app.rs`, `ui/highlights.rs`, `highlights_state.rs`: `Screen::Highlights` after Ground items in `ALL` and `NAV` (Ctrl+5; Settings Ctrl+,), in `edits()` (no-account placeholder); no read-only strip; Back and Ctrl+F wired. `HighlightsView`, `Place { name, markers }`, `group_markers(markers, labels)` cached per (highlights, labels present on entry) so labels arriving mid-visit never regroup. Underline tabs "NPC highlights · N" / "Tile markers · N"; rows virtualised (`show_rows`), a `removable` flag false in Phase 4; the bottom panel reserved for Phase 5; the muted line "Highlighted ground items are on Ground items." Kittests: `ctrl5_and_six_cell_nav_open_highlights`, `npc_rows_show_options_line`, `ground_items_line_under_npc_list`, `markers_grouped_by_place_with_counts`, `no_labels_groups_by_position_and_says_build`, `labels_arriving_mid_visit_dont_regroup`, `empty_states_both_tabs`, `search_no_match_keeps_text`, `unreadable_highlights_says_why`, `kept_files_listed_muted`, `no_account_placeholder`, `nav_fits_327_360_412pt`, `desktop_top_bar_six_tabs_one_row`, `five_thousand_markers_within_frame_budget`, the wording sweep.

### Task 4.4: fetching and caching map pictures
`osrs-items/src/lib.rs` (`map_tile_url`, `fetch_map_tile`), `bankstander/src/map_tiles.rs` (`TileKey`, `Fetch`, `TileState { Ready, Loading, NoPicture, Offline }`, `MapTiles::new/get/busy`), `docs/manual.md` (network section: `raw.githubusercontent.com` `GET /mejrs/layers_osrs/master/mapsquares/-1/2/<floor>_<rx>_<ry>.png`, same User-Agent, no-picture rechecked after a week). Tests use a fake `Fetch`, never the network: `url_names_only_floor_and_region`, `cached_png_loads_without_fetch`, `fetched_png_cached_bad_png_not`, `not_found_marks_none_rechecked_after_week`, `offline_is_offline_not_nopicture`, `texture_cap_evicts_least_recent`, `unwanted_tile_dropped_unloaded`, `non_256_image_refused_from_header`, `prune_keeps_newest_under_cap`, `decoder_panic_fails_one_tile`.

### Task 4.5: the map widget, the map page, side by side
`ui/map.rs`, `ui/highlights.rs`, `ui/layout.rs`: `MapView { centre, plane, ppt }`, `Tile`, `MapMarks`, `MapOut { hovered, tapped }` (tapped is Phase 5's hook), `map(..)`, `floors(ui, plane, counts)` (radios "Ground, 2 here"), `to_screen`/`to_world`, `Size::map_beside`. North up; wheel or pinch zooms about the pointer, drag pans, ± buttons 44 pt; markers on the floor filled cyan, other floors dashed, selected outlined gold; strips for offline ("Map pictures can't be fetched (offline): your markers on a grid."), no picture, and "Loading map…"; title = place, below "2934, 3282 · Ground". Tests: `world_screen_round_trip_north_up`, `tile_under_pointer`, `zoom_keeps_point_under_cursor`, `zoom_clamped`; kittests `tap_marker_opens_map_on_it`, `back_and_escape_close_map_page`, `desktop_row_centres_map`, `wheel_zooms_drag_pans_hover_shows_position`, `offline_strip_over_grid`, `no_picture_strip`, `loading_while_pending`, `floor_switch_counts`; review PNGs.

### Task 4.0 result: GO
Measured on the newest cache (OpenRS2 cache 2807, build 243) with `osrs-js5`: labels add 3 requests and about 56 KB compressed to a menus build (today 5 requests), about 50 KB to `menus.json`; the first-start "about 3 MB" and the Settings line stay. Names: config (index 2) group 35, opcodes 1 sprite (big smart), 3 name (string, `<br>` a line break), 4 colour (u24), 6 text size (u8: 0 small, 1 medium, 2 large), 7, 8 (u8), 10–14 menu text, 17 (string), 19 category (u16); 1266 elements, 883 named. Positions: index 19 group 1 (one file per map area, 52): u16 count + 11-byte map-square records, u16 count + 15-byte zone records, u16 icon count + per icon element id (nullable large smart), packed i32 (plane = c>>28, x = (c>>14)&0x3fff, y = c&0x3fff), u8 members. A label is an icon whose element has a name (1060; planes 0/1/2; underground at y > 9000). Index 18 (2.1 MB) and object opcode 82 are not needed. Groups are known by id only (unnamed reference tables): a build checks the shape (group 1 has as many files as group 0; each file parses to its end) and falls back to "no labels", never failing the build; an unknown opcode drops that one element.

### Task 4.6: labels
`osrs-menus` (new `areadef.rs` for config 35, new `worldmap.rs` for index 19 group 1; the build fetches index 19's reference table, config group 35, index 19 group 1), `bankstander/src/{menus,highlights_state}.rs`: `MapLabel { name, x, y, plane, size }` (`<br>` → space), `MenuIndex::labels()`, `LabelIndex::new/nearest(x, y, plane)` (within 48 tiles, sizes 0–1 only, the marker's floor preferred, else any floor; region buckets; ties by name). Tests with synthesised data: `area_names_decoded`, `compositemap_icons_decoded`, `unnamed_icons_skipped`, `structure_mismatch_gives_no_labels`, `unknown_opcode_drops_one_element`, `index_without_labels_loads_none`, `unknown_field_ignored_by_parse`, `nearest_within_radius_else_none`, `nearest_prefers_same_floor`, `large_labels_never_names`, `nearest_tie_breaks_by_name`. The network fetch is mocked in tests.

### Review focus
1. Never stale or "none" by mistake: an unlistable folder shows "can't be read"; a Copy or pull into an open edited copy refreshes the view.
2. Phone at 360 dp and 110% (327 pt): six nav cells; the desktop top bar one row with six tabs.
3. Offline vs no picture vs loading never confused; nothing blocks a frame.
4. 5,000 markers across 300 files within frame and texture caps; unparsable or oversized files kept and listed.
5. Labels missing or an older index: markers by position, never regrouped mid-visit, no region numbers anywhere.

### Device checks before release
- PC: mark tiles in the game, close it, back in the app the list updates; side by side, wheel zoom, drag, Escape; offline strip; Ctrl+5; `<cache>/map-tiles` under 40 MB after a long browse.
- Phone: six-cell nav at 360 dp and 110%; pinch and pan; the Highlights read is one root command (time 200 region files); memory steady after panning 30 regions; airplane mode strip; an unreadable `Highlights/` shows the error.

## Phase 5: editing

Design from the architect's read of the code at 396e0fe; calls are mine (the builder's).

### Decisions
- **Edits live in `Session`.** `Workspace.highlights` goes; the session holds the Highlights files as read, their parse, and the edits as a set of line operations (add/remove a line in a file). The view is the read with the edits applied, computed once per revision (the same `Arc` within a revision). One undo stack, one changes count, one unsaved guard, one Save, one Discard. "Keep my changes" re-applies the operations to the game's new read. `dirty()` becomes `Vec<Kind>` so the compiler lists every check; new areas "NPC highlights" and "Tile markers".
- **Drafts:** format 3 (`bankstander draft 3`) only when a draft holds Highlights edits, with key lines `hl-add ["<file>","<line>"]` / `hl-remove …`; drafts without them stay format 2 byte for byte. An older build moves a format-3 draft aside once as `.damaged` and never applies part of it. No migration code.
- **The write:** only touched files; key order kept, edits made in the `"6"` array in place, new lines appended, other values and a BOM kept; no sorting (the hash ignores order). Files the app can't read (unknown, unparsable, over 1 MiB) are never edited: an edit into one is refused with a message. An emptied file is written as `{"6":[]}` (what the game does with it is a device check); a file created and emptied within the session is never written. Game closed, snapshot first, `record_synced` writes `synced-highlights.txt`. An opened-folder save backs up the folder's whole Highlights set and creates `Highlights/` (`create_game_dir` where the game rules apply).
- **Tag all…:** a new `#[serde(default)] npc_tags` in the menus index from the NPC definitions already downloaded (no extra request): the name as the game shows it ("Goblin (level-5)", no suffix at level 0; combat level from opcode 95) and the 5 cache option slots in order, "Hidden"/blank as empty slots, padded to 10. An older index offers none and says "Refresh menus"; no menus says "Build them in Settings"; no typing a name by hand (a line that doesn't match the game's highlights nothing). Already tagged (✓) = same name and the same 10 padded slots; tapping a ✓ row does nothing.
- **Mark a tile:** a tap picks a tile; the bar's "Mark <x>, <y>" commits it on the floor shown; the page stays open, Done closes it. A tile already marked on that floor (by position) disables the button; tapping never removes; no limit. Place search over the Phase 4 labels centres the map and switches floor. Opens where the user last looked (device setting `map_at`, saved when the page closes), else the last marker made this run, else Lumbridge (3222, 3218, Ground).
- **Move and Remove:** Move is its own state, one undo step and one change; moving onto a marked tile or the same tile is disabled; Back/Escape cancels the move first. Remove by ✕, the hold menu or the map page's Remove, one at a time; undo toast `Removed "Banker"` / `Removed tile 2934, 3282`. The selected marker is tracked by its key; row ids hashed from the key.
- **Bottom bar:** "+ Tag all…" on the NPC tab, "+ Mark a tile…" on the markers tab (the Ground items `action_button` panel). Phone: Mark a tile is a page; desktop side by side: the map pane switches to mark mode in place.
- **Copy, Restore, pull:** the existing rules. Copy names unsaved Highlights changes and offers "Save and copy"; Restore with Highlights ticked offers "Save first" or "Discard and restore"; a pull or copy into the open source rebases the edits quietly; a file now unreadable keeps the old base and Save offers only "Use the game's" or Cancel.
- **Spec changes:** "opens at the newest marker" becomes the last marker made this run (markers carry no time); a tap only picks (the UI review's rule, not the earlier "tap marks or unmarks").

### Task 5.1: edit primitives (pure)
`crates/osrs-formats/src/highlights.rs`: `TAG_SLOTS = 10`, `LineEdit { file, line }` (Ord, Hash), `tag_line(name, options) -> Option<String>` (None for an empty name, `|` or control characters, more than 10 slots), `tile_edit(x, y, plane) -> Option<LineEdit>`, `same_tag(t, name, options) -> bool`, `EditRefused { NotEditable { file, why } }`, `apply_edits(files, add, remove) -> Result<BTreeMap<String, Vec<u8>>, EditRefused>` (only the files that change). Tests: `apply_keeps_other_keys_entries_and_order`, `apply_removes_every_copy_of_the_line`, `apply_adds_once_by_identity`, `two_bankers_stay_two`, `new_region_file_in_game_shape`, `emptied_file_keeps_slot_key`, `unparsable_large_unknown_refused`, `bom_kept`, `apply_then_from_files_shows_edit`, `tile_edit_region_and_line` (3203, 3205, plane 1 → `50_50_thl.json` `1,3,5`), `tag_line_pads_to_ten_refuses_bar`.

### Task 5.2: NPC tag source in the menus
`osrs-menus/src/{npcdef,lib}.rs`, `bankstander/src/menus.rs`: `NpcDef.combat`, `NpcTag { name, options }`, `#[serde(default)] npc_tags: Option<Vec<NpcTag>>`, `MenuIndex::npc_tags()`, `shown_npc_name(name, combat)`. Tests on synthesised definitions: `combat_level_kept_from_opcode_95`, `level_suffix_only_when_nonzero`, `tags_keep_slots_and_empties`, `same_name_other_options_two_tags`, `identical_defs_one_tag`, `hidden_option_is_empty_slot`, `old_index_reads_no_tags`.

### Task 5.3: Highlights as an edited kind in Session
`session.rs`, `controller/{jobs,poll,ops,prompts,toasts}.rs`, `app.rs`, `ui/accounts/dialogs.rs`: `Area::{NpcHighlights, TileMarkers}`, `Area::kind()`, `dirty() -> Vec<Kind>`, `undo()/redo() -> Option<Kind>`, `highlights() -> Arc<HighlightsRead>`, `highlights_editable()`, `tag_all`, `untag`, `mark_tile`, `unmark`, `move_marker`, `rebase_highlights(read, files) -> Vec<String>`, `highlight_files()`. Tests: `tag_undo_redo_counts`, `edited_back_is_no_change`, `move_is_one_step_one_change`, `discard_drops_highlight_edits`, `dirty_includes_highlights`, `unreadable_refuses_edits`, `edit_into_unparsable_file_refused`, `rebase_keeps_edits_over_game_changes`, `reordered_file_is_no_change`, `undo_survives_rebase`, `changes_named_tags_with_options_tiles_with_floor`, `snapshot_and_keep_history_keep_highlight_steps`.

### Task 5.4: the write, the disk check, conflicts
`osrs-sync/src/ops.rs`, `session.rs`, `controller/{save,jobs,mod,prompts}.rs`: `save_profile` takes `&[(RelName, Vec<u8>)]` (the opened-folder branch backs up the whole Highlights set and creates the folder), `Conflict.kind: Kind`, `SaveRun.written`, `written_kinds` names files relative to the source folder (the Phase 3 deferral), the save check re-reads and rebases Highlights. Tests: `save_writes_only_touched_files`, `snapshot_before_any_highlight_write`, `refused_while_game_runs_nothing_written`, `synced_highlights_line_written_synced_txt_untouched`, `new_region_uses_create_game_dir`, `folder_save_backs_up_whole_set`, `game_change_merged_before_save`, `game_reorder_after_save_unchanged`, `partial_failure_rebases`, `written_kinds_sees_opened_folder_highlights`, `copy_confirm_names_unsaved_highlights`, `restore_offers_save_first_for_highlights`, `pull_into_edited_copy_keeps_edits`.

### Task 5.5: drafts
`drafts.rs`: `MAGIC_HL = "bankstander draft 3"`, `HlOp { Add, Remove }`, `Draft.highlights`, `Found::Ready { .., highlights }`, `Session::apply_highlight_ops`. Tests: `phase4_draft_reads_unchanged`, `no_highlights_stays_format_2`, `format_3_round_trip`, `format_3_moved_aside_by_v2_reader`, `restore_rebases_ops`, `restore_skips_when_unreadable`, `line_break_in_line_escaped`.

### Task 5.6: the UI
`ui/highlights.rs`, `ui/map.rs`, `add_dialog.rs`, `android.rs`, `AndroidUi.java`, `settings.rs`, `app.rs`, tests, `docs/manual.md`, `docs/device-checklist.md`: `AddRow.detail`, `MapMarks { .., picked, ghost }`, `MapMode { View, Mark, Move { key } }`; wording exactly as the mockups. Kittests: `tag_all_picker_ticks_and_counts`, `ticked_row_tap_does_nothing`, `no_menus_says_build`, `older_index_says_refresh`, `x_and_hold_remove_with_undo_toast`, `mark_picks_then_commits_stays_open`, `marked_tile_disables_commit`, `map_tap_never_removes`, `move_one_change_back_cancels_first`, `escape_cancels_move`, `mark_opens_last_looked_else_lumbridge`, `place_search_moves_map`, `kept_rows_have_no_x`, `bottom_bar_per_tab_phone_desktop`, `empty_states_name_add_buttons`, the wording sweep, 360 dp and large-text layouts.

### Review focus
1. Editing while the game is open, then closing it: Save refuses while it runs, then rebases onto what the game wrote; never writes the old base.
2. A file the app can't parse, or unknown keys, values or odd lines under "6": never rewritten, kept on every save.
3. Drafts: Phase 4 and older load byte-identical; format 3 only with Highlights edits; an older build moves it aside, never applies part.
4. Same name with different options, padded vs unpadded lines: no duplicate tags; ✓ and Remove act on the exact entry.
5. The opened-folder save backs up the whole Highlights set (else an exact restore from it would delete the other files).

### Device checks before release
- PC and phone: tag in the app → highlighted in the game; the app's line equals the game's for the same NPC byte for byte (Hidden options, slots 6–10); mark a tile in a region with no file → shown in the game; move and remove; empty a region file, close the game, note whether it deletes it; a change made in the game survives a Save from the app; after the game rewrites on close the app reports no change.
- Phone: `ls -lnZ` of a new `Highlights/` and a new region file match `users/<id>`; restore a draft after a force-stop; Save refused while the client runs.
- NPC names with markup (about 4% of NPC names carry `<col=…>…</col>`): tag one in the game and read `groups_hl.json`; match that form in `shown_npc_name` before release (the picker shows and sorts names with markup stripped either way). Also, if one can be found, an NPC whose option exists only conditionally (opcodes 252/253): compare the game's line with the app's.
