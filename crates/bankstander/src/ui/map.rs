//! The Highlights map: the world as the app draws it from the game's cache (see
//! `drawn_map`), north up, with the tile markers drawn over it.
//!
//! A [`MapView`] is where the map looks (its centre in world tiles, its floor, its zoom in
//! points per tile). [`map`] draws it in the room left in the `Ui` and handles its input:
//! the wheel or a pinch zooms about the pointer, a drag pans, the ± buttons (and +, - and
//! the arrow keys while the map has the keyboard focus) zoom and pan. Only the regions in
//! view are asked for, every frame they are drawn, at the screen's own pixels a tile; a
//! region whose data can't be fetched (offline) or that has none is a plain grid, said by
//! a strip over the map, and so is one still loading. A strip also says when the map is
//! from an older game version (the newest can't be drawn yet). The strips show only what
//! lasts (see [`Strips`]): none flashes while panning. The markers are always
//! drawn: those on the floor shown filled, those on other floors dashed, the selected one
//! outlined in light cream. While marking or moving, the tile picked is drawn in that cream and the
//! marker being moved faded where it was.

use eframe::egui::{self, pos2, vec2, Color32, Pos2, Rect, RichText, Role, Sense, Stroke, StrokeKind, TextStyle, Ui, UiBuilder, Vec2, WidgetInfo};
use osrs_formats::{floor_name, TileMarker};

use crate::icons::RETRY_AFTER;
use crate::drawn_map::{DrawnMap, RegionState, TileKey};
use crate::ui::{theme, widgets};

/// A region's side, in tiles.
const REGION: f32 = 64.0;
/// The regions the map shows, west to east, and south to north ([`RY`]): a box around the
/// game's map squares, so that panning over the endless sea around them fetches no 404s.
/// The surface lies within about x 1100 to 4000 and y 2400 to 4200 (regions 17 to 62 and
/// 37 to 65); the underground and instanced areas are stacked north of it, up to about
/// y 12 600 (region 196). The box (from the review of Task 4.5) leaves a region or more to
/// spare each side and room for the southern islands. The account's markers widen it (see
/// [`centre_bounds`]), so a marker outside it (an instance, say) is still centred exactly.
const RX: std::ops::RangeInclusive<u8> = 15..=70;
const RY: std::ops::RangeInclusive<u8> = 19..=196;
/// The closest zoom, in points per tile.
pub(crate) const MAX_PPT: f32 = 48.0;
/// The farthest zoom (a tile a point: about 6 × 12 regions on a phone), unless the map is
/// so large that more than [`MAX_REGIONS`] regions would be in view (see [`least_ppt`]).
pub(crate) const LEAST_PPT: f32 = 1.0;
/// The zoom a map opens at: a tile is about a fingertip's third.
pub(crate) const OPEN_PPT: f32 = 18.0;
/// From this zoom, a line between every two tiles.
pub(crate) const GRID_FROM: f32 = 16.0;
/// The most regions in view at once (each a picture to fetch, decode and keep): as many
/// as a 360 × 800 pt phone may show at [`LEAST_PPT`], 7 × 14 (see [`regions_across`]).
pub(crate) const MAX_REGIONS: usize = 98;
/// The floors there are (0 to 3).
pub(crate) const FLOORS: usize = 4;
/// What a zoom button or key does to the zoom.
const ZOOM_STEP: f32 = 1.5;
/// How far an arrow key pans, in points.
const PAN_STEP: f32 = 64.0;
/// The ± buttons' side: 44 pt, and on the phone a whole touch target ([`theme::TOUCH`]).
fn zoom_button() -> f32 {
    widgets::min_touch().max(44.0)
}
/// A map less high than this has no legend.
const LEGEND_FROM_H: f32 = 220.0;

/// Over the map while a region in view can't be fetched.
pub(crate) const OFFLINE_STRIP: &str = "The map can't be fetched (offline): your markers on a grid.";
/// Over the map while a region in view has no picture.
pub(crate) const NO_PICTURE_STRIP: &str = "No map picture for part of this area: your markers on a grid.";
/// Over the map while nothing in view is drawn yet and some of it is read, fetched or
/// decoded (after [`LOADING_DELAY`]).
pub(crate) const LOADING_STRIP: &str = "Loading map\u{2026}";
/// Over the map while it is drawn from an older game version than the newest.
pub(crate) const OLDER_STRIP: &str = "Map from an older game version: the newest can't be drawn yet.";
/// How long nothing in view is drawn, while some of it loads, before [`LOADING_STRIP`]
/// shows (in seconds): only a slow first open says so, not regions panned onto.
const LOADING_DELAY: f64 = 1.5;
/// How long a failure strip's cause lasts before it shows, and how long it stays after
/// the cause ends (in seconds): no strip blinks on and off while panning.
pub(crate) const STRIP_SETTLE: f64 = 1.0;

/// The markers' colour (the game's default tile marker colour).
const MARKER: Color32 = Color32::from_rgb(0x00, 0xff, 0xff);
/// The selected marker's outline.
const SELECTED: Color32 = theme::HEADING;
/// The map where there is no picture.
const PLAIN: Color32 = theme::PANEL;
/// The overlays' (strips, legend, buttons) fill.
const OVERLAY: Color32 = Color32::from_rgba_premultiplied(11, 9, 5, 224);

/// Where the map looks.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MapView {
    /// The world position at the map's centre, in tiles (x east, y north; a tile's
    /// middle is its position + 0.5).
    pub centre: Pos2,
    /// The floor shown (0 to 3).
    pub plane: u8,
    /// Points per tile.
    pub ppt: f32,
}

impl Default for MapView {
    /// Lumbridge, on the ground floor, at the opening zoom.
    fn default() -> MapView {
        MapView { centre: pos2(3222.5, 3218.5), plane: 0, ppt: OPEN_PPT }
    }
}

