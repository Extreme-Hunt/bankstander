//! The world map's composite files (index 19, group 1; one file per map area): which map
//! squares and zones the area shows and where on its picture, then its icons, each an
//! element (index 2, group 35) at a position on the picture. The icons are kept, moved
//! to where they are in the world; a file must be read to its exact end, as the group is
//! known by number only (index 19's reference table is unnamed).
//!
//! The layout follows RuneLite `cache/.../definitions/loaders/WorldMapCompositeLoader`
//! (BSD-2-Clause), measured against a current cache (build 243): a u16 count of 11-byte
//! map-square records, a u16 count of 15-byte zone records, then a u16 count of icons,
//! each an element id (a nullable large smart), a packed position (an i32: plane in the
//! top 4 bits, then x and y in 14 bits each) and a members byte.
//!
//! A square record is a type byte (0; another is refused), the lowest floor it shows and how many floors,
//! then the world's square (u16 x, u16 y) and the square of the picture it is drawn at
//! (u16 x, u16 y). A zone record (type 1) is the same with an 8×8-tile zone after each
//! square (u8 x, u8 y within it). Surface squares are drawn where they are; dungeons are
//! often drawn elsewhere (the Wilderness God Wars Dungeon's zones at square 46_157 of the
//! picture are the world's 47_158), so an icon's position is where it is drawn, not where
//! the place is. Its plane is not the place's either: icons on a picture of one floor
//! above the ground mostly say 0.

use osrs_js5::{format_err, Reader};

use crate::MenuError;

const SQUARE_RECORD: usize = 11;
const ZONE_RECORD: usize = 15;
/// A nullable large smart's "none".
const NONE: u32 = 32767;

/// An icon on the world map.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MapIcon {
    /// Its element (index 2, group 35 file id), if it has one.
    pub element: Option<u32>,
    /// Where the place is in the world (see [`decode_compositemap`]).
    pub x: u32,
    pub y: u32,
    pub plane: u8,
}

/// A square or zone of the world drawn on an area's picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Section {
    /// The floors it shows: `min_floor` and the `floors - 1` above it.
    min_floor: u8,
    floors: u8,
    /// Its south-west tile in the world, and where on the picture that tile is drawn.
    world: (u32, u32),
    drawn: (u32, u32),
    /// Its size in tiles: 64 (a square) or 8 (a zone).
    size: u32,
}

impl Section {
    /// A square record (`zone` false) or a zone record; one of another type is refused:
    /// its layout isn't known.
    fn read(r: &mut Reader, what: &str, zone: bool) -> Result<Section, MenuError> {
        let kind = r.u8()?;
        if kind != u8::from(zone) {
            let record = if zone { "zone" } else { "map square" };
            return Err(format_err(format!("{what}: a {record} record of type {kind}")));
        }
        let (min_floor, floors) = (r.u8()?, r.u8()?);
        let tile = |r: &mut Reader| -> Result<(u32, u32), MenuError> {
            let (x, y) = (r.u16()? * 64, r.u16()? * 64);
            if !zone {
                return Ok((x, y));
            }
            Ok((x + u32::from(r.u8()?) * 8, y + u32::from(r.u8()?) * 8))
        };
        let world = tile(r)?;
        let drawn = tile(r)?;
        Ok(Section { min_floor, floors, world, drawn, size: if zone { 8 } else { 64 } })
    }

    /// Whether picture position `(x, y)` is drawn from this section.
    fn draws(&self, x: u32, y: u32) -> bool {
        (self.drawn.0..self.drawn.0 + self.size).contains(&x) && (self.drawn.1..self.drawn.1 + self.size).contains(&y)
    }

    fn has_floor(&self, plane: u8) -> bool {
        (u32::from(self.min_floor)..u32::from(self.min_floor) + u32::from(self.floors)).contains(&u32::from(plane))
    }
}

