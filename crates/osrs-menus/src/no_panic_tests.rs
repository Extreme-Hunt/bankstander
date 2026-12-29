//! The definition decoders, the group splitter, the index build and the saved index's
//! reader never panic on bad bytes (FNS-1): seeded mutations of synthetic definitions
//! using every opcode the decoders know (see osrs-mutate; `OSRS_MUTATIONS=<n>` runs
//! longer).

use osrs_js5::testutil::{group, reftable_with, TestGroup};
use osrs_mutate::assert_no_panic;

use crate::testutil::{compositemap, every_area_opcode, every_item_opcode, every_npc_opcode, every_object_opcode, square_at, Def};
use crate::{
    decode_area, decode_compositemap, decode_item, decode_labels, decode_npc, decode_object, index_bytes, parse_index, split_group, CacheInfo, GroupInfo,
    MapLabel, MenuIndex, ITEMS, NPCS, OBJECTS,
};

const CACHE: CacheInfo = CacheInfo { id: 2778, build: Some(243) };

#[test]
fn no_panic_definitions() {
    let item = every_item_opcode();
    let npc = every_npc_opcode();
    let object = every_object_opcode();
    assert_no_panic("decode_item", &[&item], |b| drop(decode_item(1, b)));
    assert_no_panic("decode_npc", &[&npc], |b| drop(decode_npc(1, b)));
    assert_no_panic("decode_object", &[&object], |b| drop(decode_object(1, b)));
    let area = every_area_opcode();
    assert_no_panic("decode_area", &[&area], |b| drop(decode_area(1, b)));
    let map = compositemap(&[square_at(50, 50), (1, 1, (20, 20), (46, 140))], &[(0, 1, (47, 158), (4, 3), (46, 157), (2, 6)), (3, 1, (0, 0), (0, 0), (0, 0), (0, 0))], &[(Some(1), 0, 3200, 3200), (None, 1, 3000, 9000), (Some(70_000), 2, 1, 2)]);
    assert_no_panic("decode_compositemap", &[&map], |b| drop(decode_compositemap(1, b)));
}

#[test]
fn no_panic_labels() {
    let info = |id: u32, files: Vec<u32>| GroupInfo { id, name_hash: None, crc: 0, version: 0, files };
    let areas = info(35, vec![0, 1]);
    let maps = info(1, vec![0, 1]);
    let area_bytes = group(&[&every_area_opcode(), &Def::new().op(3).s("Testville").done()], 2);
    let map_bytes = group(&[&compositemap(&[square_at(50, 50)], &[(0, 1, (47, 158), (4, 3), (46, 157), (2, 6))], &[(Some(1), 0, 3200, 3200)]), &compositemap(&[], &[], &[(Some(0), 0, 1, 2)])], 1);
    assert_eq!(decode_labels(&areas, &area_bytes, &maps, &map_bytes).expect("the seeds decode").len(), 2);
    assert_no_panic("decode_labels (areas)", &[&area_bytes], |b| drop(decode_labels(&areas, b, &maps, &map_bytes)));
    assert_no_panic("decode_labels (maps)", &[&map_bytes], |b| drop(decode_labels(&areas, &area_bytes, &maps, b)));
    let saved = index_bytes(&MenuIndex::from_parts(1, None, [], []).with_labels(Some(vec![MapLabel { name: "Testville".into(), x: 1, y: 2, plane: 0, size: 0 }]))).unwrap();
    assert_no_panic("parse_index (labels)", &[&saved], |b| drop(parse_index(b)));
}

/// The three groups' files and a reference table naming them.
fn groups() -> (Vec<u8>, [Vec<u8>; 3]) {
    let lobster = Def::new().name("Lobster").op(35).s("Eat").done();
    let table = reftable_with(
        7,
        0,
        &[
            TestGroup { id: OBJECTS, name_hash: 0, files: vec![0, 3] },
            TestGroup { id: NPCS, name_hash: 0, files: vec![0, 1] },
            TestGroup { id: ITEMS, name_hash: 0, files: vec![0, 1, 2] },
        ],
    );
    let objects = group(&[&every_object_opcode(), &Def::new().done()], 2);
    let npcs = group(&[&every_npc_opcode(), &Def::new().name("Banker").op(32).s("Bank").done()], 1);
    let items = group(&[&every_item_opcode(), &lobster, &lobster], 2);
    (table, [items, npcs, objects])
}

#[test]
fn no_panic_groups_and_index_build() {
    let (table, [items, npcs, objects]) = groups();
    MenuIndex::build(CACHE, &table, &items, &npcs, &objects).expect("the seeds build");
    assert_no_panic("split_group", &[&items, &objects], |b| {
        for files in [1, 2, 3, 40] {
            let _ = split_group(b, files);
        }
    });
    assert_no_panic("MenuIndex::build (items)", &[&items], |b| drop(MenuIndex::build(CACHE, &table, b, &npcs, &objects)));
    assert_no_panic("MenuIndex::build (table)", &[&table], |b| drop(MenuIndex::build(CACHE, b, &items, &npcs, &objects)));
}

#[test]
fn no_panic_saved_index() {
    let (table, [items, npcs, objects]) = groups();
    let saved = index_bytes(&MenuIndex::build(CACHE, &table, &items, &npcs, &objects).unwrap()).unwrap();
    assert!(parse_index(&saved).is_some(), "the seed reads");
    assert_no_panic("parse_index", &[&saved], |b| drop(parse_index(b)));
}
