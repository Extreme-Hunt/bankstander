//! The demo video (`target/demo/bankstander.mp4`, never committed): the app as installed on a phone, opened
//! from a home screen and driven with a finger through menu swaps, bank tags and ground
//! items. Rendered headless with wgpu on the test fixtures (made-up accounts), frame by
//! frame into ffmpeg (which must be on PATH); nothing is saved in the app.
//!
//! What Android draws around the app is drawn here: the home screen, the splash, the
//! status bar, the keyboard and the "show taps" dot. The add dialog is the desktop's (the
//! phone's is a native one). As in the README's pictures the text is in Noto, and the
//! item icons are those the app has cached.
//!
//! `BANKSTANDER_DEMO_FPS` (60 if unset) and `BANKSTANDER_DEMO_OUT` (a path) change the
//! output, for a quick draft.

use std::cell::RefCell;
use std::io::Write;
use std::process::{Child, Command, Stdio};
use std::rc::Rc;

use super::accounts_tests::{four, game_file, prefs_named};
use super::*;
use crate::settings::{DisplaySettings, LabelLength};
use crate::ui::theme;
use eframe::egui::{pos2, Align2, Color32, CornerRadius, FontId, LayerId, Order, Painter, Pos2, Stroke, StrokeKind};
use eframe::egui::accesskit::Role;

const SIZE: egui::Vec2 = vec2(412.0, 916.0);
const PPP: f32 = 2.5;
/// The system bars' heights, in points.
const STATUS: f32 = 36.0;
const NAV: f32 = 24.0;
const KEYBOARD: f32 = 272.0;
const ICON_AT: Pos2 = pos2(206.0, 560.0);
const ICON: f32 = 68.0;
const KEYS: [&str; 3] = ["qwertyuiop", "asdfghjkl", "zxcvbnm"];

