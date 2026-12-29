//! Index 5's region groups (RuneLite `region/RegionLoader.java`, `MapLoader.java`,
//! `LocationsLoader.java`, BSD-2-Clause): since build 237 one group per 64×64-tile
//! region, id `rx << 8 | ry`, without a key. File 0 is the terrain, file 1 the locs;
//! files 2 to 4 (lighting-like values, then `0000` and `00`) are not used.
//!
//! Terrain: for each plane, x and y, u16 attributes until a stop: 0 stops; 1 is followed
//! by a u8 height and stops; 2 to 49 are followed by an i16 overlay (stored + 1, 0 for
//! none), path shape `(a - 2) / 4` and rotation `(a - 2) & 3`; 50 to 81 are the settings
//! `a - 49`; above 81 the underlay `a - 81` (stored + 1). The stream may end in one `00`
//! byte, of unknown meaning (RuneLite ignores it); anything more is refused.
//!
//! Locs: per loc id, its delta from the last (from −1) as an "int smart, short-compatible"
//! (unsigned short smarts, 32767 adding and going on), 0 ending the file; then per
//! placement the position's delta + 1 as an unsigned short smart (0 ending the id),
//! the position packed `plane << 12 | x << 6 | y`, then a byte `type << 2 | rotation`.

use osrs_js5::{GroupInfo, Reader};

use crate::{refused, MapError};

/// Tiles along each side of a region.
pub const SIDE: usize = 64;
/// Planes (floors) in a region.
pub const PLANES: usize = 4;

/// A region's group id in index 5.
pub fn region_id(rx: u8, ry: u8) -> u32 {
    u32::from(rx) << 8 | u32::from(ry)
}

/// One tile of the terrain. Ids are config ids (the stored values − 1).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Tile {
    pub underlay: Option<u16>,
    pub overlay: Option<u16>,
    /// The overlay's path shape (0 to 11).
    pub shape: u8,
    pub rotation: u8,
    /// Flags (1 blocked, 2 bridge, ...); 0 for none.
    pub settings: u8,
}

/// One placed loc (object).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Loc {
    pub id: u32,
    /// Its type (0 to 22: walls, wall decorations, scenery, ground decoration).
    pub kind: u8,
    pub rotation: u8,
    pub plane: u8,
    pub x: u8,
    pub y: u8,
}

/// A decoded region: its terrain (all planes) and locs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Region {
    pub rx: u8,
    pub ry: u8,
    pub locs: Vec<Loc>,
    /// `PLANES × SIDE × SIDE`, by plane, then x, then y.
    tiles: Vec<Tile>,
}

impl Region {
    /// The tile at `x`, `y` (0 to 63, from the region's south-west corner) on `plane`.
    /// Panics out of range, as indexing does.
    pub fn tile(&self, plane: usize, x: usize, y: usize) -> Tile {
        assert!(plane < PLANES && x < SIDE && y < SIDE, "tile {plane}/{x}/{y} is outside a region");
        self.tiles[(plane * SIDE + x) * SIDE + y]
    }
}

/// The terrain file: `PLANES × SIDE × SIDE` tiles, by plane, then x, then y.
pub fn decode_terrain(b: &[u8]) -> Result<Vec<Tile>, MapError> {
    let mut r = Reader::new(b, "terrain");
    let mut tiles = Vec::with_capacity(PLANES * SIDE * SIDE);
    for _ in 0..PLANES * SIDE * SIDE {
        let mut t = Tile::default();
        loop {
            match r.u16()? {
                0 => break,
                1 => {
                    r.u8()?; // the height: not drawn
                    break;
                }
                a @ 2..=49 => {
                    let stored = r.u16()? as u16 as i16;
                    let stored = u16::try_from(stored).map_err(|_| refused(format!("terrain has a negative overlay {stored}")))?;
                    t.overlay = stored.checked_sub(1);
                    t.shape = ((a - 2) / 4) as u8;
                    t.rotation = ((a - 2) & 3) as u8;
                }
                a @ 50..=81 => t.settings = (a - 49) as u8,
                a => t.underlay = Some((a - 82) as u16),
            }
        }
        tiles.push(t);
    }
    match r.remaining() {
        0 => {}
        1 if b.last() == Some(&0) => {}
        n => return Err(refused(format!("terrain has {n} bytes left"))),
    }
    Ok(tiles)
}

