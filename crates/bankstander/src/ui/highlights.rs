//! The Highlights screen: the open account's `Highlights/` folder, shown. Two underline
//! tabs, "NPC highlights · N" (the NPCs tagged with Tag-all, each with its menu options on
//! a muted second line) and "Tile markers · N" (the marked tiles grouped by place, each
//! with its floor). Each list has a search (NPC names; place names). Under the NPC list a
//! muted line says the highlighted ground items are on Ground items. What the folder has
//! that isn't shown (files the app doesn't read, files it can't, lines of another shape)
//! is listed muted under the lists, with why; a folder that can't be read says so.
//!
//! A tapped tile marker is shown on the map (`ui::map`): on a phone the map is a page of
//! its own (Back returns to the list as it was), on a wide window it sits beside the
//! list and a picked row centres it (with none picked it shows the first place).
//!
//! Only shown: nothing here edits. The rows are drawn only where they are in view, so a
//! folder of thousands of markers costs a frame what a few do.

use std::sync::Arc;

use eframe::egui::{self, vec2, Align, Frame, Layout, Margin, RichText, Sense, TextStyle, Ui, UiBuilder, WidgetInfo, Role};
use osrs_formats::{floor_name, options_line, region_of, Highlights, KeptWhy};

use crate::app::count_label;
use crate::highlights_state::{LabelIndex, Place, PlaceCache};
use crate::map_tiles::MapTiles;
use crate::session::HighlightsRead;
use crate::text_input;
use crate::ui::layout::{self, Room, READABLE_W};
use crate::ui::map::{self, MapMarks, MapView, FLOORS};
use crate::ui::{session_bar, theme, widgets};

/// The tabs' names (each shown with its count).
pub(crate) const TAGS_TAB: &str = "NPC highlights";
pub(crate) const MARKERS_TAB: &str = "Tile markers";
/// The one muted line under the NPC highlights list.
pub(crate) const GROUND_LINE: &str = "Highlighted ground items are on Ground items.";
/// Nothing tagged: what it says, and how a tag is made in the game.
pub(crate) const NO_TAGS: &str = "No NPC highlights yet.";
pub(crate) const NO_TAGS_HOW: &str = "Tag-all on an NPC in the game highlights every NPC with its name and menu options.";
/// Nothing marked.
pub(crate) const NO_MARKERS: &str = "No tiles marked yet.";
/// On Tile markers while the game menus aren't built (and so no map labels).
pub(crate) const BUILD_MENUS: &str = "The game menus aren't built yet, so places are named by position. Build them in Settings.";
/// On Tile markers while the game menus are built without place names: built by an older
/// version, or the cache's map couldn't be read. Refresh menus tries again.
pub(crate) const NO_LABELS: &str = "The game menus have no place names, so places are named by position. Refresh them in Settings.";
/// Over the files and lines kept as they are.
pub(crate) const KEPT_HEAD: &str = "Not shown, kept as they are";
/// The NPC tags' file is there but can't be read (never taken for no tags).
pub(crate) const TAGS_UNREADABLE: &str = "The NPC highlights file can't be read.";
/// A region's tile markers file is there but can't be read.
pub(crate) const MARKERS_UNREADABLE: &str = "Some tile marker files can't be read.";

/// Where the map would be beside the list, with no tile marked.
pub(crate) const MAP_HINT: &str = "Pick a marker to see it on the map.";
/// The map page's way back.
const BACK_TO_LIST: &str = "Back to tile markers";
/// The tile markers' list beside the map: this share of the width, within these.
const LIST_SHARE: f32 = 0.35;
const LIST_MIN_W: f32 = 360.0;
const LIST_MAX_W: f32 = 420.0;

/// Whether rows have a remove ✕: not while the screen only shows.
const REMOVABLE: bool = false;

/// The NPC tags' file (its kept lines are listed under the NPC highlights).
const GROUPS_FILE: &str = "groups_hl.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
enum Tab {
    #[default]
    Tags,
    Markers,
}

