//! Flash-private and miscellaneous interfaces.
//!
//! Anything that would touch the OS (clipboard, files, navigation, sockets) is
//! either denied or routed through the broker; the worker itself has no access.
#![allow(non_snake_case)]

use super::ifaces::{str_var, var_string};
use super::types::*;
use super::*;
use std::ffi::{c_char, c_void};
use std::sync::atomic::{AtomicBool, Ordering};
use super::{FULLSCREEN_ON, SCREEN_H, SCREEN_W};
use std::sync::Arc;

type Cb = PpCompletionCallback;

pub fn lookup(name: &str) -> *const c_void {
    match name {
        "PPB_AudioConfig;1.1" => &AUDIOCONFIG as *const _ as _,
        "PPB_Audio;1.1" => &AUDIO as *const _ as _,
        "PPB_Audio;1.0" => &AUDIO10 as *const _ as _,
        "PPB_Memory(Dev);0.1" => &MEMORY as *const _ as _,
        "PPB_URLUtil(Dev);0.7" => &URLUTIL as *const _ as _,
        "PPB_FlashFullscreen;1.0" => &FULLSCREEN as *const _ as _,
        "PPB_Flash_Clipboard;5.1" => &CLIPBOARD as *const _ as _,
        "PPB_Flash_File_ModuleLocal;3" => super::files::table(),
        "PPB_BrowserFont_Trusted;1.0" => &BROWSERFONT as *const _ as _,
        "PPB_CursorControl(Dev);0.4" => &CURSORCTL as *const _ as _,
        "PPB_Flash;13.0" => &FLASH as *const _ as _,
        // Present so the plugin initialises, but every entry fails/returns 0.
        // Device-ish features (mic, camera, file chooser, raw sockets, fonts) stay unavailable.
        "PPB_AudioInput(Dev);0.4" | "PPB_AudioInput(Dev);0.3" | "PPB_Buffer(Dev);0.4"
        | "PPB_CharSet(Dev);0.4" | "PPB_Crypto(Dev);0.1" | "PPB_FileChooser(Dev);0.6"
        | "PPB_FileChooserTrusted;0.6" | "PPB_FileRef;1.2" | "PPB_Flash_File_FileRef;2" 
        | "PPB_Flash_FontFile;0.2" | "PPB_Flash_Menu;0.2" | "PPB_IMEInputEvent(Dev);0.2" | "PPB_NetAddress_Private;1.1"
        | "PPB_TCPSocket_Private;0.5" | "PPB_UDPSocket_Private;0.4" | "PPB_TextInput(Dev);0.2" | "PPB_URLLoaderTrusted;0.3"
        | "PPB_VideoCapture(Dev);0.3" | "PPB_Graphics3D;1.0" | "PPB_OpenGLES2;1.0" | "PPB_OpenGLES2ChromiumMapSub;1.0" => STUB.as_ptr() as _,
        _ => std::ptr::null(),
    }
}

unsafe extern "C" fn stub_zero() -> usize { tr("stub_zero"); 0 }
static STUB: [unsafe extern "C" fn() -> usize; 48] = [stub_zero; 48];

// ------------------------------------------------------------------ audio