/// Where the place an icon drawn at `(x, y)` with `plane` is in the world: by the section
/// drawn there (one that shows `plane` first), the same offset within it, and `plane` if
/// the section shows it, else its lowest floor. As it is when no section is drawn there.
///
/// The client (its WorldMapSection `coord`, as recalled) takes the first section drawn
/// there and always its lowest floor. This departs from it only for an icon whose plane
/// is an upper floor of a section showing several: there the icon's plane says which
/// floor the place is on, where the client's rule would put it on the section's lowest.
/// In cache 2807 that is six icons (area 29, Fossil Island's caves: plane 1 in squares
/// and zones showing floors 0 to 3, or 0 and 1); for the other 1,269 both rules agree.
/// Every icon there is in exactly one section, so the order never decides.
fn in_world(sections: &[Section], x: u32, y: u32, plane: u8) -> (u32, u32, u8) {
    let mut drawn = sections.iter().filter(|s| s.draws(x, y));
    let Some(first) = drawn.clone().next() else {
        return (x, y, plane);
    };
    let s = drawn.find(|s| s.has_floor(plane)).unwrap_or(first);
    let plane = if s.has_floor(plane) { plane } else { s.min_floor };
    (s.world.0 + (x - s.drawn.0), s.world.1 + (y - s.drawn.1), plane)
}

/// The icons of one composite file, which must end right after them, each moved from
/// where it is drawn on the area's picture to where the place is in the world.
pub fn decode_compositemap(area: u32, b: &[u8]) -> Result<Vec<MapIcon>, MenuError> {
    let what = format!("world map area {area}");
    let mut r = Reader::new(b, &what);
    let squares = r.u16()? as usize;
    if squares * SQUARE_RECORD > r.remaining() {
        return Err(r.truncated());
    }
    let mut sections = Vec::new();
    for _ in 0..squares {
        sections.push(Section::read(&mut r, &what, false)?);
    }
    let zones = r.u16()? as usize;
    if zones * ZONE_RECORD > r.remaining() {
        return Err(r.truncated());
    }
    for _ in 0..zones {
        sections.push(Section::read(&mut r, &what, true)?);
    }
    let n = r.u16()? as usize;
    // Each icon takes at least 7 bytes.
    if n * 7 > r.remaining() {
        return Err(r.truncated());
    }
    let mut icons = Vec::with_capacity(n);
    for _ in 0..n {
        let element = nullable_large_smart(&mut r)?;
        let c = r.i32()? as u32;
        r.skip(1)?; // members
        let (x, y, plane) = in_world(&sections, (c >> 14) & 0x3fff, c & 0x3fff, (c >> 28) as u8);
        icons.push(MapIcon { element, x, y, plane });
    }
    if r.remaining() != 0 {
        return Err(format_err(format!("{what}: {} bytes after its icons", r.remaining())));
    }
    Ok(icons)
}