impl MapView {
    /// The map looks at `marker`'s tile, on its floor (the zoom kept).
    pub fn centre_on(&mut self, marker: &TileMarker) {
        self.centre = pos2(marker.x as f32 + 0.5, marker.y as f32 + 0.5);
        self.plane = marker.plane.min(FLOORS as u8 - 1);
    }
}

/// A tile, by its world position.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tile {
    pub x: i32,
    pub y: i32,
}

/// What the map draws over its pictures.
pub struct MapMarks<'a> {
    pub markers: &'a [TileMarker],
    /// The marker selected (an index into `markers`), outlined.
    pub selected: Option<usize>,
    /// The tile picked to mark, or to move a marker to (on the floor shown), in light cream.
    pub picked: Option<Tile>,
    /// The marker being moved (an index into `markers`), faded where it was.
    pub ghost: Option<usize>,
}

/// What happened on the map this frame.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct MapOut {
    /// The tile under the pointer.
    pub hovered: Option<Tile>,
    /// The tile tapped (marking and moving pick it).
    pub tapped: Option<Tile>,
}

/// Where the world position `world` is on a map of `view` drawn in `rect` (north up).
pub fn to_screen(view: &MapView, rect: Rect, world: Pos2) -> Pos2 {
    let c = rect.center();
    pos2(c.x + (world.x - view.centre.x) * view.ppt, c.y - (world.y - view.centre.y) * view.ppt)
}

/// The world position at `screen` on a map of `view` drawn in `rect`.
pub fn to_world(view: &MapView, rect: Rect, screen: Pos2) -> Pos2 {
    let c = rect.center();
    pos2(view.centre.x + (screen.x - c.x) / view.ppt, view.centre.y - (screen.y - c.y) / view.ppt)
}

/// The tile at `screen`.
pub fn tile_at(view: &MapView, rect: Rect, screen: Pos2) -> Tile {
    let w = to_world(view, rect, screen);
    Tile { x: w.x.floor() as i32, y: w.y.floor() as i32 }
}

/// Where `tile` is drawn.
fn tile_rect(view: &MapView, rect: Rect, x: f32, y: f32, side: f32) -> Rect {
    Rect::from_two_pos(to_screen(view, rect, pos2(x, y + side)), to_screen(view, rect, pos2(x + side, y)))
}

/// How many regions a span of `pts` points can cross at `ppt` (unaligned, at most).
fn regions_across(pts: f32, ppt: f32) -> usize {
    (pts / (REGION * ppt)).ceil() as usize + 1
}

fn fits(size: Vec2, ppt: f32) -> bool {
    regions_across(size.x, ppt) * regions_across(size.y, ppt) <= MAX_REGIONS
}

