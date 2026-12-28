//! JNI bridge to `java/dev/bankstander/app/AndroidUi.java`.
//!
//! cargo-apk packages no Java code, so `build.rs` compiles that class into a dex that
//! is embedded here and loaded with `InMemoryDexClassLoader` (API 26+). Rust calls
//! static methods and polls for results; Java calls back only to write the draft of
//! unsaved edits when an activity pauses or stops ([`flush_draft`]).

use std::sync::OnceLock;

use jni::objects::{JClass, JIntArray, JObject, JObjectArray, JString};
use jni::refs::Global;
use jni::{Env, EnvUnowned, JValue, JavaVM, NativeMethod, jni_sig, jni_str};
use winit::platform::android::activity::AndroidApp;

static DEX: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/dex/classes.dex"));
const CLASS: &str = "dev.bankstander.app.AndroidUi";

struct Bridge {
    vm: JavaVM,
    activity: Global<JObject<'static>>,
    class: Global<JClass<'static>>,
}

static BRIDGE: OnceLock<Bridge> = OnceLock::new();

/// Loads the helper class. Call once from `android_main`; failures are logged and
/// leave the bridge unavailable.
pub fn init(app: &AndroidApp) {
    match load(app) {
        Ok(b) => {
            let _ = BRIDGE.set(b);
            // Before the lifecycle hook that calls it is installed.
            with_bridge("registerNatives", |env, _, class| {
                // SAFETY: `flush_draft` is a static native method of signature ()V.
                let flush = unsafe { NativeMethod::from_raw_parts(jni_str!("flushDraft"), jni_str!("()V"), flush_draft as *mut std::ffi::c_void) };
                // SAFETY: as above; the class is AndroidUi, which declares it.
                unsafe { env.register_native_methods(class, &[flush]) }
            });
            // The window's keyboard mode, the keyboard's height and the lifecycle hook.
            with_bridge("init", |env, b, class| {
                env.call_static_method(class, jni_str!("init"), jni_sig!("(Landroid/app/Activity;)V"), &[JValue::Object(&b.activity)])?;
                Ok(())
            });
        }
        Err(e) => log::error!("android bridge unavailable: {e}"),
    }
}

/// `AndroidUi.flushDraft`: an activity pauses or stops, so the app may lose its process;
/// starts writing the settings changes not written yet, and writes the draft of unsaved
/// edits (on Java's main thread; the draft is small).
extern "system" fn flush_draft<'l>(_env: EnvUnowned<'l>, _class: JClass<'l>) {
    // A panic must not cross into Java.
    // The settings changes not written yet go now, on the writer's own thread.
    if let Err(p) = std::panic::catch_unwind(crate::settings::kick_installed) {
        let m = crate::background::panic_message(p.as_ref());
        log::error!("writing the settings {}", crate::background::panic_for_log(&m, crate::background::PANIC_TEXT_LOGGED));
    }
    if let Err(p) = std::panic::catch_unwind(crate::drafts::flush_installed) {
        let m = crate::background::panic_message(p.as_ref());
        log::error!("writing the draft {}", crate::background::panic_for_log(&m, crate::background::PANIC_TEXT_LOGGED));
    }
}

