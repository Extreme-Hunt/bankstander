//! The shared definitions the map is drawn with, decoded exactly: underlays (config
//! group 1) and overlays (group 4) as RuneLite `definitions/loaders/UnderlayLoader.java`
//! and `OverlayLoader.java`, textures (index 9 group 0) as `TextureLoader.java` in its
//! build-233 form, locs (group 6) as the menus' `decode_object` (`ObjectLoader.java`
//! with `post()`), and the "mapscene" sprites (index 8) as `SpriteLoader.java`; all
//! BSD-2-Clause, runelite/runelite master `d986eca` (2026-12-28).
//!
//! Underlays: op 1 a u24 colour. Overlays: op 1 a u24 colour, 2 a u8 texture, 5 nothing
//! (the underlay shows under it), 7 a u24 secondary colour. A texture file is exactly
//! 7 bytes: u16 file, u16 missing colour, three u8s. Each group's files and size
//! trailer must be all of its bytes. Any underlay, overlay or texture
//! that fails (an unknown opcode, bytes left, a texture that isn't there) refuses all
//! the definitions. Locs: a failed one is left out (more than 1 % failing refuses), so
//! a region placing it is refused by [`Defs::check`]. Map scenes: pixel bytes no frame
//! reads refuse.

use std::collections::HashMap;

use osrs_js5::{decode_sprite_group, GroupInfo, Reader, RefTable};
use osrs_menus::{decode_all, decode_object};

use crate::colour::{overlay_rgb, underlay_hsl, UnderlayHsl};
use crate::region::split_exact;
use crate::{refused, MapError, Region, PLANES, SIDE};

/// Config groups (index 2).
const UNDERLAYS: u32 = 1;
const OVERLAYS: u32 = 4;
const LOCS: u32 = 6;

/// What the map needs of a loc definition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocInfo {
    pub size_y: u8,
    pub offset_y: u16,
    /// The frame of the map scene sprites drawn for it.
    pub map_scene: Option<u16>,
    /// Drawn in the door colour rather than the wall colour.
    pub door: bool,
}

/// A sprite as 0xAARRGGBB, normalised to its group's size with the frame at its offsets;
/// 0 is transparent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sprite {
    pub width: u32,
    pub height: u32,
    /// Row-major, `width × height`.
    pub argb: Vec<u32>,
}

/// The decompressed groups the definitions come from.
pub struct DefGroups<'a> {
    /// Index 2's reference table: the file ids of groups 1, 4 and 6.
    pub config: &'a RefTable,
    pub underlays: &'a [u8],
    pub overlays: &'a [u8],
    pub locs: &'a [u8],
    /// Index 9 group 0, with its entry in index 9's reference table.
    pub textures: (&'a GroupInfo, &'a [u8]),
    /// Index 8's group named "mapscene".
    pub scenes: &'a [u8],
}

#[derive(Debug, Clone, PartialEq)]
pub struct Defs {
    underlays: HashMap<u16, UnderlayHsl>,
    /// `None`: the overlay is not drawn (the underlay shows).
    overlays: HashMap<u16, Option<u32>>,
    locs: HashMap<u32, LocInfo>,
    scenes: Vec<Sprite>,
}

pub fn decode_defs(g: &DefGroups) -> Result<Defs, MapError> {
    let (texture_info, texture_bytes) = g.textures;
    let mut textures = HashMap::new();
    for (id, b) in files(texture_info, texture_bytes, "textures")? {
        textures.insert(id, decode_texture(id, &b)?);
    }

    let mut underlays = HashMap::new();
    for (id, b) in files(config_group(g.config, UNDERLAYS)?, g.underlays, "underlays")? {
        underlays.insert(config_id(id, "underlay")?, underlay_hsl(decode_underlay(id, &b)?));
    }

    let mut overlays = HashMap::new();
    for (id, b) in files(config_group(g.config, OVERLAYS)?, g.overlays, "overlays")? {
        let o = decode_overlay(id, &b)?;
        let texture_colour = match o.texture {
            None => None,
            Some(t) => Some(*textures.get(&u32::from(t)).ok_or_else(|| refused(format!("overlay {id} has texture {t}, which is not there")))?),
        };
        overlays.insert(config_id(id, "overlay")?, overlay_rgb(o.rgb, texture_colour, o.secondary));
    }

    // The menus' splitter allows bytes no file claims: checked here first.
    split_exact(g.locs, config_group(g.config, LOCS)?.files.len(), "locs")?;
    let (objects, _failed) = decode_all(g.config, LOCS, g.locs, "loc", decode_object)?;
    let locs = objects
        .into_iter()
        .map(|d| (d.id, LocInfo { size_y: d.size_y, offset_y: d.offset_y, map_scene: d.map_scene, door: d.wall_or_door }))
        .collect();

    Ok(Defs { underlays, overlays, locs, scenes: decode_scenes(g.scenes)? })
}

