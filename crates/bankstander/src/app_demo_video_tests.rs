//! The demo video (`target/demo/bankstander.mp4`, never committed; the README plays a copy
//! uploaded to GitHub): the app as on a phone, with an account open, driven with a finger
//! through menu swaps, bank tags, ground items, Highlights and its map, and the map's
//! symbols setting, then the changes saved. Rendered headless with wgpu on the test
//! fixtures (made-up accounts, and made-up NPC highlights and tile markers), frame by
//! frame into ffmpeg (which must be on PATH); nothing is saved outside the test's memory.
//!
//! The map and the place names are the game's, as the app gets them: the game menus are
//! built from archive.openrs2.org and the map fetched from there, both kept under
//! `target/demo/cache` (made on the first run, reused after). A map is filmed only once
//! it is fully drawn: until then the frames are stepped, not filmed.
//!
//! What Android draws around the app is drawn here: the status bar, the keyboard and the "show taps" dot. The add dialog is the desktop's (the
//! phone's is a native one). As in the README's pictures the text is in Noto, and the
//! item icons are those the app has cached.
//!
//! `BANKSTANDER_DEMO_FPS` (60 if unset) and `BANKSTANDER_DEMO_OUT` (a path) change the
//! output, for a quick draft.

use std::cell::RefCell;
use std::io::Write;
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::accounts_tests::{four, game_file, prefs_named};
use super::*;
use crate::drawn_map::DrawnMap;
use crate::settings::{DisplaySettings, LabelLength};
use osrs_menus::MenuIndex;
use eframe::egui::{pos2, Align2, Color32, FontId, LayerId, Order, Painter, Pos2, Stroke, StrokeKind};
use eframe::egui::accesskit::Role;