#[derive(Default)]
pub struct HighlightsView {
    tab: Tab,
    filter: String,
    /// Ctrl+F: the search field takes keyboard focus on its next draw.
    pub(crate) focus_search: bool,
    /// The tile markers' places, kept for the visit.
    places: PlaceCache,
    /// The tile marker tapped (an index into the read's markers).
    selected: Option<usize>,
    /// The frame this screen was last drawn in: a gap means a new visit.
    drawn: Option<u64>,
    /// Where the map looks.
    map: MapView,
    /// Narrow: the map page is open (over the list, which keeps its scroll).
    map_open: bool,
    /// The map has been put somewhere this visit (else, with no marker picked, it goes to
    /// the first place).
    map_placed: bool,
    /// Whether the game menus were built when the list was opened: the line about place
    /// names says what the grouping shown was made with, not what came since.
    built_on_entry: bool,
}

/// One row of a list: all are one height, so only those in view are laid out.
#[derive(Debug, Clone, Copy)]
enum Row {
    /// An NPC tag (index into the tags).
    Tag(usize),
    /// A place's heading (index into the places).
    Place(usize),
    /// A tile marker (index into the markers).
    Marker(usize),
    KeptHead,
    /// The line saying where the highlighted ground items are (under the NPC list).
    GroundLine,
    /// That line over the kept files' heading, in one row.
    GroundAndKeptHead,
    /// A kept file (index into the kept).
    Kept(usize),
}

impl HighlightsView {
    /// Back (or Escape): the map page closes first, then a tapped marker is let go; else
    /// nothing of its own to close.
    pub fn back(&mut self) -> bool {
        if std::mem::take(&mut self.map_open) {
            return true;
        }
        self.selected.take().is_some()
    }

    /// Where the map looks (tests).
    #[cfg(test)]
    pub(crate) fn map_for_test(&self) -> MapView {
        self.map
    }

    /// The marker tapped, if one is (tests).
    #[cfg(test)]
    pub(crate) fn selected_for_test(&self) -> Option<usize> {
        self.selected
    }

    /// The places' cache (tests).
    #[cfg(test)]
    pub(crate) fn places_for_test(&self) -> &PlaceCache {
        &self.places
    }

    /// `read`: the open account's Highlights. `menus_built`: whether the game menus are;
    /// `labels`: their map labels, if they have them (places are named by them, as they
    /// were when the list was opened). `tiles`: the map's pictures.
    pub fn ui(&mut self, ui: &mut Ui, room: &Room, read: &Arc<HighlightsRead>, menus_built: bool, labels: Option<&Arc<LabelIndex>>, tiles: &mut MapTiles) {
        // No action bar (nothing to add yet): the job strip on its own.
        session_bar::job_strip(ui, room);
        let frame = ui.ctx().cumulative_frame_nr();
        let entering = self.drawn.is_none_or(|f| f + 1 < frame);
        self.drawn = Some(frame);
        if entering {
            self.map_open = false;
            self.map_placed = false;
            self.built_on_entry = menus_built;
        }
        let h = match &**read {
            HighlightsRead::Read(h) => h,
            HighlightsRead::Unreadable(why) => {
                let text = format!("The Highlights folder can't be read: {why}");
                return widgets::note(ui, RichText::new(text).color(theme::DANGER));
            }
        };
        if self.places.stale_for(read) {
            // Another read: its markers may differ.
            self.selected = None;
            self.map_open = false;
            self.map_placed = false;
        }
        let beside = room.size.map_beside() && self.tab == Tab::Markers;
        if self.map_open && !beside && self.selected.is_some() {
            let places = self.places.places(read, labels, entering);
            if map_pane(ui, &mut self.map, tiles, h, places, self.selected, true) {
                self.map_open = false;
            }
            return;
        }
        self.map_open = false;
        let tapped = if beside {
            let w = (ui.available_width() * LIST_SHARE).clamp(LIST_MIN_W, LIST_MAX_W);
            let tapped = egui::Panel::left("hl-list")
                .exact_size(w)
                .resizable(false)
                .frame(Frame::new().fill(theme::BG))
                .show(ui, |ui| self.list(ui, read, h, menus_built, labels, entering))
                .inner;
            egui::CentralPanel::default().frame(Frame::new().fill(theme::BG)).show(ui, |ui| {
                let places = self.places.places(read, labels, false);
                let subject = self.selected.or_else(|| places.first().and_then(|p| p.markers.first().copied()));
                if let Some(m) = subject.filter(|_| !self.map_placed) {
                    self.map.centre_on(&h.markers[m]);
                    self.map_placed = true;
                }
                map_pane(ui, &mut self.map, tiles, h, places, self.selected, false);
            });
            tapped
        } else {
            self.list(ui, read, h, menus_built, labels, entering)
        };
        if let Some(m) = tapped {
            self.selected = Some(m);
            self.map.centre_on(&h.markers[m]);
            self.map_placed = true;
            self.map_open = !beside;
        }
    }