impl Defs {
    pub fn underlay(&self, id: u16) -> Option<UnderlayHsl> {
        self.underlays.get(&id).copied()
    }

    /// The overlay's colour; `None` when it is not drawn or not known.
    pub fn overlay(&self, id: u16) -> Option<u32> {
        self.overlays.get(&id).copied().flatten()
    }

    pub fn loc(&self, id: u32) -> Option<&LocInfo> {
        self.locs.get(&id)
    }

    pub fn scene(&self, id: u16) -> Option<&Sprite> {
        self.scenes.get(usize::from(id))
    }

    /// Refuses a region using an underlay, overlay, loc or map scene these definitions
    /// don't have: it is not drawn from them.
    pub fn check(&self, r: &Region) -> Result<(), MapError> {
        let at = |what: String| refused(format!("region {}_{}: {what}", r.rx, r.ry));
        for plane in 0..PLANES {
            for x in 0..SIDE {
                for y in 0..SIDE {
                    let t = r.tile(plane, x, y);
                    if let Some(u) = t.underlay.filter(|u| !self.underlays.contains_key(u)) {
                        return Err(at(format!("unknown underlay {u}")));
                    }
                    if let Some(o) = t.overlay.filter(|o| !self.overlays.contains_key(o)) {
                        return Err(at(format!("unknown overlay {o}")));
                    }
                }
            }
        }
        for l in &r.locs {
            let info = self.loc(l.id).ok_or_else(|| at(format!("unknown loc {}", l.id)))?;
            if let Some(s) = info.map_scene.filter(|&s| self.scene(s).is_none()) {
                return Err(at(format!("loc {} has unknown map scene {s}", l.id)));
            }
        }
        Ok(())
    }
}

fn config_group(config: &RefTable, group: u32) -> Result<&GroupInfo, MapError> {
    config.group(group).ok_or_else(|| refused(format!("config has no group {group}")))
}

/// A group's files with their ids; the files and trailer are all of it.
fn files(info: &GroupInfo, data: &[u8], what: &str) -> Result<Vec<(u32, Vec<u8>)>, MapError> {
    Ok(info.files.iter().copied().zip(split_exact(data, info.files.len(), what)?).collect())
}

fn config_id(id: u32, noun: &str) -> Result<u16, MapError> {
    u16::try_from(id).map_err(|_| refused(format!("{noun} id {id} is past what a tile holds")))
}

/// Every byte read, the stream ending at op 0.
fn finished(r: &Reader, what: &str) -> Result<(), MapError> {
    match r.remaining() {
        0 => Ok(()),
        n => Err(refused(format!("{what} has {n} bytes left"))),
    }
}

/// An underlay file: its colour (0 without op 1, as RuneLite).
pub(crate) fn decode_underlay(id: u32, b: &[u8]) -> Result<u32, MapError> {
    let what = format!("underlay {id}");
    let mut r = Reader::new(b, &what);
    let mut rgb = 0;
    loop {
        match r.u8()? {
            0 => break,
            1 => rgb = r.u24()?,
            op => return Err(refused(format!("{what}: unknown opcode {op}"))),
        }
    }
    finished(&r, &what)?;
    Ok(rgb)
}

/// An overlay file's fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Overlay {
    pub rgb: u32,
    pub texture: Option<u8>,
    pub secondary: Option<u32>,
}