const SIZE: egui::Vec2 = vec2(412.0, 916.0);
const PPP: f32 = 2.5;
/// The system bars' heights, in points.
const STATUS: f32 = 36.0;
const NAV: f32 = 24.0;
const KEYBOARD: f32 = 232.0;
/// The new tag's gear, by row of the game's worn equipment screen (its first cell, then
/// what is typed for each item and the item).
type Gear = ((i32, i32), &'static [(&'static str, &'static str)]);
const GEAR: [Gear; 5] = [
    ((1, 0), &[("slayer hel", "Slayer helmet (i)")]),
    ((0, 1), &[("infernal c", "Infernal cape"), ("rancour", "Amulet of rancour"), ("rada", "Rada's blessing 4")]),
    ((0, 2), &[("abyssal w", "Abyssal whip"), ("bandos ch", "Bandos chestplate"), ("avernic", "Avernic defender")]),
    ((1, 3), &[("bandos ta", "Bandos tassets")]),
    ((0, 4), &[("ferocious", "Ferocious gloves"), ("primord", "Primordial boots"), ("ultor", "Ultor ring")]),
];
const KEYS: [&str; 3] = ["qwertyuiop", "asdfghjkl", "zxcvbnm"];

/// What is drawn over the app.
#[derive(Default)]
struct Stage {
    /// How far up the keyboard is (0 to 1), and the key pressed on it.
    keyboard: f32,
    key: Option<char>,
    /// The finger: where, and how visible (0 to 1).
    touch: Option<(Pos2, f32)>,
    /// A second finger (a pinch).
    touch2: Option<(Pos2, f32)>,
}

fn smooth(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

impl Stage {
    fn paint(&self, ctx: &egui::Context) {
        let p = ctx.layer_painter(LayerId::new(Order::Debug, egui::Id::unique("demo-stage")));
        let full = ctx.content_rect();
        self.keyboard(&p, full);
        status_bar(&p, full);
        let pill = Rect::from_center_size(pos2(full.center().x, full.bottom() - 9.0), vec2(120.0, 4.0));
        p.rect_filled(pill, 2.0, Color32::from_white_alpha(200));
        for (at, a) in self.touch.into_iter().chain(self.touch2) {
            p.circle(at, 17.0, Color32::from_white_alpha((90.0 * a) as u8), Stroke::new(1.5, Color32::from_white_alpha((190.0 * a) as u8)));
        }
    }

    fn keyboard(&self, p: &Painter, full: Rect) {
        if self.keyboard <= 0.0 {
            return;
        }
        let top = full.bottom() - KEYBOARD * smooth(self.keyboard);
        let board = Rect::from_min_size(pos2(full.left(), top), vec2(full.width(), KEYBOARD));
        p.rect_filled(board, 0.0, Color32::from_rgb(31, 32, 36));
        let key = |r: Rect, text: &str, special: bool, on: bool| {
            let fill = if on {
                Color32::from_rgb(128, 134, 146)
            } else if special {
                Color32::from_rgb(54, 57, 64)
            } else {
                Color32::from_rgb(74, 77, 85)
            };
            p.rect_filled(r, 6.0, fill);
            p.text(r.center(), Align2::CENTER_CENTER, text, FontId::proportional(20.0), Color32::from_gray(235));
        };
        let (w, h, gap) = (39.6, 38.0, 5.0);
        let row_y = |row: usize| top + 12.0 + row as f32 * (h + 8.0);
        for (row, keys) in KEYS.iter().enumerate() {
            let left = full.center().x - keys.len() as f32 * w / 2.0;
            for (i, c) in keys.chars().enumerate() {
                let r = Rect::from_min_size(pos2(left + i as f32 * w + gap / 2.0, row_y(row)), vec2(w - gap, h));
                key(r, &c.to_string(), false, self.key == Some(c));
            }
        }
        let span = |x0: f32, x1: f32, row| Rect::from_min_max(pos2(x0, row_y(row)), pos2(x1, row_y(row) + h));
        key(span(10.5, 62.0, 2), "", true, false);
        key(span(350.0, 401.5, 2), "", true, false);
        // Shift and backspace, as shapes (no font of the app has them).
        let line = Stroke::new(1.8, Color32::from_gray(225));
        let s = span(10.5, 62.0, 2).center();
        let shift = [(0.0, -9.0), (9.0, 1.0), (4.0, 1.0), (4.0, 8.0), (-4.0, 8.0), (-4.0, 1.0), (-9.0, 1.0)];
        p.add(egui::Shape::closed_line(shift.iter().map(|&(x, y)| s + vec2(x, y)).collect(), line));
        let b = span(350.0, 401.5, 2).center();
        let back = [(-12.0, 0.0), (-5.0, -7.0), (11.0, -7.0), (11.0, 7.0), (-5.0, 7.0)];
        p.add(egui::Shape::closed_line(back.iter().map(|&(x, y)| b + vec2(x, y)).collect(), line));
        p.line_segment([b + vec2(-1.0, -3.0), b + vec2(5.0, 3.0)], line);
        p.line_segment([b + vec2(-1.0, 3.0), b + vec2(5.0, -3.0)], line);
        key(span(10.5, 62.0, 3), "?123", true, false);
        key(span(67.0, 101.0, 3), ",", true, false);
        key(span(106.0, 304.0, 3), "", false, self.key == Some(' '));
        key(span(309.0, 343.0, 3), ".", true, false);
        key(span(348.0, 401.5, 3), "Done", true, self.key == Some('\n'));
    }
}

fn status_bar(p: &Painter, full: Rect) {
    let white = Color32::from_gray(235);
    let y = full.top() + STATUS / 2.0 + 2.0;
    p.text(pos2(24.0, y), Align2::LEFT_CENTER, "12:30", FontId::proportional(14.0), white);
    let right = full.right() - 24.0;
    let battery = Rect::from_center_size(pos2(right - 11.0, y), vec2(20.0, 10.0));
    p.rect_stroke(battery, 2.5, Stroke::new(1.2, white), StrokeKind::Inside);
    p.rect_filled(Rect::from_min_size(battery.min + vec2(2.2, 2.2), vec2(12.5, 5.6)), 1.0, white);
    p.rect_filled(Rect::from_min_size(pos2(battery.right() + 0.8, y - 2.0), vec2(1.6, 4.0)), 0.5, white);
    // Wi-Fi: a quarter fan.
    let foot = pos2(right - 34.0, y + 5.5);
    let mut fan = vec![foot];
    fan.extend((0..=10).map(|i| {
        let a = (-135.0 + 9.0 * i as f32).to_radians();
        foot + 12.0 * vec2(a.cos(), a.sin())
    }));
    p.add(egui::Shape::convex_polygon(fan, white, Stroke::NONE));
}

/// The app being filmed: every step of it is a frame of the video.
struct Film {
    h: AppHarness,
    stage: Rc<RefCell<Stage>>,
    ffmpeg: Child,
    fps: f32,
    /// The game menus built from the game's cache, put in the app for Highlights.
    menus: Option<Arc<MenuIndex>>,
}

impl Film {
    fn new() -> Film {
        let fps = std::env::var("BANKSTANDER_DEMO_FPS").ok().and_then(|f| f.parse().ok()).unwrap_or(60.0);
        let stage = Rc::new(RefCell::new(Stage::default()));
        let over = stage.clone();
        let draw = move |ui: &mut egui::Ui, app: &mut Option<App>| {
            if let Some(a) = app {
                let full = ui.ctx().content_rect();
                let mut root = ui.new_child(egui::UiBuilder::new().max_rect(full));
                root.set_clip_rect(full);
                a.frame_ui(&mut root);
                over.borrow().paint(ui.ctx());
            }
        };
        // The machine's GPU: `wgpu()` prefers a software one, far slower.
        let gpu = eframe::egui_wgpu::WgpuSetup::CreateNew(eframe::egui_wgpu::WgpuSetupCreateNew::without_display_handle());
        let mut h = Harness::builder().with_size(SIZE).with_pixels_per_point(PPP).with_step_dt(1.0 / fps).with_render_cursor(false).wgpu_setup(gpu).build_ui_state(draw, None);
        h.ctx.set_os(egui::os::OperatingSystem::Android);
        *h.state_mut() = Some(open(&h.ctx, "demo-video"));
        let out = std::env::var_os("BANKSTANDER_DEMO_OUT").map_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/demo/bankstander.mp4"), PathBuf::from);
        std::fs::create_dir_all(out.parent().unwrap()).unwrap();
        let px = SIZE * PPP;
        let ffmpeg = Command::new("ffmpeg")
            .args(["-y", "-loglevel", "error", "-f", "rawvideo", "-pix_fmt", "rgba"])
            .args(["-s", &format!("{}x{}", px.x, px.y), "-r", &fps.to_string(), "-i", "-"])
            .args(["-vf", "scale=out_color_matrix=bt709:out_range=tv", "-colorspace", "bt709", "-color_primaries", "bt709", "-color_trc", "bt709"])
            .args(["-c:v", "libx264", "-preset", "medium", "-crf", "18", "-pix_fmt", "yuv420p", "-movflags", "+faststart"])
            .arg(&out)
            .stdin(Stdio::piped())
            .spawn()
            .expect("ffmpeg on PATH");
        eprintln!("filming {}", out.display());
        Film { h, stage, ffmpeg, fps, menus: None }
    }

    /// The phone's app with four made-up accounts, one open, and medium item labels.
    fn set_up(&mut self) {
        // The cloak's menu in the game's own order: no teleport moved up yet.
        let swaps = String::from_utf8(fixture("entryswaps.dat")).unwrap();
        let moved = "Ardougne cloak 4,Farm Teleport\n";
        assert!(swaps.contains(moved));
        let swaps = swaps.replace(moved, "Ardougne cloak 4,Wear,Monastery Teleport,Use,Farm Teleport,Drop\n");
        let fs = MemFs::new();
        let l = Layout::android_default();
        for ((a, _), name) in four().iter().zip(["Skiller", "Test Main", "Iron Alt", "Test Alt"]) {
            fs.put(&game_file(&l, a, FileKind::Preferences2), &prefs_named(name));
            fs.put(&game_file(&l, a, FileKind::EntrySwaps), swaps.as_bytes());
            fs.put(&game_file(&l, a, FileKind::EntrySwapsAlt), &fixture("entryswapsalt.dat"));
        }
        let demo = game_cache();
        let menus = game_menus(&demo);
        let main = &four()[1].0;
        let prefs = game_file(&l, main, FileKind::Preferences2);
        let dir = prefs.rsplit_once('/').unwrap().0;
        for (name, data) in highlights_files(&menus) {
            fs.put(&format!("{dir}/Highlights/{name}"), &data);
        }
        self.menus = Some(menus);
        let cache = PathBuf::from(std::env::var_os("LOCALAPPDATA").expect("LOCALAPPDATA")).join("bankstander/cache");
        let a = self.h.state_mut().as_mut().unwrap();
        a.drawn_map = game_map(&demo);
        a.ws = None;
        a.safe_area = [0.0, STATUS, 0.0, NAV];
        a.items.db = osrs_items::load_cache(&cache.join("items.json")).expect("the item list: open the app once so it fetches it");
        a.ctl.set_phone_for_test();
        a.ctl.use_fs_for_test(std::sync::Arc::new(fs), l);
        a.begin(None);
        super::bank_tests::with_icon_copy(&mut self.h, "demo-video");
        wait_idle(&mut self.h);
        self.load_icons();
        // Set as Settings does, so they are saved too: the app reads them again later.
        let ctx = self.h.ctx.clone();
        let a = self.h.state_mut().as_mut().unwrap();
        let display = DisplaySettings { ui_scale: Some(100), length: LabelLength::Medium, build_offered: true, ..a.display.settings };
        a.apply(&ctx, Outcome { display: Some(display), ..Outcome::default() });
        wait_idle(&mut self.h);
        // With a finger, so the app knows it is on a touch screen from the first frame.
        let card = self.find("Test Main's card", |l| l == "Open Test Main · Personal");
        self.finger(TouchPhase::Start, card);
        self.h.run_steps(3);
        self.finger(TouchPhase::End, card);
        self.h.run_steps(3);
        wait_idle(&mut self.h);
        self.h.remove_cursor();
        self.h.run_steps(30);
        assert_eq!(app(&self.h).screen, Screen::Swaps, "an opened account shows its swaps");
    }

    /// Loads the icons the film shows, so none pops in. Those the app hasn't cached are
    /// fetched, as the app does, into the temp copy `with_icon_copy` made.
    fn load_icons(&mut self) {
        let copy = std::env::temp_dir().join("bankstander-ui-tests").join(format!("demo-video-icons-{}", std::process::id()));
        let ctx = self.h.ctx.clone();
        let prefs = osrs_formats::Prefs::parse(&fixture("preferences2.dat")).unwrap();
        let swaps = osrs_formats::SwapFile::parse(&fixture("entryswaps.dat")).unwrap();
        let alt = osrs_formats::SwapFile::parse(&fixture("entryswapsalt.dat")).unwrap();
        let mut names: Vec<String> = prefs.hidden_ground_items().to_vec();
        names.extend(swaps.lines.into_iter().chain(alt.lines).map(|l| l.name));
        names.extend(["Big bones", "Big bonemeal", "Blessed big bones"].map(String::from));
        let a = self.h.state_mut().as_mut().unwrap();
        a.icons = Icons::new(&copy, osrs_items::fetch_icon);
        let mut ids: Vec<i32> = names.iter().filter_map(|n| a.items.db.id_for_name(n)).collect();
        for t in osrs_formats::read_tags(&prefs).unwrap() {
            ids.push(t.icon);
            ids.extend(t.items.iter().map(|it| it.id));
        }
        // What is typed, and what typing "big bones" passes.
        let typed = GEAR.iter().flat_map(|(_, row)| row.iter().map(|(q, _)| *q)).chain(["b", "bi", "big", "r", "ra", "ran", "rana", "ranar", "ranarr"]);
        ids.extend(typed.flat_map(|q| a.items.db.search(q, 10)).map(|i| i.id));
        crate::test_support::wait_until("icons still loading", || {
            for &id in &ids {
                a.icons.texture(&ctx, &a.items.db, id);
            }
            !a.icons.busy()
        });
    }

    fn frame(&mut self) {
        self.h.step();
        self.settle_map();
        let img = self.h.render().expect("wgpu render");
        self.ffmpeg.stdin.as_mut().unwrap().write_all(img.as_raw()).expect("ffmpeg takes the frame");
    }

    /// While a map is shown and still has regions to fetch, draw or upload, steps
    /// without filming: no frame shows it loading or half drawn.
    fn settle_map(&mut self) {
        // The first run fetches the whole map shown: allow for a slow network.
        let deadline = Instant::now() + Duration::from_secs(600);
        while self.h.query_by_label("Map").is_some() && app(&self.h).drawn_map.busy() {
            assert!(Instant::now() < deadline, "the map still loading");
            std::thread::sleep(Duration::from_millis(2));
            self.h.step();
        }
    }

    /// Films `secs`, calling `each` before every frame with how far in it is (to 1).
    fn over(&mut self, secs: f32, mut each: impl FnMut(&mut Film, f32)) {
        let n = (secs * self.fps).round().max(1.0) as usize;
        for i in 1..=n {
            each(self, i as f32 / n as f32);
            self.frame();
        }
    }

    fn wait(&mut self, secs: f32) {
        self.over(secs, |_, _| {});
    }

    /// A finger event with the pointer events egui-winit sends alongside it, all in the
    /// next frame (`Harness::event` would take a frame for each).
    fn finger(&mut self, phase: TouchPhase, pos: Pos2) {
        let button = |pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Default::default() };
        let events = &mut self.h.input_mut().events;
        events.push(Event::Touch { device_id: TouchDeviceId(1), id: TouchId(1), phase, pos, force: None });
        match phase {
            TouchPhase::Start => events.extend([Event::PointerMoved(pos), button(true)]),
            TouchPhase::Move => events.push(Event::PointerMoved(pos)),
            TouchPhase::End | TouchPhase::Cancel => events.extend([button(false), Event::PointerGone]),
        }
    }

    fn show_touch(&mut self, at: Pos2, alpha: f32) {
        self.stage.borrow_mut().touch = (alpha > 0.0).then_some((at, alpha));
    }

    /// Lifts the finger, its dot fading.
    fn lift(&mut self, at: Pos2) {
        self.finger(TouchPhase::End, at);
        self.over(0.16, |f, t| f.show_touch(at, 1.0 - t));
    }

    fn tap(&mut self, at: Pos2) {
        self.tap_then(at, |_| {});
    }

    /// [`Film::tap`], with `on_lift` done as the finger leaves the screen.
    fn tap_then(&mut self, at: Pos2, on_lift: impl FnOnce(&mut Film)) {
        self.over(0.1, |f, t| f.show_touch(at, t));
        self.finger(TouchPhase::Start, at);
        self.wait(0.1);
        on_lift(self);
        self.lift(at);
    }

    /// Holds at `from` until it is picked up, then drags it to `to`.
    fn drag(&mut self, from: Pos2, to: Pos2, secs: f32) {
        self.over(0.1, |f, t| f.show_touch(from, t));
        self.finger(TouchPhase::Start, from);
        self.wait(0.38);
        self.over(secs, |f, t| {
            let at = from.lerp(to, smooth(t));
            f.finger(TouchPhase::Move, at);
            f.show_touch(at, 1.0);
        });
        self.wait(0.3);
        self.lift(to);
    }

    /// Flicks the list by `dy` (up: negative) and lets it coast.
    fn flick(&mut self, from: Pos2, dy: f32) {
        self.over(0.08, |f, t| f.show_touch(from, t));
        self.finger(TouchPhase::Start, from);
        self.frame();
        self.over(0.28, |f, t| {
            let at = from + vec2(0.0, dy * t);
            f.finger(TouchPhase::Move, at);
            f.show_touch(at, 1.0);
        });
        self.lift(from + vec2(0.0, dy));
    }

    /// Drags from `from` to `to` with no hold first (a map pans at once), held still
    /// before the lift (a list doesn't coast).
    fn swipe(&mut self, from: Pos2, to: Pos2, secs: f32) {
        self.over(0.1, |f, t| f.show_touch(from, t));
        self.finger(TouchPhase::Start, from);
        self.frame();
        self.over(secs, |f, t| {
            let at = from.lerp(to, smooth(t));
            f.finger(TouchPhase::Move, at);
            f.show_touch(at, 1.0);
        });
        self.wait(0.15);
        self.lift(to);
    }

    /// The second finger's touch event (egui-winit sends pointer events for the first only).
    fn finger2(&mut self, phase: TouchPhase, pos: Pos2) {
        self.h.input_mut().events.push(Event::Touch { device_id: TouchDeviceId(1), id: TouchId(2), phase, pos, force: None });
    }

    /// Two fingers about `at`, `from` points apart (on a diagonal), moved to `to` apart:
    /// a pinch (closer: zooms out).
    fn pinch(&mut self, at: Pos2, from: f32, to: f32, secs: f32) {
        let dir = vec2(0.6, -0.8);
        let ends = |d: f32| (at - dir * d / 2.0, at + dir * d / 2.0);
        let show = |f: &mut Film, d: f32, alpha: f32| {
            let (a, b) = ends(d);
            let mut s = f.stage.borrow_mut();
            s.touch = Some((a, alpha));
            s.touch2 = Some((b, alpha));
        };
        self.over(0.12, |f, t| show(f, from, t));
        let (a, b) = ends(from);
        self.finger(TouchPhase::Start, a);
        self.finger2(TouchPhase::Start, b);
        self.frame();
        self.over(secs, |f, t| {
            let d = from + (to - from) * smooth(t);
            let (a, b) = ends(d);
            f.finger(TouchPhase::Move, a);
            f.finger2(TouchPhase::Move, b);
            show(f, d, 1.0);
        });
        self.wait(0.1);
        let (a, b) = ends(to);
        self.finger(TouchPhase::End, a);
        self.finger2(TouchPhase::End, b);
        self.over(0.16, |f, t| show(f, to, 1.0 - t));
        let mut s = self.stage.borrow_mut();
        (s.touch, s.touch2) = (None, None);
    }

    fn keyboard_up(&mut self) {
        self.over(0.25, |f, t| f.stage.borrow_mut().keyboard = t);
        self.wait(0.12);
    }

    /// Types `text` on the keyboard, `pace` seconds a key; the field has the focus.
    fn keys(&mut self, text: &str, pace: f32) {
        for c in text.chars() {
            self.stage.borrow_mut().key = Some(c.to_ascii_lowercase());
            self.h.input_mut().events.push(Event::Text(c.into()));
            self.wait(pace * 0.6);
            self.stage.borrow_mut().key = None;
            self.wait(pace * 0.4);
        }
    }

    /// The keyboard comes up and `text` is typed.
    fn type_text(&mut self, text: &str) {
        self.keyboard_up();
        self.keys(text, 0.13);
        self.wait(0.3);
    }

    /// Presses the keyboard's Done, which takes it down.
    fn keyboard_done(&mut self) {
        self.stage.borrow_mut().key = Some('\n');
        self.wait(0.12);
        self.stage.borrow_mut().key = None;
        self.keyboard_down();
    }

    /// What the system bar or the keyboard takes at the bottom, for the app.
    fn bottom_inset(&mut self, points: f32) {
        self.h.state_mut().as_mut().unwrap().safe_area[3] = points;
    }

    /// Closes the add dialog; the app behind has the whole screen again as it goes.
    fn dialog_done(&mut self) {
        let done = self.find("Done", |l| l == "Done");
        self.tap_then(done, |f| f.bottom_inset(NAV));
        assert!(self.h.query_by_label("Done").is_none(), "the dialog closed");
        self.keyboard_down();
    }

    fn keyboard_down(&mut self) {
        if let Some(id) = self.h.ctx.memory(|m| m.focused()) {
            self.h.ctx.memory_mut(|m| m.surrender_focus(id));
        }
        self.over(0.22, |f, t| f.stage.borrow_mut().keyboard = 1.0 - t);
    }

    /// The centre of the widget whose accessible label `is` the one wanted.
    fn find(&self, what: &str, is: impl Fn(&str) -> bool) -> Pos2 {
        let found = on_top(self.h.query_all_by(|n| n.label().is_some_and(|l| is(&l)))).map(|n| n.rect().center());
        found.unwrap_or_else(|| panic!("no {what:?} among {:#?}", self.labels()))
    }

    fn labels(&self) -> Vec<String> {
        self.h.query_all_by(|n| n.label().is_some()).filter_map(|n| n.accesskit_node().label()).collect()
    }

    fn tap_on(&mut self, label: &str) {
        let at = self.find(label, |l| l == label);
        self.tap(at);
    }

    /// The text fields, from the top.
    fn fields(&self) -> Vec<Rect> {
        let mut fields: Vec<Rect> = self.h.get_all_by_role(Role::TextInput).map(|n| n.rect()).collect();
        fields.sort_by(|a, b| a.top().total_cmp(&b.top()));
        fields
    }

    fn changes(&self) -> Vec<osrs_sync::Kind> {
        app(&self.h).ws.as_ref().unwrap().session.dirty()
    }

    fn cut(mut self) {
        drop(self.ffmpeg.stdin.take());
        assert!(self.ffmpeg.wait().unwrap().success(), "ffmpeg failed");
    }
}

#[test]
#[ignore = "renders the demo video with wgpu and ffmpeg; run with --ignored"]
fn demo_video() {
    let _phone = crate::ui::widgets::phone_touch_for_test();
    let mut f = Film::new();
    f.set_up();
    menu_swaps(&mut f);
    bank_tags(&mut f);
    new_tag(&mut f);
    ground_items(&mut f);
    npc_highlights(&mut f);
    tile_markers(&mut f);
    the_map(&mut f);
    mark_a_tile(&mut f);
    map_symbols(&mut f);
    save(&mut f);
    f.wait(1.5);
    f.cut();
}

/// Where the game's menus and map are kept for the film and the README's pictures.
pub(super) fn game_cache() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/demo/cache")
}

