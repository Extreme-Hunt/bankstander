//! The world map's composite files (index 19, group 1; one file per map area): which map
//! squares and zones the area shows, then its icons, each an element (index 2, group 35)
//! at a position. Only the icons are kept; a file must be read to its exact end, as the
//! group is known by number only (index 19's reference table is unnamed).
//!
//! The layout follows RuneLite `cache/.../definitions/loaders/WorldMapCompositeLoader`
//! (BSD-2-Clause), measured against a current cache (build 243): a u16 count of 11-byte
//! map-square records, a u16 count of 15-byte zone records, then a u16 count of icons,
//! each an element id (a nullable large smart), a packed position (an i32: plane in the
//! top 4 bits, then x and y in 14 bits each) and a members byte.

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
    pub x: u32,
    pub y: u32,
    pub plane: u8,
}

/// The icons of one composite file, which must end right after them.
pub fn decode_compositemap(area: u32, b: &[u8]) -> Result<Vec<MapIcon>, MenuError> {
    let what = format!("world map area {area}");
    let mut r = Reader::new(b, &what);
    let squares = r.u16()? as usize;
    r.skip(squares * SQUARE_RECORD)?;
    let zones = r.u16()? as usize;
    r.skip(zones * ZONE_RECORD)?;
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
        icons.push(MapIcon { element, x: (c >> 14) & 0x3fff, y: c & 0x3fff, plane: (c >> 28) as u8 });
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
    use crate::testutil::compositemap;

    #[test]
    fn compositemap_icons_decoded() {
        let icons = [(Some(12), 0, 3222, 3218), (None, 0, 3100, 3100), (Some(70_000), 2, 3260, 9522), (Some(0), 1, 16383, 0)];
        let b = compositemap(3, 2, &icons);
        let got = decode_compositemap(0, &b).unwrap();
        let want: Vec<MapIcon> = icons.iter().map(|&(element, plane, x, y)| MapIcon { element, x, y, plane }).collect();
        assert_eq!(got, want, "squares and zones skipped, each icon read");
        assert!(decode_compositemap(0, &compositemap(0, 0, &[])).unwrap().is_empty());
        // Not to its exact end: a byte over, or cut short.
        let mut over = b.clone();
        over.push(0);
        let e = decode_compositemap(4, &over).unwrap_err();
        assert!(e.to_string().contains("area 4") && e.to_string().contains("1 bytes after"), "{e}");
        assert!(decode_compositemap(4, &b[..b.len() - 1]).is_err());
        // A count far beyond the bytes.
        assert!(decode_compositemap(4, &[0, 0, 0, 0, 0xff, 0xff]).is_err());
    }
}