/// The farthest zoom for a map of `size`: [`LEAST_PPT`], or closer while more than
/// [`MAX_REGIONS`] regions could be in view; never closer than [`MAX_PPT`].
pub fn least_ppt(size: Vec2) -> f32 {
    if fits(size, LEAST_PPT) {
        return LEAST_PPT;
    }
    if !fits(size, MAX_PPT) {
        return MAX_PPT;
    }
    let (mut lo, mut hi) = (LEAST_PPT, MAX_PPT);
    for _ in 0..32 {
        let mid = (lo + hi) / 2.0;
        if fits(size, mid) {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    hi
}

/// Zooms `view` (drawn in `rect`) by `factor` about `about`: the world position there
/// stays there. The zoom is kept between [`least_ppt`] and [`MAX_PPT`].
/// The centre is kept in `bounds` (see [`centre_bounds`]).
pub fn zoom(view: &mut MapView, rect: Rect, about: Pos2, factor: f32, bounds: Rect) {
    let w = to_world(view, rect, about);
    view.ppt = (view.ppt * factor).clamp(least_ppt(rect.size()), MAX_PPT);
    let c = rect.center();
    view.centre = pos2(w.x - (about.x - c.x) / view.ppt, w.y + (about.y - c.y) / view.ppt);
    view.centre = bounds.clamp(view.centre);
}

/// Moves the map's content by `delta` points (a drag).
/// The centre is kept in `bounds` (see [`centre_bounds`]).
pub fn pan(view: &mut MapView, delta: Vec2, bounds: Rect) {
    view.centre.x -= delta.x / view.ppt;
    view.centre.y += delta.y / view.ppt;
    view.centre = bounds.clamp(view.centre);
}

/// Where the map's centre may go, in world tiles: the box of [`RX`] × [`RY`] and the box
/// of `markers` (every floor), each grown by half a region, and the box around both. So
/// every marker can be centred, and panning stops half a region past the map squares and
/// the markers.
pub fn centre_bounds(markers: &[TileMarker]) -> Rect {
    let half = REGION / 2.0;
    let edge = |r: &std::ops::RangeInclusive<u8>| (f32::from(*r.start()) * REGION, (f32::from(*r.end()) + 1.0) * REGION);
    let ((x0, x1), (y0, y1)) = (edge(&RX), edge(&RY));
    let mut b = Rect::from_min_max(pos2(x0, y0), pos2(x1, y1)).expand(half);
    for m in markers {
        let tile = Rect::from_min_size(pos2(m.x as f32, m.y as f32), vec2(1.0, 1.0));
        b = b.union(tile.expand(half));
    }
    b
}

/// The world rect in view: west, south, east, north edges.
fn world_in_view(view: &MapView, rect: Rect) -> Rect {
    Rect::from_two_pos(to_world(view, rect, rect.left_bottom()), to_world(view, rect, rect.right_top()))
}

/// The regions in view, west to east, south to north: only those within `bounds` (see
/// [`centre_bounds`]), never the sea past them.
pub(crate) fn regions_in_view(view: &MapView, rect: Rect, bounds: Rect) -> Vec<(u8, u8)> {
    let w = world_in_view(view, rect);
    let span = |a: f32, b: f32, lo: f32, hi: f32| {
        let first = ((a.max(lo) / REGION).floor() as i32).max(0);
        let last = ((b.min(hi) / REGION).ceil() as i32 - 1).min(255);
        first..=last
    };
    let mut out = Vec::new();
    for ry in span(w.min.y, w.max.y, bounds.min.y, bounds.max.y) {
        for rx in span(w.min.x, w.max.x, bounds.min.x, bounds.max.x) {
            out.push((rx as u8, ry as u8));
        }
    }
    out
}

/// What the regions in view are waiting on (for the strips and the repaints), or the
/// strips shown (see [`Strips`]).
#[derive(Default)]
struct Waiting {
    /// The map is from an older game version.
    older: bool,
    offline: bool,
    no_picture: bool,
    loading: bool,
    /// A piece of a region in view is drawn.
    drawn: bool,
}

/// A strip's cause, settled: the strip shows once the cause has lasted `on_after`, and
/// goes once it has been over for `off_after`.
#[derive(Debug, Clone, Copy, Default)]
struct Settle {
    shown: bool,
    /// Since when the cause has differed from what is shown.
    since: Option<f64>,
}

impl Settle {
    /// The cause is `on` at `now`; returns when the strip changes if it stays so.
    fn update(&mut self, on: bool, now: f64, on_after: f64, off_after: f64) -> Option<f64> {
        if on == self.shown {
            self.since = None;
            return None;
        }
        let since = *self.since.get_or_insert(now);
        let at = since + if on { on_after } else { off_after };
        if now >= at {
            self.shown = on;
            self.since = None;
            None
        } else {
            Some(at)
        }
    }
}

/// The strips over a map, kept from frame to frame (in egui's memory, by the map's id):
/// a failure (offline, no picture, older version) shows once it has lasted
/// [`STRIP_SETTLE`] and stays as long after; loading shows only after [`LOADING_DELAY`]
/// with nothing in view drawn, and goes the frame anything is, or the frame a failure's
/// strip shows instead.
#[derive(Debug, Clone, Copy, Default)]
struct Strips {
    /// The pass they were last settled in: a map not shown a pass starts afresh.
    pass: u64,
    older: Settle,
    offline: Settle,
    no_picture: Settle,
    loading: Settle,
}

/// The strips to show over the map `id` while its regions wait on `waiting`; asks for a
/// repaint when one is due to change.
fn strips(ui: &Ui, id: egui::Id, waiting: &Waiting) -> Waiting {
    let (now, pass) = (ui.input(|i| i.time), ui.ctx().cumulative_pass_nr());
    let mut s: Strips = ui.data(|d| d.get_temp(id)).filter(|s: &Strips| pass.saturating_sub(s.pass) <= 1).unwrap_or_default();
    s.pass = pass;
    let failures = [
        s.older.update(waiting.older, now, STRIP_SETTLE, STRIP_SETTLE),
        s.offline.update(waiting.offline, now, STRIP_SETTLE, STRIP_SETTLE),
        s.no_picture.update(waiting.no_picture, now, STRIP_SETTLE, STRIP_SETTLE),
    ];
    // Loading, once said, hands over to a failure still settling: no frame of neither.
    let failing = (waiting.offline || waiting.no_picture) && !(s.offline.shown || s.no_picture.shown);
    let loading = !waiting.drawn && (waiting.loading || (s.loading.shown && failing));
    let due = failures.into_iter().chain([s.loading.update(loading, now, LOADING_DELAY, 0.0)]).flatten().min_by(f64::total_cmp);
    if let Some(at) = due {
        ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(at - now));
    }
    ui.data_mut(|d| d.insert_temp(id, s));
    Waiting { older: s.older.shown, offline: s.offline.shown, no_picture: s.no_picture.shown, loading: s.loading.shown, drawn: waiting.drawn }
}

/// The map of `view` in all the room left in `ui`, with `marks` over it; handles its
/// input (see the module's doc).
pub fn map(ui: &mut Ui, view: &mut MapView, tiles: &mut DrawnMap, marks: &MapMarks) -> MapOut {
    let rect = ui.available_rect_before_wrap();
    ui.allocate_rect(rect, Sense::hover());
    let id = ui.make_persistent_id("hl-map");
    let resp = ui.interact(rect, id, Sense::click_and_drag());
    resp.widget_info(|| WidgetInfo::labeled(Role::Image, true, "Map"));
    // A resize may leave room for more regions than the zoom allows.
    view.ppt = view.ppt.clamp(least_ppt(rect.size()), MAX_PPT);
    let bounds = centre_bounds(marks.markers);
    let mut out = MapOut::default();
    input(ui, view, rect, &resp, &mut out, bounds);
    widgets::focus_ring(ui, &resp, rect.shrink(2.0));

    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, PLAIN);
    let mut waiting = Waiting::default();
    // Drawn at the screen's pixels, not the points'.
    let px_per_tile = view.ppt * ui.ctx().pixels_per_point();
    let shown = world_in_view(view, rect);
    for (rx, ry) in regions_in_view(view, rect, bounds) {
        let (x, y) = (f32::from(rx) * REGION, f32::from(ry) * REGION);
        let at = tile_rect(view, rect, x, y, REGION);
        let region = Rect::from_min_size(pos2(x, y), vec2(REGION, REGION));
        let state = tiles.get(ui.ctx(), TileKey { floor: view.plane, rx, ry }, px_per_tile, region.intersect(shown));
        let picture = match state {
            RegionState::Ready(pieces) => {
                for piece in &pieces {
                    let w = piece.world;
                    painter.image(piece.tex.id(), tile_rect(view, rect, w.min.x, w.min.y, w.width()), piece.uv, Color32::WHITE);
                }
                waiting.drawn |= !pieces.is_empty();
                true
            }
            RegionState::Loading => {
                waiting.loading = true;
                false
            }
            RegionState::NoPicture => {
                waiting.no_picture = true;
                false
            }
            RegionState::Offline => {
                waiting.offline = true;
                false
            }
        };
        grid(&painter, view, rect, at, picture);
    }
    waiting.older = tiles.older();
    draw_marks(&painter, view, rect, marks);
    // Loading needs no repaints of its own (the workers ask for one when a picture is
    // done), but for its strip's: see [`strips`].
    if waiting.offline {
        // Asked again once the offline wait is over, without other input: the pictures
        // come back when the network does.
        ui.ctx().request_repaint_after(RETRY_AFTER + std::time::Duration::from_millis(500));
    }
    let shown = strips(ui, id, &waiting);
    overlays(ui, view, rect, id, marks, &shown, &mut out, bounds);
    out
}