    /// The tabs, the search and the list; returns the tile marker tapped.
    fn list(&mut self, ui: &mut Ui, read: &Arc<HighlightsRead>, h: &Highlights, menus_built: bool, labels: Option<&Arc<LabelIndex>>, mut entering: bool) -> Option<usize> {
        let margin = Margin { left: theme::SCREEN_GUTTER as i8, right: theme::SCREEN_GUTTER as i8, top: theme::SPACE_S as i8, bottom: 0 };
        let sides = Margin { top: 0, ..margin };
        let counts = [format!("{TAGS_TAB} \u{b7} {}", h.tags.len()), format!("{MARKERS_TAB} \u{b7} {}", h.markers.len())];
        layout::readable(ui, READABLE_W, |ui| {
            Frame::new().inner_margin(margin).show(ui, |ui| {
                let tabs = [(Tab::Tags, counts[0].as_str()), (Tab::Markers, counts[1].as_str())];
                if widgets::underline_tabs_named(ui, &mut self.tab, &tabs, str::to_owned) {
                    // A selection on the other tab would take Back unseen.
                    self.filter.clear();
                    self.selected = None;
                    entering = true;
                    self.built_on_entry = menus_built;
                }
                // Grouped (after a tab switch, as on entry) before the line about place
                // names is drawn, which says how this frame's places were made.
                self.places.places(read, labels, entering);
                ui.add_space(theme::SPACE_S);
                let hint = match self.tab {
                    Tab::Tags => "Search NPC highlights",
                    Tab::Markers => "Search places",
                };
                let r = text_input::field(ui, "highlights-search", &mut self.filter, hint, ui.available_width());
                if std::mem::take(&mut self.focus_search) {
                    r.request_focus();
                }
                unreadable_line(ui, self.tab, h);
                if let Some(text) = not_shown_line(self.tab, h) {
                    ui.label(RichText::new(text).color(theme::WARNING));
                }
                // As the places shown were grouped (the labels there on entry).
                if self.tab == Tab::Markers && !self.places.grouped_with_labels() && !h.markers.is_empty() {
                    widgets::muted(ui, if self.built_on_entry { NO_LABELS } else { BUILD_MENUS });
                }
                ui.add_space(theme::SPACE_XS);
            })
        });
        let places = self.places.places(read, labels, entering);
        let needle = self.filter.trim().to_lowercase();
        let mut rows = Vec::new();
        match self.tab {
            Tab::Tags => rows.extend((0..h.tags.len()).filter(|&i| needle.is_empty() || h.tags[i].name.to_lowercase().contains(&needle)).map(Row::Tag)),
            Tab::Markers => {
                for (p, place) in places.iter().enumerate() {
                    if needle.is_empty() || place.name.to_lowercase().contains(&needle) {
                        rows.push(Row::Place(p));
                        rows.extend(place.markers.iter().map(|&m| Row::Marker(m)));
                    }
                }
            }
        }
        let empty = rows.is_empty();
        let kept: Vec<usize> = (0..h.kept.len()).filter(|&i| kept_on(self.tab, &h.kept[i].file)).collect();
        // Under the NPC list the ground items' line and the kept files' heading share a
        // row, so no blank row parts them.
        match (self.tab, kept.is_empty()) {
            (Tab::Tags, true) => rows.push(Row::GroundLine),
            (Tab::Tags, false) => rows.push(Row::GroundAndKeptHead),
            (Tab::Markers, false) => rows.push(Row::KeptHead),
            (Tab::Markers, true) => {}
        }
        if !kept.is_empty() {
            rows.extend(kept.into_iter().map(Row::Kept));
        }
        if empty {
            layout::readable(ui, READABLE_W, |ui| Frame::new().inner_margin(sides).show(ui, |ui| empty_state(ui, self.tab, &self.filter, h)));
        }
        let tab = self.tab;
        // Rows keep their ids by what they show, not by where they are in view.
        let id = |i: usize| egui::Id::unique(("hl-row", tab, i));
        let row_h = row_height(ui);
        let mut tapped = None;
        egui::ScrollArea::vertical().auto_shrink([false, false]).show_rows(ui, row_h, rows.len(), |ui, range| {
            layout::readable(ui, READABLE_W, |ui| {
                Frame::new().inner_margin(sides).show(ui, |ui| {
                    for &row in &rows[range] {
                        match row {
                            Row::Tag(i) => {
                                let t = &h.tags[i];
                                two_line_row(ui, id(i), row_h, &t.name, theme::TEXT, &options_line(&t.options), Sense::hover(), false, REMOVABLE);
                            }
                            Row::Place(p) => place_heading(ui, row_h, &places[p].name, places[p].markers.len()),
                            Row::Marker(m) => {
                                let mk = &h.markers[m];
                                let pos = format!("{}, {}", mk.x, mk.y);
                                let selected = self.selected == Some(m);
                                if two_line_row(ui, id(m), row_h, &pos, theme::TEXT, &floor_name(mk.plane), Sense::click(), selected, REMOVABLE).0.clicked() {
                                    tapped = Some(m);
                                }
                            }
                            Row::GroundLine => ground_line(ui, row_h),
                            Row::KeptHead => kept_heading(ui, row_h),
                            Row::GroundAndKeptHead => {
                                let top = (row_h / 2.0).round();
                                ground_line(ui, top);
                                kept_heading(ui, row_h - top);
                            }
                            Row::Kept(k) => {
                                let kept = &h.kept[k];
                                two_line_row(ui, egui::Id::unique(("hl-kept", tab, k)), row_h, &kept.file, theme::MUTED, &kept_why(&kept.why), Sense::hover(), false, false);
                            }
                        }
                    }
                })
            });
        });
        tapped
    }
}

