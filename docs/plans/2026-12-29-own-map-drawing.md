# Own map drawing Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The Highlights map draws the game's world map itself, from the newest live cache on OpenRS2 (index 5 region groups plus a few config groups), sharp at every zoom, and mejrs's pictures go.

**Architecture:** A new crate `crates/osrs-map` (no egui) decodes region groups and definitions exactly (RuneLite's formats), keeps them on disk keyed by CRC with a last-good game version, and rasterises 512-px chunks of a region for one floor at a power-of-two pixels-per-tile bucket. The app's new `drawn_map.rs` runs fetches and drawing on worker threads (the `icons::Pool` pattern), uploads chunks as textures and hands `ui/map.rs` the pieces covering each region in view, behind the same per-region call `map_tiles` has today.

**Tech Stack:** Rust 1.100.1 (GNU host), egui/eframe 0.38, osrs-js5 (containers, reference tables, OpenRS2 via ureq+rustls/ring), osrs-menus (group split, loc definitions), egui_kittest for UI checks. No new third-party crates.

**Spec:** [`docs/superpowers/specs/2026-12-29-own-map-drawing-design.md`](../superpowers/specs/2026-12-29-own-map-drawing-design.md) (binding). Research with byte layouts and the recipe: `C:\Users\Patrick\.claude\jobs\5efc436a\tmp\worldmap-research.md`; prototype `…\tmp\wmr\` (`render.py`, `region.py`, `objs.py`, `blend.py`, `shapes.txt`). The prototype draws plane-0 ground from index 20 and locs from index 18: **this plan uses index 5 only** (terrain file 0, locs file 1); indexes 18–20 are out of scope.

## Global Constraints

- Data: index 5 group `rx<<8|ry` (file 0 terrain, all 4 planes; file 1 locs; files 2–4 ignored); config (index 2) group 1 underlays, group 4 overlays, group 6 locs; index 9 group 0 textures; index 8 group named `mapscene` (by `djb2`). Nothing from indexes 18, 19 (beyond what menus already read) or 20.
- Every stream is consumed exactly or refused; a refused region is never drawn from that data. Terrain alone may end in exactly one trailing `00` byte.
- Decoders follow RuneLite (BSD-2-Clause); each new file cites its RuneLite source in its module doc, and `about.hbs` lists it under RuneLite (then `bash scripts/notices.sh`).
- No Jagex data committed: tests synthesise bytes (encoders under `#[cfg(any(test, feature = "testutil"))]`).
- Requests to OpenRS2: `osrs_js5::USER_AGENT`, at most 2 in flight (2 fetch workers), the app's backoff (after a failure none for `RETRY_AFTER` = 30 s, then one).
- Drawing and decoding never on the UI thread; at most `MAX_UPLOADS = 4` chunk textures uploaded per frame.
- Zoom range unchanged: `LEAST_PPT` 4 … `MAX_PPT` 48 pt/tile; `MAX_REGIONS` 20.
- Copy (exact): `OLDER_STRIP = "Map from an older game version: the newest can't be drawn yet."`; `OFFLINE_STRIP`, `NO_PICTURE_STRIP` (`"No map picture for part of this area: your markers on a grid."`) and `LOADING_STRIP` keep today's text.
- Project rules: never `cargo fmt`; never `--no-verify`; one cargo command at a time, with `-j 4`; gate `CARGO_BUILD_JOBS=4 bash scripts/check.sh --strict` before each merge; UI checks with egui_kittest only (never OS input, never launch the GUI); commit messages plain sentences, no attribution lines; no migration code; logs keep account ids to their last 4 digits; modules `pub(crate)` in the app.

## Review Focus

1. A region drawn before its neighbours arrived keeps a wrong 5-tile edge blend: when a neighbour lands, the chunks along that edge are redrawn and the old texture stays until then. Pinned in Task 8 (`neighbour_arrival_redraws_edge_chunk`).
2. A new game cache whose definitions don't decode (a new opcode): the map keeps the last good version and says so, never blank or wrong. Pinned in Task 7 (`newer_cache_that_refuses_keeps_last_good`) and Task 9 (`older_version_strip_shows`).
3. Offline with a good version and the regions cached: the map draws fully, with no strip and no request. Pinned in Task 8 (`offline_with_cache_draws_without_asking`).
4. A pinch that crosses a bucket: the chunk drawn at the old bucket stays on screen (scaled) until the new one is uploaded, never a flash to the grid or "Loading map…". Pinned in Task 8 (`zoom_change_keeps_old_bucket_until_new_ready`).
5. A region not in index 5 (open sea in the map's box) or one whose group doesn't decode (the odd 38-file group 25287): "no map picture", never an offline retry loop. Pinned in Task 7 (`absent_region_is_absent`, `odd_group_is_refused`) and Task 8 (`absent_and_refused_regions_are_no_picture`).

---

## Decisions pinned here (left to the builder by the spec)

- **Per-scale drawing.** `px_per_tile = view.ppt × pixels_per_point`. `BUCKETS = [4, 8, 16, 32, 64, 128]` px/tile; the bucket is the smallest ≥ `px_per_tile`, else 128. A region is drawn in square chunks of `CHUNK_PX = 512` px: `chunk_tiles(b) = min(64, 512 / b)` → 64, 64, 32, 16, 8, 4 tiles (a bucket-4 chunk is 256 px). Textures are at most 512×512, `TextureOptions::LINEAR` (always minified ≤2× at the right bucket).
- **Memory.** Chunk textures: soft cap `MAX_TEXTURE_BYTES = 64 MiB`, least recently drawn let go first, never one drawn this frame or the last (as `map_tiles::evict`). Decoded regions: `MAX_REGIONS_KEPT = 64`, LRU.
- **While a chunk is drawn.** A ready chunk of the same region and floor at any other bucket covering the area is drawn instead (larger buckets preferred); "Loading map…" only when a region shows nothing.
- **Neighbours.** A region is drawn as soon as its own group decodes, with the neighbours already in; each chunk remembers the neighbours (present in the version's index-5 table) it was drawn without, within 5 tiles of its edge for the blend or 3 tiles for sprites; when one arrives the chunk is redrawn. Neighbours are asked after the regions in view. A neighbour from another version counts as absent.
- **Versions.** The newest cache id comes from the menus' weekly check record (`menus::newest_cache`, shared with the start-up check); the map never asks for `caches.json` more often. A new version is adopted when its reference tables (indexes 2, 5, 8, 9) and all shared definitions decode; regions are judged one at a time: a region refused in the good version is drawn from the previous good version (if it decodes there) with `OLDER_STRIP`, else "no map picture". `OLDER_STRIP` also shows whenever the newest version's definitions were refused.
- **Disk.** Under `<cache>/map/`: `ref/<cache_id>-<index>.dat` (raw reference-table containers), `groups/<index>-<group>-<crc:08x>.dat` (raw containers, CRC-checked before writing and after reading), `version.txt` (`good <id>` and optionally `previous <id>`, written atomically). Pruned once a run to `CACHE_CAP = 40 MiB` by modification time, a file used dated afresh once a day old (the `map_tiles::prune` / `touch` rules).
- **Locs (group 6).** The map fetches and caches its own copy by CRC (menus keep no raw copy); the loc decoder is the menus' `decode_object`, extended.
- **mejrs cache folder.** No code removes `<cache>/map-tiles/` (no migration code); the manual and the release notes say it may be deleted.
- **Looks pinned beyond the spec.** Walls #EEEEEE, doors #EE0000, no per-run jitter. Floors: per pixel the topmost opaque layer from the floor shown down to 0; a layer below the floor shown has each channel halved once (mejrs `renderers/map.rs`). Nothing drawn is transparent (the map's plain fill shows).

---

### Task 1: Gate — OpenRS2's terms (STOP point)

**Files:**
- Modify: this plan (append "Task 1 result")

**Interfaces:** Produces only the GO/STOP finding. No code. (The user chose on 2026-12-29 to measure phone fetch times later, at Task 9's device stop, not here.)

- [ ] **Step 1: Read OpenRS2's guidance.** Read archive.openrs2.org's front page, its API documentation and any terms, FAQ or contact page linked from them; record quotes on automated or app traffic, rate limits and attribution.
- [ ] **Step 2: Decide.** GO if nothing restricts per-user app fetching (~10 small requests per map view, 2 at a time, cached on disk) and nothing asks for contact first. Otherwise STOP and return to the user with the quotes (alternatives per the spec: index 20 ground, another source).
- [ ] **Step 3: Commit** the result section: `git add docs/plans/2026-12-29-own-map-drawing.md` and `git commit -m "Gate for drawing the map: OpenRS2's terms"`.

### Task 2: Raw containers and paletted sprites in osrs-js5

**Files:**
- Modify: `crates/osrs-js5/src/openrs2.rs`, `crates/osrs-js5/src/lib.rs`, `crates/osrs-js5/src/testutil.rs`, `crates/osrs-fonts/src/sprite.rs`, `crates/osrs-fonts/src/testutil.rs`, `about.hbs`
- Create: `crates/osrs-js5/src/sprite.rs` (moved from osrs-fonts, RuneLite `SpriteLoader.java`)

**Interfaces:**
- Produces: `OpenRs2::raw_reference_table(&self, cache_id: u32, archive: u32) -> Result<Vec<u8>, Js5Error>` (container bytes); `OpenRs2::raw_group(&self, cache_id: u32, archive: u32, g: &GroupInfo) -> Result<Vec<u8>, Js5Error>` (container bytes, CRC-checked, not decoded). `reference_table` and `group` become these plus `decode_container`.
- Produces: `pub struct SpriteFrame { pub offset_x: u16, pub offset_y: u16, pub width: u16, pub height: u16, pub indices: Vec<u8>, pub alpha: Option<Vec<u8>> }` (row-major), `pub struct SpriteGroup { pub width: u16, pub height: u16, pub palette: Vec<u32>, pub frames: Vec<SpriteFrame>, pub unread: usize }` (`palette[0]` = 0 transparent; a stored 0 colour reads as 1, as RuneLite; `unread` = pixel bytes left before the palette), `pub fn decode_sprite_group(b: &[u8]) -> Result<SpriteGroup, Js5Error>`; testutil `pub fn sprite_group(width: u16, height: u16, palette: &[u32], frames: &[SpriteFrame]) -> Vec<u8>`.
- osrs-fonts' `decode_sprites` keeps its signature and behaviour (ignores `unread`), built on `decode_sprite_group`.

- [ ] **Step 1: Write the failing tests** in `osrs-js5`:

```rust
#[test] fn raw_group_is_the_checked_container() // local server (as each_download_has_its_own_cap): raw_group returns the bytes served; a CRC mismatch is Js5Error::Crc
#[test] fn sprite_group_round_trips_palette_and_frames() {
    let f = SpriteFrame { offset_x: 1, offset_y: 2, width: 2, height: 1, indices: vec![1, 0], alpha: None };
    let g = decode_sprite_group(&sprite_group(8, 8, &[0x00ff00], &[f.clone()])).unwrap();
    assert_eq!((g.width, g.height, g.palette.clone(), g.unread), (8, 8, vec![0, 0x00ff00], 0));
    assert_eq!(g.frames, vec![f]);
}
#[test] fn sprite_group_column_major_and_alpha_planes()
#[test] fn sprite_group_counts_unread_pixel_bytes() // one extra byte before the palette: unread == 1
```
- [ ] **Step 2: Run to see them fail.** `cargo test -j 4 -p osrs-js5`. Expected: FAIL (not defined).
- [ ] **Step 3: Implement** the two `raw_*` methods and `sprite.rs`; point osrs-fonts at it; add `osrs-js5/src/sprite.rs (definitions/loaders/SpriteLoader.java)` to `about.hbs` in place of the osrs-fonts line, which keeps `FontLoader.java`; `bash scripts/notices.sh`. Add `decode_sprite_group` to osrs-js5's no-panic tests.
- [ ] **Step 4: Run.** `cargo test -j 4 -p osrs-js5`, then `cargo test -j 4 -p osrs-fonts`. Expected: PASS (fonts unchanged).
- [ ] **Step 5: Commit.** `git commit -m "Raw containers from OpenRS2 and a sprite reader with colours, shared with the fonts"`.

### Task 3: The osrs-map crate and region groups

**Files:**
- Create: `crates/osrs-map/Cargo.toml` (deps: `osrs-js5`, `osrs-menus`; dev: `osrs-js5` with `testutil`, `osrs-mutate`; feature `testutil`; `publish = false`, workspace version and licence), `crates/osrs-map/src/lib.rs` (module doc with RuneLite's notice pointer, as osrs-menus), `src/region.rs` (RuneLite `region/RegionLoader.java`, `MapLoader.java`, `LocationsLoader.java`), `src/testutil.rs`, `src/no_panic_tests.rs`
- Modify: `about.hbs`

**Interfaces:**
- Produces (`lib.rs`): `pub enum MapError { Offline(String), Refused(String) }` with `impl From<Js5Error>`: `Http` and `Crc` → `Offline`, `Format` → `Refused`; `Display`.
- Produces (`region.rs`):

```rust
pub const SIDE: usize = 64;
pub const PLANES: usize = 4;
pub fn region_id(rx: u8, ry: u8) -> u32; // rx << 8 | ry
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Tile { pub underlay: Option<u16>, pub overlay: Option<u16>, pub shape: u8, pub rotation: u8, pub settings: u8 } // config ids (stored − 1)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Loc { pub id: u32, pub kind: u8, pub rotation: u8, pub plane: u8, pub x: u8, pub y: u8 }
pub struct Region { pub rx: u8, pub ry: u8, pub locs: Vec<Loc>, /* tiles: PLANES×SIDE×SIDE */ }
impl Region { pub fn tile(&self, plane: usize, x: usize, y: usize) -> Tile; }
pub fn decode_terrain(b: &[u8]) -> Result<Vec<Tile>, MapError>;
pub fn decode_locs(b: &[u8]) -> Result<Vec<Loc>, MapError>;
pub fn decode_region(rx: u8, ry: u8, info: &GroupInfo, data: &[u8]) -> Result<Region, MapError>; // data decompressed; split with osrs_menus::split_group; needs files 0 and 1
```
- testutil: `pub fn terrain(tiles: &[(usize, usize, usize, Tile)]) -> Vec<u8>` (others default: attribute 0), `pub fn locs(locs: &[Loc]) -> Vec<u8>`, `pub fn region_group(terrain: &[u8], locs: &[u8]) -> (GroupInfo, Vec<u8>)` (5 files, files 2–4 as `0000`, `00`, `00`).

Formats (research §1a): terrain: for plane 0..4, x 0..64, y 0..64, u16 attributes until a stop: `0` stop; `1` then u8 height, stop; `2..=49` overlay = following i16 (0 none, negative refused), shape `(a−2)/4`, rotation `(a−2)&3`; `50..=81` settings `a−49`; `>81` underlay `a−81`. Then 0 bytes left, or exactly one `00`. Locs: id delta as "int smart, short-compatible" (u-smart; 32767 adds and continues; 0 ends), then position deltas u-smart − 1 (0 ends), packed `z<<12|x<<6|y`, then one byte `type = a>>2`, `rotation = a&3`; 0 bytes left.

- [ ] **Step 1: Write the failing tests** (`region.rs`):

```rust
#[test] fn terrain_round_trips_every_attribute() // a tile with underlay 5, overlay 7 shape 3 rot 2, settings 2; height via attr 1; tile(0,x,y) equals it, others default
#[test] fn terrain_allows_one_trailing_zero_byte_only() // +[0] ok; +[1] Refused; +[0,0] Refused
#[test] fn terrain_short_or_negative_overlay_is_refused()
#[test] fn locs_round_trip_with_big_id_deltas() // ids 3, 40_000 (delta over 32767), 40_001 at two positions; plane/x/y/type/rotation equal
#[test] fn locs_with_bytes_left_are_refused()
#[test] fn region_needs_files_0_and_1() // a 38-file group of 3-byte files (as 25287): Refused
```
And `no_panic_tests.rs`: `assert_no_panic` over `decode_terrain`, `decode_locs` seeded from the encoders.
- [ ] **Step 2: Run to see them fail.** `cargo test -j 4 -p osrs-map`. Expected: FAIL (crate empty).
- [ ] **Step 3: Implement** the signatures above. Add the RuneLite lines for `crates/osrs-map/src/region.rs` to `about.hbs`; `bash scripts/notices.sh`.
- [ ] **Step 4: Run.** `cargo test -j 4 -p osrs-map`. Expected: PASS.
- [ ] **Step 5: Commit.** `git commit -m "A crate for the map: region groups of index 5 read exactly"`.

### Task 4: Definitions and colours

**Files:**
- Modify: `crates/osrs-menus/src/objdef.rs` (and its tests), `about.hbs`
- Create: `crates/osrs-map/src/defs.rs` (RuneLite `UnderlayLoader`, `OverlayLoader`, `TextureLoader`, `ObjectLoader.post`), `crates/osrs-map/src/colour.rs` (RuneLite `UnderlayDefinition`/`OverlayDefinition.calculateHsl`, `JagexColor`, `MapImageDumper.adjustHSLListness0`)
- Modify: `crates/osrs-map/src/testutil.rs`, `no_panic_tests.rs`

**Interfaces:**
- Consumes: `osrs_menus::{split_group, decode_object}`, `osrs_js5::{RefTable, GroupInfo, decode_sprite_group}`, `Region` (Task 3).
- Produces (osrs-menus): `ObjectDef` gains `pub size_y: u8` (op 15, default 1), `pub offset_y: u16` (op 72, default 0), `pub map_scene: Option<u16>` (op 68), `pub wall_or_door: bool` (op 19 ≠ 0; without op 19 RuneLite's `post()`: models present (ops 1/5/6/7 with n > 0) and (no types, i.e. ops 5/7, or first type == 10), or any op 30–34 text). The menus' use is unchanged.
- Produces (`colour.rs`):

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnderlayHsl { pub hue: i32, pub sat: i32, pub light: i32, pub mult: i32 }
pub fn underlay_hsl(rgb: u32) -> UnderlayHsl;          // blend.py hsl_of
pub fn blend(samples: &[UnderlayHsl]) -> Option<u32>;  // None when empty; sum hue*256/mult, sat, light; average; hsl_to_rgb_full
pub fn overlay_rgb(rgb: u32, texture: Option<u16>, secondary: Option<u32>) -> Option<u32>;
pub fn hsl_to_rgb_full(h: i32, s: i32, l: i32) -> u32; // 0 → 1
```
Overlay rule (research §2.3): texture → its missing colour (u16 HSL → full `(h·4, s·32, l·2)` from bits 10–15, 7–9, 0–6); else rgb `0xFF00FF` → `None`; else the overlay's HSL (hue = 256·h); then lightness ×0.898 clamped 2..=255; a secondary colour (op 7), when present, replaces the result, its HSL unadjusted.
- Produces (`defs.rs`):

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocInfo { pub size_y: u8, pub offset_y: u16, pub map_scene: Option<u16>, pub door: bool }
pub struct Sprite { pub width: u32, pub height: u32, pub argb: Vec<u32> } // normalised to the group's frame size, frame at its offsets; 0 transparent
pub struct DefGroups<'a> { pub config: &'a RefTable, pub underlays: &'a [u8], pub overlays: &'a [u8], pub locs: &'a [u8], pub textures: (&'a GroupInfo, &'a [u8]), pub scenes: &'a [u8] }
pub struct Defs { /* underlays: id → UnderlayHsl; overlays: id → Option<u32>; locs: id → LocInfo; scenes: Vec<Sprite> */ }
pub fn decode_defs(g: &DefGroups) -> Result<Defs, MapError>;
impl Defs {
    pub fn underlay(&self, id: u16) -> Option<UnderlayHsl>;
    pub fn overlay(&self, id: u16) -> Option<u32>;
    pub fn loc(&self, id: u32) -> Option<&LocInfo>;
    pub fn scene(&self, id: u16) -> Option<&Sprite>;
    pub fn check(&self, r: &Region) -> Result<(), MapError>; // every underlay, overlay, loc and map scene r uses is known, else Refused
}
```
Exactness: underlay ops {1: u24 rgb}, overlay ops {1: u24, 2: u8 texture, 5: none, 7: u24}, a texture file is exactly 7 bytes (u16 file, u16 missing colour, u8, u8, u8); any underlay/overlay/texture that fails refuses the whole `Defs`. Locs: as the menus' `decode_all` (more than 1 % failing refuses); a failed loc is simply absent, so `check` refuses a region placing it. Map scenes: `unread != 0` refuses.
- testutil: `underlay_file(rgb) -> Vec<u8>`, `overlay_file(rgb, texture: Option<u8>, secondary: Option<u32>) -> Vec<u8>`, `texture_file(missing: u16) -> Vec<u8>`, `def_groups() -> OwnedDefGroups` (a small consistent set the later tasks draw with: underlay 0 = 0x50A030, underlay 1 = 0x806040, overlay 0 = 0x2050C0, overlay 1 textured 0x1234, loc 1 a wall, loc 2 a door, loc 3 with map scene 0, one 4×4 scene sprite).

- [ ] **Step 1: Write the failing tests.** Expected colours come from the research's port (`blend.py`, `render.py`); if a faithful port of RuneLite gives other numbers, stop and report rather than change them.

```rust
#[test] fn underlay_blend_matches_the_port() {
    let (g, b) = (underlay_hsl(0x50A030), underlay_hsl(0x806040));
    assert_eq!(g, UnderlayHsl { hue: 32, sat: 137, light: 104, mult: 112 });
    assert_eq!(blend(&[g]), Some(0x509F30));
    assert_eq!(blend(&[b]), Some(0x7F5E40));
    assert_eq!(blend(&[g, b]), Some(0x888F38));
    assert_eq!(blend(&[underlay_hsl(0)]), Some(0x000001));
    assert_eq!(blend(&[]), None);
}
#[test] fn overlay_colours_match_the_port() {
    assert_eq!(overlay_rgb(0x2050C0, None, None), Some(0x1C4AAB));
    assert_eq!(overlay_rgb(0x806040, None, None), Some(0x725539));
    assert_eq!(overlay_rgb(0x123456, Some(0x1234), None), Some(0x8B512E));
    assert_eq!(overlay_rgb(0xFF00FF, None, None), None);
    assert_eq!(overlay_rgb(0xFF00FF, None, Some(0x2050C0)), Some(0x2053BF));
}
#[test] fn object_map_fields_and_door_rule() // osrs-menus: op 19=0 wall; no op 19 + op 1 type 10 → door; op 5 models → door; op 1 type 0 → wall; "Open" action → door; ops 14/15/68/72 read
#[test] fn defs_decode_and_check() // def_groups decode; check refuses a region with an unknown underlay, overlay, loc, or map scene id
#[test] fn an_unknown_overlay_opcode_refuses_the_defs()
#[test] fn a_texture_not_seven_bytes_refuses_the_defs()
#[test] fn map_scene_sprite_is_normalised() // frame 2×1 at offset (1,2) in a 4×4 group: argb[2*4+1] and [2*4+2] lit, others 0
```
No-panic tests over the three config decoders.
- [ ] **Step 2: Run to see them fail.** `cargo test -j 4 -p osrs-map`, then `cargo test -j 4 -p osrs-menus`. Expected: FAIL.
- [ ] **Step 3: Implement** the signatures above; `about.hbs` lines for `defs.rs` and `colour.rs`; `bash scripts/notices.sh`.
- [ ] **Step 4: Run** both commands again. Expected: PASS.
- [ ] **Step 5: Commit.** `git commit -m "Map definitions and colours: underlays, overlays, textures, locs and map scenes"`.

### Task 5: Drawing the ground of a chunk

**Files:**
- Create: `crates/osrs-map/src/draw.rs` (RuneLite `MapImageDumper.java`), `crates/osrs-map/src/shapes.rs`
- Modify: `about.hbs`

**Interfaces:**
- Consumes: `Region`, `Tile` (Task 3); `Defs`, `blend` (Task 4).
- Produces:

```rust
pub const BUCKETS: [u16; 6] = [4, 8, 16, 32, 64, 128];
pub const CHUNK_PX: u32 = 512;
pub fn bucket_for(px_per_tile: f32) -> u16;
pub fn chunk_tiles(bucket: u16) -> u8;
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ChunkKey { pub floor: u8, pub rx: u8, pub ry: u8, pub bucket: u16, pub cx: u8, pub cy: u8 } // cx east, cy north, in chunks
pub struct Area<'a> { pub regions: [[Option<&'a Region>; 3]; 3] } // [dx + 1][dy + 1]; the centre is Some
pub struct Image { pub width: u32, pub height: u32, pub rgba: Vec<u8> } // row 0 = north
pub fn draw_chunk(defs: &Defs, area: &Area, key: ChunkKey) -> Image; // the centre passed Defs::check
pub fn overlay_polygon(shape: u8, rotation: u8) -> Option<&'static [(f32, f32)]>; // shapes.rs; None = full tile
```
Rules (research §2, §4):
- **Layer z** (RuneLite `drawMap`): per tile, `bridge = settings(1) & 2`, `tz = z + bridge`, skip if `tz ≥ 4`; if `settings(z) & 24 == 0`: on z = 0 with a bridge draw plane 0, then draw plane `tz`; if `tz < 3` and `settings(z + 1) & 8`, draw plane `tz + 1`.
- **Tile on plane p:** underlay colour = `blend` of the underlays of plane p over the 11×11 tiles centred on it, across the 3×3 area (absent regions count as no tiles); the overlay drawn over its polygon, the underlay on the rest (only the overlay part when there is no underlay; a `None` overlay colour draws no overlay).
- **Shapes** (vertices in tile units, x east, y north; rotation r turns clockwise by 90°·r about the centre, `(x, y) → (y, 1 − x)` per step). Shape 0 full; shapes 1–8 use mask `shape − 1` at rotation r; shape 9 mask 0 at `(r+1)&3`; 10 mask 0 at `(r+3)&3`; 11 mask 7 at `(r+3)&3`. Masks at rotation 0 (from `shapes.txt`, raster artefacts dropped):

| mask | polygon |
|---|---|
| 0 | SW, SE, NW (half on the diagonal) |
| 1 | NW, N, SW |
| 2 | N, NE, SE |
| 3 | N, NE, SE, SW |
| 4 | NW, N, SE, SW |
| 5 | SW, S, N, NW (west half) |
| 6 | W, SW, S |
| 7 | NW, NE, SE, S, W |

  SW (0,0), SE (1,0), NE (1,1), NW (0,1), S (.5,0), E (1,.5), N (.5,1), W (0,.5).
- **Fill:** a pixel is inside when its centre is, a centre on an edge counting as inside (no anti-aliasing; at bucket ≥ 4 the midpoints fall on pixel edges).
- **Floors:** layers 0..=floor drawn transparent where nothing; per pixel the topmost opaque layer from `floor` down; a layer below `floor` has each channel halved once.

- [ ] **Step 1: Write the failing tests** (synthetic regions from Task 3/4 testutil; colours from the Task 4 defs):

```rust
#[test] fn buckets_and_chunk_sizes() {
    assert_eq!((bucket_for(3.0), bucket_for(4.0), bucket_for(4.1), bucket_for(126.0), bucket_for(200.0)), (4, 4, 8, 128, 128));
    assert_eq!(BUCKETS.map(chunk_tiles), [64, 64, 32, 16, 8, 4]);
}
#[test] fn a_lone_underlay_tile_is_its_colour() // one tile underlay 0 in an empty area, bucket 8: its 8×8 pixels 0x509F30, alpha 255; the rest alpha 0
#[test] fn blend_reaches_five_tiles_into_the_neighbour() // east neighbour all underlay 1: tile x=63 blends (≠ 0x509F30); tile x=58 does not change with the neighbour absent or present
#[test] fn overlay_shapes_cover_their_polygons() // for every shape 1..=11 and rotation, at bucket 16: area×256 ≤ overlay pixels ≤ area×256 + 16 (centres on the diagonal), and mask 0 rot 0 lights the SW pixel, not the NE one
#[test] fn rotation_turns_clockwise() // mask 0: r=1 lights the NW corner pixel, r=2 NE, r=3 SE
#[test] fn bridge_and_hidden_and_visible_below() // settings(1)&2 tile shows plane 1's overlay on floor 0 over plane 0; settings(0)&16 hides; settings(1)&8 shows plane 1 on floor 0
#[test] fn upper_floor_over_halved_lower_floor() // floor 1 with only one plane-1 overlay tile: elsewhere pixels == floor-0 pixels with channels / 2
#[test] fn chunk_geometry_north_up() // bucket 128 chunk (cx 0, cy 15) covers tiles x 0..4, y 60..64: tile (0,63) is at image rows 0..128
```
- [ ] **Step 2: Run to see them fail.** `cargo test -j 4 -p osrs-map draw`. Expected: FAIL.
- [ ] **Step 3: Implement** `bucket_for`, `chunk_tiles`, `overlay_polygon`, `draw_chunk` (ground only). The running 11×11 sum may be computed per chunk over its tiles ± 5.
- [ ] **Step 4: Run.** `cargo test -j 4 -p osrs-map`. Expected: PASS.
- [ ] **Step 5: Commit.** `git commit -m "The map's ground drawn for a chunk at any scale: blend, overlay shapes, bridges and floors"`.

### Task 6: Walls, doors and map scenes

**Files:**
- Modify: `crates/osrs-map/src/draw.rs`

**Interfaces:** Consumes `LocInfo`, `Defs::scene` (Task 4). `draw_chunk` unchanged in signature.

Rules (RuneLite `MapImageDumper`, prototype `render.py`; locs per layer z: plane `tz` when `settings(z) & 24 == 0`, plus plane `tz + 1` when `z < 3` and `settings(z+1) & 8`), drawn after the ground of that layer, walls then sprites:
- The loc's anchor tile is `(x, y + size_y − 1)`. Colour #EEEEEE, #EE0000 when `door`.
- A loc of type 0–3 or 9 with a map scene draws its sprite (anchor as walls) and no line; type 1 draws nothing else.
- **Lines, a quarter tile wide at every bucket**, inside the tile: type 0 the edge W, N, E, S for rotation 0–3 (`x ∈ [0, .25]` for W …); type 2 two edges, rotation r: edge r and edge r+1 (W+N, N+E, E+S, S+W); type 3 a .25×.25 square in corner NW, NE, SE, SW for rotation 0–3; type 9 a band of perpendicular width .25 centred on the diagonal, clipped to the tile: SW–NE for rotations 0 and 2, NW–SE for 1 and 3 (hexagon `(0,0) (d,0) (1,1−d) (1,1) (1−d,1) (0,d)` for SW–NE, `d = 0.125·√2`).
- **Sprites** for types 10, 11 and 22 with a map scene: top-left at RuneLite's pixel position with `MAP_SCALE` = bucket: `x = localX·b`, `y = (64 − max(2, offset_y) − localY)·b + b` (image y down, region frame), walls' sprites `y = (64 − size_y − localY)·b + b`; scaled by `b / 4` (an integer), nearest-neighbour; index 0 transparent.
- A chunk draws locs from tiles up to 3 tiles outside it, neighbours' included, clipped to the chunk.

- [ ] **Step 1: Write the failing tests:**

```rust
#[test] fn wall_is_a_quarter_tile_at_every_bucket() // type 0 rot 0 at buckets 4, 32, 128: west b/4 columns of the tile 0xEEEEEE, column b/4 not
#[test] fn corner_wall_and_dot_by_rotation() // type 2 rot 1 lights N and E strips; type 3 rot 2 lights only the SE quarter square
#[test] fn diagonal_wall_is_a_clean_band() // type 9 rot 0 at bucket 64: pixel centres within 0.125 tile of the SW–NE diagonal lit, others not
#[test] fn door_is_red() // loc 2 (door) type 0: 0xEE0000
#[test] fn map_scene_is_pixel_sharp_at_integer_scale() // loc 3 type 10 at bucket 16: each sprite pixel is a 4×4 block of its colour at the pinned position
#[test] fn wall_with_map_scene_draws_sprite_not_line()
#[test] fn sprite_from_the_next_tile_over_the_chunk_edge_is_drawn() // a sprite anchored 1 tile west of a bucket-128 chunk overlaps into it
#[test] fn pushed_down_locs_show_on_the_floor_below() // a plane-1 wall on a tile with settings(1)&8 shows on floor 0
```
- [ ] **Step 2: Run to see them fail.** `cargo test -j 4 -p osrs-map draw`. Expected: FAIL.
- [ ] **Step 3: Implement** walls and sprites in `draw_chunk`, reusing the polygon fill from Task 5.
- [ ] **Step 4: Run.** `cargo test -j 4 -p osrs-map`. Expected: PASS.
- [ ] **Step 5: Commit.** `git commit -m "Walls and doors a quarter tile wide and map scenes drawn pixel-sharp"`.

### Task 7: Store and versions

**Files:**
- Create: `crates/osrs-map/src/store.rs`
- Modify: `crates/osrs-map/Cargo.toml` (`osrs-sync`, for `write_atomic` and `TMP_SUFFIX`)

**Interfaces:**
- Consumes: Tasks 2–4.
- Produces:

```rust
pub trait Fetch: Send + Sync {
    fn reference_table(&self, cache: u32, index: u32) -> Result<Vec<u8>, Js5Error>;   // raw container
    fn group(&self, cache: u32, index: u32, g: &GroupInfo) -> Result<Vec<u8>, Js5Error>; // raw container, CRC-checked
}
pub struct OpenRs2Fetch; // impl Fetch with OpenRs2::raw_reference_table / raw_group
pub struct Version { pub cache_id: u32, pub defs: Arc<Defs>, /* index 5 RefTable */ }
pub struct Versions { pub good: Option<Arc<Version>>, pub previous: Option<Arc<Version>>, pub newest_refused: bool }
pub enum Found { Here { version: Arc<Version>, region: Region, older: bool }, Absent }
pub struct Store { /* dir: <cache>/map, fetch */ }
pub const CACHE_CAP: u64 = 40 << 20;
impl Store {
    pub fn new(cache_dir: &Path, fetch: Arc<dyn Fetch>) -> Store;
    pub fn versions(&self, newest: Option<u32>) -> Result<Versions, MapError>;
    pub fn find_region(&self, vs: &Versions, rx: u8, ry: u8) -> Result<Found, MapError>;
    pub fn region_in(&self, v: &Version, rx: u8, ry: u8) -> Result<Option<Region>, MapError>; // for neighbours: same version only
}
pub fn prune(cache_dir: &Path, cap: u64) -> std::io::Result<()>;
```
Behaviour: `versions(newest)`: loads `good` (and `previous`) from `version.txt` and their cached files (fetching what is missing for that cache id); if `newest` is `Some(n)` ≠ good, builds `n`; success writes `version.txt` (`good n`, `previous <old good>`) and returns it; `Refused` keeps the old with `newest_refused = true` (tried again next run only); `Offline` keeps the old (no flag) and returns `Err(Offline)` only when there is no good version. `find_region`: absent from good's index 5 table → `Absent`; refused in good (a decode failure or `Defs::check` with that version's definitions) → from `previous` with `older: true`, else `Err(Refused)`. Region and definitions are cached as raw containers (Decisions › Disk); a cached file failing its CRC or decode is deleted and fetched once again. `prune`: the `map_tiles::prune` rules over `ref/` and `groups/`.

- [ ] **Step 1: Write the failing tests** (a fake `Fetch` over synthetic caches, counting requests):

```rust
#[test] fn first_open_builds_and_caches_the_newest() // versions(Some(7)): good 7; a second Store on the same dir with a Fetch that panics gives good 7
#[test] fn regions_are_cached_by_crc() // find_region twice: one group request; cache 8 with region (50,50)'s CRC unchanged: no new request, a changed CRC: one
#[test] fn newer_cache_that_refuses_keeps_last_good() // good 7; cache 8's overlays have opcode 9: versions(Some(8)) → good 7, newest_refused, version.txt unchanged
#[test] fn region_refused_in_good_comes_from_previous() // good 8 refuses (50,50) (terrain 2 trailing bytes), previous 7 decodes: Here { older: true }; neither: Err(Refused)
#[test] fn absent_region_is_absent() // not in index 5's table: Found::Absent, no request
#[test] fn odd_group_is_refused() // the 38-file group shape: Err(Refused)
#[test] fn offline_without_good_is_offline_with_good_is_good()
#[test] fn bad_cached_file_is_fetched_again() // a group file with flipped bytes: deleted, one fetch, decodes
#[test] fn prune_keeps_newest_under_cap() // as map_tiles' test, over ref/ and groups/
```
- [ ] **Step 2: Run to see them fail.** `cargo test -j 4 -p osrs-map store`. Expected: FAIL.
- [ ] **Step 3: Implement** the signatures above, every write through `osrs_sync::write_atomic`.
- [ ] **Step 4: Run.** `cargo test -j 4 -p osrs-map`. Expected: PASS.
- [ ] **Step 5: Commit.** `git commit -m "Map data kept on disk by checksum, with the last good game version"`.

### Task 8: The app's drawn map (workers, chunks, textures)

**Files:**
- Create: `crates/bankstander/src/drawn_map.rs`, `crates/bankstander/src/backoff.rs` (`Backoff` and `Spell` moved from `map_tiles.rs`, with `backoff_spells`)
- Modify: `crates/bankstander/Cargo.toml` (`osrs-map`; dev: `osrs-map` with `testutil`), `crates/bankstander/src/lib.rs`, `crates/bankstander/src/map_tiles.rs` (imports `Backoff`, `TileKey` from their new homes), `crates/bankstander/src/menus.rs`

**Interfaces:**
- Consumes: Tasks 5–7; `icons::{Pool, Done, RETRY_AFTER, STALE_FRAMES}`.
- Produces (`menus.rs`): `pub fn newest_cache(dir: &Path, now: SystemTime, caches_json: impl FnOnce(&Validators) -> Result<CachesJson, MenuError>) -> Result<u32, Failed>` (the first half of `check`, which now calls it; same weekly record).
- Produces (`drawn_map.rs`):

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TileKey { pub floor: u8, pub rx: u8, pub ry: u8 } // moved from map_tiles
pub struct Piece { pub tex: egui::TextureHandle, pub world: egui::Rect, pub uv: egui::Rect } // world in tiles, y north
pub enum RegionState { Ready(Vec<Piece>), Loading, NoPicture, Offline }
pub(crate) type Newest = Arc<dyn Fn() -> Option<u32> + Send + Sync>;
pub struct DrawnMap { /* … */ }
impl DrawnMap {
    pub fn new(cache_dir: &Path, fetch: Arc<dyn osrs_map::Fetch>, newest: Newest) -> DrawnMap;
    pub fn get(&mut self, ctx: &egui::Context, key: TileKey, px_per_tile: f32, shown: egui::Rect) -> RegionState; // shown: the world rect of this region in view
    pub fn older(&self) -> bool;               // newest refused, or a region asked this frame came from the previous version
    pub fn newest_known(&mut self, cache_id: u32); // the menus learnt a newer cache: versions rebuilt in the background
    #[cfg(test)] pub fn busy(&self) -> bool;
}
pub(crate) fn no_network() -> Arc<dyn osrs_map::Fetch>; // every request fails as offline
```
Behaviour: nothing starts until the first `get` (then one prune thread); versions opened once on a fetch worker; region jobs on a `Pool` of 2 fetch workers through `Backoff`; chunk jobs on a `Pool` of 2 draw workers; the Decisions' buckets, chunk cap, `MAX_UPLOADS`, fallback bucket, neighbour redraw and `MAX_REGIONS_KEPT`; `Absent`/`Refused` → `NoPicture` for the run; `Offline` as `map_tiles` (retried after `RETRY_AFTER`, cleared on recovery).

- [ ] **Step 1: Write the failing tests** (`drawn_map.rs`, fake `Fetch` from `osrs_map::testutil`, `test_support::wait_until`, gates not sleeps):

```rust
#[test] fn nothing_runs_until_a_region_is_asked_for()
#[test] fn region_is_drawn_in_pieces_covering_what_is_shown() // px_per_tile 126: Ready pieces of 4×4 tiles whose world rects cover `shown`; tex size 512
#[test] fn neighbour_arrival_redraws_edge_chunk() // east neighbour gated: edge chunk drawn, then gate opened: that chunk drawn again (draw count +1), a chunk 10+ tiles from the edge not
#[test] fn zoom_change_keeps_old_bucket_until_new_ready() // drawn at 16, asked at 128 with the draw worker gated: Ready with the bucket-16 piece, never Loading
#[test] fn offline_with_cache_draws_without_asking() // dir from a first run; second DrawnMap with no_network and newest None: Ready, older() false, no request made
#[test] fn absent_and_refused_regions_are_no_picture() // and not asked again this run
#[test] fn uploads_at_most_four_per_frame() // 10 chunks done: 4 textures after one collect, all after three frames
#[test] fn texture_cap_keeps_those_drawn() // more than 64 MiB drawn: all kept; drawn fewer: back under
#[test] fn older_when_newest_refused_or_region_from_previous()
#[test] fn offline_backoff_asks_one_then_resumes() // as map_tiles' test
```
menus.rs: `newest_cache_shares_the_weekly_record` (a check then `newest_cache` within the week: no fetch).
- [ ] **Step 2: Run to see them fail.** `cargo test -j 4 -p bankstander drawn_map`. Expected: FAIL.
- [ ] **Step 3: Implement** the signatures above.
- [ ] **Step 4: Run.** `cargo test -j 4 -p bankstander drawn_map`, then `cargo test -j 4 -p bankstander menus`, then `cargo test -j 4 -p bankstander map_tiles`. Expected: PASS.
- [ ] **Step 5: Commit.** `git commit -m "The drawn map's fetching, drawing and textures, off the UI thread"`.

### Task 9: The Highlights map on the drawn map (device STOP point)

**Files:**
- Modify: `crates/bankstander/src/ui/map.rs`, `crates/bankstander/src/ui/highlights.rs`, `crates/bankstander/src/app.rs` (field `drawn_map: DrawnMap` in place of `map_tiles`, built with `osrs_map::OpenRs2Fetch` and a `Newest` that calls `menus::newest_cache(menus_dir, now, Source::OPENRS2.caches_json).ok()`, tests with `drawn_map::no_network()`; `newest_known` on `Refreshed::Available(id)` and `Built(ix)`), `crates/bankstander/src/app_highlights_tests.rs`, `docs/manual.md` (map description, network section: OpenRS2 index 5 groups and the per-version ~750 KB, cache folder `map/`), `docs/device-checklist.md`

**Interfaces:**
- Consumes: `DrawnMap`, `RegionState`, `Piece`, `TileKey` (Task 8).
- Produces: `pub fn map(ui: &mut Ui, view: &mut MapView, tiles: &mut DrawnMap, marks: &MapMarks) -> MapOut`; `pub(crate) const OLDER_STRIP: &str`. `Waiting` gains `older`. Each piece drawn with `painter.image(tex.id(), tile_rect(view, rect, w.min.x, w.min.y, w.width()), piece.uv, WHITE)` (`w = piece.world`, square); `grid(…, picture = Ready)` as today. Test helpers: `use_tiles(h, tag, fetch: Arc<dyn osrs_map::Fetch>)`, `on_map(tag, size, read, fetch)`.

- [ ] **Step 1: Write the failing tests** (egui_kittest, `app_highlights_tests.rs`; adapt today's map tests to the new helper):

```rust
#[test] fn drawn_region_has_no_strip() // synthetic cache with region (50,50): after settling, no strip; the map node shows
#[test] fn older_version_strip_shows() // newest refused: OLDER_STRIP's text is on screen
#[test] fn missing_region_says_no_picture() // region absent: NO_PICTURE_STRIP's text
#[test] fn offline_strip_unchanged() // no_network, nothing cached: OFFLINE_STRIP
#[test] fn closest_zoom_asks_the_128_bucket_on_a_phone() // PHONE, ppp 2.625, ppt 48: the pieces drawn are bucket 128
```
- [ ] **Step 2: Run to see them fail.** `cargo test -j 4 -p bankstander app_highlights`. Expected: FAIL.
- [ ] **Step 3: Implement** the swap; manual and device checklist (new step: on the phone at 48 pt walls are thick bars and sprites sharp; pinch and pan as smooth as before; floor 1 over a darkened ground floor; airplane mode after a first view draws from the cache; on mobile data, a fresh area fills in without a long wait — if it is slow, record it and return to the user before Task 10 (the fix then: index 20 ground to cut neighbour fetches)).
- [ ] **Step 4: Run.** `cargo test -j 4 -p bankstander`, then `CARGO_BUILD_JOBS=4 bash scripts/check.sh --strict`. Expected: PASS, "All checks passed."
- [ ] **Step 5: Commit.** `git commit -m "The Highlights map draws the game's map itself"`.
- [ ] **Step 6: STOP for the device check.** Build the APK (`scripts/build-apk.sh`, after the commit), give the user the install command and the checklist step; record the outcome here. Task 10 starts only once the user says the drawn map works on the phone.

### Task 10: mejrs pictures removed

**Files:**
- Delete: `crates/bankstander/src/map_tiles.rs`
- Modify: `crates/bankstander/src/lib.rs`, `crates/osrs-items/src/lib.rs` (`MAP_TILE_BASE`, `fetch_map_tile` and their tests; its module doc), `crates/bankstander/src/icons.rs` (only what rustc then reports unused), `docs/manual.md` (the `raw.githubusercontent.com` entry, `map-tiles/` in the cache folder; a line that an old `cache/map-tiles` folder may be deleted), `docs/todo.md`

**Interfaces:** Consumes nothing new; afterwards nothing names `MapTiles`, `fetch_map_tile` or `layers_osrs` (outside history docs).

- [ ] **Step 1: Write the failing check.** `grep -rn "fetch_map_tile\|layers_osrs\|MapTiles" crates` lists matches (expected to be empty after).
- [ ] **Step 2: Remove** the module and functions; `cargo clippy -j 4 --workspace --all-targets -- -D warnings` shows what else is now unused; remove only that.
- [ ] **Step 3: Run.** `CARGO_BUILD_JOBS=4 bash scripts/check.sh --strict`. Expected: "All checks passed.", and the grep of Step 1 prints nothing.
- [ ] **Step 4: Commit.** `git commit -m "mejrs's map pictures and their fetching removed"`.

---

## Task 1 result

**GO** (checked 2026-12-29). Nothing found restricts per-user app fetching or asks for contact first. No terms were found at all, so this is absence of a restriction, not a stated permission.

API page (https://archive.openrs2.org/api):

- "All endpoints accept requests from any origin. Range requests are not supported by any endpoint."
- On `/caches/<scope>/archives/<archive>/groups/<group>/versions/<version>/checksums/<checksum>.dat`: "This is faster than the previous endpoint as it doesn't need to look the group's version and checksum up in the JS5 index. If you need to download more than a handful of groups, you should use this endpoint."

Front page (https://archive.openrs2.org/):

- "Please contact Graham in OpenRS2's Discord server if you have data (old clients/gamepacks, loaders, native libraries, caches and XTEA keys - ideally original or only lightly modified copies) to contribute." (Contact is asked of contributors only.)
- Under Mirroring: "An rsync server is available at `rsync://archive.openrs2.org/pub`. Daily Postgres dumps are available in the `db` subdirectory in the custom dump format."

Rate limits, attribution, app or automated traffic, contact before use: nothing said. The only attribution-like text is the site thanking its own sources. Responses carry `Cache-Control` (`max-age=900` on `/caches.json`, `max-age=86400` on a group) and no rate-limit headers were seen.

The OpenRS2 repository's ISC licence covers its software, not the archive service or the game data.

Looked at: the front page, `/api`, `/caches`, `/keys`, `/pub/` and `/pub/docs/` listings; `/robots.txt`, `/terms`, `/faq`, `/about`, `/contact`, `/legal`, `/privacy` (all 404); in github.com/openrs2/openrs2 the README, LICENSE, CONTRIBUTING, `share/doc/faq.md` and the web server source (no rate limiting in `WebServer.kt`); an issue search for "rate limit" (no results). The Discord server was not read.

**Follow-up for the fetch code (advice from OpenRS2, not a condition):** `crates/osrs-js5/src/openrs2.rs` builds the by-cache-id group URL. A map view fetches more than "a handful" of groups, so map fetches should use the `versions/<version>/checksums/<checksum>` URL, with both values taken from the index 5 reference table.