/// The map as the app has it: fetched from OpenRS2, the newest cache the menus'.
pub(super) fn game_map(cache: &Path) -> DrawnMap {
    DrawnMap::new(cache, Arc::new(osrs_map::OpenRs2Fetch::new()), crate::app::map_newest(cache, crate::menus::Source::OPENRS2.caches_json))
}

/// The game menus built from the newest game cache into `cache` (as "Build menus" does),
/// or those built there already.
pub(super) fn game_menus(cache: &Path) -> Arc<MenuIndex> {
    let dir = crate::menus::menus_dir(cache);
    let saved = std::fs::read(osrs_menus::index_path(&dir)).ok().and_then(|b| osrs_menus::parse_index(&b));
    if let Some(ix) = saved.filter(|ix| crate::menus::place_names(ix).is_some() && ix.npc_tags().is_some()) {
        return Arc::new(ix);
    }
    std::fs::create_dir_all(&dir).unwrap();
    eprintln!("building the game menus into {}", dir.display());
    let source = crate::menus::Source::OPENRS2;
    match crate::menus::rebuild(&dir, std::time::SystemTime::now(), None, source.caches_json, source.build) {
        Ok(crate::menus::Refreshed::Built(ix)) => {
            assert!(crate::menus::place_names(&ix).is_some() && ix.npc_tags().is_some(), "menus with place names and NPCs");
            Arc::new(ix)
        }
        other => panic!("building the game menus: {other:?}"),
    }
}