/// The map, with its title (the place; the marker's position and floor below), the floor
/// switch and, as a page (`page`), a way back: of the `selected` marker, else of the
/// first place, else the hint to pick one. Returns whether Back was tapped.
fn map_pane(ui: &mut Ui, view: &mut MapView, tiles: &mut MapTiles, h: &Highlights, places: &[Place], selected: Option<usize>, page: bool) -> bool {
    let subject = selected.or_else(|| places.first().and_then(|p| p.markers.first().copied()));
    let margin = Margin { left: theme::SCREEN_GUTTER as i8, right: theme::SCREEN_GUTTER as i8, top: theme::SPACE_S as i8, bottom: theme::SPACE_S as i8 };
    let Some(m) = subject else {
        Frame::new().inner_margin(margin).show(ui, |ui| widgets::muted(ui, MAP_HINT));
        return false;
    };
    let place = places.iter().find(|p| p.markers.contains(&m));
    let mut back = false;
    Frame::new().inner_margin(margin).show(ui, |ui| {
        ui.horizontal(|ui| {
            if page && widgets::back_button(ui, BACK_TO_LIST).clicked() {
                back = true;
            }
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                let title = place.map_or("", |p| p.name.as_str());
                ui.add(egui::Label::new(RichText::new(title).text_style(TextStyle::Body).color(theme::HEADING)).truncate());
                let sub = match selected {
                    Some(s) => {
                        let mk = &h.markers[s];
                        format!("{}, {} \u{b7} {}", mk.x, mk.y, floor_name(mk.plane))
                    }
                    None => place.map_or_else(String::new, |p| count_label(p.markers.len(), "tile")),
                };
                ui.label(RichText::new(sub).text_style(TextStyle::Small).color(theme::MUTED));
            });
        });
        ui.add_space(theme::SPACE_S);
        let mut counts = [0; FLOORS];
        for &i in place.map_or(&[][..], |p| p.markers.as_slice()) {
            counts[usize::from(h.markers[i].plane).min(FLOORS - 1)] += 1;
        }
        map::floors(ui, &mut view.plane, counts);
    });
    // Tapping the map marks nothing yet (Phase 5 uses `tapped`).
    let _out = map::map(ui, view, tiles, &MapMarks { markers: &h.markers, selected });
    back
}