#[repr(C)]
struct AudioConfigI {
    create: unsafe extern "C" fn(PpInstance, u32, u32) -> PpResource,
    recommend_frames: unsafe extern "C" fn(PpInstance, u32, u32) -> u32,
    is_config: unsafe extern "C" fn(PpResource) -> PpBool,
    rate: unsafe extern "C" fn(PpResource) -> u32,
    frames: unsafe extern "C" fn(PpResource) -> u32,
    recommend_rate: unsafe extern "C" fn(PpInstance) -> u32,
}
unsafe extern "C" fn ac_create(_i: PpInstance, rate: u32, frames: u32) -> PpResource { tr("ac_create"); log(format!("[audio] AudioConfig.Create rate={rate} frames={frames}"));
    if !(rate == 44100 || rate == 48000) || !(64..=32768).contains(&frames) {
        return 0;
    }
    st().add(Res::AudioConfig { rate, frames })
}
unsafe extern "C" fn ac_recommend(_i: PpInstance, rate: u32, req: u32) -> u32 { tr("ac_recommend"); log(format!("[audio] RecommendFrames rate={rate} req={req}")); req.clamp(512, 4096) }
unsafe extern "C" fn ac_is(r: PpResource) -> PpBool { tr("ac_is"); matches!(st().res.get(&r), Some((Res::AudioConfig { .. }, _))) as i32 }
unsafe extern "C" fn ac_rate(r: PpResource) -> u32 { tr("ac_rate"); if let Some((Res::AudioConfig { rate, .. }, _)) = st().res.get(&r) { *rate } else { 0 } }
unsafe extern "C" fn ac_frames(r: PpResource) -> u32 { tr("ac_frames"); if let Some((Res::AudioConfig { frames, .. }, _)) = st().res.get(&r) { *frames } else { 0 } }
unsafe extern "C" fn ac_rec_rate(_i: PpInstance) -> u32 { tr("ac_rec_rate"); 44100 }
static AUDIOCONFIG: AudioConfigI = AudioConfigI { create: ac_create, recommend_frames: ac_recommend, is_config: ac_is, rate: ac_rate, frames: ac_frames, recommend_rate: ac_rec_rate };

type AudioCb = unsafe extern "C" fn(*mut c_void, u32, f64, *mut c_void);

#[repr(C)]
struct AudioI {
    create: unsafe extern "C" fn(PpInstance, PpResource, Option<AudioCb>, *mut c_void) -> PpResource,
    is_audio: unsafe extern "C" fn(PpResource) -> PpBool,
    config: unsafe extern "C" fn(PpResource) -> PpResource,
    start: unsafe extern "C" fn(PpResource) -> PpBool,
    stop: unsafe extern "C" fn(PpResource) -> PpBool,
}
pub struct AudioState {
    pub cfg: PpResource,
    pub rate: u32,
    pub frames: u32,
    pub cb: AudioCb,
    pub user: usize,
    pub run: Arc<AtomicBool>,
    /// PPB_Audio;1.0 callbacks take (buffer, size, user_data) with no latency argument.
    pub v10: bool,
}
unsafe extern "C" fn au_create(i: PpInstance, cfg: PpResource, cb: Option<AudioCb>, user: *mut c_void) -> PpResource { au_make(i, cfg, cb, user, false) }
unsafe extern "C" fn au_create10(i: PpInstance, cfg: PpResource, cb: Option<AudioCb>, user: *mut c_void) -> PpResource { au_make(i, cfg, cb, user, true) }
unsafe fn au_make(_i: PpInstance, cfg: PpResource, cb: Option<AudioCb>, user: *mut c_void, v10: bool) -> PpResource { tr("au_create");
    let Some(cb) = cb else { return 0 };
    let mut s = st();
    let (rate, frames) = match s.res.get(&cfg) { Some((Res::AudioConfig { rate, frames }, _)) => (*rate, *frames), _ => return 0 };
    s.add(Res::Audio(AudioState { cfg, rate, frames, cb, user: user as usize, run: Arc::new(AtomicBool::new(false)), v10 }))
}
unsafe extern "C" fn au_is(r: PpResource) -> PpBool { tr("au_is"); matches!(st().res.get(&r), Some((Res::Audio(_), _))) as i32 }
unsafe extern "C" fn au_config(r: PpResource) -> PpResource { tr("au_config");
    let mut s = st();
    let c = if let Some((Res::Audio(a), _)) = s.res.get(&r) { a.cfg } else { 0 };
    if let Some(e) = s.res.get_mut(&c) { e.1 += 1; }
    c
}
unsafe extern "C" fn au_start(r: PpResource) -> PpBool { tr("au_start");
    let (rate, frames, cb, user, run, v10) = match st().res.get(&r) {
        Some((Res::Audio(a), _)) => (a.rate, a.frames, a.cb, a.user, a.run.clone(), a.v10),
        _ => return 0,
    };
    if run.swap(true, Ordering::SeqCst) {
        return 1;
    }
    std::thread::spawn(move || {
        super::AUDIO_TID.store(unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() }, Ordering::Relaxed);
        // A real device takes a while to spin up; Flash is not ready for callbacks the instant
        // StartPlayback is entered.
        std::thread::sleep(Duration::from_millis(100));
        let bytes = frames as usize * 4;
        let mut buf = vec![0u8; bytes];
        let period = Duration::from_secs_f64(frames as f64 / rate as f64);
        let mut next = Instant::now();
        while run.load(Ordering::SeqCst) {
            buf.fill(0);
            if std::env::var_os("MFP_AUDIO_LOG").is_some() { log(format!("[audio] cb enter ({bytes} bytes)")); }
            unsafe {
                if v10 {
                    let f: unsafe extern "C" fn(*mut c_void, u32, *mut c_void) = std::mem::transmute(cb);
                    f(buf.as_mut_ptr() as *mut c_void, bytes as u32, user as *mut c_void);
                } else {
                    cb(buf.as_mut_ptr() as *mut c_void, bytes as u32, 0.0, user as *mut c_void);
                }
            }
            if std::env::var_os("MFP_AUDIO_LOG").is_some() { log(String::from("[audio] cb return")); }
            if std::env::var_os("MFP_AUDIO_LOG").is_some() {
                static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
                let n = N.fetch_add(1, Ordering::Relaxed);
                if n % 50 == 0 { log(format!("[audio] buf#{n} nonzero={}", buf.iter().filter(|b| **b != 0).count())); }
            }
            send(WorkerToHost::Audio { rate, data: buf.clone() });
            next += period;
            let now = Instant::now();
            if next > now {
                std::thread::sleep(next - now);
            } else if now - next > period * 8 {
                next = now;
            }
        }
    });
    1
}
unsafe extern "C" fn au_stop(r: PpResource) -> PpBool { tr("au_stop");
    if let Some((Res::Audio(a), _)) = st().res.get(&r) {
        a.run.store(false, Ordering::SeqCst);
        return 1;
    }
    0
}
static AUDIO10: AudioI = AudioI { create: au_create10, is_audio: au_is, config: au_config, start: au_start, stop: au_stop };
static AUDIO: AudioI = AudioI { create: au_create, is_audio: au_is, config: au_config, start: au_start, stop: au_stop };