/// `readUnsignedShortSmart`: one byte below 0x80, else two.
fn short_smart(r: &mut Reader) -> Result<u32, MapError> {
    Ok((r.short_smart_minus_one()? + 1) as u32)
}

/// The locs file, in the order stored (by id, then position).
pub fn decode_locs(b: &[u8]) -> Result<Vec<Loc>, MapError> {
    let mut r = Reader::new(b, "locs");
    let mut out = Vec::new();
    let mut id = -1i64;
    loop {
        // `readUnsignedIntSmartShortCompat`.
        let mut delta = 0i64;
        let step = loop {
            match short_smart(&mut r)? {
                32767 => delta += 32767,
                v => break v,
            }
        };
        delta += i64::from(step);
        if delta == 0 {
            break;
        }
        id += delta;
        let loc_id = u32::try_from(id).map_err(|_| refused(format!("locs have an id past {}", u32::MAX)))?;
        let mut pos = 0u32;
        loop {
            let step = short_smart(&mut r)?;
            if step == 0 {
                break;
            }
            pos += step - 1;
            if pos >= (PLANES as u32) << 12 {
                return Err(refused(format!("loc {loc_id} has a position {pos:#x} past plane 3")));
            }
            let a = r.u8()?;
            out.push(Loc { id: loc_id, kind: a >> 2, rotation: a & 3, plane: (pos >> 12) as u8, x: (pos >> 6 & 63) as u8, y: (pos & 63) as u8 });
        }
    }
    if r.remaining() != 0 {
        return Err(refused(format!("locs have {} bytes left", r.remaining())));
    }
    Ok(out)
}

/// A group split into its files, as `osrs_menus::split_group`, which allows bytes no
/// file claims (before the size trailer); here the files and the trailer (a size per
/// file per chunk, then the chunk count) must be all of it.
pub(crate) fn split_exact(data: &[u8], file_count: usize, what: &str) -> Result<Vec<Vec<u8>>, MapError> {
    let files = osrs_menus::split_group(data, file_count)?;
    if files.len() > 1 {
        let chunks = usize::from(data[data.len() - 1]);
        let claimed = files.iter().map(Vec::len).sum::<usize>() + 4 * chunks * files.len() + 1;
        if claimed != data.len() {
            return Err(refused(format!("{what} has {} bytes, its files and trailer {claimed}", data.len())));
        }
    }
    Ok(files)
}