/// The map's input: a pinch zooms and pans; otherwise a drag pans, the wheel (or a
/// trackpad's pinch) zooms about the pointer; with the focus, + and - zoom, the arrows pan.
fn input(ui: &mut Ui, view: &mut MapView, rect: Rect, resp: &egui::Response, out: &mut MapOut, bounds: Rect) {
    let touch = ui.input(|i| i.multi_touch()).filter(|t| rect.contains(t.center_pos));
    if let Some(t) = touch {
        pan(view, t.translation_delta, bounds);
        zoom(view, rect, t.center_pos, t.zoom_delta, bounds);
    } else if resp.dragged() {
        pan(view, resp.drag_delta(), bounds);
    }
    if resp.drag_started() || resp.clicked() {
        resp.request_focus();
    }
    if let Some(p) = resp.hover_pos() {
        if touch.is_none() {
            let (scroll, pinch) = ui.input(|i| (i.smooth_scroll_delta.y, i.zoom_delta()));
            let factor = pinch * (scroll / 200.0).exp();
            if factor != 1.0 {
                zoom(view, rect, p, factor, bounds);
                ui.input_mut(|i| i.smooth_scroll_delta = Vec2::ZERO);
            }
        }
        out.hovered = Some(tile_at(view, rect, p));
    }
    if resp.clicked() {
        out.tapped = resp.interact_pointer_pos().map(|p| tile_at(view, rect, p));
    }
    if resp.has_focus() {
        use egui::{Key, Modifiers};
        ui.memory_mut(|m| m.set_focus_lock_filter(resp.id, egui::EventFilter { horizontal_arrows: true, vertical_arrows: true, ..Default::default() }));
        let keys = ui.input_mut(|i| {
            let mut k = |key| i.consume_key(Modifiers::NONE, key);
            let zoom_in = k(Key::Plus) | k(Key::Equals);
            [zoom_in, k(Key::Minus), k(Key::ArrowLeft), k(Key::ArrowRight), k(Key::ArrowUp), k(Key::ArrowDown)]
        });
        let c = rect.center();
        if keys[0] {
            zoom(view, rect, c, ZOOM_STEP, bounds);
        }
        if keys[1] {
            zoom(view, rect, c, 1.0 / ZOOM_STEP, bounds);
        }
        let moves = [vec2(PAN_STEP, 0.0), vec2(-PAN_STEP, 0.0), vec2(0.0, PAN_STEP), vec2(0.0, -PAN_STEP)];
        for (pressed, d) in keys[2..].iter().zip(moves) {
            if *pressed {
                pan(view, d, bounds);
            }
        }
    }
}

/// The grid over the region drawn at `at`: a line between tiles from [`GRID_FROM`]; on
/// a region without a picture, below that, every 8 tiles, or only the regions' edges
/// once those lines would be closer than [`GRID_GAP`] (see [`grid_every`]).
fn grid(painter: &egui::Painter, view: &MapView, rect: Rect, at: Rect, picture: bool) {
    let Some(every) = grid_every(view.ppt, picture) else { return };
    let ink = if picture { Color32::from_black_alpha(46) } else { theme::BORDER };
    let stroke = Stroke::new(1.0, ink);
    let shown = at.intersect(rect);
    if !shown.is_positive() {
        return;
    }
    let step = every * view.ppt;
    let first = |from: f32, edge: f32| from + ((edge - from) / step).ceil().max(0.0) * step;
    // A region draws its west and north edges, never its east and south ones: those are
    // the next region's (else the lines between regions are drawn twice).
    let mut x = first(at.left(), shown.left());
    while x < at.right() - 0.5 && x <= shown.right() {
        painter.vline(x, shown.y_range(), stroke);
        x += step;
    }
    let mut y = first(at.top(), shown.top());
    while y < at.bottom() - 0.5 && y <= shown.bottom() {
        painter.hline(shown.x_range(), y, stroke);
        y += step;
    }
}

/// The least gap between the lines of a grid without a picture below [`GRID_FROM`], in
/// points.
const GRID_GAP: f32 = 32.0;

/// Tiles between the grid's lines at `ppt`, on a region with a `picture` or without;
/// `None`: no grid. Without a picture: every 8 tiles while they are [`GRID_GAP`] apart,
/// else a region's edges (zoomed far out, no clutter of lines).
fn grid_every(ppt: f32, picture: bool) -> Option<f32> {
    if ppt >= GRID_FROM {
        Some(1.0)
    } else if picture {
        None
    } else if 8.0 * ppt >= GRID_GAP {
        Some(8.0)
    } else {
        Some(REGION)
    }
}

/// The marker being moved, where it was: faded and dashed.
const GHOST_FILL: Color32 = Color32::from_rgba_premultiplied(0, 38, 38, 38);
const GHOST_EDGE: Color32 = Color32::from_rgba_premultiplied(0, 128, 128, 128);
/// The tile picked: the selected outline's light cream (HEADING), a quarter filled.
const PICKED_FILL: Color32 = Color32::from_rgba_premultiplied(57, 52, 41, 64);

/// The least side a mark is drawn at, in points: a marker's at 4 pt a tile (the farthest
/// zoom before 1 pt a tile), so zoomed far out a marker stays a dot to see.
const MARK_MIN: f32 = 4.0;