// ------------------------------------------------------------------ memory

#[repr(C)]
struct MemoryI {
    alloc: unsafe extern "C" fn(u32) -> *mut c_void,
    free: unsafe extern "C" fn(*mut c_void),
}
extern "C" {
    fn malloc(n: usize) -> *mut c_void;
    fn free(p: *mut c_void);
}
unsafe extern "C" fn mem_alloc(n: u32) -> *mut c_void { tr("mem_alloc"); malloc(n as usize) }
unsafe extern "C" fn mem_free(p: *mut c_void) { tr("mem_free"); free(p) }
static MEMORY: MemoryI = MemoryI { alloc: mem_alloc, free: mem_free };

// ------------------------------------------------------------------ URL utilities

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct UrlComp { begin: i32, len: i32 }
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct UrlComponents { scheme: UrlComp, username: UrlComp, password: UrlComp, host: UrlComp, port: UrlComp, path: UrlComp, query: UrlComp, r#ref: UrlComp }

fn components(u: &str) -> UrlComponents {
    let mut c = UrlComponents::default();
    let Some(si) = u.find("://") else { return c };
    c.scheme = UrlComp { begin: 0, len: si as i32 };
    let auth = si + 3;
    let rest = &u[auth..];
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let a = &rest[..end];
    let (userinfo, hostport) = match a.rfind('@') { Some(i) => (Some(&a[..i]), &a[i + 1..]), None => (None, a) };
    let mut off = auth;
    if let Some(ui) = userinfo {
        match ui.find(':') {
            Some(i) => {
                c.username = UrlComp { begin: off as i32, len: i as i32 };
                c.password = UrlComp { begin: (off + i + 1) as i32, len: (ui.len() - i - 1) as i32 };
            }
            None => c.username = UrlComp { begin: off as i32, len: ui.len() as i32 },
        }
        off += ui.len() + 1;
    }
    match hostport.rfind(':') {
        Some(i) if hostport[i + 1..].bytes().all(|b| b.is_ascii_digit()) => {
            c.host = UrlComp { begin: off as i32, len: i as i32 };
            c.port = UrlComp { begin: (off + i + 1) as i32, len: (hostport.len() - i - 1) as i32 };
        }
        _ => c.host = UrlComp { begin: off as i32, len: hostport.len() as i32 },
    }
    let mut p = auth + end;
    let tail = &u[p..];
    let (pq, rf) = match tail.find('#') { Some(i) => (&tail[..i], Some(i)), None => (tail, None) };
    let (path, q) = match pq.find('?') { Some(i) => (&pq[..i], Some(i)), None => (pq, None) };
    c.path = UrlComp { begin: p as i32, len: path.len() as i32 };
    p += path.len();
    if let Some(_) = q {
        let ql = pq.len() - path.len() - 1;
        c.query = UrlComp { begin: (p + 1) as i32, len: ql as i32 };
    }
    if let Some(i) = rf {
        c.r#ref = UrlComp { begin: (auth + end + i + 1) as i32, len: (tail.len() - i - 1) as i32 };
    }
    c
}

fn resolve(base: &str, rel: &str) -> String {
    if rel.contains("://") {
        return rel.to_string();
    }
    let Some(si) = base.find("://") else { return rel.to_string() };
    let origin_end = base[si + 3..].find('/').map_or(base.len(), |i| si + 3 + i);
    if let Some(r) = rel.strip_prefix("//") {
        return format!("{}://{}", &base[..si], r);
    }
    if rel.starts_with('/') {
        return format!("{}{}", &base[..origin_end], rel);
    }
    let dir_end = base[origin_end..].rfind('/').map_or(origin_end, |i| origin_end + i + 1);
    let dir = if dir_end == origin_end { format!("{}/", &base[..origin_end]) } else { base[..dir_end].to_string() };
    // Collapse ./ and ../
    let joined = format!("{dir}{rel}");
    let (head, path) = joined.split_at(joined[si + 3..].find('/').map_or(joined.len(), |i| si + 3 + i));
    let mut out: Vec<&str> = vec![];
    for seg in path.split('/') {
        match seg {
            "." => {}
            ".." => { if out.len() > 1 { out.pop(); } }
            s => out.push(s),
        }
    }
    format!("{head}{}", out.join("/"))
}

fn set_comps(out: *mut c_void, u: &str) {
    if !out.is_null() {
        unsafe { *(out as *mut UrlComponents) = components(u) };
    }
}
fn document_url() -> String { CFG.get().map_or(String::new(), |c| c.swf_url.clone()) }

#[repr(C)]
struct UrlUtilI {
    canonicalize: unsafe extern "C" fn(PpVar, *mut c_void) -> PpVar,
    resolve_url: unsafe extern "C" fn(PpVar, PpVar, *mut c_void) -> PpVar,
    resolve_doc: unsafe extern "C" fn(PpInstance, PpVar, *mut c_void) -> PpVar,
    same_origin: unsafe extern "C" fn(PpVar, PpVar) -> PpBool,
    can_request: unsafe extern "C" fn(PpInstance, PpVar) -> PpBool,
    can_access: unsafe extern "C" fn(PpInstance, PpInstance) -> PpBool,
    doc_url: unsafe extern "C" fn(PpInstance, *mut c_void) -> PpVar,
    plugin_url: unsafe extern "C" fn(PpInstance, *mut c_void) -> PpVar,
    referrer_url: unsafe extern "C" fn(PpInstance, *mut c_void) -> PpVar,
}
unsafe extern "C" fn uu_canon(v: PpVar, c: *mut c_void) -> PpVar { tr("uu_canon");
    let Some(s) = var_string(v) else { return PpVar::NULL };
    set_comps(c, &s);
    str_var(&s)
}
unsafe extern "C" fn uu_resolve(b: PpVar, r: PpVar, c: *mut c_void) -> PpVar { tr("uu_resolve");
    let (Some(b), Some(r)) = (var_string(b), var_string(r)) else { return PpVar::NULL };
    let u = resolve(&b, &r);
    set_comps(c, &u);
    str_var(&u)
}
unsafe extern "C" fn uu_resolve_doc(_i: PpInstance, r: PpVar, c: *mut c_void) -> PpVar { tr("uu_resolve_doc");
    let Some(r) = var_string(r) else { return PpVar::NULL };
    let u = resolve(&document_url(), &r);
    set_comps(c, &u);
    str_var(&u)
}
fn origin(u: &str) -> String {
    match u.find("://") {
        Some(si) => {
            let e = u[si + 3..].find(['/', '?', '#']).map_or(u.len(), |i| si + 3 + i);
            u[..e].to_lowercase()
        }
        None => String::new(),
    }
}
unsafe extern "C" fn uu_same_origin(a: PpVar, b: PpVar) -> PpBool { tr("uu_same_origin");
    match (var_string(a), var_string(b)) { (Some(a), Some(b)) => (origin(&a) == origin(&b)) as i32, _ => 0 }
}
unsafe extern "C" fn uu_can_request(_i: PpInstance, u: PpVar) -> PpBool { tr("uu_can_request");
    var_string(u).map_or(0, |u| (origin(&u) == origin(&document_url())) as i32)
}
unsafe extern "C" fn uu_can_access(_i: PpInstance, _t: PpInstance) -> PpBool { tr("uu_can_access"); 1 }
unsafe extern "C" fn uu_doc(_i: PpInstance, c: *mut c_void) -> PpVar { tr("uu_doc");
    let u = document_url();
    set_comps(c, &u);
    str_var(&u)
}
static URLUTIL: UrlUtilI = UrlUtilI { canonicalize: uu_canon, resolve_url: uu_resolve, resolve_doc: uu_resolve_doc, same_origin: uu_same_origin, can_request: uu_can_request, can_access: uu_can_access, doc_url: uu_doc, plugin_url: uu_doc, referrer_url: uu_doc };

// ------------------------------------------------------------------ browser fonts (none available)

#[repr(C)]
struct BrowserFontI {
    families: unsafe extern "C" fn(PpInstance) -> PpVar,
    create: unsafe extern "C" fn(PpInstance, *const c_void) -> PpResource,
    is_font: unsafe extern "C" fn(PpResource) -> PpBool,
    describe: unsafe extern "C" fn(PpResource, *mut c_void, *mut c_void) -> PpBool,
    draw: unsafe extern "C" fn(PpResource, PpResource, *const c_void, *const PpPoint, u32, *const PpRect, PpBool) -> PpBool,
    measure: unsafe extern "C" fn(PpResource, *const c_void) -> i32,
    char_offset: unsafe extern "C" fn(PpResource, *const c_void, i32) -> u32,
    pixel_offset: unsafe extern "C" fn(PpResource, *const c_void, u32) -> i32,
}
// families returns a 16-byte PP_Var, so it must write through the hidden return pointer.
unsafe extern "C" fn bf_families(_i: PpInstance) -> PpVar { tr("bf_families"); str_var("") }
unsafe extern "C" fn bf_create(_i: PpInstance, _d: *const c_void) -> PpResource { tr("bf_create"); 0 }
unsafe extern "C" fn bf_is(_r: PpResource) -> PpBool { tr("bf_is"); 0 }
unsafe extern "C" fn bf_describe(_r: PpResource, _d: *mut c_void, _m: *mut c_void) -> PpBool { tr("bf_describe"); 0 }
unsafe extern "C" fn bf_draw(_r: PpResource, _i: PpResource, _t: *const c_void, _p: *const PpPoint, _c: u32, _clip: *const PpRect, _o: PpBool) -> PpBool { tr("bf_draw"); 0 }
unsafe extern "C" fn bf_measure(_r: PpResource, _t: *const c_void) -> i32 { tr("bf_measure"); -1 }
unsafe extern "C" fn bf_char_off(_r: PpResource, _t: *const c_void, _x: i32) -> u32 { tr("bf_char_off"); 0 }
unsafe extern "C" fn bf_pix_off(_r: PpResource, _t: *const c_void, _c: u32) -> i32 { tr("bf_pix_off"); -1 }
static BROWSERFONT: BrowserFontI = BrowserFontI { families: bf_families, create: bf_create, is_font: bf_is, describe: bf_describe, draw: bf_draw, measure: bf_measure, char_offset: bf_char_off, pixel_offset: bf_pix_off };

// ------------------------------------------------------------------ cursor control

#[repr(C)]
struct CursorCtlI {
    set_cursor: unsafe extern "C" fn(PpInstance, i32, PpResource, *const PpPoint) -> PpBool,
    lock_cursor: unsafe extern "C" fn(PpInstance) -> PpBool,
    unlock_cursor: unsafe extern "C" fn(PpInstance) -> PpBool,
    has_cursor_lock: unsafe extern "C" fn(PpInstance) -> PpBool,
    can_lock_cursor: unsafe extern "C" fn(PpInstance) -> PpBool,
}
unsafe extern "C" fn cc_set(_i: PpInstance, ty: i32, _img: PpResource, _hot: *const PpPoint) -> PpBool { tr("cc_set");
    // Custom cursor images (type -1) are not forwarded: the broker would have to
    // build an HCURSOR from plugin-controlled pixels. Fall back to the arrow.
    send(WorkerToHost::Cursor(ty));
    1
}
unsafe extern "C" fn cc_no(_i: PpInstance) -> PpBool { tr("cc_no"); 0 }
static CURSORCTL: CursorCtlI = CursorCtlI { set_cursor: cc_set, lock_cursor: cc_no, unlock_cursor: cc_no, has_cursor_lock: cc_no, can_lock_cursor: cc_no };

// ------------------------------------------------------------------ fullscreen / clipboard

#[repr(C)]
struct FullscreenI {
    is_fullscreen: unsafe extern "C" fn(PpInstance) -> PpBool,
    set_fullscreen: unsafe extern "C" fn(PpInstance, PpBool) -> PpBool,
    screen_size: unsafe extern "C" fn(PpInstance, *mut PpSize) -> PpBool,
}
unsafe extern "C" fn fs_is(_i: PpInstance) -> PpBool { tr("fs_is"); FULLSCREEN_ON.load(Ordering::Relaxed) as i32 }
unsafe extern "C" fn fs_set(_i: PpInstance, f: PpBool) -> PpBool { tr("fs_set");
    // The broker owns the window; it replies with Fullscreen{..} then a Resize.
    if (f != 0) == FULLSCREEN_ON.load(Ordering::Relaxed) { return 0; }
    send(WorkerToHost::SetFullscreen(f != 0));
    1
}
unsafe extern "C" fn fs_size(_i: PpInstance, out: *mut PpSize) -> PpBool { tr("fs_size");
    *out = PpSize { w: SCREEN_W.load(Ordering::Relaxed), h: SCREEN_H.load(Ordering::Relaxed) };
    1
}
static FULLSCREEN: FullscreenI = FullscreenI { is_fullscreen: fs_is, set_fullscreen: fs_set, screen_size: fs_size };

#[repr(C)]
struct ClipboardI {
    is_available: unsafe extern "C" fn(PpInstance, i32, u32) -> PpBool,
    read: unsafe extern "C" fn(PpInstance, i32, u32) -> PpVar,
    write: unsafe extern "C" fn(PpInstance, i32, u32, *const u32, *const PpVar) -> i32,
    sequence: unsafe extern "C" fn(PpInstance, i32, *mut u64) -> PpBool,
}
unsafe extern "C" fn cb_avail(_i: PpInstance, _t: i32, _f: u32) -> PpBool { tr("cb_avail"); 0 }
unsafe extern "C" fn cb_read(_i: PpInstance, _t: i32, _f: u32) -> PpVar { tr("cb_read"); PpVar::UNDEFINED }
unsafe extern "C" fn cb_write(_i: PpInstance, _t: i32, _n: u32, _f: *const u32, _d: *const PpVar) -> i32 { tr("cb_write"); PP_ERROR_NOACCESS }
unsafe extern "C" fn cb_seq(_i: PpInstance, _t: i32, _o: *mut u64) -> PpBool { tr("cb_seq"); 0 }
static CLIPBOARD: ClipboardI = ClipboardI { is_available: cb_avail, read: cb_read, write: cb_write, sequence: cb_seq };

// ------------------------------------------------------------------ PPB_Flash;13.0

#[repr(C)]
struct FlashI {
    always_on_top: unsafe extern "C" fn(PpInstance, PpBool),
    draw_glyphs: unsafe extern "C" fn() -> PpBool,
    proxy_for_url: unsafe extern "C" fn(PpInstance, *const c_char) -> PpVar,
    navigate: unsafe extern "C" fn(PpInstance, PpResource, *const c_char, PpBool) -> i32,
    tz_offset: unsafe extern "C" fn(PpInstance, f64) -> f64,
    cmdline: unsafe extern "C" fn(i32) -> PpVar,
    preload_font: unsafe extern "C" fn(*const c_void),
    is_topmost: unsafe extern "C" fn(PpInstance, *const PpRect) -> PpBool,
    activity: unsafe extern "C" fn(PpInstance),
    setting: unsafe extern "C" fn(PpInstance, i32) -> PpVar,
    crash_data: unsafe extern "C" fn(PpInstance, i32, PpVar) -> PpBool,
    enum_video: unsafe extern "C" fn() -> i32,
}
unsafe extern "C" fn f_top(_i: PpInstance, _b: PpBool) { tr("f_top");}
unsafe extern "C" fn f_glyphs() -> PpBool { tr("f_glyphs"); 0 }
unsafe extern "C" fn f_proxy(_i: PpInstance, _u: *const c_char) -> PpVar { tr("f_proxy"); str_var("DIRECT") }
unsafe extern "C" fn f_nav(_i: PpInstance, _r: PpResource, _t: *const c_char, _b: PpBool) -> i32 { tr("f_nav"); PP_ERROR_NOACCESS }
unsafe extern "C" fn f_tz(_i: PpInstance, _t: f64) -> f64 { tr("f_tz"); local_tz_offset_seconds() }
unsafe extern "C" fn f_cmd(_m: i32) -> PpVar { tr("f_cmd"); str_var("") }
unsafe extern "C" fn f_preload(_p: *const c_void) { tr("f_preload");}
unsafe extern "C" fn f_topmost(_i: PpInstance, _r: *const PpRect) -> PpBool { tr("f_topmost"); 1 }
unsafe extern "C" fn f_activity(_i: PpInstance) { tr("f_activity");}
unsafe extern "C" fn f_setting(_i: PpInstance, s: i32) -> PpVar { tr("f_setting");
    match s {
        1 | 2 | 3 | 7 => PpVar::bool(false), // 3D, incognito, stage3d, baseline
        4 => str_var("en-US"),
        5 => PpVar::int(std::thread::available_parallelism().map_or(1, |n| n.get() as i32)),
        6 => PpVar::int(1),
        _ => PpVar::UNDEFINED,
    }
}
unsafe extern "C" fn f_crash(_i: PpInstance, _k: i32, _v: PpVar) -> PpBool { tr("f_crash"); 1 }
unsafe extern "C" fn f_enum_video() -> i32 { tr("f_enum_video"); PP_ERROR_NOTSUPPORTED }
static FLASH: FlashI = FlashI {
    always_on_top: f_top, draw_glyphs: f_glyphs, proxy_for_url: f_proxy, navigate: f_nav, 
    tz_offset: f_tz, cmdline: f_cmd, preload_font: f_preload, is_topmost: f_topmost, activity: f_activity,
    setting: f_setting, crash_data: f_crash, enum_video: f_enum_video,
};

fn local_tz_offset_seconds() -> f64 {
    use windows_sys::Win32::System::Time::*;
    unsafe {
        let mut tz: TIME_ZONE_INFORMATION = std::mem::zeroed();
        let r = GetTimeZoneInformation(&mut tz);
        let extra = if r == 2 { tz.DaylightBias } else { tz.StandardBias };
        -((tz.Bias + extra) as f64) * 60.0
    }
}
