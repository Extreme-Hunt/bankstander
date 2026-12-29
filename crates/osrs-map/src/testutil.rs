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

/// A reference table (protocol 6, named) of `groups` with their name hashes (0 for
/// none), CRCs, versions and file ids, as RuneLite's `IndexData.writeIndexData` writes it.
pub fn reftable_of(groups: &[GroupInfo]) -> Vec<u8> {
    let mut out = vec![6];
    out.extend(1i32.to_be_bytes());
    out.push(1); // named
    out.extend((groups.len() as u16).to_be_bytes());
    let mut prev = 0;
    for g in groups {
        out.extend(((g.id - prev) as u16).to_be_bytes());
        prev = g.id;
    }
    for g in groups {
        out.extend(g.name_hash.unwrap_or(0).to_be_bytes());
    }
    for g in groups {
        out.extend(g.crc.to_be_bytes());
    }
    for g in groups {
        out.extend(g.version.to_be_bytes());
    }
    for g in groups {
        out.extend((g.files.len() as u16).to_be_bytes());
    }
    for g in groups {
        let mut prev = 0;
        for &f in &g.files {
            out.extend(((f - prev) as u16).to_be_bytes());
            prev = f;
        }
    }
    let files: usize = groups.iter().map(|g| g.files.len()).sum();
    out.extend(vec![0u8; files * 4]);
    out
}

/// One region of a [`FakeFetch`] cache: its index-5 group, decompressed, and its file ids.
#[derive(Debug, Clone)]
pub struct FakeRegion {
    pub rx: u8,
    pub ry: u8,
    pub files: Vec<u32>,
    pub data: Vec<u8>,
}

/// A region with `tiles` and `placed` locs (see [`terrain`], [`locs`], [`region_group`]).
pub fn fake_region(rx: u8, ry: u8, tiles: &[(usize, usize, usize, Tile)], placed: &[Loc]) -> FakeRegion {
    fake_region_files(rx, ry, &terrain(tiles), &locs(placed))
}

/// A region from its terrain and locs files as given.
pub fn fake_region_files(rx: u8, ry: u8, terrain: &[u8], locs: &[u8]) -> FakeRegion {
    let (info, data) = region_group(terrain, locs);
    FakeRegion { rx, ry, files: info.files, data }
}

/// Index 8's group id of the map scenes in a [`FakeFetch`] cache.
pub const FAKE_SCENES_GROUP: u32 = 3;

#[derive(Default)]
struct FakeInner {
    /// Reference-table containers by (cache, index).
    reftables: std::collections::HashMap<(u32, u32), Vec<u8>>,
    /// Group containers by (cache, index, group). Index 5 is asked for by CRC, so it is
    /// also kept by (index, group, CRC) in `by_crc`.
    groups: std::collections::HashMap<(u32, u32, u32), Vec<u8>>,
    by_crc: std::collections::HashMap<(u32, u32, u32), Vec<u8>>,
}

/// An in-memory OpenRS2 for tests: synthetic caches (definitions and regions), each
/// request counted; it can be put offline. Containers are gzip, CRCs real.
#[derive(Default)]
pub struct FakeFetch {
    inner: std::sync::Mutex<FakeInner>,
    requests: std::sync::Mutex<std::collections::HashMap<u32, usize>>,
    offline: std::sync::atomic::AtomicBool,
    /// Indexes (255: reference tables) whose requests fail as if offline.
    offline_to: std::sync::Mutex<std::collections::HashSet<u32>>,
}

impl FakeFetch {
    pub fn new() -> FakeFetch {
        FakeFetch::default()
    }