pub(crate) fn decode_overlay(id: u32, b: &[u8]) -> Result<Overlay, MapError> {
    let what = format!("overlay {id}");
    let mut r = Reader::new(b, &what);
    let mut o = Overlay { rgb: 0, texture: None, secondary: None };
    loop {
        match r.u8()? {
            0 => break,
            1 => o.rgb = r.u24()?,
            2 => o.texture = Some(r.u8()?),
            // The underlay shows under it: the map draws it so anyway.
            5 => {}
            7 => o.secondary = Some(r.u24()?),
            op => return Err(refused(format!("{what}: unknown opcode {op}"))),
        }
    }
    finished(&r, &what)?;
    Ok(o)
}

/// A texture file (build 233 on): its missing colour, a u16 HSL.
pub(crate) fn decode_texture(id: u32, b: &[u8]) -> Result<u16, MapError> {
    match b {
        [_, _, hi, lo, _, _, _] => Ok(u16::from_be_bytes([*hi, *lo])),
        _ => Err(refused(format!("texture {id} is {} bytes, not 7", b.len()))),
    }
}

/// The widest and tallest a map scene sheet may be, in pixels (the game's are 8×8).
pub(crate) const MAX_SCENE_SIDE: u16 = 64;
/// The most pixels all a sheet's frames may hold together: 1024 frames of
/// [`MAX_SCENE_SIDE`] square (the game has about 272 of 8×8).
const MAX_SCENE_PIXELS: usize = 1024 * 64 * 64;