/// A region group (`data` decompressed), split into files by `info`; it needs files 0
/// and 1, and both must decode exactly.
pub fn decode_region(rx: u8, ry: u8, info: &GroupInfo, data: &[u8]) -> Result<Region, MapError> {
    let at = |file: u32| {
        info.files.iter().position(|&f| f == file).ok_or_else(|| refused(format!("region group {} has no file {file}", info.id)))
    };
    let (terrain, locs) = (at(0)?, at(1)?);
    let files = split_exact(data, info.files.len(), &format!("region group {}", info.id))?;
    Ok(Region { rx, ry, tiles: decode_terrain(&files[terrain])?, locs: decode_locs(&files[locs])? })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{locs, region_group, terrain};
    use osrs_js5::testutil::group;

    fn is_refused<T: std::fmt::Debug>(r: Result<T, MapError>) -> bool {
        matches!(r, Err(MapError::Refused(_)))
    }

    #[test]
    fn region_ids() {
        assert_eq!(region_id(50, 50), 12850);
        assert_eq!(region_id(98, 199), 25287);
    }

    #[test]
    fn terrain_round_trips_every_attribute() {
        let t = Tile { underlay: Some(5), overlay: Some(7), shape: 3, rotation: 2, settings: 2 };
        let only_underlay = Tile { underlay: Some(0), ..Tile::default() };
        let b = terrain(&[(0, 10, 20, t), (3, 63, 63, only_underlay)]);
        // The listed tiles end in attribute 1 and a height.
        assert_eq!(&b[b.len() - 3..], &[0, 1, 7]);
        let tiles = decode_terrain(&b).unwrap();
        assert_eq!(tiles.len(), PLANES * SIDE * SIDE);
        let (info, data) = region_group(&b, &locs(&[]));
        let region = decode_region(50, 50, &info, &data).unwrap();
        assert_eq!((region.rx, region.ry), (50, 50));
        assert!(region.locs.is_empty());
        for plane in 0..PLANES {
            for x in 0..SIDE {
                for y in 0..SIDE {
                    let want = match (plane, x, y) {
                        (0, 10, 20) => t,
                        (3, 63, 63) => only_underlay,
                        _ => Tile::default(),
                    };
                    assert_eq!(region.tile(plane, x, y), want, "{plane}/{x}/{y}");
                }
            }
        }
        // Every shape, rotation and setting value, and the largest ids.
        for (shape, rotation, settings) in [(0, 0, 1), (11, 3, 32)] {
            let t = Tile { underlay: Some(u16::MAX - 82), overlay: Some(i16::MAX as u16 - 1), shape, rotation, settings };
            assert_eq!(decode_terrain(&terrain(&[(1, 0, 0, t)])).unwrap()[SIDE * SIDE], t);
        }
    }

    #[test]
    fn terrain_allows_one_trailing_zero_byte_only() {
        let b = terrain(&[(0, 1, 2, Tile { overlay: Some(3), ..Tile::default() })]);
        let with = |tail: &[u8]| [b.as_slice(), tail].concat();
        assert_eq!(decode_terrain(&with(&[0])).unwrap(), decode_terrain(&b).unwrap());
        assert!(is_refused(decode_terrain(&with(&[1]))));
        assert!(is_refused(decode_terrain(&with(&[0, 0]))));
    }

    #[test]
    fn terrain_short_or_negative_overlay_is_refused() {
        let b = terrain(&[]);
        assert!(is_refused(decode_terrain(&b[..b.len() - 1])), "a tile cut short");
        assert!(is_refused(decode_terrain(&[])));
        // The first tile: overlay attribute 2, then an overlay cut short.
        let mut short = b.clone();
        short.splice(0..2, [0, 2]);
        short.truncate(3);
        assert!(is_refused(decode_terrain(&short)));
        // A negative overlay.
        let mut negative = b.clone();
        negative.splice(0..2, [0, 2, 0xff, 0xfe, 0, 0]);
        assert!(is_refused(decode_terrain(&negative)));
        // Overlay 0 is none; with the tile's stop that is still exact.
        let mut none = b.clone();
        none.splice(0..2, [0, 2 + 4 * 2 + 1, 0, 0, 0, 0]);
        let tiles = decode_terrain(&none).unwrap();
        assert_eq!(tiles[0], Tile { shape: 2, rotation: 1, ..Tile::default() });
        // A height cut short at the very end.
        let mut height = b.clone();
        height.truncate(height.len() - 2);
        height.extend([0, 1]);
        assert!(is_refused(decode_terrain(&height)));
    }

    #[test]
    fn locs_round_trip_with_big_id_deltas() {
        let want = vec![
            Loc { id: 3, kind: 0, rotation: 1, plane: 0, x: 0, y: 0 },
            Loc { id: 3, kind: 22, rotation: 3, plane: 3, x: 63, y: 63 },
            Loc { id: 40_000, kind: 10, rotation: 2, plane: 1, x: 5, y: 60 },
            Loc { id: 40_001, kind: 4, rotation: 0, plane: 0, x: 1, y: 2 },
            Loc { id: 40_001, kind: 4, rotation: 0, plane: 2, x: 33, y: 7 },
        ];
        let b = locs(&want);
        assert_eq!(decode_locs(&b).unwrap(), want);
        // A delta of exactly 32767 (32767 then 0), and two locs on one tile.
        let edge = vec![Loc { id: 32_766, kind: 1, rotation: 0, plane: 0, x: 9, y: 9 }, Loc { id: 32_766, kind: 22, rotation: 0, plane: 0, x: 9, y: 9 }];
        assert_eq!(decode_locs(&locs(&edge)).unwrap(), edge);
        assert_eq!(decode_locs(&[0]).unwrap(), vec![]);
        let (info, data) = region_group(&terrain(&[]), &b);
        assert_eq!(decode_region(1, 2, &info, &data).unwrap().locs, want);
    }

    #[test]
    fn locs_with_bytes_left_are_refused() {
        let b = locs(&[Loc { id: 7, kind: 10, rotation: 0, plane: 0, x: 3, y: 4 }]);
        assert!(is_refused(decode_locs(&[b.as_slice(), &[0]].concat())));
        assert!(is_refused(decode_locs(&b[..b.len() - 1])), "no end");
        assert!(is_refused(decode_locs(&[])));
        // A position past plane 3 (delta 0x4000 + 1, as a two-byte smart).
        assert!(is_refused(decode_locs(&[8, 0xc0, 0x01, 0x28, 0, 0])));
        let (info, data) = region_group(&terrain(&[]), &[b.as_slice(), &[0]].concat());
        assert!(is_refused(decode_region(0, 0, &info, &data)));
    }

    #[test]
    fn region_group_with_unclaimed_bytes_is_refused() {
        let (info, data) = region_group(&terrain(&[]), &locs(&[]));
        decode_region(0, 0, &info, &data).unwrap();
        // One byte before the trailer (5 files, 1 chunk), which no file claims.
        let mut junk = data.clone();
        junk.insert(data.len() - (4 * 5 + 1), 0);
        assert!(is_refused(decode_region(0, 0, &info, &junk)));
    }

    /// The newest cache on OpenRS2: its index-5 table and region 50_50 (Lumbridge's
    /// neighbourhood) decode, with ground and locs. Nothing is saved.
    #[test]
    #[ignore = "downloads from archive.openrs2.org"]
    fn live_region_50_50_decodes() {
        let o = osrs_js5::OpenRs2::new();
        let cache = osrs_js5::latest_cache(&o.caches_json().unwrap()).unwrap();
        let table = osrs_js5::RefTable::parse(&o.reference_table(cache.id, 5).unwrap()).unwrap();
        let info = table.group(region_id(50, 50)).expect("region 50_50 is in index 5").clone();
        let data = osrs_js5::decode_container(&o.raw_group_by_checksum(5, &info).unwrap()).unwrap();
        let region = decode_region(50, 50, &info, &data).unwrap();
        let region = &region;
        let ground = |plane| (0..SIDE * SIDE).map(move |i| region.tile(plane, i / SIDE, i % SIDE));
        let underlays = ground(0).filter(|t| t.underlay.is_some()).count();
        let overlays = ground(0).filter(|t| t.overlay.is_some()).count();
        let upper = (1..PLANES).map(|p| ground(p).filter(|t| *t != Tile::default()).count()).collect::<Vec<_>>();
        let per_plane = (0..PLANES as u8).map(|p| region.locs.iter().filter(|l| l.plane == p).count()).collect::<Vec<_>>();
        eprintln!(
            "cache {} build {:?}: {} groups in index 5; region 50_50 version {} files {:?}, {} bytes; plane 0: {underlays} underlays, {overlays} overlays; planes 1-3 non-empty tiles {upper:?}; {} locs, per plane {per_plane:?}, kinds up to {:?}",
            cache.id,
            cache.build,
            table.groups.len(),
            info.version,
            info.files,
            data.len(),
            region.locs.len(),
            region.locs.iter().map(|l| l.kind).max()
        );
        assert!(underlays > 1000, "plane 0 has ground");
        assert!(overlays > 0, "plane 0 has overlays");
        assert!(region.locs.len() > 100, "the region has locs");
        assert!(region.locs.iter().all(|l| l.kind <= 22), "loc types are 0 to 22");
    }

    #[test]
    fn region_needs_files_0_and_1() {
        // As group 25287: 38 files of 3 bytes.
        let files: Vec<[u8; 3]> = (0..38u8).map(|i| [i, 1, 2]).collect();
        let slices: Vec<&[u8]> = files.iter().map(|f| f.as_slice()).collect();
        let info = GroupInfo { id: 25287, name_hash: None, crc: 0, version: 0, files: (0..38).collect() };
        assert!(is_refused(decode_region(98, 199, &info, &group(&slices, 1))));
        // Files 0 and 1 missing from the table.
        let (good, data) = region_group(&terrain(&[]), &locs(&[]));
        decode_region(0, 0, &good, &data).unwrap();
        for files in [vec![1, 2, 3, 4, 5], vec![0, 2, 3, 4, 5]] {
            let info = GroupInfo { files, ..good.clone() };
            assert!(is_refused(decode_region(0, 0, &info, &data)));
        }
        // A group whose trailer doesn't fit.
        let info = GroupInfo { files: (0..40).collect(), ..good.clone() };
        assert!(is_refused(decode_region(0, 0, &info, &data)));
    }
}