fn load(app: &AndroidApp) -> Result<Bridge, String> {
    // SAFETY: android-activity hands out the process's JavaVM and the activity's global ref.
    let vm = unsafe { JavaVM::from_raw(app.vm_as_ptr() as *mut jni::sys::JavaVM) };
    // The attachment is permanent and runs in a local frame of its own, which frees the
    // temporary local refs (only the global refs survive); a Java exception comes back
    // as an error (with its stack trace), cleared.
    let result = vm.attach_current_thread(|env| -> jni::errors::Result<(Global<JObject<'static>>, Global<JClass<'static>>)> {
        // SAFETY: the pointer is a global reference owned by NativeActivity, valid while
        // the activity lives; JNI takes a global wherever a local is expected, and a
        // JObject deletes nothing when dropped.
        let activity = unsafe { JObject::from_raw(env, app.activity_as_ptr() as jni::sys::jobject) };
        let activity = env.new_global_ref(activity)?;
        // The class loader may keep reading the buffer, so it gets 'static memory.
        let dex: &'static mut [u8] = Box::leak(DEX.to_vec().into_boxed_slice());
        // SAFETY: `dex` is leaked, so it outlives the buffer.
        let buf = unsafe { env.new_direct_byte_buffer(dex.as_mut_ptr(), dex.len()) }?;
        let parent = env
            .call_method(&activity, jni_str!("getClassLoader"), jni_sig!("()Ljava/lang/ClassLoader;"), &[])?
            .l()?;
        let loader = env.new_object(
            jni_str!("dalvik/system/InMemoryDexClassLoader"),
            jni_sig!("(Ljava/nio/ByteBuffer;Ljava/lang/ClassLoader;)V"),
            &[JValue::Object(&buf), JValue::Object(&parent)],
        )?;
        let name = env.new_string(CLASS)?;
        let class = env
            .call_method(&loader, jni_str!("loadClass"), jni_sig!("(Ljava/lang/String;)Ljava/lang/Class;"), &[JValue::Object(&name)])?
            .l()?;
        let class = env.cast_local::<JClass>(class)?;
        Ok((activity, env.new_global_ref(class)?))
    });
    let (activity, class) = result.map_err(error_text)?;
    Ok(Bridge { vm, activity, class })
}

/// A JNI error for the log: a Java exception with its type, message and stack trace (its
/// own Display leaves the type out, so a message-less exception would read "null").
fn error_text(e: jni::errors::Error) -> String {
    match e {
        jni::errors::Error::CaughtJavaException { name, msg, stack, .. } => format!("{name}: {msg}\n{stack}"),
        e => e.to_string(),
    }
}

fn with_bridge<T>(what: &str, f: impl FnOnce(&mut Env, &Bridge, &JClass) -> jni::errors::Result<T>) -> Option<T> {
    let b = BRIDGE.get()?;
    // This thread stays attached and never returns to Java, so local refs would never be
    // freed (ART aborts at ~512): every call runs in a local frame of its own, which the
    // attachment pushes. A Java exception comes back as an error, cleared.
    match b.vm.attach_current_thread(|env| f(env, b, &b.class)) {
        Ok(v) => Some(v),
        Err(e) => {
            log::error!("{what}: {}", error_text(e));
            None
        }
    }
}

/// The look's arguments as Java takes them after the fonts folder: `rsFaces, ppp, titlePx,
/// textPx, bodyPx, smallPx, widthPx, padPx, touchPx, dim, edgeControl, primaryFill` (`None`:
/// zeros and false, so Java picks its defaults and Noto Sans).
fn look_args(look: Option<&crate::native_bus::DialogLook>) -> [JValue<'static>; 12] {
    let (rs_faces, ppp, title_px, text_px, body_px, small_px, width, pad, touch, dim, edge_control, primary_fill) =
        look.map_or((false, 0.0, 0.0, 0.0, 0.0, 0.0, 0, 0, 0, 0.0, 0, 0), |l| {
            let (edge, fill) = (l.edge_control, l.primary_fill);
            (l.rs_faces, l.px_per_point, l.title_px, l.text_px, l.body_px, l.small_px, l.width_px, l.pad_px, l.touch_px, l.dim, edge, fill)
        });
    [
        JValue::Bool(rs_faces),
        JValue::Float(ppp),
        JValue::Float(title_px),
        JValue::Float(text_px),
        JValue::Float(body_px),
        JValue::Float(small_px),
        JValue::Int(width),
        JValue::Int(pad),
        JValue::Int(touch),
        JValue::Float(dim),
        JValue::Int(edge_control),
        JValue::Int(primary_fill),
    ]
}

/// The rects as Java takes them: the window's `l, t, r, b`, then the field's.
fn rect_args(at: crate::text_input::InlineRects) -> [JValue<'static>; 8] {
    let [a, b, c, d] = at.window;
    let [e, f, g, h] = at.field;
    [a, b, c, d, e, f, g, h].map(JValue::Int)
}