/// The NPCs tagged in the made-up account: by name, the one of that name with this
/// option (as the menus have them); and its tile markers, by region file.
const TAGGED: [(&str, &str); 4] = [("Banker", "Bank"), ("Cow (level-2)", "Attack"), ("Guard (level-21)", "Pickpocket"), ("Hill Giant (level-28)", "Attack")];
const MARKERS: [(&str, &[&str]); 6] = [
    // Lumbridge Castle's hall, and upstairs.
    ("50_50_thl.json", &["0,8,20", "1,9,22"]),
    ("50_53_thl.json", &["0,12,32"]),
    ("49_54_thl.json", &["0,28,31"]),
    ("46_52_thl.json", &["0,21,52"]),
    ("48_50_thl.json", &["0,38,55"]),
    ("48_54_thl.json", &["0,22,36"]),
];

/// The made-up account's `Highlights/` files.
fn highlights_files(menus: &MenuIndex) -> Vec<(String, Vec<u8>)> {
    let npcs = menus.npc_tags().unwrap();
    let lines: Vec<String> = TAGGED
        .iter()
        .map(|(name, option)| {
            let t = npcs.iter().find(|t| t.name == *name && t.options.iter().any(|o| o == option)).unwrap_or_else(|| panic!("no NPC {name} with {option}"));
            osrs_formats::tag_line(&t.name, &t.options).unwrap()
        })
        .collect();
    let mut out = vec![("groups_hl.json".to_string(), serde_json::json!({ "6": lines }).to_string().into_bytes())];
    for (file, lines) in MARKERS {
        out.push((file.to_string(), serde_json::json!({ "6": lines }).to_string().into_bytes()));
    }
    out
}

