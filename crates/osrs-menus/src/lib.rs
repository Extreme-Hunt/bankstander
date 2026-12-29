//! Item, NPC and object right-click menu options, built at run time from the newest
//! oldschool/live cache on OpenRS2: the item definitions (index 2, group 10), NPC
//! definitions (index 2, group 9) and object (loc) definitions (index 2, group 6), split
//! into files by the index-2 reference table. With them, the world map's place names:
//! the map elements (index 2, group 35) named by the icons of the world map's areas
//! (index 19, group 1), when those read as expected (else the index has no labels).
//!
//! The result is a small name -> options index saved on the device next to the fonts,
//! with a list of the NPCs as the game's highlights name them (see [`NpcTag`]).
//!
//! The group trailer and the definition loaders follow RuneLite (BSD-2-Clause); its
//! notice is in osrs-js5/src/lib.rs and THIRD-PARTY-NOTICES.txt.
//! No Jagex data is bundled or committed: tests synthesise definitions.

mod archive;
mod areadef;
mod itemdef;
mod npcdef;
mod objdef;
mod worldmap;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use osrs_js5::{format_err, latest_cache, CacheInfo, GroupInfo, OpenRs2, RefTable};
use serde::{Deserialize, Serialize};

pub use archive::split_group;
pub use areadef::{decode_area, AreaDef};
pub use itemdef::{decode_item, ItemDef, Param, WORN_PARAMS};
pub use npcdef::{decode_npc, NpcDef};
pub use objdef::{decode_object, ObjectDef};
pub use worldmap::{decode_compositemap, MapIcon};

pub use osrs_js5::{CachesJson, Validators};

/// A failed download or malformed data: the shared JS5 error.
pub type MenuError = osrs_js5::Js5Error;

/// The config index, its reference table (in index 255), and its groups used here.
const CONFIG: u32 = 2;
const OBJECTS: u32 = 6;
const NPCS: u32 = 9;
const ITEMS: u32 = 10;
/// The world map's elements (their texts), in the config index.
const AREAS: u32 = 35;
/// The world map index; its groups 0 (each area's details) and 1 (each area's
/// composite: squares, zones, icons) hold a file per map area, in the same order.
const WORLDMAP: u32 = 19;
const WORLDMAP_DETAILS: u32 = 0;
const WORLDMAP_COMPOSITE: u32 = 1;

const FILE: &str = "menus.json";
/// Bumped when the saved shape changes; an older file then loads as `None`, and the app,
/// seeing it is of an older format ([`older_index`]), builds it again at start-up (format
/// 3 is used meanwhile, without its labels: [`parse_older_index`]). 2: inventory options kept per slot, with sub-ops.
/// 3: object (loc) actions added. (The map labels and NPC tags came later without a bump:
/// an older index reads as having none, and an older app ignores them.) 4: map labels where
/// the place is in the world, not where the world map draws it (dungeons moved).
const FORMAT: u32 = 4;

/// The option the client adds to every inventory menu, after option 3.
pub const USE: &str = "Use";
/// The option the client puts first in the worn (equipment) menu.
pub const REMOVE: &str = "Remove";

/// An item's options, without empty or "Hidden" entries and without repeats.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemMenus {
    /// Inventory options per slot (options 1..5), each slot holding the options of
    /// every definition with this name. Option 5 is the drop slot (Drop, Destroy, ...).
    pub inventory: [Vec<String>; 5],
    /// Sub-options per inventory slot (the options under option 1..5, e.g. teleport
    /// destinations under "Rub"). A swap line may name them too, as main entries.
    pub sub_ops: [Vec<String>; 5],
    /// Worn options in game order.
    pub worn: Vec<String>,
    pub ground: Vec<String>,
}

impl ItemMenus {
    /// Menus from one option per inventory slot (`""`: none) and the worn options.
    pub fn from_ops(inventory: [&str; 5], worn: &[&str]) -> ItemMenus {
        let slot = |o: &str| if o.is_empty() { Vec::new() } else { vec![o.to_owned()] };
        ItemMenus {
            inventory: inventory.map(slot),
            sub_ops: Default::default(),
            worn: worn.iter().map(|o| o.to_string()).collect(),
            ground: Vec::new(),
        }
    }

    /// The options of inventory slots `slots`, in slot order, each once.
    fn ops(&self, slots: std::ops::Range<usize>) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for o in self.inventory[slots].iter().flatten() {
            if !out.contains(o) {
                out.push(o.clone());
            }
        }
        out
    }

    /// Every sub-option, in slot order, each once.
    pub fn sub_op_list(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for o in self.sub_ops.iter().flatten() {
            if !out.contains(o) {
                out.push(o.clone());
            }
        }
        out
    }

    /// Every inventory option from the cache, in slot order.
    #[cfg(test)]
    pub fn inventory_ops(&self) -> Vec<String> {
        self.ops(0..5)
    }

    /// Inventory options 1..4: those the bank's inventory side shows too (not the drop
    /// slot).
    pub fn bank_side_ops(&self) -> Vec<String> {
        self.ops(0..4)
    }

    /// The inventory menu as the client builds it: options 1..3, "Use", options 4..5.
    /// (Examine and Cancel follow in game but are never part of a swap line.)
    pub fn inventory_menu(&self) -> Vec<String> {
        let mut out = self.ops(0..3);
        out.retain(|o| o != USE);
        out.push(USE.to_owned());
        for o in self.ops(3..5) {
            if !out.contains(&o) {
                out.push(o);
            }
        }
        out
    }

    /// The worn (equipment) menu: "Remove", then the worn options. Empty when the item
    /// has no worn options.
    pub fn worn_menu(&self) -> Vec<String> {
        if self.worn.is_empty() {
            return Vec::new();
        }
        let mut out = vec![REMOVE.to_owned()];
        out.extend(self.worn.iter().filter(|o| o.as_str() != REMOVE).cloned());
        out
    }
}

/// A place name on the game's world map: a map element's text where an icon puts it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MapLabel {
    /// On one line (the game's line breaks are spaces), trimmed, never empty.
    pub name: String,
    /// The world tile it is at.
    pub x: u32,
    pub y: u32,
    pub plane: u8,
    /// Its text size: [`LABEL_SMALL`], [`LABEL_MEDIUM`] or [`LABEL_LARGE`].
    pub size: u8,
}

/// A map label's text sizes. Large ones name oceans and kingdoms.
pub const LABEL_SMALL: u8 = 0;
pub const LABEL_MEDIUM: u8 = 1;
pub const LABEL_LARGE: u8 = 2;

/// An NPC as a "Tag all" highlight names it: the name the game shows and its right-click
/// options. NPCs sharing a name with other options are other tags.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NpcTag {
    /// With the combat level, as the game shows it (see [`shown_npc_name`]).
    pub name: String,
    /// Options 1..5 in their slots; a missing, blank or "Hidden" one is empty.
    pub options: [String; 5],
}

