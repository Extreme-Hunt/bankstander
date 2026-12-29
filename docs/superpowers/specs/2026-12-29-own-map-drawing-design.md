# Own map drawing: design

Status: user's choices recorded 2026-12-29; for approval. Research with evidence:
`C:\Users\Patrick\.claude\jobs\5efc436a\tmp\worldmap-research.md` (cache 2807, build 243); its
findings are summarised here where they decide something.

## Intent

The Highlights map (marking and moving tile markers) shows mejrs/layers_osrs pictures: 4 px per
game tile, stretched up to ~30× at the closest zoom (48 pt per tile, ~125 px on a phone), from
an unlicensed GitHub repo that updates every few months with no way to tell what changed.

We draw the same world-map look ourselves, from the newest live game cache on OpenRS2 (which
the app already uses for menus and place names), so that:
- it is **sharp at every zoom**: tile shapes, walls and markers drawn at the scale shown;
  map scene sprites (trees, ladders…) scaled pixel-sharp;
- it is **always current**: it follows the game cache the app already tracks;
- it depends on **no third-party pictures**.

## Goals

- The look of today's map (the game's world map style: flat tile colours, overlay shapes,
  white walls, red doors, map scene sprites, no icons), at every zoom the map allows.
- Every region and floor the app's markers can be on, in world coordinates (as markers are).
- Fetched per region when shown, cached on disk, usable offline once fetched.
- Fails safe: data that doesn't decode exactly is never drawn wrong. When a newer game cache
  can't be decoded, the map keeps showing the **last good version** with a notice (user's
  choice); only regions never drawn before show the grid and a strip.

## Non-goals

- Map icons (banks, shops), labels on the map, the in-game map's area-by-area layout.
- 3D or textured terrain (the data has one flat colour per tile; that is the look).
- Prefetching the whole world.

## Anti-goals (a failure even if it works)

- The map drawn wrong without saying so (a misread format shown as a plausible map).
- Noticeably slower or janky panning/zooming than today on the phone.
- Heavy traffic on OpenRS2 (it is a free archive).
- Jagex data bundled or committed (tests synthesise bytes, as today).

## Approaches considered

1. **Index 5 only (chosen).** One group per region (2,964 groups, avg 3.8 KB compressed, no
   XTEA keys since build 237): terrain for all four planes plus locs. RuneLite reads this
   format (BSD-2, `MapImageDumper.java`, updated for 237). World coordinates, every region,
   real upper floors. Cost: ground blending needs neighbour regions (within 5 tiles), so a
   region is drawn once its neighbours are in; ~9 small requests for a fresh 3×3 view.
2. **Index 18 + 20 (the in-game world map's own data).** Pre-blended ground PNG and a filtered
   loc list; 2 requests per region, no neighbours. But: no reference decoder anywhere (format
   changed at 238, we'd maintain it alone), no upper floors, 920 regions missing, dungeons at
   drawn (moved) coordinates. Rejected as the main source.
3. **Index 5 plus index 20 ground for the surface.** Exact client ground colours without
   neighbour fetches, at the cost of a second, unreferenced format. Not now; possible later.

The user chose own drawing over zoom-3 pictures from mejrs or the OSRS Wiki (2026-12-29),
for sharpness at every zoom.

## Decided

- **Data:** index 5 region groups (file 0 terrain, file 1 locs) + config underlays (group 1),
  overlays (group 4), textures (for an overlay's texture colour), locs (group 6, already
  fetched for menus), map scene sprites (index 8). Decoders follow RuneLite (BSD-2, credited in
  THIRD-PARTY-NOTICES like the existing cache code); every stream must be consumed exactly or
  the region is refused.
- **Look:** RuneLite's recipe (client-like): HSL-weighted underlay blend over 11×11 tiles,
  overlay shapes (8 shapes × rotation, exact polygons), overlay/texture colours, walls and
  doors as lines by loc type (0, 2, 9; type 3 as dots), map scene sprites. Bridges (settings
  bit 2) and "visible below" (bit 8) and hidden (16) as RuneLite.
- **Floors (user's choice):** the existing floor selector stays; floor *n* is drawn over a
  darkened copy of the floors below, as mejrs does and as the map reads today.
- **Sharpness:** each region is drawn for the scale shown (not one fixed picture stretched):
  shapes and lines at that scale, sprites at an integer multiple, nearest-neighbour.
- **Wall and door lines (user's choice, after a side-by-side):** always a quarter of a tile
  wide, the game's world map proportions, at every zoom (thick bars at the closest zoom), drawn
  as clean lines (diagonals included), not stepped squares.
- **Breakage (user's choice):** cached data is versioned by game cache; a new version replaces
  the old only once all it needs (regions and shared definitions) decodes. Until then the last
  good version is drawn, with a notice that the map is from an older game version. mejrs is
  not kept as a fallback.
- **Freshness and cache:** the app already learns the newest cache id. Region groups are
  cached on disk keyed by their CRC from the index 5 reference table, so a new game cache
  refetches only regions whose CRC changed. One reference table fetch per new cache.
- **Where it lives:** decoding and drawing in a new crate without egui (testable with
  synthesised bytes, runs on desktop and Android); the app swaps `map_tiles` for it behind the
  same "give me region r on floor f at scale s" interface the map already uses.
- **mejrs** pictures and their fetching are removed once the drawn map works.

## Gate (first task of the plan)

Before any decoder work: read OpenRS2's terms on app traffic. If they restrict this use, stop
and return to the user. Phone fetch times are measured later, at the plan's phone check before
mejrs is removed (user's choice, 2026-12-29); if mobile data is too slow then, the fallback is
index 20 ground to cut neighbour fetches.

## Left to the builder

- How drawn regions are cached in memory/GPU per scale, and when a region's neighbours arrive.
- Request pacing toward OpenRS2 (bounded concurrency, the existing backoff), conditional
  requests.

## Unknowns carried into the plan

- Format churn (index 5 changed at 237); fields not understood (terrain trailing byte,
  files 2–4, settings bit 4) — ignored for drawing, recorded.
- Colours are checked against mejrs and Jagex's ground PNG, not the live client.