/// The tab whose label starts with `name` ("Tile markers · 7").
fn tab(f: &Film, name: &str) -> Pos2 {
    let prefix = format!("{name} \u{b7} ");
    f.find(name, |l| l.starts_with(&prefix))
}

/// Highlights, with the game menus: the NPCs tagged, searched, and one more tagged.
fn npc_highlights(f: &mut Film) {
    let menus = f.menus.clone();
    f.h.state_mut().as_mut().unwrap().menus.index = menus;
    f.tap_on("Highlights");
    f.wait(1.6);
    let search = f.fields()[0].center();
    f.tap(search);
    f.type_text("giant");
    f.keyboard_done();
    f.wait(1.2);
    f.tap_on("Clear Search NPC highlights");
    f.wait(0.6);
    f.tap_on(crate::ui::highlights::TAG_ALL);
    f.bottom_inset(KEYBOARD);
    f.type_text("abyssal dem");
    f.wait(0.5);
    let demon = f.find("an abyssal demon", |l| l.starts_with("Abyssal demon"));
    f.tap(demon);
    f.wait(0.8);
    f.dialog_done();
    f.wait(1.6);
}

/// The tile markers, grouped by place; one tapped opens the map on it.
fn tile_markers(f: &mut Film) {
    let at = tab(f, "Tile markers");
    f.tap(at);
    f.wait(1.8);
    f.flick(pos2(206.0, 640.0), -240.0);
    f.wait(1.2);
    f.tap_on("3208, 3220");
    f.wait(1.8);
}