/// `readNullableLargeSmart`: an i32 with the top bit cleared when the first byte is 0x80
/// or more, else a u16 where 32767 is none.
fn nullable_large_smart(r: &mut Reader) -> Result<Option<u32>, MenuError> {
    let first = u32::from(r.u8()?);
    if first >= 0x80 {
        return Ok(Some((first & 0x7f) << 24 | r.u24()?));
    }
    let v = first << 8 | u32::from(r.u8()?);
    Ok((v != NONE).then_some(v))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{compositemap, square_at};

    #[test]
    fn compositemap_icons_decoded() {
        let icons = [(Some(12), 0, 3222, 3218), (None, 0, 3100, 3100), (Some(70_000), 2, 3260, 9522), (Some(0), 1, 16383, 0)];
        let b = compositemap(&[square_at(50, 50), square_at(48, 48), square_at(50, 148)], &[(0, 1, (10, 10), (0, 0), (10, 10), (0, 0)), (0, 4, (20, 20), (1, 1), (20, 20), (1, 1))], &icons);
        let got = decode_compositemap(0, &b).unwrap();
        let want: Vec<MapIcon> = icons.iter().map(|&(element, plane, x, y)| MapIcon { element, x, y, plane }).collect();
        assert_eq!(got, want, "each icon read; those where they are drawn as they are");
        assert!(decode_compositemap(0, &compositemap(&[], &[], &[])).unwrap().is_empty());
        // Not to its exact end: a byte over, or cut short.
        let mut over = b.clone();
        over.push(0);
        let e = decode_compositemap(4, &over).unwrap_err();
        assert!(e.to_string().contains("area 4") && e.to_string().contains("1 bytes after"), "{e}");
        assert!(decode_compositemap(4, &b[..b.len() - 1]).is_err());
        // A count far beyond the bytes.
        assert!(decode_compositemap(4, &[0, 0, 0, 0, 0xff, 0xff]).is_err());
        assert!(decode_compositemap(4, &[0xff, 0xff, 0, 0, 0, 0]).is_err());
        assert!(decode_compositemap(4, &[0, 0, 0xff, 0xff, 0, 0]).is_err());
    }

    /// The bytes as the cache has them: the Wilderness God Wars Dungeon's zone (area 25,
    /// cache 2807) and an identity square.
    #[test]
    fn records_read_as_the_cache_writes_them() {
        let zone = [1u8, 0, 1, 0, 47, 0, 158, 4, 3, 0, 46, 0, 157, 2, 6];
        let square = [0u8, 0, 1, 0, 46, 0, 161, 0, 46, 0, 161];
        let mut b = vec![0, 1];
        b.extend(square);
        b.extend([0, 1]);
        b.extend(zone);
        b.extend([0, 2, 0, 14]); // two icons; the first's element 14
        b.extend((2966u32 << 14 | 10098).to_be_bytes());
        b.extend([0, 0, 15]);
        b.extend((2944u32 << 14 | 10305).to_be_bytes());
        b.push(1);
        let got = decode_compositemap(25, &b).unwrap();
        assert_eq!(got[0], MapIcon { element: Some(14), x: 3046, y: 10138, plane: 0 }, "drawn at 46_157 zone (2,6); is at 47_158 zone (4,3)");
        assert_eq!(got[1], MapIcon { element: Some(15), x: 2944, y: 10305, plane: 0 }, "the square drawn where it is");
        // A record of another type: its layout isn't known, so the file is refused.
        for (at, kind, record) in [(2, 1, "map square"), (15, 0, "zone"), (15, 2, "zone")] {
            let mut odd = b.clone();
            odd[at] = kind;
            let e = decode_compositemap(25, &odd).unwrap_err().to_string();
            assert!(e.contains("area 25") && e.contains(&format!("a {record} record of type {kind}")), "{e}");
        }
    }

    #[test]
    fn icons_moved_to_where_they_are() {
        let squares = [
            // Drawn at 40_150 from 30_70, floors 1 to 3.
            (1, 3, (30, 70), (40, 150)),
            // Drawn at 41_150 from 31_71, floor 2 only.
            (2, 1, (31, 71), (41, 150)),
        ];
        let zones = [
            // Zone (7,0) of 42_150 from zone (1,2) of 12_13, floor 3.
            (3, 1, (12, 13), (1, 2), (42, 150), (7, 0)),
            // The same zone on the picture from elsewhere too, floor 0: the first that shows
            // the icon's floor is taken.
            (0, 1, (14, 15), (0, 0), (42, 150), (7, 0)),
        ];
        let at = |plane: u8, x: u32, y: u32| (Some(1), plane, x, y);
        let icons = [
            at(2, 40 * 64 + 5, 150 * 64 + 63),
            // The plane an icon says when its section shows no such floor: the section's lowest.
            at(0, 40 * 64, 150 * 64),
            at(0, 41 * 64 + 63, 150 * 64 + 1),
            at(3, 42 * 64 + 7 * 8 + 7, 150 * 64 + 5),
            at(0, 42 * 64 + 7 * 8, 150 * 64),
            at(1, 42 * 64 + 7 * 8, 150 * 64),
            // A tile off the zone, and one in no section: as they are.
            at(1, 42 * 64 + 6 * 8 + 7, 150 * 64),
            at(0, 3222, 3218),
        ];
        let got: Vec<(u8, u32, u32)> = decode_compositemap(0, &compositemap(&squares, &zones, &icons)).unwrap().iter().map(|i| (i.plane, i.x, i.y)).collect();
        let want = [
            (2, 30 * 64 + 5, 70 * 64 + 63),
            (1, 30 * 64, 70 * 64),
            (2, 31 * 64 + 63, 71 * 64 + 1),
            (3, 12 * 64 + 8 + 7, 13 * 64 + 16 + 5),
            (0, 14 * 64, 15 * 64),
            (3, 12 * 64 + 8, 13 * 64 + 16),
            (1, 42 * 64 + 6 * 8 + 7, 150 * 64),
            (0, 3222, 3218),
        ];
        assert_eq!(got, want);
    }
}