/// Lays the phone's own text field over field `id` at `at`, with `text` and the
/// keyboard up (see `AndroidUi.showInline`): for `input` digits, the number keyboard and
/// digits only. Returns false if it could not be asked for.
pub fn show_inline(
    id: u64,
    at: crate::text_input::InlineRects,
    text: &str,
    hint: &str,
    input: crate::text_input::Input,
    look: &crate::text_input::FieldLook,
) -> bool {
    let (numeric, max_digits) = input.java_args();
    with_bridge("showInline", |env, b, class| {
        let text = env.new_string(text)?;
        let hint = env.new_string(hint)?;
        let fonts_dir = env.new_string(&look.fonts_dir)?;
        let mut args = vec![JValue::Object(&b.activity), JValue::Long(id as i64)];
        args.extend(rect_args(at));
        args.extend([
            JValue::Object(&text),
            JValue::Object(&hint),
            JValue::Object(&fonts_dir),
            JValue::Bool(look.rs_faces),
            JValue::Float(look.px_per_point),
            JValue::Float(look.text_px),
            JValue::Int(look.pad_px),
            JValue::Int(look.clear_px),
            JValue::Int(look.fill),
            JValue::Int(look.ink),
            JValue::Int(look.hint_ink),
            JValue::Int(look.edge),
            JValue::Bool(numeric),
            JValue::Int(max_digits),
        ]);
        const SIG: jni::signature::MethodSignature = jni_sig!(
            "(Landroid/app/Activity;JIIIIIIIILjava/lang/String;Ljava/lang/String;Ljava/lang/String;ZFFIIIIIIZI)V"
        );
        env.call_static_method(class, jni_str!("showInline"), SIG, &args)?;
        Ok(())
    })
    .is_some()
}

/// Moves the native field of `id` to `at`.
pub fn move_inline(id: u64, at: crate::text_input::InlineRects) {
    with_bridge("moveInline", |env, _, class| {
        let mut args = vec![JValue::Long(id as i64)];
        args.extend(rect_args(at));
        env.call_static_method(class, jni_str!("moveInline"), jni_sig!("(JIIIIIIII)V"), &args)?;
        Ok(())
    });
}

/// Replaces the native field's text of `id` (the "×" emptied the field).
pub fn set_inline_text(id: u64, text: &str) {
    with_bridge("setInlineText", |env, _, class| {
        let text = env.new_string(text)?;
        env.call_static_method(class, jni_str!("setInlineText"), jni_sig!("(JLjava/lang/String;)V"), &[JValue::Long(id as i64), JValue::Object(&text)])?;
        Ok(())
    });
}

/// Ends typing in field `id`: its native field goes and sends its text as the result.
pub fn hide_inline(id: u64) {
    with_bridge("hideInline", |env, _, class| {
        env.call_static_method(class, jni_str!("hideInline"), jni_sig!("(J)V"), &[JValue::Long(id as i64)])?;
        Ok(())
    });
}

/// How far up from the bottom of the window the keyboard reaches, in pixels (0 when it
/// is down). Java keeps it up to date on its UI thread.
pub fn keyboard_px() -> i32 {
    with_bridge("keyboard", |env, _, class| env.call_static_method(class, jni_str!("keyboard"), jni_sig!("()I"), &[])?.i()).unwrap_or(0)
}

/// Opens the native add dialog (see `add_dialog`) with `query` in its box and its closing
/// button labelled `close`; its rows come with [`set_add_rows`]. Returns false if it could
/// not be opened.
pub fn show_add_dialog(id: u64, title: &str, hint: &str, query: &str, close: &str, look: Option<&crate::native_bus::DialogLook>) -> bool {
    with_bridge("showAddDialog", |env, b, class| {
        let title = env.new_string(title)?;
        let hint = env.new_string(hint)?;
        let query = env.new_string(query)?;
        let close = env.new_string(close)?;
        let fonts_dir = env.new_string(look.map_or("", |l| l.fonts_dir.as_str()))?;
        let mut args = vec![
            JValue::Object(&b.activity),
            JValue::Long(id as i64),
            JValue::Object(&title),
            JValue::Object(&hint),
            JValue::Object(&query),
            JValue::Object(&close),
            JValue::Object(&fonts_dir),
        ];
        args.extend(look_args(look));
        // The look's arguments end it (ZFFFFFIIIFII, see `look_args`).
        const SIG: jni::signature::MethodSignature = jni_sig!(
            "(Landroid/app/Activity;JLjava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;ZFFFFFIIIFII)V"
        );
        env.call_static_method(class, jni_str!("showAddDialog"), SIG, &args)?;
        Ok(())
    })
    .is_some()
}