/// The map scene sprite group, each frame normalised. A sheet over [`MAX_SCENE_SIDE`] a
/// side, or over [`MAX_SCENE_PIXELS`] in all, refuses before anything is allocated.
pub(crate) fn decode_scenes(b: &[u8]) -> Result<Vec<Sprite>, MapError> {
    let g = decode_sprite_group(b)?;
    if g.unread != 0 {
        return Err(refused(format!("map scenes leave {} pixel bytes unread", g.unread)));
    }
    let (width, height) = (usize::from(g.width), usize::from(g.height));
    if g.width > MAX_SCENE_SIDE || g.height > MAX_SCENE_SIDE || g.frames.len() * width * height > MAX_SCENE_PIXELS {
        return Err(refused(format!("map scenes are {} frames of {width}×{height}, more than they can be", g.frames.len())));
    }
    let mut out = Vec::with_capacity(g.frames.len());
    for (i, f) in g.frames.iter().enumerate() {
        let (ox, oy, w, h) = (usize::from(f.offset_x), usize::from(f.offset_y), usize::from(f.width), usize::from(f.height));
        if ox + w > width || oy + h > height {
            return Err(refused(format!("map scene {i} ({w}×{h} at {ox},{oy}) is outside its {width}×{height} group")));
        }
        let mut argb = vec![0; width * height];
        for (j, &index) in f.indices.iter().enumerate() {
            let colour = *g.palette.get(usize::from(index)).ok_or_else(|| refused(format!("map scene {i} uses colour {index} of {}", g.palette.len())))?;
            // SpriteLoader: the alpha plane, else opaque where the index isn't 0.
            let alpha = match &f.alpha {
                Some(a) => u32::from(a[j]),
                None if index != 0 => 255,
                None => 0,
            };
            if alpha != 0 {
                argb[(oy + j / w) * width + ox + j % w] = alpha << 24 | colour;
            }
        }
        out.push(Sprite { width: u32::from(g.width), height: u32::from(g.height), argb });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use osrs_js5::testutil::sprite_group;
    use osrs_js5::SpriteFrame;

    use super::*;
    use crate::testutil::{def_groups, locs, overlay_file, region_group, terrain, texture_file, underlay_file};
    use crate::{decode_region, Loc, Tile};

    fn is_refused<T>(r: Result<T, MapError>) -> bool {
        matches!(r, Err(MapError::Refused(_)))
    }

    fn region(tiles: &[(usize, usize, usize, Tile)], placed: &[Loc]) -> Region {
        let (info, data) = region_group(&terrain(tiles), &locs(placed));
        decode_region(0, 0, &info, &data).unwrap()
    }

    fn loc(id: u32) -> Loc {
        Loc { id, kind: 0, rotation: 0, plane: 0, x: 1, y: 1 }
    }

    #[test]
    fn defs_decode_and_check() {
        let owned = def_groups();
        let d = decode_defs(&owned.groups()).unwrap();
        assert_eq!(d.underlay(0), Some(underlay_hsl(0x50A030)));
        assert_eq!(d.underlay(1), Some(underlay_hsl(0x806040)));
        assert_eq!(d.underlay(2), None);
        assert_eq!(d.overlay(0), Some(0x1C4AAB));
        assert_eq!(d.overlay(1), Some(0x8B512E), "the texture's missing colour 0x1234");
        assert_eq!(d.loc(1), Some(&LocInfo { size_y: 1, offset_y: 0, map_scene: None, door: false }));
        assert!(d.loc(2).unwrap().door);
        assert_eq!(d.loc(3).unwrap().map_scene, Some(0));
        let s = d.scene(0).unwrap();
        assert_eq!((s.width, s.height, s.argb.len()), (4, 4, 16));
        assert!(d.scene(1).is_none());

        let known = Tile { underlay: Some(1), overlay: Some(1), ..Tile::default() };
        let placed = [loc(1), loc(2), loc(3)];
        d.check(&region(&[(0, 5, 5, known), (3, 63, 63, known)], &placed)).unwrap();
        let bad_tiles = [Tile { underlay: Some(2), ..known }, Tile { overlay: Some(2), ..known }];
        for t in bad_tiles {
            let e = d.check(&region(&[(3, 63, 63, t)], &placed)).unwrap_err();
            assert!(matches!(e, MapError::Refused(_)), "{e:?}");
        }
        assert!(is_refused(d.check(&region(&[], &[loc(4)]))), "an unknown loc");

        // A loc whose map scene the sprites don't have.
        let mut owned = def_groups();
        owned.scenes = sprite_group(4, 4, &[], &[]);
        let d = decode_defs(&owned.groups()).unwrap();
        assert!(is_refused(d.check(&region(&[], &[loc(3)]))), "an unknown map scene");
        d.check(&region(&[], &[loc(1)])).unwrap();
    }

    /// A loc that fails is left out, while at most 1 % fail: a region placing it is
    /// refused. More failing refuses the definitions.
    #[test]
    fn a_failed_loc_is_absent() {
        let mut owned = def_groups();
        let ids: Vec<u32> = (1..=101).collect();
        let mut files: Vec<&[u8]> = vec![crate::testutil::LOC_WALL; 101];
        files[50] = &[1, 1, 0, 5, 0, 0, 0]; // loc 51: a wall, then a byte after its end
        owned.config.groups[2].files = ids.clone();
        owned.locs = osrs_js5::testutil::group(&files, 1);
        let d = decode_defs(&owned.groups()).unwrap();
        assert!(d.loc(51).is_none() && d.loc(50).is_some() && d.loc(52).is_some());
        assert!(is_refused(d.check(&region(&[], &[loc(51)]))));
        files[51] = &[3, 0]; // loc 52: an unknown opcode
        owned.locs = osrs_js5::testutil::group(&files, 1);
        assert!(is_refused(decode_defs(&owned.groups())), "2 of 101 failing");
    }

    #[test]
    fn an_unknown_overlay_opcode_refuses_the_defs() {
        let mut owned = def_groups();
        let odd = [3u8, 0];
        owned.overlays = osrs_js5::testutil::group(&[&overlay_file(0x2050C0, None, None), &odd], 1);
        let e = decode_defs(&owned.groups()).unwrap_err();
        assert!(e.to_string().contains("overlay 1") && e.to_string().contains("opcode 3"), "{e}");
        // So do bytes after the end, an unknown underlay opcode and a missing texture.
        assert!(is_refused(decode_overlay(0, &[1, 1, 2, 3, 0, 0])));
        assert!(is_refused(decode_underlay(0, &[2, 0])));
        assert!(is_refused(decode_underlay(0, &[0, 9])));
        let mut owned = def_groups();
        owned.overlays = osrs_js5::testutil::group(&[&overlay_file(0x2050C0, None, None), &overlay_file(0, Some(1), None)], 1);
        assert!(is_refused(decode_defs(&owned.groups())), "texture 1 is not there");
    }

    #[test]
    fn group_bytes_no_file_claims_refuse_the_defs() {
        // One byte before each multi-file group's trailer (2 or 3 files, 1 chunk).
        for which in 0..3 {
            let mut owned = def_groups();
            let (data, files) = match which {
                0 => (&mut owned.underlays, 2),
                1 => (&mut owned.overlays, 2),
                _ => (&mut owned.locs, 3),
            };
            let at = data.len() - (4 * files + 1);
            data.insert(at, 0);
            let e = decode_defs(&owned.groups()).unwrap_err();
            assert!(e.to_string().contains("trailer"), "{which}: {e}");
        }
    }

    #[test]
    fn a_texture_not_seven_bytes_refuses_the_defs() {
        assert_eq!(decode_texture(0, &texture_file(0x1234)), Ok(0x1234));
        for len in [6, 8] {
            let mut owned = def_groups();
            let mut t = texture_file(0x1234);
            t.resize(len, 0);
            owned.textures.1 = t;
            let e = decode_defs(&owned.groups()).unwrap_err();
            assert!(e.to_string().contains("texture 0"), "{e}");
        }
    }

    #[test]
    fn map_scene_sprite_is_normalised() {
        let f = SpriteFrame { offset_x: 1, offset_y: 2, width: 2, height: 1, indices: vec![1, 2], alpha: None };
        let s = &decode_scenes(&sprite_group(4, 4, &[0x00FF00, 0x0000FF], &[f])).unwrap()[0];
        assert_eq!((s.width, s.height), (4, 4));
        for (i, &px) in s.argb.iter().enumerate() {
            let want = match i {
                9 => 0xFF00FF00,
                10 => 0xFF0000FF,
                _ => 0,
            };
            assert_eq!(px, want, "pixel {i}");
        }
        // A frame past its group, or pixel bytes left over, refuse.
        let wide = SpriteFrame { offset_x: 3, offset_y: 0, width: 2, height: 1, indices: vec![1, 1], alpha: None };
        assert!(is_refused(decode_scenes(&sprite_group(4, 4, &[1], &[wide]))));
        let one = SpriteFrame { offset_x: 0, offset_y: 0, width: 1, height: 1, indices: vec![1], alpha: None };
        let mut b = sprite_group(1, 1, &[5], &[one]);
        b.insert(2, 0);
        assert!(is_refused(decode_scenes(&b)));
    }

    /// A map scene sheet whose footer claims frames over 64×64, or more frames of its size
    /// than 1024 of 64×64 hold, refuses before anything is allocated for it (a hostile
    /// footer of 65535 × 65535 would ask for 17 GB a frame).
    #[test]
    fn map_scene_sheet_too_large_refuses() {
        let one = SpriteFrame { offset_x: 0, offset_y: 0, width: 1, height: 1, indices: vec![1], alpha: None };
        assert_eq!(decode_scenes(&sprite_group(64, 64, &[5], std::slice::from_ref(&one))).unwrap()[0].argb.len(), 64 * 64);
        for (w, h) in [(65, 1), (1, 65), (65, 65)] {
            assert!(is_refused(decode_scenes(&sprite_group(w, h, &[5], std::slice::from_ref(&one)))), "{w}×{h}");
        }
        let empty = SpriteFrame { offset_x: 0, offset_y: 0, width: 0, height: 0, indices: vec![], alpha: None };
        assert_eq!(decode_scenes(&sprite_group(64, 64, &[5], &vec![empty.clone(); 1024])).unwrap().len(), 1024);
        assert!(is_refused(decode_scenes(&sprite_group(64, 64, &[5], &vec![empty.clone(); 1025]))), "1025 frames of 64×64");
        assert!(is_refused(decode_scenes(&sprite_group(u16::MAX, u16::MAX, &[5], &vec![empty; 272]))), "65535 × 65535");
    }

    /// The newest cache on OpenRS2: its underlays, overlays, textures, loc definitions
    /// and map scenes decode with every stream consumed exactly (no loc definition
    /// fails), region 50_50 passes `check`, and each loc definition it places is read
    /// to its last byte (checked again from outside the decoder). Nothing is saved.
    #[test]
    #[ignore = "downloads from archive.openrs2.org"]
    fn live_defs_decode_exactly() {
        let o = osrs_js5::OpenRs2::new();
        let cache = osrs_js5::latest_cache(&o.caches_json().unwrap()).unwrap();
        let table = |archive| RefTable::parse(&o.reference_table(cache.id, archive).unwrap()).unwrap();
        let (config, sprites, textures, maps) = (table(2), table(8), table(9), table(5));
        let get = |archive, t: &RefTable, group| o.group(cache.id, archive, t.group(group).unwrap()).unwrap();
        let (underlays, overlays, locs) = (get(2, &config, UNDERLAYS), get(2, &config, OVERLAYS), get(2, &config, LOCS));
        let texture_info = textures.group(0).unwrap();
        let texture_bytes = get(9, &textures, 0);
        let scene_group = sprites.find(osrs_js5::djb2("mapscene")).expect("index 8 has \"mapscene\"");
        let scenes = get(8, &sprites, scene_group);
        let g = DefGroups { config: &config, underlays: &underlays, overlays: &overlays, locs: &locs, textures: (texture_info, &texture_bytes), scenes: &scenes };
        let d = decode_defs(&g).unwrap();
        let (_, failed) = decode_all(&config, LOCS, &locs, "loc", decode_object).unwrap();

        let info = maps.group(crate::region_id(50, 50)).unwrap();
        let region = crate::decode_region(50, 50, info, &osrs_js5::decode_container(&o.raw_group_by_checksum(5, info).unwrap()).unwrap()).unwrap();
        d.check(&region).unwrap();
        // Each loc file placed decodes, and not without its last byte: the decoder
        // stopped exactly at the end (had it stopped earlier, the shorter file would do).
        let files = osrs_menus::split_group(&locs, config.group(LOCS).unwrap().files.len()).unwrap();
        let by_id: HashMap<u32, &Vec<u8>> = config.group(LOCS).unwrap().files.iter().copied().zip(&files).collect();
        let mut used: Vec<u32> = region.locs.iter().map(|l| l.id).collect();
        used.sort_unstable();
        used.dedup();
        for &id in &used {
            let b = by_id[&id];
            decode_object(id, b).unwrap();
            assert!(decode_object(id, &b[..b.len() - 1]).is_err(), "loc {id} has bytes after its end");
        }
        let info_of = |id: &u32| d.loc(*id).unwrap();
        let doors = used.iter().filter(|id| info_of(id).door).count();
        let with_scene = used.iter().filter(|id| info_of(id).map_scene.is_some()).count();
        let textured = d.overlays.len() - overlays_untextured(&config, &overlays);
        eprintln!(
            "cache {} build {:?}: {} underlays, {} overlays ({} textured, {} not drawn), {} textures, {} loc definitions ({failed} failed), {} map scenes ({}x{}); region 50_50: {} locs of {} definitions, {doors} doors or interactive, {with_scene} with a map scene; all consumed exactly",
            cache.id,
            cache.build,
            d.underlays.len(),
            d.overlays.len(),
            textured,
            d.overlays.values().filter(|c| c.is_none()).count(),
            texture_info.files.len(),
            d.locs.len(),
            d.scenes.len(),
            d.scenes[0].width,
            d.scenes[0].height,
            region.locs.len(),
            used.len(),
        );
        assert_eq!(failed, 0, "every loc definition decodes, to its last byte");
        assert!(d.underlays.len() > 100 && d.overlays.len() > 100 && d.locs.len() > 10_000 && d.scenes.len() > 100);
    }

    /// The overlays without a texture.
    fn overlays_untextured(config: &RefTable, overlays: &[u8]) -> usize {
        files(config.group(OVERLAYS).unwrap(), overlays, "overlays").unwrap().iter().filter(|(id, b)| decode_overlay(*id, b).unwrap().texture.is_none()).count()
    }

    #[test]
    fn underlay_and_overlay_files_round_trip() {
        assert_eq!(decode_underlay(0, &underlay_file(0x50A030)), Ok(0x50A030));
        let o = decode_overlay(0, &overlay_file(0x123456, Some(4), Some(0x2050C0))).unwrap();
        assert_eq!(o, Overlay { rgb: 0x123456, texture: Some(4), secondary: Some(0x2050C0) });
        // Op 5 carries nothing.
        assert_eq!(decode_overlay(0, &[5, 0]).unwrap(), Overlay { rgb: 0, texture: None, secondary: None });
    }
}
