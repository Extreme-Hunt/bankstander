//! World-map area (element) definitions (index 2, group 35; one file per element id):
//! the texts the world map shows, of which only the name and its text size are kept.
//!
//! The opcode table follows RuneLite `cache/.../definitions/loaders/AreaLoader.java`
//! (BSD-2-Clause), checked against a current cache (build 243), where opcode 8 (a byte)
//! is in nearly every element. Every opcode is read in full. An opcode it doesn't know
//! fails this element only.

use osrs_js5::{format_err, Reader};

use crate::MenuError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AreaDef {
    pub id: u32,
    /// The text shown on the map (`<br>` a line break), if it has one.
    pub name: Option<String>,
    /// The text's size: 0 small, 1 medium, 2 large (oceans, kingdoms).
    pub size: u8,
}

pub fn decode_area(id: u32, b: &[u8]) -> Result<AreaDef, MenuError> {
    let what = format!("map element {id}");
    let mut r = Reader::new(b, &what);
    let mut d = AreaDef { id, name: None, size: 0 };
    loop {
        let op = r.u8()?;
        match op {
            0 => return Ok(d),
            3 => d.name = Some(r.string()?),
            6 => d.size = r.u8()?,
            // Sprites.
            1 | 2 | 18 | 25 => {
                r.big_smart()?;
            }
            // Menu texts and another string.
            10..=14 | 17 => {
                r.string()?;
            }
            // Colours (24-bit).
            4 | 5 | 23 => r.skip(3)?,
            7 | 8 | 28 | 29 | 30 => r.skip(1)?,
            16 => {}
            // Category.
            19 => r.skip(2)?,
            21 | 22 | 24 => r.skip(4)?,
            // A polygon: n points (two shorts each), an int, m ints, then n bytes.
            15 => {
                let n = r.u8()? as usize;
                r.skip(n * 4 + 4)?;
                let m = r.u8()? as usize;
                r.skip(m * 4 + n)?;
            }
            _ => return Err(format_err(format!("{what}: unknown opcode {op}"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{every_area_opcode, Def};

    #[test]
    fn area_names_decoded() {
        // As the live cache writes them: name, colour, size, flags, opcode 8, category.
        let b = Def::new().op(3).s("Testville<br>Market").op(4).u24(0xffffff).op(6).u8(1).op(7).u8(0).op(8).u8(1).op(19).u16(4).done();
        let d = decode_area(12, &b).unwrap();
        assert_eq!(d, AreaDef { id: 12, name: Some("Testville<br>Market".into()), size: 1 });
        // No name, no size: none, small.
        assert_eq!(decode_area(3, &Def::new().op(1).u16(20).done()).unwrap(), AreaDef { id: 3, name: None, size: 0 });
        // Every opcode known, read in full: the name and size after them come out right.
        let d = decode_area(7, &every_area_opcode()).unwrap();
        assert_eq!((d.name.as_deref(), d.size), (Some("Testford"), 2));
    }

    #[test]
    fn unknown_or_cut_short_fails_the_element() {
        let e = decode_area(9, &Def::new().op(3).s("Odd").op(9).done()).unwrap_err();
        assert!(e.to_string().contains("map element 9") && e.to_string().contains("opcode 9"), "{e}");
        assert!(decode_area(9, &[3, b'A']).is_err(), "unterminated name");
        assert!(decode_area(9, &[6]).is_err(), "no size byte");
        assert!(decode_area(9, &[]).is_err());
    }
}