/// The middle of the map shown.
fn map_centre(f: &Film) -> Pos2 {
    f.h.get_by_label("Map").rect().center()
}

/// The map: in to the closest zoom, upstairs, then out to the farthest and across the
/// world.
fn the_map(f: &mut Film) {
    use crate::ui::map::{least_ppt, MAX_PPT};
    let c = map_centre(f);
    let up = f.find("Floor 1", |l| l.starts_with("Floor 1,"));
    f.tap(up);
    f.wait(2.4);
    let ground = f.find("Ground", |l| l.starts_with("Ground,"));
    f.tap(ground);
    f.wait(1.0);
    // In about the hall's doors and the stairs beside it.
    let rect = f.h.get_by_label("Map").rect();
    let wall = crate::ui::map::to_screen(&app(&f.h).highlights.map_for_test(), rect, pos2(3211.0, 3219.5));
    f.pinch(wall, 70.0, 210.0, 1.0);
    f.wait(0.4);
    f.pinch(wall, 150.0, 260.0, 0.8);
    assert_eq!(app(&f.h).highlights.map_for_test().ppt, MAX_PPT, "the closest zoom");
    f.wait(2.4);
    for (from, to) in [(280.0, 50.0), (300.0, 40.0), (300.0, 60.0)] {
        f.pinch(c, from, to, 0.9);
        f.wait(0.3);
    }
    let rect = f.h.get_by_label("Map").rect();
    assert_eq!(app(&f.h).highlights.map_for_test().ppt, least_ppt(rect.size()), "the farthest zoom");
    f.wait(1.6);
    f.swipe(c + vec2(-120.0, -150.0), c + vec2(120.0, 150.0), 1.6);
    f.wait(1.0);
    f.swipe(c + vec2(150.0, 0.0), c + vec2(-150.0, 0.0), 1.2);
    f.wait(1.5);
    f.tap_on(crate::ui::highlights::BACK_TO_LIST);
    f.wait(0.8);
}