/// Where the mark on tile `x`, `y` is drawn: the tile, or zoomed far out a square of
/// [`MARK_MIN`] centred on it.
fn mark_rect(view: &MapView, rect: Rect, x: f32, y: f32) -> Rect {
    let r = tile_rect(view, rect, x, y, 1.0);
    if view.ppt >= MARK_MIN {
        r
    } else {
        Rect::from_center_size(r.center(), vec2(MARK_MIN, MARK_MIN))
    }
}

/// The markers in view: on other floors dashed, then on the floor shown filled, then the
/// selected one outlined; the one being moved faded, the tile picked in light cream. Zoomed far
/// out each is drawn as at [`MARK_MIN`] points a tile (see [`mark_rect`]).
fn draw_marks(painter: &egui::Painter, view: &MapView, rect: Rect, marks: &MapMarks) {
    // A mark drawn larger than its tile may reach in from further out.
    let w = world_in_view(view, rect).expand((MARK_MIN / view.ppt).max(1.0));
    let in_view = |m: &TileMarker| w.contains(pos2(m.x as f32, m.y as f32));
    let ppt = view.ppt.max(MARK_MIN);
    let line = (ppt * 0.08).max(1.0);
    let ghost = marks.ghost.and_then(|i| marks.markers.get(i));
    let not_ghost = |m: &&TileMarker| ghost.is_none_or(|g| !std::ptr::eq(*m, g));
    for m in marks.markers.iter().filter(not_ghost).filter(|m| m.plane != view.plane && in_view(m)) {
        let r = mark_rect(view, rect, m.x as f32, m.y as f32).shrink(ppt * 0.08);
        let corners = [r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom(), r.left_top()];
        let dash = (ppt * 0.25).max(2.0);
        let gap = (ppt * 0.15).max(1.5);
        painter.extend(egui::Shape::dashed_line(&corners, Stroke::new(line, MARKER), dash, gap));
    }
    let fill = Color32::from_rgba_unmultiplied(0x00, 0xff, 0xff, 115);
    for m in marks.markers.iter().filter(not_ghost).filter(|m| m.plane == view.plane && in_view(m)) {
        let r = mark_rect(view, rect, m.x as f32, m.y as f32);
        painter.rect(r, 0.0, fill, Stroke::new(line, MARKER), StrokeKind::Inside);
    }
    if let Some(m) = ghost.filter(|m| in_view(m)) {
        let r = mark_rect(view, rect, m.x as f32, m.y as f32);
        painter.rect_filled(r, 0.0, GHOST_FILL);
        let corners = [r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom(), r.left_top()];
        painter.extend(egui::Shape::dashed_line(&corners, Stroke::new(line, GHOST_EDGE), (ppt * 0.2).max(2.0), (ppt * 0.15).max(1.5)));
    }
    if let Some(m) = marks.selected.and_then(|i| marks.markers.get(i)).filter(|m| in_view(m) && marks.ghost.is_none()) {
        let r = mark_rect(view, rect, m.x as f32, m.y as f32).expand(ppt * 0.15);
        painter.rect_stroke(r, 0.0, Stroke::new((ppt * 0.14).max(2.0), SELECTED), StrokeKind::Middle);
    }
    if let Some(t) = marks.picked {
        let r = mark_rect(view, rect, t.x as f32, t.y as f32);
        painter.rect(r, 0.0, PICKED_FILL, Stroke::new((ppt * 0.12).max(2.0), SELECTED), StrokeKind::Inside);
    }
}

/// Over the map: the strips and the legend at the top, the hovered tile's position at
/// the bottom left, the ± buttons at the bottom right.
#[allow(clippy::too_many_arguments)]
fn overlays(ui: &mut Ui, view: &mut MapView, rect: Rect, id: egui::Id, marks: &MapMarks, shown: &Waiting, out: &mut MapOut, bounds: Rect) {
    let inner = rect.shrink(theme::SPACE_S);
    // The ± buttons, over the map's own sense (registered after it, so they win).
    let side = zoom_button();
    let size = vec2(side, side);
    let out_rect = Rect::from_min_size(inner.right_bottom() - size, size);
    let in_rect = out_rect.translate(vec2(0.0, -(side + theme::SPACE_XS)));
    for (r, name, plus, factor) in [(in_rect, "Zoom in", true, ZOOM_STEP), (out_rect, "Zoom out", false, 1.0 / ZOOM_STEP)] {
        let b = ui.interact(r, id.with(name), Sense::click());
        b.widget_info(|| WidgetInfo::labeled(Role::Button, true, name));
        let edge = if b.hovered() { theme::HOVER_EDGE } else { theme::EDGE_CONTROL };
        ui.painter().rect(r, theme::RADIUS, OVERLAY, Stroke::new(1.0, edge), StrokeKind::Inside);
        // Painted: the fonts have no minus sign.
        let (c, arm, stroke) = (r.center(), 7.0, Stroke::new(2.0, theme::TEXT));
        ui.painter().line_segment([c - vec2(arm, 0.0), c + vec2(arm, 0.0)], stroke);
        if plus {
            ui.painter().line_segment([c - vec2(0.0, arm), c + vec2(0.0, arm)], stroke);
        }
        widgets::focus_ring(ui, &b, r);
        if b.clicked() {
            zoom(view, rect, rect.center(), factor, bounds);
        }
    }
    // The pointer's tile is for a mouse: a finger hides what it would point at.
    if let Some(t) = out.hovered.filter(|_| !ui.input(|i| i.any_touches())) {
        let text = format!("{}, {}", t.x, t.y);
        let g = ui.painter().layout_no_wrap(text, TextStyle::Small.resolve(ui.style()), theme::TEXT);
        let pad = vec2(theme::SPACE_S, theme::SPACE_XS);
        let r = Rect::from_min_size(pos2(inner.left(), inner.bottom() - g.size().y - 2.0 * pad.y), g.size() + 2.0 * pad);
        ui.painter().rect_filled(r, theme::RADIUS, OVERLAY);
        ui.painter().galley(r.min + pad, g, theme::TEXT);
    }
    let strips: Vec<&str> =
        [(shown.older, OLDER_STRIP), (shown.offline, OFFLINE_STRIP), (shown.no_picture, NO_PICTURE_STRIP), (shown.loading, LOADING_STRIP)]
        .into_iter()
        .filter_map(|(on, s)| on.then_some(s))
        .collect();
    let top = Rect::from_min_max(inner.min, pos2(inner.right(), (in_rect.top() - theme::SPACE_XS).max(inner.top())));
    ui.scope_builder(UiBuilder::new().max_rect(top), |ui| {
        ui.spacing_mut().item_spacing.y = theme::SPACE_XS;
        for s in strips {
            egui::Frame::new().fill(OVERLAY).inner_margin(egui::Margin::symmetric(theme::SPACE_S as i8, theme::SPACE_XS as i8)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new(s).text_style(TextStyle::Small).color(theme::TEXT));
            });
        }
        // A short map (a phone in landscape) keeps its room for the map and the strips.
        if rect.height() >= LEGEND_FROM_H {
            legend(ui, view, marks);
        }
    });
}