/// What is drawn over the app.
#[derive(Default)]
struct Stage {
    icon: Option<egui::TextureHandle>,
    /// The app's opening: 0 the home screen, 1 the splash fills the screen, 2 the app.
    opening: f32,
    icon_pressed: bool,
    /// How far up the keyboard is (0 to 1), and the key pressed on it.
    keyboard: f32,
    key: Option<char>,
    /// The finger: where, and how visible (0 to 1).
    touch: Option<(Pos2, f32)>,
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
        self.opening(&p, full);
        status_bar(&p, full);
        let pill = Rect::from_center_size(pos2(full.center().x, full.bottom() - 9.0), vec2(120.0, 4.0));
        p.rect_filled(pill, 2.0, Color32::from_white_alpha(200));
        if let Some((at, a)) = self.touch {
            p.circle(at, 17.0, Color32::from_white_alpha((90.0 * a) as u8), Stroke::new(1.5, Color32::from_white_alpha((190.0 * a) as u8)));
        }
    }

    fn icon(&self, p: &Painter, at: Pos2, size: f32, alpha: f32) {
        let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
        let icon = self.icon.as_ref().expect("the icon is loaded");
        p.image(icon.id(), Rect::from_center_size(at, egui::Vec2::splat(size)), uv, Color32::WHITE.gamma_multiply(alpha));
    }

    fn opening(&self, p: &Painter, full: Rect) {
        if self.opening >= 2.0 {
            return;
        }
        if self.opening >= 1.0 {
            // The splash fades into the app.
            let a = 1.0 - smooth(self.opening - 1.0);
            p.rect_filled(full, 0.0, theme::BG.gamma_multiply(a));
            self.icon(p, full.center(), 120.0, a);
            return;
        }
        let (top, bottom) = (Color32::from_rgb(38, 52, 66), Color32::from_rgb(20, 24, 32));
        let mut m = egui::Mesh::default();
        for (at, c) in [(full.left_top(), top), (full.right_top(), top), (full.left_bottom(), bottom), (full.right_bottom(), bottom)] {
            m.colored_vertex(at, c);
        }
        m.add_triangle(0, 1, 2);
        m.add_triangle(1, 2, 3);
        p.add(m);
        p.text(pos2(full.center().x, 190.0), Align2::CENTER_CENTER, "12:30", FontId::proportional(76.0), Color32::from_white_alpha(235));
        let size = if self.icon_pressed { ICON * 0.92 } else { ICON };
        self.icon(p, ICON_AT, size, 1.0);
        p.text(ICON_AT + vec2(0.0, 50.0), Align2::CENTER_CENTER, "Bankstander", FontId::proportional(14.0), Color32::WHITE);
        if self.opening > 0.0 {
            let t = smooth(self.opening);
            let from = Rect::from_center_size(ICON_AT, egui::Vec2::splat(ICON));
            let r = Rect::from_min_max(from.min.lerp(full.min, t), from.max.lerp(full.max, t));
            p.rect_filled(r, CornerRadius::same((34.0 * (1.0 - t)) as u8), theme::BG.gamma_multiply((t * 5.0).min(1.0)));
            self.icon(p, r.center(), ICON + (120.0 - ICON) * t, 1.0);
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
        let (w, h, gap) = (39.6, 46.0, 5.0);
        let row_y = |row: usize| top + 12.0 + row as f32 * (h + 9.0);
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

/// The launcher's round icon, from the APK's adaptive layers (their middle 72 of 108 dp).
fn launcher_icon(ctx: &egui::Context) -> egui::TextureHandle {
    let layer = |name: &str| {
        let res = Path::new(env!("CARGO_MANIFEST_DIR")).join("../bankstander-android/res/mipmap-xxxhdpi");
        image::open(res.join(format!("ic_launcher_{name}.png"))).unwrap().to_rgba8()
    };
    let (mut img, front) = (layer("background"), layer("foreground"));
    image::imageops::overlay(&mut img, &front, 0, 0);
    let (w, cut) = (img.width() * 72 / 108, img.width() * 18 / 108);
    let mut img = image::imageops::crop_imm(&img, cut, cut, w, w).to_image();
    let r = w as f32 / 2.0;
    for (x, y, px) in img.enumerate_pixels_mut() {
        let d = (x as f32 + 0.5 - r).hypot(y as f32 + 0.5 - r);
        px.0[3] = (255.0 * (r - d).clamp(0.0, 1.0)) as u8;
    }
    let img = egui::ColorImage::from_rgba_unmultiplied([w as usize; 2], img.as_raw());
    ctx.load_texture("demo-launcher-icon", img, egui::TextureOptions::LINEAR.with_mipmap_mode(Some(egui::TextureFilter::Linear)))
}

/// The app being filmed: every step of it is a frame of the video.
struct Film {
    h: AppHarness,
    stage: Rc<RefCell<Stage>>,
    ffmpeg: Child,
    fps: f32,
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
        stage.borrow_mut().icon = Some(launcher_icon(&h.ctx));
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
        Film { h, stage, ffmpeg, fps }
    }

    /// The phone's app with four made-up accounts, none open, and medium item labels.
    fn set_up(&mut self) {
        let fs = MemFs::new();
        let l = Layout::android_default();
        for ((a, _), name) in four().iter().zip(["Skiller", "Test Main", "Iron Alt", "Test Alt"]) {
            fs.put(&game_file(&l, a, FileKind::Preferences2), &prefs_named(name));
            fs.put(&game_file(&l, a, FileKind::EntrySwaps), &fixture("entryswaps.dat"));
            fs.put(&game_file(&l, a, FileKind::EntrySwapsAlt), &fixture("entryswapsalt.dat"));
        }
        let cache = PathBuf::from(std::env::var_os("LOCALAPPDATA").expect("LOCALAPPDATA")).join("bankstander/cache");
        let a = self.h.state_mut().as_mut().unwrap();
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
        let ids: Vec<i32> = names.iter().filter_map(|n| a.items.db.id_for_name(n)).collect();
        crate::test_support::wait_until("icons still loading", || {
            for &id in &ids {
                a.icons.texture(&ctx, &a.items.db, id);
            }
            !a.icons.busy()
        });
    }

    fn frame(&mut self) {
        self.h.step();
        let img = self.h.render().expect("wgpu render");
        self.ffmpeg.stdin.as_mut().unwrap().write_all(img.as_raw()).expect("ffmpeg takes the frame");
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

    /// Types `text` on the keyboard, which comes up first; the field has the focus.
    fn type_text(&mut self, text: &str) {
        self.over(0.25, |f, t| f.stage.borrow_mut().keyboard = t);
        self.wait(0.15);
        for c in text.chars() {
            self.stage.borrow_mut().key = Some(c.to_ascii_lowercase());
            self.h.input_mut().events.push(Event::Text(c.into()));
            self.wait(0.09);
            self.stage.borrow_mut().key = None;
            self.wait(0.06);
        }
        self.wait(0.3);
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

    /// The top-most text field.
    fn field(&self) -> Pos2 {
        let fields = self.h.get_all_by_role(Role::TextInput).map(|n| n.rect().center());
        fields.min_by(|a, b| a.y.total_cmp(&b.y)).unwrap()
    }

    fn changes(&self) -> Vec<FileKind> {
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
    open_the_app(&mut f);
    menu_swaps(&mut f);
    bank_tags(&mut f);
    ground_items(&mut f);
    f.wait(1.2);
    f.cut();
}

fn open_the_app(f: &mut Film) {
    f.wait(0.9);
    // The app is under the home screen already: this tap is only drawn.
    f.over(0.1, |f, t| f.show_touch(ICON_AT, t));
    f.stage.borrow_mut().icon_pressed = true;
    f.wait(0.1);
    f.stage.borrow_mut().icon_pressed = false;
    f.over(0.35, |f, t| {
        f.show_touch(ICON_AT, 1.0 - 3.0 * t);
        f.stage.borrow_mut().opening = t;
    });
    f.wait(0.45);
    f.over(0.25, |f, t| f.stage.borrow_mut().opening = 1.0 + t);
    f.wait(1.0);
    f.tap_on("Open Test Main · Personal");
    f.wait(1.0);
}

fn menu_swaps(f: &mut Film) {
    f.tap_on("Swaps");
    f.wait(0.8);
    f.flick(pos2(206.0, 640.0), -260.0);
    f.wait(1.0);
    let field = f.field();
    f.tap(field);
    f.type_text("bank");
    f.stage.borrow_mut().key = Some('\n');
    f.wait(0.12);
    f.stage.borrow_mut().key = None;
    f.keyboard_down();
    let line = f.find("the Banker line", |l| l.starts_with("Banker, "));
    f.tap(line);
    f.wait(1.0);
    // Collect becomes the left-click.
    let from = f.find("Move Collect", |l| l == "Move Collect");
    let to = f.find("the first option", |l| l == "Move Bank");
    f.drag(from, to - vec2(0.0, 14.0), 0.8);
    f.wait(0.9);
    f.tap_on("Hide Talk-to in the game's menu");
    f.wait(1.0);
    assert_eq!(f.changes(), [FileKind::EntrySwaps]);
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
    assert!(f.changes().contains(&FileKind::Preferences2));
    f.wait(0.6);
}

fn ground_items(f: &mut Film) {
    f.tap_on("Ground items");
    f.wait(0.8);
    f.flick(pos2(206.0, 640.0), -260.0);
    f.wait(0.9);
    f.tap_on("+ Hide items\u{2026}");
    f.h.state_mut().as_mut().unwrap().safe_area[3] = KEYBOARD;
    f.type_text("big bones");
    f.tap_on("Big bones");
    f.wait(0.7);
    // The app behind has the whole screen again as the dialog closes.
    let done = f.find("Done", |l| l == "Done");
    f.tap_then(done, |f| f.h.state_mut().as_mut().unwrap().safe_area[3] = NAV);
    assert!(f.h.query_by_label("Done").is_none(), "the dialog closed");
    f.keyboard_down();
    f.wait(1.2);
}