/// Mark a tile: a place found by name, the map there, a tile marked.
fn mark_a_tile(f: &mut Film) {
    f.tap_on(crate::ui::highlights::MARK_A_TILE);
    f.wait(0.6);
    // Opened where the map last looked, as far out: in a little first.
    let c = map_centre(f);
    f.pinch(c, 28.0, 280.0, 1.1);
    f.wait(0.8);
    let search = f.fields()[0].center();
    f.tap(search);
    f.bottom_inset(KEYBOARD);
    f.type_text("god wars");
    f.wait(0.6);
    // The first: its entrance, on the surface.
    let place = f.h.query_all_by(|n| n.label().is_some_and(|l| l == "God Wars Dungeon")).map(|n| n.rect()).min_by(|a, b| a.top().total_cmp(&b.top())).expect("God Wars Dungeon found").center();
    f.tap_then(place, |f| f.bottom_inset(NAV));
    f.keyboard_down();
    f.wait(1.4);
    let c = map_centre(f);
    f.pinch(c, 150.0, 240.0, 0.7);
    f.wait(1.2);
    // A tile by the dungeon's entrance.
    let rect = f.h.get_by_label("Map").rect();
    let by_entrance = crate::ui::map::to_screen(&app(&f.h).highlights.map_for_test(), rect, pos2(2917.5, 3745.5));
    f.tap(by_entrance);
    f.wait(1.0);
    let mark = f.find("Mark x, y", |l| l.starts_with("Mark ") && l[5..].starts_with(|c: char| c.is_ascii_digit()));
    f.tap(mark);
    f.wait(1.8);
    f.tap_on("Done");
    f.wait(1.0);
}

/// Settings › Map › Show map symbols: off, and the map without them; on again.
fn map_symbols(f: &mut Film) {
    let symbols = |f: &mut Film| {
        f.tap_on("Settings");
        f.wait(0.8);
        // Dragged up and held still before the lift, so it doesn't coast past.
        for _ in 0..6 {
            // Not laid out yet: further down.
            let y = f.h.query_by_label("Show map symbols").map_or(2000.0, |n| n.rect().center().y);
            if (300.0..=560.0).contains(&y) {
                break;
            }
            let dy = (440.0 - y).clamp(-420.0, 420.0);
            f.swipe(pos2(206.0, 660.0), pos2(206.0, 660.0 + dy), 0.6);
            f.wait(0.3);
        }
        let y = f.find("Show map symbols", |l| l == "Show map symbols").y;
        assert!((300.0..=560.0).contains(&y), "Show map symbols in view: {y}");
        f.wait(0.6);
        f.tap_on("Show map symbols");
        f.wait(1.2);
    };
    symbols(f);
    assert!(!app(&f.h).display.settings.map_symbols);
    f.tap_on("Highlights");
    f.wait(0.6);
    f.tap_on("3208, 3220");
    f.wait(2.2);
    f.tap_on(crate::ui::highlights::BACK_TO_LIST);
    f.wait(0.5);
    symbols(f);
    assert!(app(&f.h).display.settings.map_symbols);
}

/// Back on Highlights: the changes made, and Save.
fn save(f: &mut Film) {
    f.tap_on("Highlights");
    f.wait(1.0);
    let count = f.find("the change count", |l| l.starts_with("\u{2022} "));
    f.tap(count);
    f.wait(2.4);
    f.tap_on("Save");
    wait_for(f, |f| f.changes().is_empty());
    f.wait(1.5);
}

/// Films until `done`.
fn wait_for(f: &mut Film, done: impl Fn(&Film) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !done(f) {
        assert!(Instant::now() < deadline, "still waiting");
        f.wait(0.1);
    }
}

fn menu_swaps(f: &mut Film) {
    f.wait(0.8);
    f.flick(pos2(206.0, 640.0), -260.0);
    f.wait(1.0);
    let field = f.fields()[0].center();
    f.tap(field);
    f.type_text("ardougne");
    f.keyboard_done();
    let line = f.find("the cloak's line", |l| l.starts_with("Ardougne cloak 4, "));
    f.tap(line);
    f.wait(1.0);
    // Farm Teleport becomes the left-click.
    let from = f.find("Move Farm Teleport", |l| l == "Move Farm Teleport");
    let to = f.find("the first option", |l| l == "Move Wear");
    f.drag(from, to - vec2(0.0, 14.0), 0.8);
    f.wait(0.9);
    f.find("the new left-click", |l| l == "Move Farm Teleport");
    assert_eq!(f.changes(), [osrs_sync::Kind::File(FileKind::EntrySwaps)]);
    f.tap_on("Done");
    f.wait(0.7);
    f.tap_on("Clear Search names");
    f.wait(0.4);
    f.tap_on("Shift-click swaps file");
    f.wait(1.3);
}