/// The files of `tab`'s own list that are there but can't be read (not JSON, too large),
/// with why: never taken for none.
fn unreadable_files(tab: Tab, h: &Highlights) -> Vec<(&str, String)> {
    h.kept
        .iter()
        .filter(|k| matches!(k.why, KeptWhy::Unparsable(_) | KeptWhy::TooLarge))
        .filter(|k| match tab {
            Tab::Tags => k.file == GROUPS_FILE,
            Tab::Markers => region_of(&k.file).is_some(),
        })
        .map(|k| (k.file.as_str(), kept_why(&k.why)))
        .collect()
}

/// That `tab`'s own file (or some of them) can't be read, and why, if so.
fn unreadable_line(ui: &mut Ui, tab: Tab, h: &Highlights) {
    let bad = unreadable_files(tab, h);
    if bad.is_empty() {
        return;
    }
    let head = match tab {
        Tab::Tags => TAGS_UNREADABLE,
        Tab::Markers => MARKERS_UNREADABLE,
    };
    ui.label(RichText::new(head).color(theme::DANGER));
    let why = match bad.as_slice() {
        [(file, why)] => format!("{file}: {why}"),
        _ => format!("{}, each listed below with why.", count_label(bad.len(), "file")),
    };
    widgets::muted(ui, why);
}

/// "3 lines", "an entry", "1 line and 2 entries": `lines` lines (each a `line`) and
/// `entries` values that aren't lists (each an `entry`, a noun ending in "entry").
fn lines_and_entries(lines: usize, entries: usize, line: &str, entry: &str) -> String {
    let mut parts = Vec::new();
    if lines > 0 {
        parts.push(count_label(lines, line));
    }
    match entries {
        0 => {}
        1 => parts.push(format!("{} {entry}", if entry.starts_with(['a', 'e', 'i', 'o', 'u']) { "an" } else { "a" })),
        // "entry" -> "entries" (count_label adds the s).
        n => parts.push(count_label(n, entry.strip_suffix('y').map_or(entry.to_string(), |e| format!("{e}ie")).as_str())),
    }
    parts.join(" and ")
}

/// What of `tab`'s own files this version can't show (kept as it is), as a warning line,
/// if anything: never taken for nothing there.
fn not_shown_line(tab: Tab, h: &Highlights) -> Option<String> {
    let (mut lines, mut entries) = (0, 0);
    for k in &h.kept {
        let own = match tab {
            Tab::Tags => k.file == GROUPS_FILE,
            Tab::Markers => region_of(&k.file).is_some(),
        };
        if let (true, KeptWhy::OtherLines { lines: l, entries: e }) = (own, &k.why) {
            lines += l;
            entries += e;
        }
    }
    if lines + entries == 0 {
        return None;
    }
    let one = lines + entries == 1;
    Some(match tab {
        Tab::Tags => {
            let kept = if one { "it's kept as it is" } else { "they're kept as they are" };
            format!("{GROUPS_FILE} has {} this version can't show; {kept}.", lines_and_entries(lines, entries, "line", "entry"))
        }
        Tab::Markers => {
            let entry = if lines == 0 { "tile marker entry" } else { "entry" };
            let what = lines_and_entries(lines, entries, "tile marker line", entry);
            let mut chars = what.chars();
            let what: String = chars.next().map(|c| c.to_ascii_uppercase()).into_iter().chain(chars).collect();
            let kept = if one { "is kept as it is" } else { "are kept as they are" };
            format!("{what} this version can't show {kept}.")
        }
    })
}

