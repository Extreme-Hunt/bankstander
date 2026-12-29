//! Encoders for synthetic region groups. No Jagex data is used in tests.

use osrs_js5::GroupInfo;

use crate::{Loc, Tile, PLANES, SIDE};

/// The height every listed tile gets (attribute 1); it is read and not kept.
const HEIGHT: u8 = 7;

/// A terrain file (file 0) of all four planes: each listed `(plane, x, y, tile)` with its
/// overlay, settings and underlay, then attribute 1 and a height; every other tile is
/// attribute 0 alone. No trailing byte.
pub fn terrain(tiles: &[(usize, usize, usize, Tile)]) -> Vec<u8> {
    let mut out = Vec::with_capacity(PLANES * SIDE * SIDE * 2);
    for plane in 0..PLANES {
        for x in 0..SIDE {
            for y in 0..SIDE {
                let Some(&(.., t)) = tiles.iter().find(|&&(p, tx, ty, _)| (p, tx, ty) == (plane, x, y)) else {
                    out.extend(0u16.to_be_bytes());
                    continue;
                };
                if let Some(overlay) = t.overlay {
                    out.extend((2 + u16::from(t.shape) * 4 + u16::from(t.rotation)).to_be_bytes());
                    out.extend((overlay + 1).to_be_bytes());
                }
                if t.settings != 0 {
                    out.extend((49 + u16::from(t.settings)).to_be_bytes());
                }
                if let Some(underlay) = t.underlay {
                    out.extend((underlay + 82).to_be_bytes());
                }
                out.extend(1u16.to_be_bytes());
                out.push(HEIGHT);
            }
        }
    }
    out
}

/// `readUnsignedShortSmart`'s encoding (`v` below 32768).
fn short_smart(out: &mut Vec<u8>, v: u32) {
    if v < 0x80 {
        out.push(v as u8);
    } else {
        out.extend((v as u16 | 0x8000).to_be_bytes());
    }
}

/// A locs file (file 1): the locs by id, then position (as the cache stores them).
pub fn locs(locs: &[Loc]) -> Vec<u8> {
    let mut sorted = locs.to_vec();
    let pos = |l: &Loc| u32::from(l.plane) << 12 | u32::from(l.x) << 6 | u32::from(l.y);
    sorted.sort_by_key(|l| (l.id, pos(l)));
    let mut out = Vec::new();
    let mut id = -1i64;
    let mut i = 0;
    while i < sorted.len() {
        let this = sorted[i].id;
        // "int smart, short-compatible": 32767 adds and goes on.
        let mut delta = i64::from(this) - id;
        while delta >= 32767 {
            short_smart(&mut out, 32767);
            delta -= 32767;
        }
        short_smart(&mut out, delta as u32);
        id = i64::from(this);
        let mut at = 0;
        while i < sorted.len() && sorted[i].id == this {
            let l = sorted[i];
            short_smart(&mut out, pos(&l) - at + 1);
            at = pos(&l);
            out.push(l.kind << 2 | l.rotation);
            i += 1;
        }
        out.push(0);
    }
    out.push(0);
    out
}

/// A region group's files as index 5 holds them, decompressed: terrain, locs, and files
/// 2 to 4 as the cache has them where unused (`0000`, `00`, `00`). The group id is 0.
pub fn region_group(terrain: &[u8], locs: &[u8]) -> (GroupInfo, Vec<u8>) {
    let info = GroupInfo { id: 0, name_hash: None, crc: 0, version: 0, files: vec![0, 1, 2, 3, 4] };
    (info, osrs_js5::testutil::group(&[terrain, locs, &[0, 0], &[0], &[0]], 1))
}

/// An underlay definition file: op 1, the colour.
pub fn underlay_file(rgb: u32) -> Vec<u8> {
    let mut out = vec![1];
    out.extend(&rgb.to_be_bytes()[1..]);
    out.push(0);
    out
}

/// An overlay definition file: op 1 the colour, op 2 the texture, op 7 the secondary
/// colour.
pub fn overlay_file(rgb: u32, texture: Option<u8>, secondary: Option<u32>) -> Vec<u8> {
    let mut out = vec![1];
    out.extend(&rgb.to_be_bytes()[1..]);
    if let Some(t) = texture {
        out.extend([2, t]);
    }
    if let Some(c) = secondary {
        out.push(7);
        out.extend(&c.to_be_bytes()[1..]);
    }
    out.push(0);
    out
}

/// A texture definition file (build 233 on): file 0, the missing colour, then 0, 0, 0.
pub fn texture_file(missing: u16) -> Vec<u8> {
    let mut out = vec![0, 0];
    out.extend(missing.to_be_bytes());
    out.extend([0, 0, 0]);
    out
}

/// Loc definitions, hand-encoded (`ObjectLoader` opcodes): 1 a wall (one model of type
/// 0), 2 a door (an "Open" action), 3 with map scene 0.
pub const LOC_WALL: &[u8] = &[1, 1, 0, 5, 0, 0];
pub const LOC_DOOR: &[u8] = b"\x1eOpen\0\0";
pub const LOC_SCENE: &[u8] = &[68, 0, 0, 0];

/// The groups of [`DefGroups`](crate::DefGroups), owned.
pub struct OwnedDefGroups {
    pub config: osrs_js5::RefTable,
    pub underlays: Vec<u8>,
    pub overlays: Vec<u8>,
    pub locs: Vec<u8>,
    pub textures: (GroupInfo, Vec<u8>),
    pub scenes: Vec<u8>,
}

impl OwnedDefGroups {
    pub fn groups(&self) -> crate::DefGroups<'_> {
        crate::DefGroups {
            config: &self.config,
            underlays: &self.underlays,
            overlays: &self.overlays,
            locs: &self.locs,
            textures: (&self.textures.0, &self.textures.1),
            scenes: &self.scenes,
        }
    }
}

fn info(id: u32, files: Vec<u32>) -> GroupInfo {
    GroupInfo { id, name_hash: None, crc: 0, version: 0, files }
}

/// A small consistent set: underlay 0 = 0x50A030, underlay 1 = 0x806040; overlay 0 =
/// 0x2050C0, overlay 1 textured (texture 0, missing colour 0x1234); locs 1 (a wall),
/// 2 (a door) and 3 (map scene 0); one 4×4 map scene sprite, a green ring on clear.
pub fn def_groups() -> OwnedDefGroups {
    let g = |files: &[&[u8]]| osrs_js5::testutil::group(files, 1);
    let ring: Vec<u8> = (0..16).map(|i| u8::from(!matches!(i, 5 | 6 | 9 | 10))).collect();
    let frame = osrs_js5::SpriteFrame { offset_x: 0, offset_y: 0, width: 4, height: 4, indices: ring, alpha: None };
    OwnedDefGroups {
        config: osrs_js5::RefTable { groups: vec![info(1, vec![0, 1]), info(4, vec![0, 1]), info(6, vec![1, 2, 3])] },
        underlays: g(&[&underlay_file(0x50A030), &underlay_file(0x806040)]),
        overlays: g(&[&overlay_file(0x2050C0, None, None), &overlay_file(0x123456, Some(0), None)]),
        locs: g(&[LOC_WALL, LOC_DOOR, LOC_SCENE]),
        textures: (info(0, vec![0]), texture_file(0x1234)),
        scenes: osrs_js5::testutil::sprite_group(4, 4, &[0x30A030], &[frame]),
    }
}