/// Replaces the title and hint of add dialog `id`.
pub fn set_add_heading(id: u64, title: &str, hint: &str) {
    with_bridge("setAddHeading", |env, _, class| {
        let title = env.new_string(title)?;
        let hint = env.new_string(hint)?;
        env.call_static_method(
            class,
            jni_str!("setAddHeading"),
            jni_sig!("(JLjava/lang/String;Ljava/lang/String;)V"),
            &[JValue::Long(id as i64), JValue::Object(&title), JValue::Object(&hint)],
        )?;
        Ok(())
    });
}

/// Closes add dialog `id` without it reporting back (its owner dropped it).
pub fn close_add_dialog(id: u64) {
    with_bridge("closeAddDialog", |env, _, class| {
        env.call_static_method(class, jni_str!("closeAddDialog"), jni_sig!("(J)V"), &[JValue::Long(id as i64)])?;
        Ok(())
    });
}

/// A `String[]` of `each` row's string (`None`: a null element).
fn string_array<'l>(
    env: &mut Env<'l>,
    rows: &[crate::add_dialog::AddRow],
    each: impl Fn(&crate::add_dialog::AddRow) -> Option<String>,
) -> jni::errors::Result<JObjectArray<'l>> {
    let arr = env.new_object_array(rows.len() as i32, jni_str!("java/lang/String"), JObject::null())?;
    for (i, r) in rows.iter().enumerate() {
        if let Some(s) = each(r) {
            let s = env.new_string(s)?;
            arr.set_element(env, i, &s)?;
            // Freed at once: up to 50 rows, and the call's frame holds only a handful.
            env.delete_local_ref(s);
        }
    }
    Ok(arr)
}

/// The id Java is sent for a row without one (`AndroidUi.NO_ID`).
const NO_ID: i32 = i32::MIN;

/// Replaces the rows of add dialog `id`.
pub fn set_add_rows(id: u64, rows: &[crate::add_dialog::AddRow], cut: bool) {
    with_bridge("setAddRows", |env, _, class| {
        let labels = string_array(env, rows, |r| Some(r.label.clone()))?;
        let icons = string_array(env, rows, |r| r.icon.as_ref().map(|p| p.to_string_lossy().into_owned()))?;
        // What an item row shows while it has no sprite.
        let letters = string_array(env, rows, |r| r.id.map(|_| r.letters()))?;
        let ids = env.new_int_array(rows.len())?;
        let id_vals: Vec<i32> = rows.iter().map(|r| r.id.unwrap_or(NO_ID)).collect();
        ids.set_region(env, 0, &id_vals)?;
        let note = env.new_string(crate::add_dialog::limit_note(cut).unwrap_or(""))?;
        let ticked = env.new_boolean_array(rows.len())?;
        let tick_vals: Vec<bool> = rows.iter().map(|r| r.ticked).collect();
        ticked.set_region(env, 0, &tick_vals)?;
        // A row's warning line (null: none).
        let notes = string_array(env, rows, |r| r.note.clone())?;
        // A row's muted detail line (null: none).
        let details = string_array(env, rows, |r| r.detail.clone())?;
        env.call_static_method(
            class,
            jni_str!("setAddRows"),
            jni_sig!("(J[Ljava/lang/String;[I[Ljava/lang/String;[Ljava/lang/String;[Z[Ljava/lang/String;[Ljava/lang/String;Ljava/lang/String;)V"),
            &[
                JValue::Long(id as i64),
                JValue::Object(&labels),
                JValue::Object(&ids),
                JValue::Object(&icons),
                JValue::Object(&letters),
                JValue::Object(&ticked),
                JValue::Object(&notes),
                JValue::Object(&details),
                JValue::Object(&note),
            ],
        )?;
        Ok(())
    });
}