/// An NPC's name as the game shows and saves it: "Goblin (level-2)", or just the name
/// for one without a combat level.
pub fn shown_npc_name(name: &str, combat: u16) -> String {
    match combat {
        0 => name.to_owned(),
        _ => format!("{name} (level-{combat})"),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MenuIndex {
    format: u32,
    /// The OpenRS2 cache id it was built from.
    pub cache_id: u32,
    /// That cache's game build, when OpenRS2 lists one.
    pub build: Option<u32>,
    /// Definitions that failed to decode and were left out.
    pub skipped: u32,
    /// By lower-cased name.
    items: BTreeMap<String, ItemMenus>,
    npcs: BTreeMap<String, Vec<String>>,
    /// Objects with a name and at least one action.
    objects: BTreeMap<String, Vec<String>>,
    /// The world map's place names; `None` when they weren't built (an index saved
    /// before they were, or a cache whose map data didn't read as expected).
    #[serde(default)]
    labels: Option<Vec<MapLabel>>,
    /// Every distinct [`NpcTag`], by name (any case) then options; `None` in an index
    /// saved before they were kept.
    #[serde(default)]
    npc_tags: Option<Vec<NpcTag>>,
}

impl MenuIndex {
    /// The options of the item named `name` (any case).
    pub fn item(&self, name: &str) -> Option<&ItemMenus> {
        self.items.get(&key(name))
    }

    /// The options of the NPC named `name` (any case).
    pub fn npc(&self, name: &str) -> Option<&[String]> {
        self.npcs.get(&key(name)).map(Vec::as_slice)
    }

    /// The actions of the object named `name` (any case), e.g. "Bank booth".
    pub fn object(&self, name: &str) -> Option<&[String]> {
        self.objects.get(&key(name)).map(Vec::as_slice)
    }

    /// An index of these menus (names in any case), e.g. for tests elsewhere.
    pub fn from_parts(
        cache_id: u32,
        build: Option<u32>,
        items: impl IntoIterator<Item = (String, ItemMenus)>,
        npcs: impl IntoIterator<Item = (String, Vec<String>)>,
    ) -> MenuIndex {
        MenuIndex {
            format: FORMAT,
            cache_id,
            build,
            skipped: 0,
            items: items.into_iter().map(|(k, v)| (key(&k), v)).collect(),
            npcs: npcs.into_iter().map(|(k, v)| (key(&k), v)).collect(),
            objects: BTreeMap::new(),
            labels: None,
            npc_tags: None,
        }
    }

    /// This index with these objects (names in any case) added.
    pub fn with_objects(mut self, objects: impl IntoIterator<Item = (String, Vec<String>)>) -> MenuIndex {
        self.objects.extend(objects.into_iter().map(|(k, v)| (key(&k), v)));
        self
    }

    /// This index with these map labels (`None`: not built).
    pub fn with_labels(mut self, labels: Option<Vec<MapLabel>>) -> MenuIndex {
        self.labels = labels;
        self
    }

    /// This index with these NPC tags (`None`: an index saved before they were kept),
    /// e.g. for tests elsewhere.
    pub fn with_npc_tags(mut self, tags: Option<Vec<NpcTag>>) -> MenuIndex {
        self.npc_tags = tags;
        self
    }

    /// The world map's place names, if they were built.
    pub fn labels(&self) -> Option<&[MapLabel]> {
        self.labels.as_deref()
    }

    /// The NPCs a highlight can name, if the index has them.
    pub fn npc_tags(&self) -> Option<&[NpcTag]> {
        self.npc_tags.as_deref()
    }

    pub fn item_count(&self) -> usize {
        self.items.len()
    }

    pub fn npc_count(&self) -> usize {
        self.npcs.len()
    }

    #[cfg(test)]
    pub fn object_count(&self) -> usize {
        self.objects.len()
    }

    /// Builds the index from the decompressed index-2 reference table and groups 10
    /// (items), 9 (NPCs) and 6 (objects).
    pub fn build(
        cache: CacheInfo,
        reftable: &[u8],
        items: &[u8],
        npcs: &[u8],
        objects: &[u8],
    ) -> Result<MenuIndex, MenuError> {
        let table = RefTable::parse(reftable)?;
        let (item_defs, item_skips) = decode_all(&table, ITEMS, items, "item", decode_item)?;
        let (npc_defs, npc_skips) = decode_all(&table, NPCS, npcs, "NPC", decode_npc)?;
        let (obj_defs, obj_skips) = decode_all(&table, OBJECTS, objects, "object", decode_object)?;
        let mut ix = MenuIndex {
            format: FORMAT,
            cache_id: cache.id,
            build: cache.build,
            skipped: item_skips + npc_skips + obj_skips,
            items: BTreeMap::new(),
            npcs: BTreeMap::new(),
            objects: BTreeMap::new(),
            labels: None,
            npc_tags: None,
        };
        // Definitions sharing a name (charges, variants) are merged slot by slot, so
        // the result keeps the game's order: e.g. "Drop" and "Destroy" both stay last.
        let mut items: BTreeMap<String, ([Slots; 3], [Vec<String>; 5])> = BTreeMap::new();
        for d in item_defs.iter().filter(|d| !d.is_template_copy() && named(&d.name)) {
            let ([inv, worn, ground], subs) = items.entry(key(&d.name)).or_default();
            inv.add(&d.inventory);
            worn.add(&d.worn_slots());
            ground.add(&d.ground);
            for (all, these) in subs.iter_mut().zip(&d.sub_ops) {
                for o in these {
                    if !all.contains(o) {
                        all.push(o.clone());
                    }
                }
            }
        }
        ix.items = items
            .into_iter()
            .map(|(k, ([inv, worn, ground], sub_ops))| {
                (k, ItemMenus { inventory: inv.slots5(), sub_ops, worn: worn.list(), ground: ground.list() })
            })
            .collect();
        let mut npcs: BTreeMap<String, Slots> = BTreeMap::new();
        for d in npc_defs.iter().filter(|d| named(&d.name)) {
            npcs.entry(key(&d.name)).or_default().add(&d.options);
        }
        ix.npcs = npcs.into_iter().map(|(k, s)| (k, s.list())).collect();
        ix.npc_tags = Some(npc_tags(&npc_defs));
        // Most objects (walls, scenery) have no actions: only named ones with some are
        // kept, so the saved index stays small.
        let mut objects: BTreeMap<String, Slots> = BTreeMap::new();
        for d in obj_defs.iter().filter(|d| named(&d.name)) {
            objects.entry(key(&d.name)).or_default().add(&d.actions);
        }
        ix.objects = objects.into_iter().map(|(k, s)| (k, s.list())).filter(|(_, v)| !v.is_empty()).collect();
        Ok(ix)
    }
}

/// How names are looked up: the swap file matches them in any case.
fn key(name: &str) -> String {
    name.trim().to_lowercase()
}

/// A real name: the client's "null" (no name) and blanks are not.
fn named(name: &str) -> bool {
    !name.trim().is_empty() && name != "null"
}

/// A real option: blank and "Hidden" ones are none.
fn is_option(o: &str) -> bool {
    !o.trim().is_empty() && !o.eq_ignore_ascii_case("hidden")
}

/// Each named definition's tag, each once, by name (any case) then options.
fn npc_tags(defs: &[NpcDef]) -> Vec<NpcTag> {
    let tags: BTreeSet<(String, [String; 5], String)> = defs
        .iter()
        .filter(|d| named(&d.name))
        .map(|d| {
            let name = shown_npc_name(&d.name, d.combat);
            let options = d.options.clone().map(|o| o.filter(|o| is_option(o)).unwrap_or_default());
            (name.to_lowercase(), options, name)
        })
        .collect();
    tags.into_iter().map(|(_, options, name)| NpcTag { name, options }).collect()
}

/// The options of one menu, per slot, from every definition of one name.
#[derive(Default)]
struct Slots(Vec<Vec<String>>);

impl Slots {
    /// Adds one definition's options (see [`is_option`]).
    fn add(&mut self, options: &[Option<String>]) {
        if self.0.len() < options.len() {
            self.0.resize(options.len(), Vec::new());
        }
        for (slot, o) in self.0.iter_mut().zip(options) {
            match o {
                Some(o) if is_option(o) && !slot.contains(o) => slot.push(o.clone()),
                _ => {}
            }
        }
    }

    /// The first five slots as they are.
    fn slots5(self) -> [Vec<String>; 5] {
        let mut out: [Vec<String>; 5] = Default::default();
        for (o, slot) in out.iter_mut().zip(self.0) {
            *o = slot;
        }
        out
    }

    /// Slot by slot, each option once.
    fn list(self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for o in self.0.into_iter().flatten() {
            if !out.contains(&o) {
                out.push(o);
            }
        }
        out
    }
}

/// Splits group `group` into its files (ids from the reference table) and decodes each.
/// A definition that fails is left out and counted; more than 1% failing fails all.
/// Returns the definitions decoded and the count that failed. (The map decodes its loc
/// definitions with it.)
pub fn decode_all<T>(
    table: &RefTable,
    group: u32,
    data: &[u8],
    noun: &str,
    decode: fn(u32, &[u8]) -> Result<T, MenuError>,
) -> Result<(Vec<T>, u32), MenuError> {
    let info = table.group(group).ok_or_else(|| format_err(format!("reference table has no group {group}")))?;
    let files = split_group(data, info.files.len())?;
    let mut defs = Vec::with_capacity(files.len());
    let mut failed = 0u32;
    let mut first_error = None;
    for (&id, b) in info.files.iter().zip(&files) {
        match decode(id, b) {
            Ok(d) => defs.push(d),
            Err(e) => {
                failed += 1;
                first_error.get_or_insert(e);
            }
        }
    }
    let total = files.len();
    if failed as usize * 100 > total {
        let e = first_error.map(|e| e.to_string()).unwrap_or_default();
        return Err(format_err(format!("{failed} of {total} {noun} definitions failed to decode (first: {e})")));
    }
    Ok((defs, failed))
}

/// OpenRS2's `caches.json`, unless it is still the one `since` came with (see
/// [`OpenRs2::caches_json_since`]).
pub fn fetch_caches_json(since: &Validators) -> Result<CachesJson, MenuError> {
    OpenRs2::new().caches_json_since(since)
}

/// Where a build gets one cache's reference tables and groups: OpenRS2 (tests use their
/// own).
pub trait CacheSource {
    /// Index `archive`'s reference table, decompressed.
    fn reference_table(&self, archive: u32) -> Result<Vec<u8>, MenuError>;
    /// Group `g` of index `archive`, decompressed (checked against its CRC).
    fn group(&self, archive: u32, g: &GroupInfo) -> Result<Vec<u8>, MenuError>;
}

/// One cache on OpenRS2.
struct Remote {
    rs2: OpenRs2,
    cache: u32,
}

impl CacheSource for Remote {
    fn reference_table(&self, archive: u32) -> Result<Vec<u8>, MenuError> {
        self.rs2.reference_table(self.cache, archive)
    }

    fn group(&self, archive: u32, g: &GroupInfo) -> Result<Vec<u8>, MenuError> {
        self.rs2.group(self.cache, archive, g)
    }
}

/// Builds the index from the newest live cache listed in `caches_json`.
pub fn fetch_index_with(caches_json: &str) -> Result<MenuIndex, MenuError> {
    let cache = latest_cache(caches_json)?;
    build_from(cache, &Remote { rs2: OpenRs2::new(), cache: cache.id })
}

/// Builds the index of `cache` from `src`: the config index's reference table and groups
/// 10, 9 and 6 (failing if any fails), then the map labels (see [`fetch_labels`]; any
/// failure there is an index without labels).
pub fn build_from(cache: CacheInfo, src: &impl CacheSource) -> Result<MenuIndex, MenuError> {
    let in_cache = |e: MenuError| format_err(format!("cache {}: {e}", cache.id));
    let reftable = src.reference_table(CONFIG)?;
    let table = RefTable::parse(&reftable).map_err(in_cache)?;
    let group = |id| {
        let g = table.group(id).ok_or_else(|| format_err(format!("cache {}: the reference table has no group {id}", cache.id)))?;
        src.group(CONFIG, g)
    };
    let (items, npcs, objects) = (group(ITEMS)?, group(NPCS)?, group(OBJECTS)?);
    let ix = MenuIndex::build(cache, &reftable, &items, &npcs, &objects).map_err(in_cache)?;
    Ok(ix.with_labels(fetch_labels(&table, src).ok()))
}

/// The world map's place names: index 19's reference table, then (once it has the shape
/// expected: as many composite files as area details) config group 35 and index 19 group
/// 1. Three downloads.
fn fetch_labels(config: &RefTable, src: &impl CacheSource) -> Result<Vec<MapLabel>, MenuError> {
    let areas = config.group(AREAS).ok_or_else(|| format_err(format!("the config index has no group {AREAS}")))?;
    let worldmap = RefTable::parse(&src.reference_table(WORLDMAP)?)?;
    let group = |id| worldmap.group(id).ok_or_else(|| format_err(format!("the world map index has no group {id}")));
    let (details, composite) = (group(WORLDMAP_DETAILS)?, group(WORLDMAP_COMPOSITE)?);
    if details.files.len() != composite.files.len() {
        return Err(format_err(format!("the world map has {} areas but {} composite files", details.files.len(), composite.files.len())));
    }
    let area_bytes = src.group(CONFIG, areas)?;
    let composite_bytes = src.group(WORLDMAP, composite)?;
    decode_labels(areas, &area_bytes, composite, &composite_bytes)
}

/// The labels of config group 35 (`areas`, its bytes `area_bytes`) and index 19 group 1
/// (`composite`, its bytes `composite_bytes`): every icon whose element has a name. Each
/// composite file must read to its exact end; an element that fails to decode is left
/// out (its icons name nothing). No label at all is a failure: the data wasn't what it
/// seemed (every element dropped, say), and an index without labels says so.
pub fn decode_labels(areas: &GroupInfo, area_bytes: &[u8], composite: &GroupInfo, composite_bytes: &[u8]) -> Result<Vec<MapLabel>, MenuError> {
    let mut named: BTreeMap<u32, (String, u8)> = BTreeMap::new();
    for (&id, b) in areas.files.iter().zip(split_group(area_bytes, areas.files.len())?) {
        let Ok(d) = decode_area(id, &b) else { continue };
        let name = d.name.map(|n| n.replace("<br>", " ").split_whitespace().collect::<Vec<_>>().join(" "));
        if let Some(name) = name.filter(|n| !n.is_empty()) {
            named.insert(id, (name, d.size));
        }
    }
    let mut labels = Vec::new();
    for (&area, b) in composite.files.iter().zip(split_group(composite_bytes, composite.files.len())?) {
        for icon in decode_compositemap(area, &b)? {
            if let Some((name, size)) = icon.element.and_then(|e| named.get(&e)) {
                labels.push(MapLabel { name: name.clone(), x: icon.x, y: icon.y, plane: icon.plane, size: *size });
            }
        }
    }
    if labels.is_empty() {
        return Err(format_err("the world map has no place names"));
    }
    Ok(labels)
}

/// The id of the newest live cache `caches_json` lists.
pub fn newest_cache_id(caches_json: &str) -> Result<u32, MenuError> {
    latest_cache(caches_json).map(|c| c.id)
}

/// Where the index is saved in `dir`: `dir/menus.json`.
pub fn index_path(dir: &Path) -> std::path::PathBuf {
    dir.join(FILE)
}

/// The index as [`load_index`] reads it. The app writes it (whole, through its one atomic
/// write) to [`index_path`].
pub fn index_bytes(index: &MenuIndex) -> std::io::Result<Vec<u8>> {
    serde_json::to_vec(index).map_err(std::io::Error::other)
}

/// The saved index; `None` if it is missing, unreadable or of another format.
pub fn load_index(dir: &Path) -> Option<MenuIndex> {
    parse_index(&std::fs::read(index_path(dir)).ok()?)
}

/// An index as [`index_bytes`] wrote it; `None` if it is not one, or of another format.
pub fn parse_index(bytes: &[u8]) -> Option<MenuIndex> {
    serde_json::from_slice::<MenuIndex>(bytes).ok().filter(|ix| ix.format == FORMAT)
}

/// Whether `bytes` are an index an older app saved (of a format before this one's): the
/// menus were built, and are to be built again. Not one saved by a newer app (that one
/// keeps its file), and not a file that isn't an index.
pub fn older_index(bytes: &[u8]) -> bool {
    #[derive(Deserialize)]
    struct Saved {
        format: u32,
    }
    serde_json::from_slice::<Saved>(bytes).is_ok_and(|s| s.format < FORMAT)
}

/// The format before this one, whose shape is this one's: only its labels differ (where
/// the world map draws each place, not where it is).
const FORMAT_DRAWN_LABELS: u32 = 3;

/// An index an older app saved that can be used until it is built again: format 3, read
/// without its labels (they are where the world map draws each place). `None` for any
/// other bytes; earlier formats' shapes differ.
pub fn parse_older_index(bytes: &[u8]) -> Option<MenuIndex> {
    let ix = serde_json::from_slice::<MenuIndex>(bytes).ok().filter(|ix| ix.format == FORMAT_DRAWN_LABELS)?;
    Some(ix.with_labels(None))
}

#[cfg(test)]
mod testutil;

#[cfg(test)]
mod no_panic_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{compositemap, square_at, Def};
    use osrs_js5::testutil::{group, reftable_with, TestGroup};

    const CACHE: CacheInfo = CacheInfo { id: 2778, build: Some(243) };

    type Files = [(u32, Vec<u8>)];

    /// The reference table and groups 10, 9 and 6 holding these files (one unnamed
    /// object: a group has at least one file).
    fn build(items: &Files, npcs: &Files) -> Result<MenuIndex, MenuError> {
        build_with_objects(items, npcs, &[(0, Def::new().done())])
    }

    /// The reference table and groups 10, 9 and 6 holding these files.
    fn build_with_objects(items: &Files, npcs: &Files, objects: &Files) -> Result<MenuIndex, MenuError> {
        let ids = |fs: &Files| fs.iter().map(|f| f.0).collect();
        let table = reftable_with(
            7,
            0,
            &[
                TestGroup { id: OBJECTS, name_hash: 0, files: ids(objects) },
                TestGroup { id: NPCS, name_hash: 0, files: ids(npcs) },
                TestGroup { id: ITEMS, name_hash: 0, files: ids(items) },
            ],
        );
        // A group of one file is that file, with no trailer (`split_group`).
        let files = |fs: &Files| match fs {
            [(_, only)] => only.clone(),
            _ => group(&fs.iter().map(|f| f.1.as_slice()).collect::<Vec<_>>(), 2),
        };
        MenuIndex::build(CACHE, &table, &files(items), &files(npcs), &files(objects))
    }

    fn strings(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    fn sample() -> MenuIndex {
        let items = vec![
            (
                0,
                // As in the live cache (2778): option 1 empty, Wear is option 2.
                Def::new()
                    .name("Ardougne cloak 3")
                    .op(36)
                    .s("Wear")
                    .op(37)
                    .s("Monastery Teleport")
                    .op(38)
                    .s("Farm Teleport")
                    .params(&[(451, "Kandarin Monastery"), (452, "Ardougne Farm")])
                    .done(),
            ),
            // A noted copy has no menus of its own.
            (1, Def::new().name("Ardougne cloak 3").op(97).u16(0).op(98).u16(799).done()),
            // Same name again: its options are merged in, without repeats.
            (
                2,
                Def::new()
                    .name("ardougne cloak 3")
                    .op(35)
                    .s("Rub")
                    .op(36)
                    .s("Wear")
                    .op(39)
                    .s("Destroy")
                    .op(43)
                    .u8(0)
                    .u8(1)
                    .s("Monastery")
                    .u8(2)
                    .s("Farm")
                    .u8(0)
                    .done(),
            ),
            (3, Def::new().name("Lobster").op(35).s("Eat").op(36).s("HIDDEN").done()),
            (4, Def::new().op(35).s("Nameless").done()),
        ];
        let npcs = vec![
            (0, Def::new().name("Banker").op(30).s("Talk-to").op(32).s("Bank").op(33).s("Collect").done()),
            (5, Def::new().name("Banker").op(30).s("Talk-to").op(31).s("Help").done()),
        ];
        build(&items, &npcs).unwrap()
    }

    #[test]
    fn index_lookup_case_insensitive() {
        let ix = sample();
        assert_eq!((ix.cache_id, ix.build, ix.skipped), (2778, Some(243), 0));
        let cloak = ix.item("ARDOUGNE CLOAK 3").unwrap();
        // Merged slot by slot: the second definition's options join their slots.
        let slots = [strings(&["Rub"]), strings(&["Wear"]), strings(&["Monastery Teleport"]), strings(&["Farm Teleport"]), strings(&["Drop", "Destroy"])];
        assert_eq!(cloak.inventory, slots);
        assert_eq!(cloak.inventory_menu(), strings(&["Rub", "Wear", "Monastery Teleport", "Use", "Farm Teleport", "Drop", "Destroy"]));
        assert_eq!(cloak.worn, strings(&["Kandarin Monastery", "Ardougne Farm"]));
        assert_eq!(cloak.sub_ops[0], strings(&["Monastery", "Farm"]), "sub-ops of option 1 (Rub)");
        assert_eq!(cloak.sub_op_list(), strings(&["Monastery", "Farm"]));
        assert_eq!(cloak.ground, strings(&["Take"]));
        assert_eq!(ix.item("lobster").unwrap().inventory_ops(), strings(&["Eat", "Drop"]), "Hidden is dropped");
        assert_eq!(ix.npc("banker").unwrap(), strings(&["Talk-to", "Help", "Bank", "Collect"]), "slot order");
        assert!(ix.item("null").is_none() && ix.item("Banker").is_none() && ix.npc("Lobster").is_none());
        assert_eq!((ix.item_count(), ix.npc_count()), (2, 1));
    }

    #[test]
    fn index_object_lookup() {
        let items = vec![(0, Def::new().name("Lobster").op(35).s("Eat").done())];
        let npcs = vec![(0, Def::new().name("Banker").op(30).s("Talk-to").done())];
        // File ids ascend, as in a reference table.
        let objects = vec![
            // No name, or no actions: left out of the index.
            (1, Def::new().op(30).s("Open").done()),
            (2, Def::new().name("Wall").done()),
            (3, Def::new().name("Rock").op(30).s("hidden").done()),
            (10583, Def::new().name("Bank booth").op(31).s("Bank").op(32).s("Collect").done()),
            // Another booth: its actions are merged in slot order, without repeats.
            (10584, Def::new().name("bank booth").op(30).s("Use").op(31).s("Bank").op(33).s("Hidden").done()),
            (26263, Def::new().name("Spirit tree").op(30).s("Talk-to").op(31).s("Travel").done()),
        ];
        let ix = build_with_objects(&items, &npcs, &objects).unwrap();
        assert_eq!(ix.object("BANK BOOTH").unwrap(), strings(&["Use", "Bank", "Collect"]));
        assert_eq!(ix.object("Spirit tree").unwrap(), strings(&["Talk-to", "Travel"]));
        assert!(ix.object("Wall").is_none() && ix.object("Rock").is_none() && ix.object("null").is_none());
        assert!(ix.object("Banker").is_none() && ix.npc("Bank booth").is_none());
        assert_eq!(ix.object_count(), 2);
        // A broken object definition in a few is skipped and counted, as for items.
        let mut many: Vec<_> = (0..100).map(|i| (i, Def::new().name("Door").op(30).s("Open").done())).collect();
        many[7] = (7, Def::new().name("Broken").op(3).done());
        let ix = build_with_objects(&items, &npcs, &many).unwrap();
        assert_eq!(ix.skipped, 1);
        assert_eq!(ix.object("door").unwrap(), strings(&["Open"]));
        many[8] = (8, Def::new().name("Broken").op(3).done());
        let e = build_with_objects(&items, &npcs, &many).unwrap_err();
        assert!(e.to_string().contains("2 of 100 object"), "{e}");
        // from_parts + with_objects, for tests elsewhere.
        let ix = MenuIndex::from_parts(1, None, [], []).with_objects([("Bank chest".into(), strings(&["Use"]))]);
        assert_eq!(ix.object("bank chest").unwrap(), strings(&["Use"]));
    }

    #[test]
    fn unknown_opcode_fails_that_entry_only() {
        let good = |i: u32| (i, Def::new().name(&format!("Item {i}")).op(35).s("Use").done());
        let bad = |i: u32| (i, Def::new().name("Broken").op(10).done());
        let npcs = vec![(0, Def::new().name("Man").done()), (1, Def::new().name("Woman").done())];
        // One bad item in 100: left out and counted.
        let mut items: Vec<_> = (0..99).map(good).collect();
        items.push(bad(99));
        let ix = build(&items, &npcs).unwrap();
        assert_eq!(ix.skipped, 1);
        assert_eq!(ix.item_count(), 99);
        assert!(ix.item("Broken").is_none());
        assert_eq!(ix.item("item 5").unwrap().inventory_ops(), strings(&["Use", "Drop"]));
        // Two in 100 is over 1%: the whole build fails.
        items[0] = bad(0);
        let e = build(&items, &npcs).unwrap_err();
        assert!(e.to_string().contains("2 of 100 item"), "{e}");
        // The same for NPCs.
        let npcs = vec![(0, Def::new().name("Man").op(3).done()), (1, Def::new().name("Woman").done())];
        assert!(build(&items[1..], &npcs).is_err());
    }

    #[test]
    fn build_needs_all_groups_in_the_table() {
        let table = reftable_with(6, 0, &[TestGroup { id: ITEMS, name_hash: 0, files: vec![0, 1] }]);
        let items = group(&[&[0], &[0]], 1);
        let e = MenuIndex::build(CACHE, &table, &items, &[], &[]).unwrap_err();
        assert!(e.to_string().contains("group 9"), "{e}");
    }

    fn scratch(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("osrs-menus-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    /// The index written as the app writes it (here without its atomic write).
    fn save_index(dir: &Path, ix: &MenuIndex) -> std::io::Result<()> {
        std::fs::create_dir_all(dir)?;
        std::fs::write(index_path(dir), index_bytes(ix)?)
    }

    #[test]
    fn save_load_roundtrip_and_corrupt_is_none() {
        let dir = scratch("save");
        assert_eq!(load_index(&dir), None, "missing");
        let ix = sample();
        save_index(&dir, &ix).unwrap();
        assert_eq!(load_index(&dir), Some(ix.clone()));
        // Saving again replaces it.
        let mut other = ix.clone();
        other.cache_id = 3000;
        save_index(&dir, &other).unwrap();
        assert_eq!(load_index(&dir).unwrap().cache_id, 3000);
        // Cut short, not JSON, or another format: None.
        let text = std::fs::read_to_string(dir.join(FILE)).unwrap();
        std::fs::write(dir.join(FILE), &text[..text.len() / 2]).unwrap();
        assert_eq!(load_index(&dir), None, "truncated");
        std::fs::write(dir.join(FILE), b"\xff\xfe garbage").unwrap();
        assert_eq!(load_index(&dir), None, "garbage");
        std::fs::write(dir.join(FILE), text.replacen(&format!("\"format\":{FORMAT}"), "\"format\":99", 1)).unwrap();
        assert_eq!(load_index(&dir), None, "another format");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The client's own lines: `Grimy ranarr weed,Clean,Use,Drop`,
    /// `Kandarin headgear 4,Teleport,Wear,Use,Drop`,
    /// `Sailors' amulet,Teleport,Wear,Use,Check,Destroy`; worn: Remove first.
    #[test]
    fn inventory_menu_puts_use_after_option_3_and_worn_menu_starts_with_remove() {
        let menu = |ops: [&str; 5]| ItemMenus::from_ops(ops, &[]).inventory_menu();
        assert_eq!(menu(["Clean", "", "", "", "Drop"]), strings(&["Clean", "Use", "Drop"]), "fewer than 3 options");
        assert_eq!(menu(["Teleport", "Wear", "", "", "Drop"]), strings(&["Teleport", "Wear", "Use", "Drop"]));
        assert_eq!(menu(["Teleport", "Wear", "", "Check", "Destroy"]), strings(&["Teleport", "Wear", "Use", "Check", "Destroy"]), "op 4 is not Drop");
        // Ardougne cloak 3 in the live cache; the user's line is
        // `Monastery Teleport,Wear,Use,Farm Teleport,Drop`.
        assert_eq!(menu(["", "Wear", "Monastery Teleport", "Farm Teleport", "Drop"]), strings(&["Wear", "Monastery Teleport", "Use", "Farm Teleport", "Drop"]));
        // Amulet of glory(4): Rub is option 4, after Use.
        assert_eq!(menu(["", "Wear", "", "Rub", "Drop"]), strings(&["Wear", "Use", "Rub", "Drop"]));
        assert_eq!(menu(["", "", "", "", "Drop"]), strings(&["Use", "Drop"]));
        let cape = ItemMenus::from_ops(["Wear", "Teleport", "", "", "Drop"], &["Teleport", "Boost"]);
        assert_eq!(cape.worn_menu(), strings(&["Remove", "Teleport", "Boost"]));
        assert!(ItemMenus::from_ops(["Eat", "", "", "", "Drop"], &[]).worn_menu().is_empty(), "not wearable with options");
        assert_eq!(cape.bank_side_ops(), strings(&["Wear", "Teleport"]), "no drop slot");
    }

    fn tag(name: &str, options: [&str; 5]) -> NpcTag {
        NpcTag { name: name.into(), options: options.map(str::to_owned) }
    }

    /// The tags of an index built from these NPC definitions.
    fn tags_of(defs: Vec<Def>) -> Vec<NpcTag> {
        let npcs: Vec<_> = (0..).zip(defs.into_iter().map(Def::done)).collect();
        let items = [(0, Def::new().name("Lobster").done())];
        build(&items, &npcs).unwrap().npc_tags().expect("a build has tags").to_vec()
    }

    #[test]
    fn level_suffix_only_when_nonzero() {
        assert_eq!(shown_npc_name("Testgoblin", 2), "Testgoblin (level-2)");
        assert_eq!(shown_npc_name("Banker", 0), "Banker");
        let got = tags_of(vec![Def::new().name("Testgoblin").op(95).u16(5), Def::new().name("Banker").op(95).u16(0)]);
        assert_eq!(got, [tag("Banker", [""; 5]), tag("Testgoblin (level-5)", [""; 5])]);
    }

    #[test]
    fn tags_keep_slots_and_empties() {
        let got = tags_of(vec![
            Def::new().name("testrat").op(31).s("Attack"),
            Def::new().name("Banker").op(30).s("Talk-to").op(32).s("Bank").op(34).s("Collect"),
            // No name, or the client's "null": no tag.
            Def::new().op(30).s("Talk-to"),
            Def::new().name("null").op(30).s("Talk-to"),
            Def::new().name(" ").op(30).s("Talk-to"),
            Def::new().name("Testman").op(33).s("  "),
        ]);
        // By name in any case.
        let want = [
            tag("Banker", ["Talk-to", "", "Bank", "", "Collect"]),
            tag("Testman", [""; 5]),
            tag("testrat", ["", "Attack", "", "", ""]),
        ];
        assert_eq!(got, want);
    }

    #[test]
    fn same_name_other_options_two_tags() {
        let got = tags_of(vec![
            Def::new().name("Banker").op(30).s("Talk-to").op(32).s("Bank"),
            Def::new().name("Banker"),
            // The same options in other slots are other options.
            Def::new().name("Banker").op(30).s("Talk-to").op(31).s("Bank"),
        ]);
        let want = [
            tag("Banker", [""; 5]),
            tag("Banker", ["Talk-to", "", "Bank", "", ""]),
            tag("Banker", ["Talk-to", "Bank", "", "", ""]),
        ];
        assert_eq!(got, want);
    }

    #[test]
    fn identical_defs_one_tag() {
        let goblin = || Def::new().name("Testgoblin").op(95).u16(2).op(31).s("Attack");
        let got = tags_of(vec![goblin(), Def::new().name("Banker"), goblin(), goblin().op(95).u16(5)]);
        let attack = ["", "Attack", "", "", ""];
        assert_eq!(got, [tag("Banker", [""; 5]), tag("Testgoblin (level-2)", attack), tag("Testgoblin (level-5)", attack)]);
    }

    #[test]
    fn hidden_option_is_empty_slot() {
        let got = tags_of(vec![Def::new().name("Banker").op(30).s("Hidden").op(31).s("HIDDEN").op(32).s("Bank").op(34).s("hidden")]);
        assert_eq!(got, [tag("Banker", ["", "", "Bank", "", ""])]);
    }

    /// An index saved before the tags were kept still loads, with none (and not an empty
    /// list, so the app can say to refresh the menus).
    #[test]
    fn old_index_reads_no_tags() {
        let saved = r#"{"format":4,"cache_id":2778,"build":243,"skipped":0,"items":{},"npcs":{"banker":["Bank"]},"objects":{}}"#;
        let ix = parse_index(saved.as_bytes()).expect("it loads");
        assert_eq!(ix.npc_tags(), None);
        assert_eq!(ix.npc("Banker").unwrap(), strings(&["Bank"]));
        assert_eq!(MenuIndex::from_parts(1, None, [], []).npc_tags(), None);
    }

    /// An index saved before the inventory slots were kept is not used: it loads as
    /// `None`, so the start-up check builds a new one.
    #[test]
    fn old_format_index_is_rejected() {
        let dir = scratch("old-format");
        std::fs::create_dir_all(&dir).unwrap();
        let old = r#"{"format":1,"cache_id":2778,"build":243,"skipped":0,
            "items":{"lobster":{"inventory":["Eat","Drop"],"worn":[],"ground":["Take"]}},"npcs":{}}"#;
        std::fs::write(dir.join(FILE), old).unwrap();
        assert_eq!(load_index(&dir), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn newest_cache_id_of_the_list() {
        let json = |id: u32| {
            format!(r#"[{{"id": {id}, "game": "oldschool", "environment": "live", "builds": [{{"major": 243}}], "timestamp": "2026-12-01T10:15:04Z"}},
                {{"id": 1, "game": "oldschool", "environment": "live", "timestamp": "2020-01-01T00:00:00Z"}}]"#)
        };
        assert_eq!(newest_cache_id(&json(2790)).unwrap(), 2790, "the newest of the list");
        assert!(newest_cache_id("not json").is_err());
    }

    /// A cache held in memory: reference tables by index, groups by (index, group).
    /// Every request is noted, as (255, index) for a reference table.
    #[derive(Default)]
    struct Fake {
        tables: BTreeMap<u32, Vec<u8>>,
        groups: BTreeMap<(u32, u32), Vec<u8>>,
        asked: std::cell::RefCell<Vec<(u32, u32)>>,
    }

    impl CacheSource for Fake {
        fn reference_table(&self, archive: u32) -> Result<Vec<u8>, MenuError> {
            self.asked.borrow_mut().push((255, archive));
            self.tables.get(&archive).cloned().ok_or_else(|| MenuError::Http(format!("no table {archive}")))
        }

        fn group(&self, archive: u32, g: &GroupInfo) -> Result<Vec<u8>, MenuError> {
            self.asked.borrow_mut().push((archive, g.id));
            self.groups.get(&(archive, g.id)).cloned().ok_or_else(|| MenuError::Http(format!("no group {archive}/{}", g.id)))
        }
    }

    type Icon = (Option<u32>, u8, u32, u32);

    /// A cache with one item, one NPC, one object, the map elements `areas` (config group
    /// 35) and a world map of one composite file per entry of `maps` (and as many details).
    fn cache(areas: &Files, maps: &[Vec<u8>]) -> Fake {
        let one = |d: Vec<u8>| vec![(0, d)];
        let (items, npcs, objects) = (one(Def::new().name("Lobster").op(35).s("Eat").done()), one(Def::new().name("Banker").done()), one(Def::new().done()));
        let ids = |fs: &Files| fs.iter().map(|f| f.0).collect();
        // A group of one file is that file, with no trailer (`split_group`).
        let bytes = |fs: &Files| match fs {
            [(_, only)] => only.clone(),
            _ => group(&fs.iter().map(|f| f.1.as_slice()).collect::<Vec<_>>(), 1),
        };
        let mut f = Fake::default();
        f.tables.insert(
            CONFIG,
            reftable_with(
                7,
                0,
                &[
                    TestGroup { id: OBJECTS, name_hash: 0, files: ids(&objects) },
                    TestGroup { id: NPCS, name_hash: 0, files: ids(&npcs) },
                    TestGroup { id: ITEMS, name_hash: 0, files: ids(&items) },
                    TestGroup { id: AREAS, name_hash: 0, files: ids(areas) },
                ],
            ),
        );
        for (id, fs) in [(ITEMS, &items), (NPCS, &npcs), (OBJECTS, &objects)] {
            f.groups.insert((CONFIG, id), bytes(fs));
        }
        f.groups.insert((CONFIG, AREAS), bytes(areas));
        let files: Vec<u32> = (0..maps.len() as u32).collect();
        f.tables.insert(
            WORLDMAP,
            reftable_with(
                6,
                4,
                &[
                    TestGroup { id: WORLDMAP_DETAILS, name_hash: 0, files: files.clone() },
                    TestGroup { id: WORLDMAP_COMPOSITE, name_hash: 0, files },
                    TestGroup { id: 10, name_hash: 0, files: vec![0] },
                ],
            ),
        );
        f.groups.insert((WORLDMAP, WORLDMAP_COMPOSITE), group(&maps.iter().map(Vec::as_slice).collect::<Vec<_>>(), 1));
        f
    }

    fn area(name: &str, size: u8) -> Vec<u8> {
        Def::new().op(1).u16(9).op(3).s(name).op(4).u24(0xffffff).op(6).u8(size).op(8).u8(1).op(19).u16(2).done()
    }

    fn label(name: &str, plane: u8, x: u32, y: u32, size: u8) -> MapLabel {
        MapLabel { name: name.into(), x, y, plane, size }
    }

    /// Two areas: the surface (Testville, its market twice, an unnamed icon, an icon with
    /// no element, Testmoor large, in a square the area doesn't draw) and a cave (on floor
    /// 1, drawn a square west and south of where it is, as dungeons often are).
    fn labelled_cache() -> Fake {
        let areas = [
            (0, area("Testville", LABEL_SMALL)),
            (1, area(" Testville<br>Market ", LABEL_MEDIUM)),
            // Nothing to show: an icon only (a sprite, no name), and a blank name.
            (2, Def::new().op(1).u16(4).op(8).u8(0).done()),
            (3, area("<br>", LABEL_SMALL)),
            (40_000, area("Testmoor", LABEL_LARGE)),
        ];
        let surface: [Icon; 6] = [(Some(0), 0, 3200, 3200), (Some(1), 0, 3210, 3220), (Some(1), 0, 3000, 3000), (Some(2), 0, 3205, 3205), (None, 0, 3201, 3201), (Some(40_000), 0, 3300, 3300)];
        let cave: [Icon; 2] = [(Some(0), 1, 3200, 9600), (Some(3), 0, 3201, 9601)];
        let cave_zones = [(1, 1, (51, 151), (2, 3), (50, 150), (0, 0)), (0, 1, (51, 151), (2, 4), (50, 150), (0, 1))];
        cache(&areas, &[compositemap(&[square_at(50, 50), square_at(46, 46)], &[], &surface), compositemap(&[], &cave_zones, &cave)])
    }

    #[test]
    fn unnamed_icons_skipped() {
        let ix = build_from(CACHE, &labelled_cache()).unwrap();
        let want = [
            label("Testville", 0, 3200, 3200, LABEL_SMALL),
            label("Testville Market", 0, 3210, 3220, LABEL_MEDIUM),
            label("Testville Market", 0, 3000, 3000, LABEL_MEDIUM),
            label("Testmoor", 0, 3300, 3300, LABEL_LARGE),
            label("Testville", 1, 3280, 9688, LABEL_SMALL),
        ];
        assert_eq!(ix.labels(), Some(&want[..]), "named icons only, on one line, trimmed, each with its size, where it is in the world");
        assert_eq!(ix.item("lobster").unwrap().inventory_ops(), strings(&["Eat", "Drop"]), "the menus as ever");
    }

    /// The labels cost three requests, after the menus' four: index 19's reference table,
    /// config group 35, index 19 group 1.
    #[test]
    fn labels_fetched_in_three_requests() {
        let src = labelled_cache();
        build_from(CACHE, &src).unwrap();
        let asked = src.asked.borrow().clone();
        assert_eq!(asked, [(255, CONFIG), (CONFIG, ITEMS), (CONFIG, NPCS), (CONFIG, OBJECTS), (255, WORLDMAP), (CONFIG, AREAS), (WORLDMAP, WORLDMAP_COMPOSITE)]);
        // A menus build that fails asks for no labels.
        let mut src = labelled_cache();
        src.groups.remove(&(CONFIG, NPCS));
        assert!(build_from(CACHE, &src).is_err());
        assert!(!src.asked.borrow().contains(&(255, WORLDMAP)));
    }

    #[test]
    fn structure_mismatch_gives_no_labels() {
        let good = build_from(CACHE, &labelled_cache()).unwrap();
        let without = good.clone().with_labels(None);
        let no_labels = |src: Fake, why: &str| {
            let ix = build_from(CACHE, &src).unwrap_or_else(|e| panic!("{why}: the build fails: {e}"));
            assert_eq!(ix, without, "{why}: no labels, the rest as ever");
        };
        // More composite files than details: not the groups expected.
        let mut src = labelled_cache();
        let files = vec![0, 1];
        src.tables.insert(
            WORLDMAP,
            reftable_with(6, 0, &[TestGroup { id: 0, name_hash: 0, files: vec![0] }, TestGroup { id: 1, name_hash: 0, files }]),
        );
        no_labels(src, "counts differ");
        let mut src = labelled_cache();
        src.tables.insert(WORLDMAP, reftable_with(6, 0, &[TestGroup { id: 1, name_hash: 0, files: vec![0, 1] }]));
        no_labels(src, "no details group");
        let mut src = labelled_cache();
        src.tables.insert(WORLDMAP, b"\x09 not a table".to_vec());
        no_labels(src, "a table that doesn't parse");
        // A composite file with a byte after its icons.
        let mut src = labelled_cache();
        let mut map = compositemap(&[], &[], &[(Some(0), 0, 3200, 3200)]);
        map.push(7);
        src.groups.insert((WORLDMAP, WORLDMAP_COMPOSITE), group(&[&map, &compositemap(&[], &[], &[])], 1));
        no_labels(src, "not to its end");
        // Config without group 35, or a download failing.
        let mut src = labelled_cache();
        let config = RefTable::parse(&src.tables[&CONFIG]).unwrap();
        let keep: Vec<TestGroup> = config.groups.iter().filter(|g| g.id != AREAS).map(|g| TestGroup { id: g.id, name_hash: 0, files: g.files.clone() }).collect();
        src.tables.insert(CONFIG, reftable_with(7, 0, &keep));
        no_labels(src, "no group 35");
        for gone in [(WORLDMAP, WORLDMAP_COMPOSITE), (CONFIG, AREAS)] {
            let mut src = labelled_cache();
            src.groups.remove(&gone);
            no_labels(src, &format!("group {gone:?} not downloaded"));
        }
        let mut src = labelled_cache();
        src.tables.remove(&WORLDMAP);
        no_labels(src, "no world map index");
        // Every element dropped (an opcode this version doesn't know in each): no labels.
        let mut src = labelled_cache();
        let odd: Vec<Vec<u8>> = [0, 1, 2, 3, 40_000].iter().map(|_| Def::new().op(3).s("Testville").op(99).done()).collect();
        src.groups.insert((CONFIG, AREAS), group(&odd.iter().map(Vec::as_slice).collect::<Vec<_>>(), 1));
        no_labels(src, "every element dropped");
        // Icons, but none of a named element.
        let mut src = labelled_cache();
        src.groups.insert((WORLDMAP, WORLDMAP_COMPOSITE), group(&[&compositemap(&[], &[], &[(None, 0, 1, 1)]), &compositemap(&[], &[], &[(Some(2), 0, 1, 1)])], 1));
        no_labels(src, "no named icon");
    }

    #[test]
    fn unknown_opcode_drops_one_element() {
        let mut src = labelled_cache();
        let areas = [(0, area("Testville", LABEL_SMALL)), (1, Def::new().op(3).s("Testville Market").op(99).done())];
        src.groups.insert((CONFIG, AREAS), group(&areas.iter().map(|a| a.1.as_slice()).collect::<Vec<_>>(), 1));
        let config = RefTable::parse(&src.tables[&CONFIG]).unwrap();
        let groups: Vec<TestGroup> = config
            .groups
            .iter()
            .map(|g| TestGroup { id: g.id, name_hash: 0, files: if g.id == AREAS { vec![0, 1] } else { g.files.clone() } })
            .collect();
        src.tables.insert(CONFIG, reftable_with(7, 0, &groups));
        let ix = build_from(CACHE, &src).unwrap();
        let names: Vec<&str> = ix.labels().unwrap().iter().map(|l| l.name.as_str()).collect();
        assert_eq!(names, ["Testville", "Testville"], "the market's element is left out, the rest kept");
    }

    #[test]
    fn index_without_labels_loads_none() {
        // An index saved before the labels were: the same format, no "labels".
        let saved = r#"{"format":4,"cache_id":2778,"build":243,"skipped":0,"items":{},"npcs":{"banker":["Bank"]},"objects":{}}"#;
        let ix = parse_index(saved.as_bytes()).expect("it loads");
        assert_eq!((ix.labels(), ix.npc("Banker")), (None, Some(&strings(&["Bank"])[..])), "without labels, the rest as saved");
        // Format 3's labels are where the world map draws them: not loaded, so built again.
        let old = saved.replace("\"format\":4", "\"format\":3");
        assert_eq!(parse_index(old.as_bytes()), None);
        assert!(older_index(old.as_bytes()), "an older app's index");
        let labelled = String::from_utf8(index_bytes(&build_from(CACHE, &labelled_cache()).unwrap()).unwrap()).unwrap();
        let old3 = labelled.replacen(&format!("\"format\":{FORMAT}"), "\"format\":3", 1);
        let used = parse_older_index(old3.as_bytes()).expect("format 3 used meanwhile");
        assert_eq!((used.labels(), used.item("lobster").map(|i| i.inventory_ops())), (None, Some(strings(&["Eat", "Drop"]))), "without its labels, its menus as saved");
        for not_used in [labelled.clone(), labelled.replacen(&format!("\"format\":{FORMAT}"), "\"format\":2", 1)] {
            assert_eq!(parse_older_index(not_used.as_bytes()), None, "only format 3");
        }
        for not_older in [saved.to_string(), saved.replace("\"format\":4", "\"format\":5"), "not json".into(), "{}".into(), r#"{"format":"3"}"#.into()] {
            assert!(!older_index(not_older.as_bytes()), "{not_older}");
        }
        // Saved with labels, or with none built: each read back as it was.
        let built = build_from(CACHE, &labelled_cache()).unwrap();
        for ix in [built.clone(), built.with_labels(None), MenuIndex::from_parts(1, None, [], []).with_labels(Some(Vec::new()))] {
            assert_eq!(parse_index(&index_bytes(&ix).unwrap()), Some(ix));
        }
    }

    /// The parser ignores what it doesn't know, so an index saved by a newer app (with
    /// more in it) still loads here, as this one's labels load in an older app.
    #[test]
    fn unknown_field_ignored_by_parse() {
        let saved = r#"{"format":4,"cache_id":2778,"build":null,"skipped":0,"items":{},"npcs":{},"objects":{},
            "labels":[{"name":"Testville","x":3200,"y":3200,"plane":0,"size":0,"colour":7}],"regions":[1,2]}"#;
        let ix = parse_index(saved.as_bytes()).expect("it loads");
        assert_eq!(ix.labels(), Some(&[label("Testville", 0, 3200, 3200, 0)][..]));
    }

    #[test]
    #[ignore = "downloads from archive.openrs2.org"]
    fn live_index_has_cloak_and_banker() {
        let ix = fetch_index_with(&OpenRs2::new().caches_json().unwrap()).unwrap();
        let cloak = ix.item("Ardougne cloak 3").unwrap();
        let banker = ix.npc("Banker").unwrap();
        eprintln!(
            "cache {} build {:?}: {} items, {} NPCs, {} objects, {} skipped",
            ix.cache_id,
            ix.build,
            ix.item_count(),
            ix.npc_count(),
            ix.object_count(),
            ix.skipped
        );
        eprintln!("Ardougne cloak 3: {cloak:?}");
        eprintln!("Banker: {banker:?}");
        for name in ["Amulet of glory(4)", "Ring of dueling(8)", "Lobster", "Coal bag", "Rune pouch"] {
            eprintln!("{name}: {:?}", ix.item(name));
        }
        // Items with sub-ops (for the report), and the string params of a few teleport
        // items (to see whether worn sub-ops exist as params).
        let with_subs: Vec<_> = ix.items.iter().filter(|(_, m)| m.sub_ops.iter().any(|s| !s.is_empty())).collect();
        eprintln!("{} items with sub-ops", with_subs.len());
        for (name, m) in with_subs.iter().take(40) {
            eprintln!("  {name}: inventory {:?} sub-ops {:?} worn {:?}", m.inventory, m.sub_ops, m.worn);
        }
        for name in ["Ardougne cloak 3", "Ardougne cloak 4", "Amulet of glory(4)", "Ring of dueling(8)", "Games necklace(8)", "Ring of wealth (5)", "Skills necklace(4)", "Max cape", "Construct. cape(t)", "Xeric's talisman", "Pendant of ates"] {
            eprintln!("{name}: {:?}", ix.item(name));
        }
        for name in ["Tool Leprechaun", "Shop keeper", "Grand Exchange Clerk"] {
            eprintln!("{name}: {:?}", ix.npc(name));
        }
        // Inventory teleports; worn, the options name the destinations.
        for o in ["Monastery Teleport", "Farm Teleport"] {
            assert!(cloak.inventory_ops().iter().chain(&cloak.worn).any(|w| w == o), "{o} in {cloak:?}");
        }
        for o in ["Talk-to", "Bank", "Collect"] {
            assert!(banker.iter().any(|b| b == o), "{o} in {banker:?}");
        }
        eprintln!("{} map labels", ix.labels().map_or(0, <[MapLabel]>::len));
        eprintln!("{} objects", ix.object_count());
        for name in ["Bank booth", "Bank chest", "Spirit tree", "Bank deposit box", "Altar", "Fairy ring"] {
            eprintln!("object {name}: {:?}", ix.object(name));
        }
        let booth = ix.object("Bank booth").unwrap();
        assert!(booth.iter().any(|o| o == "Bank"), "Bank in {booth:?}");
        let tree = ix.object("Spirit tree").unwrap();
        assert!(tree.iter().any(|o| o == "Travel"), "Travel in {tree:?}");
        let dir = scratch("live");
        save_index(&dir, &ix).unwrap();
        eprintln!("saved: {} bytes", std::fs::metadata(dir.join(FILE)).unwrap().len());
        assert_eq!(load_index(&dir).as_ref(), Some(&ix));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