    /// Adds cache `id` with definitions `defs` and `regions` in index 5.
    pub fn add_cache(&self, id: u32, defs: &OwnedDefGroups, regions: &[FakeRegion]) {
        let mut inner = self.inner.lock().unwrap();
        let mut put = |index: u32, info: &GroupInfo, data: &[u8]| -> GroupInfo {
            let c = osrs_js5::testutil::container(2, data);
            let info = GroupInfo { crc: crc32(&c), version: id, ..info.clone() };
            inner.groups.insert((id, index, info.id), c.clone());
            if index == 5 {
                inner.by_crc.insert((index, info.id, info.crc), c);
            }
            info
        };
        let mut config = Vec::new();
        for g in &defs.config.groups {
            let data = match g.id {
                1 => &defs.underlays,
                4 => &defs.overlays,
                6 => &defs.locs,
                _ => continue,
            };
            config.push(put(2, g, data));
        }
        let textures = vec![put(9, &defs.textures.0, &defs.textures.1)];
        let scene_info = GroupInfo { id: FAKE_SCENES_GROUP, name_hash: Some(osrs_js5::djb2("mapscene")), crc: 0, version: 0, files: vec![0] };
        let sprites = vec![put(8, &scene_info, &defs.scenes)];
        let mut maps: Vec<GroupInfo> = regions
            .iter()
            .map(|r| {
                let info = GroupInfo { id: crate::region_id(r.rx, r.ry), name_hash: None, crc: 0, version: 0, files: r.files.clone() };
                put(5, &info, &r.data)
            })
            .collect();
        maps.sort_by_key(|g| g.id);
        for (index, groups) in [(2, config), (5, maps), (8, sprites), (9, textures)] {
            inner.reftables.insert((id, index), osrs_js5::testutil::container(2, &reftable_of(&groups)));
        }
    }

    /// Requests made, of every kind.
    pub fn requests(&self) -> usize {
        self.requests.lock().unwrap().values().sum()
    }

    /// Group requests made to index `index` (255: reference tables).
    pub fn requests_to(&self, index: u32) -> usize {
        self.requests.lock().unwrap().get(&index).copied().unwrap_or(0)
    }

    /// Offline, every request fails as a download does (and is still counted).
    pub fn set_offline(&self, offline: bool) {
        self.offline.store(offline, std::sync::atomic::Ordering::SeqCst);
    }

    /// Requests to index `index` alone (255: reference tables) fail as offline ones do.
    pub fn set_offline_to(&self, index: u32, offline: bool) {
        let mut to = self.offline_to.lock().unwrap();
        if offline {
            to.insert(index);
        } else {
            to.remove(&index);
        }
    }

    fn ask(&self, index: u32) -> Result<(), osrs_js5::Js5Error> {
        *self.requests.lock().unwrap().entry(index).or_default() += 1;
        if self.offline.load(std::sync::atomic::Ordering::SeqCst) || self.offline_to.lock().unwrap().contains(&index) {
            return Err(osrs_js5::Js5Error::Http("offline".into()));
        }
        Ok(())
    }
}

/// The 404 OpenRS2 would give.
fn not_found(what: String) -> osrs_js5::Js5Error {
    osrs_js5::Js5Error::Http(format!("{what}: 404"))
}

impl crate::store::Fetch for FakeFetch {
    fn reference_table(&self, cache: u32, index: u32) -> Result<Vec<u8>, osrs_js5::Js5Error> {
        self.ask(255)?;
        let inner = self.inner.lock().unwrap();
        inner.reftables.get(&(cache, index)).cloned().ok_or_else(|| not_found(format!("cache {cache} index {index}")))
    }

    fn group(&self, cache: u32, index: u32, g: &GroupInfo) -> Result<Vec<u8>, osrs_js5::Js5Error> {
        self.ask(index)?;
        let inner = self.inner.lock().unwrap();
        let found = if index == 5 { inner.by_crc.get(&(index, g.id, g.crc)) } else { inner.groups.get(&(cache, index, g.id)) };
        let bytes = found.cloned().ok_or_else(|| not_found(format!("cache {cache} index {index} group {}", g.id)))?;
        osrs_js5::check_crc(&bytes, g.crc, g.id)?;
        Ok(bytes)
    }
}

/// The CRC-32 (IEEE) a reference table holds for `container` (it has no version
/// trailer), bitwise: tests only.
pub fn crc32(container: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &b in container {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if crc & 1 != 0 { crc >> 1 ^ 0xEDB8_8320 } else { crc >> 1 };
        }
    }
    !crc
}