/// Nothing in `tab`'s list shown: nothing there yet, or nothing matching the search
/// `filter` (whose text stays). Nothing there with its file unreadable, or with lines this
/// version can't show, is said above, so nothing more is said here.
fn empty_state(ui: &mut Ui, tab: Tab, filter: &str, h: &Highlights) {
    let typed = filter.trim();
    let (none, text) = match tab {
        Tab::Tags => (h.tags.is_empty(), format!("No NPC highlight matches \"{typed}\".")),
        Tab::Markers => (h.markers.is_empty(), format!("No place matches \"{typed}\".")),
    };
    if !none {
        ui.label(RichText::new(text).color(theme::MUTED));
        return;
    }
    if !unreadable_files(tab, h).is_empty() || not_shown_line(tab, h).is_some() {
        return;
    }
    match tab {
        Tab::Tags => {
            ui.label(RichText::new(NO_TAGS).color(theme::TEXT));
            widgets::muted(ui, NO_TAGS_HOW);
        }
        Tab::Markers => {
            ui.label(RichText::new(NO_MARKERS).color(theme::TEXT));
        }
    }
}

/// Whether a kept `file` is listed under `tab`'s list: the NPC tags' file under NPC
/// highlights, a region's markers file under Tile markers, any other file under both.
fn kept_on(tab: Tab, file: &str) -> bool {
    let tags = file == GROUPS_FILE;
    let markers = region_of(file).is_some();
    match tab {
        Tab::Tags => !markers,
        Tab::Markers => !tags,
    }
}

/// Why a file or its lines are kept, as a row's second line.
fn kept_why(why: &KeptWhy) -> String {
    match why {
        KeptWhy::Unknown => "not a file the app reads".to_string(),
        KeptWhy::Unparsable(e) => format!("can't be read: {e}"),
        KeptWhy::TooLarge => "over 1 MiB, not read".to_string(),
        KeptWhy::OtherLines { lines, entries } => format!("{} not shown", lines_and_entries(*lines, *entries, "line", "entry")),
    }
}

/// Every row's height: two lines of text, never less than a list row's.
fn row_height(ui: &Ui) -> f32 {
    let lines = ui.text_style_height(&TextStyle::Body) + ui.text_style_height(&TextStyle::Small);
    (lines + 2.0 * theme::SPACE_S).max(widgets::row_min())
}

