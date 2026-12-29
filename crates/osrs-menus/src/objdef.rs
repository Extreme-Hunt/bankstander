//! Object (loc) definitions (index 2, group 6; one file per object id).
//!
//! The opcode table follows RuneLite `cache/.../definitions/loaders/ObjectLoader.java`
//! (BSD-2-Clause) at commit b21c4f3889b6386edb26a2d491e7fd2bd47444b5 (2026-10-21), for a
//! current cache: the rev-220 sound data (an extra "retain" byte in opcodes 78 and 79,
//! for object archive revisions 1673 and later). `EntityOpsLoader.java` reads the ops
//! (30-34, 100-102). Every opcode is read in full; the name and actions 1..5 are kept
//! for the menus, and for the map the size along y (15), the y offset (72), the map
//! scene (68) and wall-or-door (19, else as RuneLite's `post()`). An opcode RuneLite
//! does not know, or a byte after op 0, fails this definition only.

use osrs_js5::{format_err, Reader};

use crate::itemdef::{op_text, read_params, skip_conditional_op, skip_conditional_sub_op, skip_sub_op};
use crate::MenuError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjectDef {
    pub id: u32,
    /// "null" when the definition has none, as in the client.
    pub name: String,
    /// Actions 1..5 (opcodes 30..34); "Hidden" is no action.
    pub actions: [Option<String>; 5],
    /// Tiles along y (op 15; 1 without it).
    pub size_y: u8,
    /// Op 72; 0 without it.
    pub offset_y: u16,
    /// The frame of the "mapscene" sprite group drawn for it (op 68).
    pub map_scene: Option<u16>,
    /// Drawn as a door rather than a wall: op 19 ≠ 0; without op 19 (RuneLite
    /// `ObjectLoader.post`), models whose first type is 10 or that have no types (ops
    /// 5 and 7), or any action.
    pub wall_or_door: bool,
}