/// The oldest queued event of a native field or add dialog in its wire form (see
/// `native_bus::decode`).
pub fn poll_text_input() -> Option<String> {
    with_bridge("poll", |env, _, class| {
        let obj = env.call_static_method(class, jni_str!("poll"), jni_sig!("()Ljava/lang/String;"), &[])?.l()?;
        if obj.is_null() {
            return Ok(None);
        }
        let text = env.cast_local::<JString>(obj)?;
        Ok(Some(text.try_to_string(env)?))
    })
    .flatten()
}

/// System bar + cutout insets in pixels as `[left, top, right, bottom]`, or `None`
/// while the window has none yet. Java reads them on its UI thread; this only copies them.
pub fn insets_px() -> Option<[i32; 4]> {
    with_bridge("insets", |env, _, class| {
        let obj = env.call_static_method(class, jni_str!("insets"), jni_sig!("()[I"), &[])?.l()?;
        if obj.is_null() {
            return Ok(None);
        }
        let arr = env.cast_local::<JIntArray>(obj)?;
        let mut px = [0i32; 4];
        arr.get_region(env, 0, &mut px)?;
        Ok(Some(px))
    })
    .flatten()
}

/// Starts the app afresh in a new process, for `app`, a second Activity of this process
/// (Android destroyed the first and kept the process): the first one's event loop can't
/// be made again, and the bridge holds the first, dead Activity. Returns only if Java
/// could not be asked (the caller then ends the process itself).
pub fn restart(app: &AndroidApp) {
    with_bridge("restart", |env, _, class| {
        // SAFETY: as in `load`: NativeActivity's global reference, taken where a local is
        // expected, only borrowed here (a JObject deletes nothing when dropped).
        let activity = unsafe { JObject::from_raw(env, app.activity_as_ptr() as jni::sys::jobject) };
        env.call_static_method(class, jni_str!("restart"), jni_sig!("(Landroid/app/Activity;)V"), &[JValue::Object(&activity)])?;
        Ok(())
    });
}

/// Asks Java to put `text` on the phone's clipboard (`AndroidUi.copyText`), on its UI
/// thread: it answers under request `id` whether it did (see `native_bus::decode`).
/// `Err` when it could not be asked.
pub fn copy_text(id: u64, text: &str) -> Result<(), String> {
    if BRIDGE.get().is_none() {
        return Err("the Android bridge is unavailable".into());
    }
    with_bridge("copyText", |env, b, class| {
        let text = env.new_string(text)?;
        let args = [JValue::Object(&b.activity), JValue::Long(id as i64), JValue::Object(&text)];
        env.call_static_method(class, jni_str!("copyText"), jni_sig!("(Landroid/app/Activity;JLjava/lang/String;)V"), &args)?;
        Ok(())
    })
    .ok_or_else(|| "the phone could not be asked".to_string())
}

/// Opens `url` in the phone's browser (`AndroidUi.openUrl`: ACTION_VIEW as a new task);
/// `Err(why)` when it couldn't.
pub fn open_url(url: &str) -> Result<(), String> {
    if BRIDGE.get().is_none() {
        return Err("the Android bridge is unavailable".into());
    }
    with_bridge("openUrl", |env, b, class| {
        let url = env.new_string(url)?;
        let args = [JValue::Object(&b.activity), JValue::Object(&url)];
        let why = env.call_static_method(class, jni_str!("openUrl"), jni_sig!("(Landroid/app/Activity;Ljava/lang/String;)Ljava/lang/String;"), &args)?.l()?;
        if why.is_null() {
            return Ok(None);
        }
        let why = env.cast_local::<JString>(why)?;
        Ok(Some(why.try_to_string(env)?))
    })
    .ok_or_else(|| "the phone could not be asked".to_string())?
    .map_or(Ok(()), Err)
}

/// Moves the app's task to the background, as Back does at the root of an app.
pub fn move_to_back() {
    with_bridge("moveToBack", |env, b, class| {
        env.call_static_method(class, jni_str!("moveToBack"), jni_sig!("(Landroid/app/Activity;)V"), &[JValue::Object(&b.activity)])?;
        Ok(())
    });
}