/// A row of `main` (in `ink`) over `second` (muted, smaller), `id`, sensing `sense`; `selected`
/// has the selected fill. `removable` puts a remove ✕ at its right end (none while the
/// screen only shows). Returns the row's response and whether its ✕ was tapped.
#[allow(clippy::too_many_arguments)]
fn two_line_row(ui: &mut Ui, id: egui::Id, h: f32, main: &str, ink: egui::Color32, second: &str, sense: Sense, selected: bool, removable: bool) -> (egui::Response, bool) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::hover());
    let resp = ui.interact(rect, id, sense);
    let clickable = sense.senses_click();
    // A label's text is its value: read out with its second line. A button is its first,
    // its value the second.
    resp.widget_info(|| {
        if clickable {
            let mut info = WidgetInfo::selected(Role::Button, true, selected, main);
            info.current_text_value = Some(second.to_owned());
            info
        } else {
            WidgetInfo::labeled(Role::Label, true, format!("{main}, {second}"))
        }
    });
    if !ui.is_rect_visible(rect) {
        return (resp, false);
    }
    if selected {
        ui.painter().rect_filled(rect, theme::RADIUS, theme::SELECTED_FILL);
    } else if clickable && resp.hovered() {
        ui.painter().rect_filled(rect, theme::RADIUS, theme::HOVER_FILL);
    }
    if clickable {
        widgets::focus_ring(ui, &resp, rect);
    }
    let (mut right, mut removed) = (rect.right() - theme::SPACE_S, false);
    if removable {
        let cross = ui.scope_builder(UiBuilder::new().max_rect(rect).layout(Layout::right_to_left(Align::Center)), |ui| widgets::remove_cross(ui, &format!("Remove {main}")));
        right = cross.inner.rect.left() - theme::SPACE_S;
        removed = cross.inner.clicked();
    }
    let clip = egui::Rect::from_min_max(rect.min, egui::pos2(right, rect.max.y));
    let painter = ui.painter().with_clip_rect(clip);
    let top = painter.layout_no_wrap(main.to_owned(), TextStyle::Body.resolve(ui.style()), ink);
    let below = painter.layout_no_wrap(second.to_owned(), TextStyle::Small.resolve(ui.style()), theme::MUTED);
    let y = rect.center().y - (top.size().y + below.size().y) / 2.0;
    let x = rect.left() + theme::SPACE_S;
    let top_h = top.size().y;
    painter.galley(egui::pos2(x, y), top, ink);
    painter.galley(egui::pos2(x, y + top_h), below, theme::MUTED);
    ui.painter().hline(rect.x_range(), rect.bottom() - 0.5, egui::Stroke::new(1.0, theme::BORDER));
    (resp, removed)
}

/// A place's heading: its name, then how many tiles are marked there, on the row's
/// bottom (over its markers).
fn place_heading(ui: &mut Ui, h: f32, name: &str, n: usize) {
    let tiles = count_label(n, "tile");
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::hover());
    resp.widget_info(|| WidgetInfo::labeled(Role::Heading, true, format!("{name}, {tiles}")));
    if !ui.is_rect_visible(rect) {
        return;
    }
    let painter = ui.painter().with_clip_rect(rect);
    let title = painter.layout_no_wrap(name.to_owned(), TextStyle::Body.resolve(ui.style()), theme::HEADING);
    let count = painter.layout_no_wrap(tiles, TextStyle::Small.resolve(ui.style()), theme::MUTED);
    // A little below the middle: nearer its markers than the place above.
    let base = rect.center().y + title.size().y / 2.0 + theme::SPACE_XS;
    let x = rect.left() + theme::SPACE_S;
    let title_w = title.size().x;
    painter.galley(egui::pos2(x, base - title.size().y), title, theme::HEADING);
    painter.galley(egui::pos2(x + title_w + theme::SPACE_S, base - count.size().y), count, theme::MUTED);
}

/// The heading over the kept files.
fn kept_heading(ui: &mut Ui, h: f32) {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::hover());
    resp.widget_info(|| WidgetInfo::labeled(Role::Heading, true, KEPT_HEAD));
    if !ui.is_rect_visible(rect) {
        return;
    }
    let painter = ui.painter().with_clip_rect(rect);
    let g = painter.layout_no_wrap(KEPT_HEAD.to_owned(), TextStyle::Small.resolve(ui.style()), theme::MUTED);
    painter.galley(egui::pos2(rect.left() + theme::SPACE_S, rect.bottom() - theme::SPACE_XS - g.size().y), g, theme::MUTED);
}

/// The muted line under the NPC list: the highlighted ground items are on Ground items.
fn ground_line(ui: &mut Ui, h: f32) {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::hover());
    resp.widget_info(|| WidgetInfo::labeled(Role::Label, true, GROUND_LINE));
    if !ui.is_rect_visible(rect) {
        return;
    }
    let painter = ui.painter().with_clip_rect(rect);
    let g = painter.layout_no_wrap(GROUND_LINE.to_owned(), TextStyle::Small.resolve(ui.style()), theme::MUTED);
    painter.galley(egui::pos2(rect.left() + theme::SPACE_S, rect.top() + theme::SPACE_S), g, theme::MUTED);
}