fn bank_tags(f: &mut Film) {
    f.tap_on("Bank");
    f.wait(1.4);
    assert_eq!(app(&f.h).display.settings.length, LabelLength::Medium);
    // Another two tags, and back.
    for tag in ["bird house", "Mining", "farming"] {
        let at = f.find(tag, |l| l.trim_end() == tag);
        f.tap(at);
        f.wait(0.7);
    }
    let cell = |f: &Film, c, r| app(&f.h).bank.cell_center_for_test(c, r);
    // The Kwuarm seed's bank swaps: Withdraw-All becomes the left-click.
    let seed = cell(f, 4, 0);
    f.tap(seed);
    f.wait(1.0);
    let from = f.find("Withdraw-All", |l| l == "Withdraw-All");
    let to = f.find("the left-click", |l| l == "Withdraw-10, left-click");
    f.drag(from, to - vec2(30.0, 0.0), 0.8);
    f.wait(0.9);
    f.find("the new left-click", |l| l == "Withdraw-All, left-click");
    f.tap_on("Close");
    f.wait(0.5);
    // Two seeds to the free cells on the left.
    for (from, to) in [((4, 0), (1, 1)), ((4, 5), (2, 1))] {
        let (from, to) = (cell(f, from.0, from.1), cell(f, to.0, to.1));
        f.drag(from, to, 0.75);
        f.wait(0.6);
    }
    assert!(f.changes().contains(&osrs_sync::Kind::File(FileKind::Preferences2)));
    f.wait(0.6);
}

/// A tag of its own for melee Slayer gear, laid out as the game's worn equipment screen.
fn new_tag(f: &mut Film) {
    f.tap_on("Dismiss notification");
    f.wait(0.3);
    f.tap_on("New tag");
    f.wait(0.7);
    // The keyboard would cover the panel's second field. The phone scrolls the panel up
    // above it; here the bars under the panel go behind the keyboard, and it scrolls the rest.
    const UNDER: f32 = 61.0;
    let name = f.fields()[0].center();
    f.tap(name);
    f.over(0.25, |f, t| {
        f.stage.borrow_mut().keyboard = t;
        f.bottom_inset(NAV + UNDER * smooth(t));
        let at = pos2(206.0, 600.0);
        let wheel = Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: vec2(0.0, -6.0), phase: TouchPhase::Move, modifiers: Default::default(), source: egui::MouseWheelSource::Unknown };
        f.h.input_mut().events.extend([Event::PointerMoved(at), wheel]);
    });
    f.h.input_mut().events.push(Event::PointerGone);
    f.wait(0.3);
    f.keys("Melee slayer", 0.13);
    f.wait(0.2);
    let search = f.fields()[1];
    assert!(search.bottom() <= SIZE.y - KEYBOARD, "above the keyboard: {search:?}");
    f.tap(search.center());
    f.keys("slayer hel", 0.09);
    f.wait(0.3);
    f.over(0.22, |f, t| {
        f.stage.borrow_mut().keyboard = 1.0 - t;
        f.bottom_inset(NAV + UNDER * (1.0 - smooth(t)));
    });
    f.wait(0.3);
    f.tap_on("Slayer helmet");
    f.wait(0.8);
    assert_eq!(super::bank_tests::tags(&f.h).last().unwrap().name.trim_end(), "Melee slayer");
    for (i, ((c, r), row)) in GEAR.iter().enumerate() {
        f.tap_on(&format!("Add to row {}, column {}", r + 1, c + 1));
        f.bottom_inset(KEYBOARD);
        f.keyboard_up();
        let field = f.h.ctx.memory(|m| m.focused()).expect("the dialog's box has the focus");
        for (n, (typed, item)) in row.iter().enumerate() {
            if n > 0 {
                f.tap_on("Clear search");
                f.h.ctx.memory_mut(|m| m.request_focus(field));
            }
            // The first item at an easy pace, the rest quicker.
            f.keys(typed, if i == 0 { 0.12 } else { 0.06 });
            f.wait(0.15);
            f.tap_on(item);
            f.wait(if i == 0 { 0.5 } else { 0.1 });
        }
        f.dialog_done();
        f.wait(0.15);
    }
    let tag = super::bank_tests::tags(&f.h).pop().unwrap();
    assert_eq!(tag.name.trim_end(), "Melee slayer");
    let db = &app(&f.h).items.db;
    let laid: Vec<_> = tag.items.iter().map(|it| ((it.col, it.row), db.get(it.id).unwrap().name.as_str())).collect();
    let want: Vec<_> = GEAR.iter().flat_map(|((c, r), row)| row.iter().enumerate().map(move |(n, (_, item))| ((c + n as i32, *r), *item))).collect();
    assert_eq!(laid, want);
    f.wait(1.8);
}

fn ground_items(f: &mut Film) {
    f.tap_on("Ground items");
    f.wait(0.8);
    f.flick(pos2(206.0, 640.0), -260.0);
    f.wait(0.9);
    f.tap_on("+ Hide items\u{2026}");
    f.bottom_inset(KEYBOARD);
    f.type_text("big bones");
    f.tap_on("Big bones");
    f.wait(0.7);
    f.dialog_done();
    f.wait(1.2);
    let at = tab(f, "Highlighted");
    f.tap(at);
    f.wait(0.8);
    f.tap_on("+ Highlight items\u{2026}");
    f.bottom_inset(KEYBOARD);
    f.type_text("ranarr");
    f.tap_on("Ranarr seed");
    f.wait(0.7);
    f.dialog_done();
    f.wait(1.4);
}
