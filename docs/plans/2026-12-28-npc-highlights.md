# NPC Highlights: implementation plan (2026-12-28)

Spec: [`superpowers/specs/2026-12-27-highlights-design.md`](../superpowers/specs/2026-12-27-highlights-design.md),
approved by the user 2026-12-28. Mockups: the canvas "Bankstander highlights mockups".

Five phases, each a PR from its own branch to `main`, releasable alone. TDD for every
behaviour; `scripts/check.sh --strict` before each merge; egui_kittest for UI, never the GUI
or OS input; no migration code; game files written only while the game is closed.

1. Highlighted ground items (this file, detailed below).
2. A file kind can be many files (no visible change).
3. The NPC Highlights kind travels (backup, copy, push/pull, restore, sync record, phone mkdir).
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
