//! The region decoders never panic on bad bytes (FNS-1): seeded mutations of synthetic
//! terrain, locs and region groups (see osrs-mutate; `OSRS_MUTATIONS=<n>` runs longer).

use osrs_mutate::assert_no_panic;

use crate::testutil::{locs, region_group, terrain};
use crate::{decode_locs, decode_region, decode_terrain, Loc, Tile};

#[test]
fn no_panic_terrain_and_locs() {
    let t = Tile { underlay: Some(5), overlay: Some(7), shape: 3, rotation: 2, settings: 2 };
    let ground = terrain(&[(0, 0, 0, t), (0, 0, 1, Tile { underlay: Some(1), ..Tile::default() }), (2, 5, 6, t)]);
    let placed = locs(&[
        Loc { id: 3, kind: 10, rotation: 1, plane: 0, x: 0, y: 0 },
        Loc { id: 40_000, kind: 0, rotation: 3, plane: 3, x: 63, y: 63 },
        Loc { id: 40_000, kind: 22, rotation: 0, plane: 1, x: 7, y: 9 },
    ]);
    decode_terrain(&ground).expect("the terrain seed decodes");
    decode_locs(&placed).expect("the locs seed decodes");
    assert_no_panic("decode_terrain", &[&ground], |b| drop(decode_terrain(b)));
    assert_no_panic("decode_locs", &[&placed], |b| drop(decode_locs(b)));
    let (info, data) = region_group(&ground, &placed);
    decode_region(0, 0, &info, &data).expect("the group seed decodes");
    assert_no_panic("decode_region", &[&data], |b| drop(decode_region(0, 0, &info, b)));
}