pub fn decode_object(id: u32, b: &[u8]) -> Result<ObjectDef, MenuError> {
    let what = format!("object {id}");
    let mut r = Reader::new(b, &what);
    let mut d = ObjectDef { id, name: "null".into(), actions: Default::default(), size_y: 1, offset_y: 0, map_scene: None, wall_or_door: false };
    let mut wall_or_door = None;
    // Whether it has models, and their first type (None: ops 5 and 7 store none).
    let mut models: Option<Option<u8>> = None;
    loop {
        let op = r.u8()?;
        match op {
            0 => {
                if r.remaining() != 0 {
                    return Err(format_err(format!("{what}: {} byte(s) after its end", r.remaining())));
                }
                d.wall_or_door = match wall_or_door {
                    Some(v) => v != 0,
                    None => matches!(models, Some(None | Some(10))) || d.actions.iter().any(Option::is_some),
                };
                return Ok(d);
            }
            2 => d.name = r.string()?,
            30..=34 => d.actions[op as usize - 30] = op_text(&mut r)?,
            // Models: per entry a u16 (1) or i32 (6) model id and a type byte; 5 and 7
            // without the type.
            1 | 5 | 6 | 7 => {
                let n = r.u8()? as usize;
                let model = if op == 1 || op == 5 { 2 } else { 4 };
                let kind = if op == 1 || op == 6 { 1 } else { 0 };
                if n > 0 {
                    // The first entry: its model id, then (1 and 6) its type.
                    r.skip(model)?;
                    let first = if kind == 1 { Some(r.u8()?) } else { None };
                    r.skip((n - 1) * (model + kind))?;
                    models = Some(first);
                }
            }
            17 | 18 | 21 | 22 | 23 | 27 | 62 | 64 | 73 | 74 | 89 | 90 | 94 => {}
            15 => d.size_y = r.u8()?,
            19 => wall_or_door = Some(r.u8()?),
            68 => d.map_scene = Some(r.u16()? as u16),
            72 => d.offset_y = r.u16()? as u16,
            14 | 28 | 29 | 39 | 69 | 75 | 81 | 91 | 95 | 96 => r.skip(1)?,
            24 | 42 | 61 | 65 | 66 | 67 | 70 | 71 | 82 => r.skip(2)?,
            // Recolours and retextures: pairs of shorts.
            40 | 41 => {
                let n = r.u8()? as usize;
                r.skip(n * 4)?;
            }
            // Ambient sound: id, distance, retain.
            78 => r.skip(2 + 1 + 1)?,
            // Random ambient sounds: ticks min and max, distance, retain, then ids.
            79 => {
                r.skip(2 + 2 + 1 + 1)?;
                let n = r.u8()? as usize;
                r.skip(n * 2)?;
            }
            // Transforms: varbit, varp, (92: a default), then length + 1 ids (u16).
            77 | 92 => {
                r.skip(if op == 92 { 6 } else { 4 })?;
                let n = r.u8()? as usize;
                r.skip((n + 1) * 2)?;
            }
            // Sound fade: curve, duration, curve, duration.
            93 => r.skip(1 + 2 + 1 + 2)?,
            // Transforms with 24-bit ids: varbit, varp, (98: a default), then length + 1.
            97 | 98 => {
                r.skip(if op == 98 { 4 + 3 } else { 4 })?;
                let n = r.u8()? as usize;
                r.skip((n + 1) * 3)?;
            }
            100 => skip_sub_op(&mut r)?,
            101 => skip_conditional_op(&mut r)?,
            102 => skip_conditional_sub_op(&mut r)?,
            249 => {
                read_params(&mut r)?;
            }
            _ => return Err(format_err(format!("{what}: unknown opcode {op}"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::Def;

    fn opt(s: &str) -> Option<String> {
        Some(s.to_string())
    }

    #[test]
    fn decode_object_actions() {
        let b = Def::new().name("Bank booth").op(31).s("Bank").op(32).s("Collect").op(33).s("Hidden").done();
        let d = decode_object(10583, &b).unwrap();
        assert_eq!(d.id, 10583);
        assert_eq!(d.name, "Bank booth");
        assert_eq!(d.actions, [None, opt("Bank"), opt("Collect"), None, None]);
        assert_eq!(decode_object(1, &[0]).unwrap().name, "null");
    }

    /// Every opcode RuneLite's ObjectLoader knows, with its payload, then the name and
    /// actions: those come out right only if every payload was read in full.
    #[test]
    fn decode_object_skips_all_known_opcodes() {
        let b = crate::testutil::every_object_opcode();
        let def = decode_object(26263, &b).unwrap();
        assert_eq!(def.name, "Spirit tree");
        assert_eq!(def.actions, [opt("Travel"), None, None, None, opt("Prune")]);
    }

    /// The fields the map draws with: size along y, y offset, map scene, and wall or door
    /// (op 19, else RuneLite's `post()`: models of type 10 or untyped, or any action).
    #[test]
    fn object_map_fields_and_door_rule() {
        let door = |b: Vec<u8>| decode_object(1, &b).unwrap().wall_or_door;
        let plain = decode_object(1, &[0]).unwrap();
        assert_eq!((plain.size_y, plain.offset_y, plain.map_scene, plain.wall_or_door), (1, 0, None, false));
        // Op 19 decides when present, even against models of type 10 or an action.
        assert!(!door(Def::new().op(1).u8(1).u16(5).u8(10).op(30).s("Open").op(19).u8(0).done()));
        assert!(door(Def::new().op(19).u8(1).done()));
        // Without it: the first model type 10, or models without types (ops 5 and 7).
        assert!(door(Def::new().op(1).u8(2).u16(5).u8(10).u16(6).u8(0).done()));
        assert!(!door(Def::new().op(1).u8(2).u16(5).u8(0).u16(6).u8(10).done()));
        assert!(door(Def::new().op(5).u8(1).u16(5).done()));
        assert!(door(Def::new().op(7).u8(1).i32(70_000).done()));
        assert!(door(Def::new().op(6).u8(1).i32(70_000).u8(10).done()));
        // Op 5 after op 1 drops the types; op 1 after op 5 brings them back; a count of
        // 0 changes nothing.
        assert!(door(Def::new().op(1).u8(1).u16(5).u8(0).op(5).u8(1).u16(6).done()));
        assert!(!door(Def::new().op(5).u8(1).u16(6).op(1).u8(1).u16(5).u8(0).done()));
        assert!(!door(Def::new().op(1).u8(1).u16(5).u8(0).op(5).u8(0).done()));
        assert!(!door(Def::new().op(5).u8(0).done()));
        // Any action counts; "Hidden" is none.
        assert!(door(Def::new().op(32).s("Open").done()));
        assert!(!door(Def::new().op(30).s("Hidden").done()));
        // Ops 14, 15, 68 and 72 are read in full.
        let d = decode_object(1, &Def::new().op(14).u8(3).op(15).u8(2).op(68).u16(41).op(72).u16(300).name("Wall").done()).unwrap();
        assert_eq!((d.size_y, d.offset_y, d.map_scene, d.name.as_str()), (2, 300, Some(41), "Wall"));
    }

    /// The stream ends at op 0: a byte after it fails the definition (the menus then
    /// leave it out, under the 1 % rule).
    #[test]
    fn bytes_after_the_end_fail_the_object() {
        let mut b = Def::new().name("Wall").done();
        decode_object(7, &b).unwrap();
        b.push(0);
        let e = decode_object(7, &b).unwrap_err();
        assert!(e.to_string().contains("object 7") && e.to_string().contains("1 byte"), "{e}");
    }

    /// Op 72 is an unsigned short (RuneLite `ObjectLoader`: `readUnsignedShort`).
    #[test]
    fn offset_y_is_unsigned() {
        assert_eq!(decode_object(1, &Def::new().op(72).u16(0xFFFF).done()).unwrap().offset_y, 0xFFFF);
    }

    #[test]
    fn unknown_opcode_fails_the_object() {
        let e = decode_object(9, &Def::new().name("Odd").op(3).done()).unwrap_err();
        assert!(e.to_string().contains("object 9") && e.to_string().contains("opcode 3"), "{e}");
    }
}
