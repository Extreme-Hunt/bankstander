//! The region decoders never panic on bad bytes (FNS-1): seeded mutations of synthetic
//! terrain, locs, region groups and the definitions (see osrs-mutate;
//! `OSRS_MUTATIONS=<n>` runs longer).

use osrs_mutate::assert_no_panic;

use crate::defs::{decode_overlay, decode_scenes, decode_texture, decode_underlay};
use crate::testutil::{def_groups, locs, overlay_file, region_group, terrain, texture_file, underlay_file};
use crate::{decode_defs, decode_locs, decode_region, decode_terrain, Loc, Tile};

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

#[test]
fn no_panic_definitions() {
    let underlay = underlay_file(0x50A030);
    let overlays = [overlay_file(0x2050C0, Some(3), Some(0x806040)), [5, 0].to_vec()];
    let texture = texture_file(0x1234);
    decode_underlay(0, &underlay).expect("the underlay seed decodes");
    decode_overlay(0, &overlays[0]).expect("the overlay seed decodes");
    decode_texture(0, &texture).expect("the texture seed decodes");
    assert_no_panic("decode_underlay", &[&underlay], |b| drop(decode_underlay(0, b)));
    assert_no_panic("decode_overlay", &[&overlays[0], &overlays[1]], |b| drop(decode_overlay(0, b)));
    assert_no_panic("decode_texture", &[&texture], |b| drop(decode_texture(0, b)));
    let owned = def_groups();
    decode_defs(&owned.groups()).expect("the definitions seed decodes");
    assert_no_panic("decode_scenes", &[&owned.scenes], |b| drop(decode_scenes(b)));
    assert_no_panic("decode_defs overlays", &[&owned.overlays], |b| {
        let mut g = owned.groups();
        g.overlays = b;
        drop(decode_defs(&g));
    });
}