/// What the marks mean: where the marker being moved was and where it goes, the tile
/// picked, this marker (when one is selected), the markers on this floor, those on
/// another.
fn legend(ui: &mut Ui, view: &MapView, marks: &MapMarks) {
    let mut rows: Vec<(u8, String)> = Vec::new();
    if marks.ghost.is_some() {
        rows.push((3, "where it was".into()));
    }
    if marks.picked.is_some() {
        rows.push((4, if marks.ghost.is_some() { "where it goes" } else { "picked" }.into()));
    }
    if marks.selected.is_some() && marks.ghost.is_none() {
        rows.push((0, "this marker".into()));
    }
    rows.push((1, format!("your markers, {}", floor_name(view.plane))));
    rows.push((2, "on another floor".into()));
    egui::Frame::new().fill(OVERLAY).inner_margin(egui::Margin::symmetric(theme::SPACE_S as i8, theme::SPACE_XS as i8)).show(ui, |ui| {
        ui.spacing_mut().item_spacing = vec2(theme::SPACE_XS, 2.0);
        for (kind, text) in rows {
            ui.horizontal(|ui| {
                let side = ui.text_style_height(&TextStyle::Small) * 0.7;
                let (r, _) = ui.allocate_exact_size(vec2(side, side), Sense::hover());
                let p = ui.painter();
                match kind {
                    0 => {
                        p.rect_stroke(r, 0.0, Stroke::new(2.0, SELECTED), StrokeKind::Inside);
                    }
                    1 => {
                        p.rect(r, 0.0, Color32::from_rgba_unmultiplied(0x00, 0xff, 0xff, 115), Stroke::new(1.0, MARKER), StrokeKind::Inside);
                    }
                    3 => {
                        p.rect_filled(r, 0.0, GHOST_FILL);
                        let c = [r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom(), r.left_top()];
                        p.extend(egui::Shape::dashed_line(&c, Stroke::new(1.0, GHOST_EDGE), 2.5, 1.5));
                    }
                    4 => {
                        p.rect(r, 0.0, PICKED_FILL, Stroke::new(2.0, SELECTED), StrokeKind::Inside);
                    }
                    _ => {
                        let c = [r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom(), r.left_top()];
                        p.extend(egui::Shape::dashed_line(&c, Stroke::new(1.0, MARKER), 2.5, 1.5));
                    }
                }
                ui.label(RichText::new(text).text_style(TextStyle::Small).color(theme::TEXT));
            });
        }
    });
}

/// The floor switch: the four floors side by side, each with how many markers `counts`
/// has on it ("2 here", "none here"); tapping one shows it. Returns whether it changed.
pub fn floors(ui: &mut Ui, plane: &mut u8, counts: [usize; FLOORS]) -> bool {
    let small = TextStyle::Small.resolve(ui.style());
    let h = (2.0 * ui.text_style_height(&TextStyle::Small) + 2.0 * theme::SPACE_XS).max(widgets::min_touch()).max(theme::TOUCH);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::hover());
    ui.painter().rect(rect, theme::RADIUS, theme::INSET, Stroke::new(1.0, theme::BORDER), StrokeKind::Inside);
    let w = rect.width() / FLOORS as f32;
    let mut changed = false;
    for (f, &n) in counts.iter().enumerate() {
        let cell = Rect::from_min_size(pos2(rect.left() + w * f as f32, rect.top()), vec2(w, h));
        let name = floor_name(f as u8);
        let sub = if n == 0 { "none here".to_string() } else { format!("{n} here") };
        let on = usize::from(*plane) == f;
        let resp = ui.interact(cell, ui.make_persistent_id(("hl-floor", f)), Sense::click());
        resp.widget_info(|| WidgetInfo::selected(Role::RadioButton, true, on, format!("{name}, {sub}")));
        if resp.clicked() && !on {
            *plane = f as u8;
            changed = true;
        }
        let p = ui.painter().with_clip_rect(cell);
        if on {
            p.rect_filled(cell.shrink(1.0), 0.0, theme::SELECTED_FILL);
            p.hline(cell.shrink(1.0).x_range(), cell.bottom() - 2.0, Stroke::new(2.0, theme::GOLD));
        } else if resp.hovered() {
            p.rect_filled(cell.shrink(1.0), 0.0, theme::HOVER_FILL);
        }
        // Each floor apart from the next: a line between them.
        if f > 0 {
            p.vline(cell.left(), cell.y_range().shrink(theme::SPACE_S), Stroke::new(1.0, theme::BORDER));
        }
        let ink = if on { theme::HEADING } else { theme::TEXT };
        let muted = theme::muted_on(on || resp.hovered());
        let top = p.layout_no_wrap(name.clone(), small.clone(), ink);
        let mut below = p.layout_no_wrap(sub, small.clone(), if n == 0 { muted } else { theme::GOLD_INK });
        // Too narrow for "none here" (a phone in large text): "none" (read out whole).
        if n == 0 && below.size().x > w - 2.0 * theme::SPACE_XS {
            below = p.layout_no_wrap("none".to_string(), small.clone(), muted);
        }
        let y = cell.center().y - (top.size().y + below.size().y) / 2.0;
        let top_h = top.size().y;
        p.galley(pos2(cell.center().x - top.size().x / 2.0, y), top, ink);
        p.galley(pos2(cell.center().x - below.size().x / 2.0, y + top_h), below, muted);
        widgets::focus_ring(ui, &resp, cell.shrink(1.0));
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The centre's bounds with no markers: the map squares' box, half a region grown.
    fn box_only() -> Rect {
        centre_bounds(&[])
    }

    fn rect() -> Rect {
        Rect::from_min_size(pos2(100.0, 50.0), vec2(360.0, 600.0))
    }

    /// Within a fiftieth of a point (world positions in the thousands lose a little in f32).
    fn close(a: Pos2, b: Pos2) -> bool {
        (a - b).length() < 0.02
    }

    #[test]
    fn world_screen_round_trip_north_up() {
        let view = MapView { centre: pos2(3203.5, 3205.5), plane: 0, ppt: 18.0 };
        let r = rect();
        assert!(close(to_screen(&view, r, view.centre), r.center()), "the centre is in the middle");
        // North is up: a tile further north is higher on the screen; east is right.
        let north = to_screen(&view, r, pos2(3203.5, 3206.5));
        let east = to_screen(&view, r, pos2(3204.5, 3205.5));
        assert!(close(north, r.center() - vec2(0.0, 18.0)), "{north:?}");
        assert!(close(east, r.center() + vec2(18.0, 0.0)), "{east:?}");
        for p in [pos2(0.0, 0.0), pos2(123.4, 567.8), pos2(359.0, 599.0)] {
            let s = r.min + p.to_vec2();
            assert!(close(to_screen(&view, r, to_world(&view, r, s)), s), "{s:?} round trips");
        }
    }

    #[test]
    fn tile_under_pointer() {
        let view = MapView { centre: pos2(3203.5, 3205.5), plane: 0, ppt: 20.0 };
        let r = rect();
        let c = r.center();
        assert_eq!(tile_at(&view, r, c), Tile { x: 3203, y: 3205 });
        // The tile spans half a tile (10 pt) each way from the middle.
        assert_eq!(tile_at(&view, r, c + vec2(9.0, -9.0)), Tile { x: 3203, y: 3205 });
        assert_eq!(tile_at(&view, r, c + vec2(11.0, 0.0)), Tile { x: 3204, y: 3205 });
        assert_eq!(tile_at(&view, r, c + vec2(0.0, -11.0)), Tile { x: 3203, y: 3206 }, "up is north");
        assert_eq!(tile_at(&view, r, c + vec2(-31.0, 31.0)), Tile { x: 3201, y: 3203 });
        // The tile's drawn rect holds the point that names it.
        let t = tile_rect(&view, r, 3201.0, 3203.0, 1.0);
        assert!(t.contains(c + vec2(-35.0, 35.0)) && (t.width() - 20.0).abs() < 1e-3);
    }

    /// A region's picture is drawn north up: its top edge is the region's north edge,
    /// world y ry × 64 + 64, and its bottom edge y ry × 64.
    #[test]
    fn region_picture_top_is_its_north_edge() {
        let r = rect();
        let view = MapView { centre: pos2(3232.0, 3232.0), plane: 0, ppt: 4.0 };
        let (rx, ry) = (50.0, 50.0);
        let at = tile_rect(&view, r, rx * REGION, ry * REGION, REGION);
        assert!((at.top() - to_screen(&view, r, pos2(rx * 64.0, ry * 64.0 + 64.0)).y).abs() < 0.02);
        assert!((at.bottom() - to_screen(&view, r, pos2(rx * 64.0, ry * 64.0)).y).abs() < 0.02);
        assert!((at.left() - to_screen(&view, r, pos2(rx * 64.0, 0.0)).x).abs() < 0.02);
        assert!((at.height() - 256.0).abs() < 0.02 && (at.width() - 256.0).abs() < 0.02);
        // The centre (3232, 3232) is region (50, 50)'s middle.
        assert!(close(at.center(), r.center()));
    }

    #[test]
    fn zoom_keeps_point_under_cursor() {
        let r = rect();
        let mut view = MapView { centre: pos2(3203.5, 3205.5), plane: 0, ppt: 18.0 };
        let at = r.center() + vec2(70.0, -130.0);
        let before = to_world(&view, r, at);
        zoom(&mut view, r, at, 1.7, box_only());
        assert!((view.ppt - 18.0 * 1.7).abs() < 1e-3);
        assert!(close(to_world(&view, r, at), before), "in");
        zoom(&mut view, r, at, 0.4, box_only());
        assert!(close(to_world(&view, r, at), before), "out");
        // A pan moves the content with the pointer.
        let s = to_screen(&view, r, before);
        pan(&mut view, vec2(15.0, -8.0), box_only());
        assert!(close(to_screen(&view, r, before), s + vec2(15.0, -8.0)));
    }

    #[test]
    fn zoom_clamped() {
        let r = rect();
        let mut view = MapView::default();
        zoom(&mut view, r, r.center(), 100.0, box_only());
        assert_eq!(view.ppt, MAX_PPT, "never closer than 48 pt a tile");
        zoom(&mut view, r, r.center(), 0.001, box_only());
        assert_eq!(view.ppt, LEAST_PPT, "a phone's map may go out to 1 pt a tile");
        // A large map: no more than MAX_REGIONS regions in view anywhere, however far out.
        for size in [vec2(860.0, 700.0), vec2(1500.0, 1000.0), vec2(2560.0, 1400.0), vec2(5000.0, 3000.0)] {
            let big = Rect::from_min_size(pos2(0.0, 0.0), size);
            let least = least_ppt(size);
            assert!((LEAST_PPT..=MAX_PPT).contains(&least), "{size:?}: {least}");
            let mut v = MapView::default();
            zoom(&mut v, big, big.center(), 0.001, box_only());
            assert!((v.ppt - least).abs() < 1e-3, "{size:?}: clamped to {least}, not {}", v.ppt);
            for dx in 0..8 {
                for dy in 0..8 {
                    v.centre = pos2(3200.0 + dx as f32 * 7.3, 3200.0 + dy as f32 * 9.1);
                    let n = regions_in_view(&v, big, box_only()).len();
                    assert!(n <= MAX_REGIONS, "{size:?} at {:?}: {n} regions", v.centre);
                }
            }
            // And not needlessly close: a little farther would let more in somewhere.
            if least > LEAST_PPT && least < MAX_PPT {
                assert!(!fits(size, least * 0.98), "{size:?}: {least} is the farthest that fits");
            }
        }
        // The map's edge: the centre stays over the regions shown, and none past them is
        // asked for (the sea beyond has no pictures).
        let mut edge = MapView { centre: pos2(1000.0, 1300.0), plane: 0, ppt: LEAST_PPT };
        pan(&mut edge, vec2(50_000.0, 50_000.0), box_only());
        assert_eq!(edge.centre, pos2(15.0 * 64.0 - 32.0, 197.0 * 64.0 + 32.0), "west and north, half a region past");
        let shown = regions_in_view(&edge, r, box_only());
        assert!(!shown.is_empty() && shown.iter().all(|&(x, y)| x >= 14 && y <= 197), "{shown:?}");
        pan(&mut edge, vec2(-50_000.0, -50_000.0), box_only());
        assert_eq!(edge.centre, pos2(71.0 * 64.0 + 32.0, 19.0 * 64.0 - 32.0), "east and south");
        assert!(regions_in_view(&edge, r, box_only()).iter().all(|&(x, y)| x <= 71 && y >= 18));
    }

    /// The test phone (360 × 800 pt) goes out to a tile a point: up to 7 × 14 regions in
    /// view, and the decoded regions kept hold them and the ring around them.
    #[test]
    fn least_zoom_reaches_one_point_a_tile_on_a_phone() {
        let phone = vec2(360.0, 800.0);
        assert_eq!(LEAST_PPT, 1.0);
        assert_eq!(least_ppt(phone), 1.0);
        let (across, down) = (regions_across(phone.x, LEAST_PPT), regions_across(phone.y, LEAST_PPT));
        assert_eq!((across, down, MAX_REGIONS), (7, 14, 98));
        assert!((across + 2) * (down + 2) <= crate::drawn_map::MAX_REGIONS_KEPT, "the regions in view and their neighbours kept");
        // A larger window is held closer, never farther than LEAST_PPT nor closer than MAX_PPT.
        for size in [vec2(860.0, 700.0), vec2(1500.0, 1000.0)] {
            let least = least_ppt(size);
            assert!(least > LEAST_PPT && least <= MAX_PPT, "{size:?}: {least}");
        }
    }

    /// Without a picture, the grid's lines stay at least 32 pt apart: every 8 tiles from
    /// 4 pt a tile, the regions' edges below that.
    #[test]
    fn plain_grid_thins_when_far() {
        assert_eq!(grid_every(18.0, false), Some(1.0));
        assert_eq!(grid_every(4.0, false), Some(8.0));
        assert_eq!(grid_every(3.9, false), Some(REGION));
        assert_eq!(grid_every(1.0, false), Some(REGION));
        assert_eq!(grid_every(18.0, true), Some(1.0));
        assert_eq!(grid_every(4.0, true), None);
    }

    /// Zoomed far out a marker is drawn as at 4 pt a tile (the old farthest zoom), centred
    /// on its tile; closer, it is its tile.
    #[test]
    fn marker_never_smaller_than_at_4_pt() {
        let r = rect();
        let far = MapView { centre: pos2(3203.5, 3205.5), plane: 0, ppt: LEAST_PPT };
        let m = mark_rect(&far, r, 3203.0, 3205.0);
        assert!((m.width() - MARK_MIN).abs() < 1e-3 && (m.height() - MARK_MIN).abs() < 1e-3, "{m:?}");
        assert!(close(m.center(), to_screen(&far, r, pos2(3203.5, 3205.5))), "centred on its tile");
        assert_eq!(MARK_MIN, 4.0);
        let near = MapView { ppt: 18.0, ..far };
        assert_eq!(mark_rect(&near, r, 3203.0, 3205.0), tile_rect(&near, r, 3203.0, 3205.0, 1.0));
    }

    /// A marker outside the map squares' box (an instance, say) is centred exactly, and
    /// the pan stops half a region past the box around both.
    #[test]
    fn out_of_box_marker_centres_and_clamps() {
        let r = rect();
        let far = TileMarker { key: "109_109_thl.json|0,24,24".into(), line: "0,24,24".into(), plane: 0, x: 7000, y: 7000 };
        let bounds = centre_bounds(std::slice::from_ref(&far));
        let mut view = MapView::default();
        view.centre_on(&far);
        assert_eq!(view.centre, pos2(7000.5, 7000.5), "centred on it");
        zoom(&mut view, r, r.center(), 0.5, bounds);
        assert!(close(view.centre, pos2(7000.5, 7000.5)), "and stays there when zoomed");
        assert!(regions_in_view(&view, r, bounds).contains(&(109, 109)), "its region is drawn");
        pan(&mut view, vec2(-1e6, -1e6), bounds);
        assert_eq!(view.centre, pos2(7001.0 + 32.0, 19.0 * 64.0 - 32.0), "east: half a region past the marker; south: the box's");
        pan(&mut view, vec2(1e6, 1e6), bounds);
        assert_eq!(view.centre, pos2(15.0 * 64.0 - 32.0, 197.0 * 64.0 + 32.0));
    }
}
