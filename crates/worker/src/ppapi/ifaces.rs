//! PPB_* interface tables handed to the plugin.
#![allow(non_snake_case, clippy::missing_safety_doc)]

use super::types::*;
use super::*;
use std::ffi::{c_char, c_void};

type Cb = PpCompletionCallback;

// ------------------------------------------------------------------ lookup

pub unsafe extern "C" fn get_browser_interface(name: *const c_char) -> *const c_void { 
    let n = cstr(name);
    if std::env::var_os("MFP_TRACE").is_some() {
        log(format!("[trace] GetInterface({n})"));
    }
    let p: *const c_void = match n.as_str() {
        "PPB_Core;1.0" => &CORE as *const _ as _,
        "PPB_Var;1.1" | "PPB_Var;1.2" => &VAR as *const _ as _,
        "PPB_Messaging;1.0" => &MESSAGING as *const _ as _,
        "PPB_Instance;1.0" => &INSTANCE as *const _ as _,
        "PPB_ImageData;1.0" => &IMAGEDATA as *const _ as _,
        "PPB_Graphics2D;1.0" | "PPB_Graphics2D;1.1" => &GRAPHICS2D as *const _ as _,
        "PPB_View;1.0" | "PPB_View;1.1" | "PPB_View;1.2" => &VIEW as *const _ as _,
        "PPB_URLRequestInfo;1.0" => &URLREQUEST as *const _ as _,
        "PPB_URLResponseInfo;1.0" => &URLRESPONSE as *const _ as _,
        "PPB_URLLoader;1.0" => &URLLOADER as *const _ as _,
        "PPB_InputEvent;1.0" => &INPUTEVENT as *const _ as _,
        "PPB_MouseInputEvent;1.1" | "PPB_MouseInputEvent;1.0" => &MOUSEEVENT as *const _ as _,
        "PPB_WheelInputEvent;1.0" => &WHEELEVENT as *const _ as _,
        "PPB_KeyboardInputEvent;1.2" | "PPB_KeyboardInputEvent;1.0" => &KEYEVENT as *const _ as _,
        other => super::flash::lookup(other),
    };
    if p.is_null() {
        warn_once(&format!("interface {n}"));
        // Discovery aid: hand out a zeroed table so init gets further and we can
        // see everything the plugin asks for. Calling into it would fault.
        if std::env::var_os("MFP_DISCOVER").is_some() {
            static ZERO: [usize; 512] = [0; 512];
            return ZERO.as_ptr() as *const c_void;
        }
    }
    p
}

// ------------------------------------------------------------------ helpers

pub fn release(r: PpResource) {
    let mut s = st();
    if let Some(e) = s.res.get_mut(&r) {
        e.1 -= 1;
        if e.1 <= 0 {
            s.res.remove(&r);
        }
    }
}

pub fn str_var(s: &str) -> PpVar {
    let mut d = s.as_bytes().to_vec();
    d.push(0);
    let mut g = st();
    let id = g.next_var;
    g.next_var += 1;
    g.vars.insert(id, VarEntry { data: d.into_boxed_slice(), rc: 1 });
    PpVar { ty: VAR_STRING, pad: 0, value: id }
}

pub fn var_string(v: PpVar) -> Option<String> {
    if v.ty != VAR_STRING {
        return None;
    }
    st().vars.get(&v.value).map(|e| String::from_utf8_lossy(&e.data[..e.data.len() - 1]).into_owned())
}

fn is_main() -> bool {
    MAIN_THREAD.get() == Some(&std::thread::current().id())
}

// ------------------------------------------------------------------ PPB_Core

#[repr(C)]
struct Core {
    add_ref: unsafe extern "C" fn(PpResource),
    release: unsafe extern "C" fn(PpResource),
    get_time: unsafe extern "C" fn() -> f64,
    get_time_ticks: unsafe extern "C" fn() -> f64,
    call_on_main_thread: unsafe extern "C" fn(i32, Cb, i32),
    is_main_thread: unsafe extern "C" fn() -> PpBool,
}
unsafe extern "C" fn core_add_ref(r: PpResource) { tr("core_add_ref");
    if let Some(e) = st().res.get_mut(&r) {
        e.1 += 1;
    }
}
unsafe extern "C" fn core_release(r: PpResource) { tr("core_release");
    release(r)
}
unsafe extern "C" fn core_time() -> f64 { tr("core_time");
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}
unsafe extern "C" fn core_ticks() -> f64 { tr("core_ticks");
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs_f64() + 1.0
}
unsafe extern "C" fn core_call_main(delay: i32, cb: Cb, result: i32) { tr("core_call_main");
    complete_after(delay, cb, result);
}
pub fn complete_after(delay: i32, cb: Cb, result: i32) {
    if cb.func.is_some() {
        post(delay, Task::Callback(cb, result));
    }
}
unsafe extern "C" fn core_is_main() -> PpBool { tr("core_is_main");
    is_main() as i32
}
static CORE: Core = Core { add_ref: core_add_ref, release: core_release, get_time: core_time, get_time_ticks: core_ticks, call_on_main_thread: core_call_main, is_main_thread: core_is_main };

// ------------------------------------------------------------------ PPB_Var

#[repr(C)]
struct VarI {
    add_ref: unsafe extern "C" fn(PpVar),
    release: unsafe extern "C" fn(PpVar),
    from_utf8: unsafe extern "C" fn(*const c_char, u32) -> PpVar,
    to_utf8: unsafe extern "C" fn(PpVar, *mut u32) -> *const c_char,
}
unsafe extern "C" fn var_add_ref(v: PpVar) { tr("var_add_ref");
    if v.ty == VAR_STRING {
        if let Some(e) = st().vars.get_mut(&v.value) {
            e.rc += 1;
        }
    }
}
unsafe extern "C" fn var_release(v: PpVar) { tr("var_release");
    if v.ty == VAR_STRING {
        let mut s = st();
        if let Some(e) = s.vars.get_mut(&v.value) {
            e.rc -= 1;
            if e.rc <= 0 {
                s.vars.remove(&v.value);
            }
        }
    }
}
unsafe extern "C" fn var_from_utf8(p: *const c_char, len: u32) -> PpVar { tr("var_from_utf8");
    let b = if p.is_null() { &[][..] } else { std::slice::from_raw_parts(p as *const u8, len as usize) };
    match std::str::from_utf8(b) {
        Ok(s) => str_var(s),
        Err(_) => PpVar::NULL,
    }
}
unsafe extern "C" fn var_to_utf8(v: PpVar, len: *mut u32) -> *const c_char { tr("var_to_utf8");
    let s = st();
    match (v.ty == VAR_STRING).then(|| s.vars.get(&v.value)).flatten() {
        Some(e) => {
            if !len.is_null() {
                *len = (e.data.len() - 1) as u32;
            }
            e.data.as_ptr() as *const c_char
        }
        None => {
            if !len.is_null() {
                *len = 0;
            }
            std::ptr::null()
        }
    }
}
static VAR: VarI = VarI { add_ref: var_add_ref, release: var_release, from_utf8: var_from_utf8, to_utf8: var_to_utf8 };

// ------------------------------------------------------------------ PPB_Messaging / Instance

#[repr(C)]
struct Messaging { post_message: unsafe extern "C" fn(PpInstance, PpVar) }
unsafe extern "C" fn msg_post(_i: PpInstance, v: PpVar) { tr("msg_post");
    log(format!("[ppapi] PostMessage from plugin: {:?}", var_string(v)));
}
static MESSAGING: Messaging = Messaging { post_message: msg_post };

#[repr(C)]
struct InstanceI {
    bind_graphics: unsafe extern "C" fn(PpInstance, PpResource) -> PpBool,
    is_full_frame: unsafe extern "C" fn(PpInstance) -> PpBool,
}
unsafe extern "C" fn inst_bind(i: PpInstance, g: PpResource) -> PpBool { tr("inst_bind");
    let mut s = st();
    let ok = g == 0 || matches!(s.res.get(&g), Some((Res::G2d { .. }, _)));
    if !ok {
        return 0;
    }
    if let Some(Res::G2d { bound, .. }) = s.res.get_mut(&g).map(|e| &mut e.0) {
        *bound = true;
    }
    if let Some(inst) = s.inst.get_mut(&i) {
        inst.g2d = g;
    }
    1
}
unsafe extern "C" fn inst_full_frame(_i: PpInstance) -> PpBool { tr("inst_full_frame"); 0 }
static INSTANCE: InstanceI = InstanceI { bind_graphics: inst_bind, is_full_frame: inst_full_frame };

// ------------------------------------------------------------------ PPB_ImageData

#[repr(C)]
struct ImageDataI {
    native_format: unsafe extern "C" fn() -> i32,
    is_format_supported: unsafe extern "C" fn(i32) -> PpBool,
    create: unsafe extern "C" fn(PpInstance, i32, *const PpSize, PpBool) -> PpResource,
    is_image_data: unsafe extern "C" fn(PpResource) -> PpBool,
    describe: unsafe extern "C" fn(PpResource, *mut PpImageDataDesc) -> PpBool,
    map: unsafe extern "C" fn(PpResource) -> *mut c_void,
    unmap: unsafe extern "C" fn(PpResource),
}
unsafe extern "C" fn img_native() -> i32 { tr("img_native"); 0 } // BGRA_PREMUL
unsafe extern "C" fn img_supported(f: i32) -> PpBool { tr("img_supported"); (f == 0 || f == 1) as i32 }
unsafe extern "C" fn img_create(_i: PpInstance, _f: i32, size: *const PpSize, _zero: PpBool) -> PpResource { tr("img_create");
    let sz = *size;
    if sz.w <= 0 || sz.h <= 0 || sz.w > 16384 || sz.h > 16384 || (sz.w as i64 * sz.h as i64) > 64 << 20 {
        return 0;
    }
    let data = vec![0u8; (sz.w * sz.h * 4) as usize].into_boxed_slice();
    st().add(Res::Image { w: sz.w, h: sz.h, data, mapped: false })
}
unsafe extern "C" fn img_is(r: PpResource) -> PpBool { tr("img_is"); matches!(st().res.get(&r), Some((Res::Image { .. }, _))) as i32 }
unsafe extern "C" fn img_describe(r: PpResource, d: *mut PpImageDataDesc) -> PpBool { tr("img_describe");
    match st().res.get(&r) {
        Some((Res::Image { w, h, .. }, _)) => {
            *d = PpImageDataDesc { format: 0, size: PpSize { w: *w, h: *h }, stride: *w * 4 };
            1
        }
        _ => 0,
    }
}
unsafe extern "C" fn img_map(r: PpResource) -> *mut c_void { tr("img_map");
    match st().res.get_mut(&r) {
        Some((Res::Image { data, mapped, .. }, _)) => {
            *mapped = true;
            data.as_mut_ptr() as *mut c_void
        }
        _ => std::ptr::null_mut(),
    }
}
unsafe extern "C" fn img_unmap(_r: PpResource) { tr("img_unmap");}
static IMAGEDATA: ImageDataI = ImageDataI { native_format: img_native, is_format_supported: img_supported, create: img_create, is_image_data: img_is, describe: img_describe, map: img_map, unmap: img_unmap };

// ------------------------------------------------------------------ PPB_Graphics2D

#[repr(C)]
struct G2dI {
    create: unsafe extern "C" fn(PpInstance, *const PpSize, PpBool) -> PpResource,
    is_g2d: unsafe extern "C" fn(PpResource) -> PpBool,
    describe: unsafe extern "C" fn(PpResource, *mut PpSize, *mut PpBool) -> PpBool,
    paint: unsafe extern "C" fn(PpResource, PpResource, *const PpPoint, *const PpRect),
    scroll: unsafe extern "C" fn(PpResource, *const PpRect, *const PpPoint),
    replace: unsafe extern "C" fn(PpResource, PpResource),
    flush: unsafe extern "C" fn(PpResource, Cb) -> i32,
    set_scale: unsafe extern "C" fn(PpResource, f32) -> PpBool,
    get_scale: unsafe extern "C" fn(PpResource) -> f32,
}
unsafe extern "C" fn g_create(_i: PpInstance, size: *const PpSize, opaque: PpBool) -> PpResource { tr("g_create");
    let sz = *size;
    if sz.w <= 0 || sz.h <= 0 || sz.w as u32 > MAX_W || sz.h as u32 > MAX_H {
        return 0;
    }
    st().add(Res::G2d { w: sz.w, h: sz.h, opaque: opaque != 0, buf: vec![0; (sz.w * sz.h * 4) as usize], ops: vec![], bound: false, scale: 1.0 })
}
unsafe extern "C" fn g_is(r: PpResource) -> PpBool { tr("g_is"); matches!(st().res.get(&r), Some((Res::G2d { .. }, _))) as i32 }
unsafe extern "C" fn g_describe(r: PpResource, size: *mut PpSize, opaque: *mut PpBool) -> PpBool { tr("g_describe");
    match st().res.get(&r) {
        Some((Res::G2d { w, h, opaque: o, .. }, _)) => {
            *size = PpSize { w: *w, h: *h };
            *opaque = *o as i32;
            1
        }
        _ => 0,
    }
}
unsafe extern "C" fn g_paint(g: PpResource, img: PpResource, tl: *const PpPoint, src: *const PpRect) { tr("g_paint");
    let (tl, src) = (*tl, if src.is_null() { None } else { Some(*src) });
    let mut s = st();
    let dims = match s.res.get(&img) { Some((Res::Image { w, h, .. }, _)) => (*w, *h), _ => return };
    let src = src.unwrap_or(PpRect { x: 0, y: 0, w: dims.0, h: dims.1 });
    if let Some((Res::G2d { ops, .. }, _)) = s.res.get_mut(&g) {
        ops.push(G2dOp::Paint { img, x: tl.x, y: tl.y, src });
        if let Some(e) = s.res.get_mut(&img) { e.1 += 1; }
    }
}
unsafe extern "C" fn g_scroll(g: PpResource, clip: *const PpRect, amt: *const PpPoint) { tr("g_scroll");
    let (c, a) = (*clip, *amt);
    if let Some((Res::G2d { ops, .. }, _)) = st().res.get_mut(&g) {
        ops.push(G2dOp::Scroll { clip: c, dx: a.x, dy: a.y });
    }
}
unsafe extern "C" fn g_replace(g: PpResource, img: PpResource) { tr("g_replace");
    let mut s = st();
    if let Some((Res::G2d { ops, .. }, _)) = s.res.get_mut(&g) {
        ops.push(G2dOp::Replace { img });
        if let Some(e) = s.res.get_mut(&img) { e.1 += 1; }
    }
}
unsafe extern "C" fn g_flush(g: PpResource, cb: Cb) -> i32 { tr("g_flush");
    if cb.func.is_none() {
        return PP_ERROR_BLOCKS_MAIN_THREAD;
    }
    let mut s = st();
    let (ops, w, h, bound, mut buf) = match s.res.get_mut(&g) {
        Some((Res::G2d { ops, w, h, bound, buf, .. }, _)) => (std::mem::take(ops), *w, *h, *bound, std::mem::take(buf)),
        _ => return PP_ERROR_BADRESOURCE,
    };
    let mut dead = vec![];
    for op in ops {
        match op {
            G2dOp::Paint { img, x, y, src } => {
                if let Some((Res::Image { w: iw, h: ih, data, .. }, _)) = s.res.get(&img) {
                    let sx0 = src.x.max(0);
                    let sy0 = src.y.max(0);
                    let sx1 = (src.x + src.w).min(*iw);
                    let sy1 = (src.y + src.h).min(*ih);
                    for sy in sy0..sy1 {
                        let dy = y + (sy - src.y);
                        if dy < 0 || dy >= h { continue; }
                        for sx in sx0..sx1 {
                            let dx = x + (sx - src.x);
                            if dx < 0 || dx >= w { continue; }
                            let si = ((sy * iw + sx) * 4) as usize;
                            let di = ((dy * w + dx) * 4) as usize;
                            let px = &data[si..si + 4];
                            let a = px[3] as u32;
                            if a == 255 {
                                buf[di..di + 4].copy_from_slice(px);
                            } else if a > 0 {
                                for k in 0..4 {
                                    buf[di + k] = (px[k] as u32 + buf[di + k] as u32 * (255 - a) / 255).min(255) as u8;
                                }
                            }
                        }
                    }
                }
                dead.push(img);
            }
            G2dOp::Replace { img } => {
                if let Some((Res::Image { w: iw, h: ih, data, .. }, _)) = s.res.get(&img) {
                    if *iw == w && *ih == h {
                        buf.copy_from_slice(data);
                    }
                }
                dead.push(img);
            }
            G2dOp::Scroll { clip, dx, dy } => {
                let src = buf.clone();
                for yy in clip.y.max(0)..(clip.y + clip.h).min(h) {
                    for xx in clip.x.max(0)..(clip.x + clip.w).min(w) {
                        let (nx, ny) = (xx + dx, yy + dy);
                        if nx >= clip.x && nx < clip.x + clip.w && ny >= clip.y && ny < clip.y + clip.h && nx < w && ny < h && nx >= 0 && ny >= 0 {
                            let si = ((yy * w + xx) * 4) as usize;
                            let di = ((ny * w + nx) * 4) as usize;
                            buf[di..di + 4].copy_from_slice(&src[si..si + 4]);
                        }
                    }
                }
            }
        }
    }
    if bound {
        if let Some(&shm) = SHM.get() {
            let n = buf.len().min(SHM_SIZE);
            std::ptr::copy_nonoverlapping(buf.as_ptr(), shm as *mut u8, n);
            send(WorkerToHost::Frame { width: w as u32, height: h as u32 });
        }
    }
    if let Some((Res::G2d { buf: b, .. }, _)) = s.res.get_mut(&g) {
        *b = buf;
    }
    drop(s);
    for d in dead {
        release(d);
    }
    complete(cb, PP_OK);
    PP_OK_COMPLETIONPENDING
}
unsafe extern "C" fn g_set_scale(g: PpResource, sc: f32) -> PpBool { tr("g_set_scale");
    if let Some((Res::G2d { scale, .. }, _)) = st().res.get_mut(&g) { *scale = sc; 1 } else { 0 }
}
unsafe extern "C" fn g_get_scale(g: PpResource) -> f32 { tr("g_get_scale");
    if let Some((Res::G2d { scale, .. }, _)) = st().res.get(&g) { *scale } else { 0.0 }
}
static GRAPHICS2D: G2dI = G2dI { create: g_create, is_g2d: g_is, describe: g_describe, paint: g_paint, scroll: g_scroll, replace: g_replace, flush: g_flush, set_scale: g_set_scale, get_scale: g_get_scale };

// ------------------------------------------------------------------ PPB_View

#[repr(C)]
struct ViewI {
    is_view: unsafe extern "C" fn(PpResource) -> PpBool,
    get_rect: unsafe extern "C" fn(PpResource, *mut PpRect) -> PpBool,
    is_fullscreen: unsafe extern "C" fn(PpResource) -> PpBool,
    is_visible: unsafe extern "C" fn(PpResource) -> PpBool,
    is_page_visible: unsafe extern "C" fn(PpResource) -> PpBool,
    get_clip: unsafe extern "C" fn(PpResource, *mut PpRect) -> PpBool,
    device_scale: unsafe extern "C" fn(PpResource) -> f32,
    css_scale: unsafe extern "C" fn(PpResource) -> f32,
    get_scroll: unsafe extern "C" fn(PpResource, *mut PpPoint) -> PpBool,
}
unsafe extern "C" fn v_is(r: PpResource) -> PpBool { tr("v_is"); matches!(st().res.get(&r), Some((Res::View { .. }, _))) as i32 }
unsafe extern "C" fn v_rect(r: PpResource, out: *mut PpRect) -> PpBool { tr("v_rect");
    if let Some((Res::View { rect }, _)) = st().res.get(&r) { *out = *rect; 1 } else { 0 }
}
unsafe extern "C" fn v_false(_r: PpResource) -> PpBool { tr("v_false"); 0 }
unsafe extern "C" fn v_fs(_r: PpResource) -> PpBool { tr("v_fs"); super::FULLSCREEN_ON.load(std::sync::atomic::Ordering::Relaxed) as i32 }
unsafe extern "C" fn v_true(_r: PpResource) -> PpBool { tr("v_true"); 1 }
unsafe extern "C" fn v_scroll(_r: PpResource, out: *mut PpPoint) -> PpBool { tr("v_scroll"); *out = PpPoint::default(); 1 }
unsafe extern "C" fn v_one(_r: PpResource) -> f32 { tr("v_one"); 1.0 }
static VIEW: ViewI = ViewI { is_view: v_is, get_rect: v_rect, is_fullscreen: v_fs, is_visible: v_true, is_page_visible: v_true, get_clip: v_rect, get_scroll: v_scroll, device_scale: v_one, css_scale: v_one };

// ------------------------------------------------------------------ URL request / response / loader

#[repr(C)]
struct UrlReqI {
    create: unsafe extern "C" fn(PpInstance) -> PpResource,
    is_req: unsafe extern "C" fn(PpResource) -> PpBool,
    set_property: unsafe extern "C" fn(PpResource, i32, PpVar) -> PpBool,
    append_data: unsafe extern "C" fn(PpResource, *const c_void, u32) -> PpBool,
    append_file: unsafe extern "C" fn(PpResource, PpResource, i64, i64, f64) -> PpBool,
}
unsafe extern "C" fn rq_create(_i: PpInstance) -> PpResource { tr("rq_create");
    st().add(Res::Request { url: String::new(), method: "GET".into(), headers: String::new(), body: vec![], follow: true })
}
unsafe extern "C" fn rq_is(r: PpResource) -> PpBool { tr("rq_is"); matches!(st().res.get(&r), Some((Res::Request { .. }, _))) as i32 }
unsafe extern "C" fn rq_set(r: PpResource, prop: i32, v: PpVar) -> PpBool { tr("rq_set");
    let sv = var_string(v);
    let mut s = st();
    let Some((Res::Request { url, method, headers, follow, .. }, _)) = s.res.get_mut(&r) else { return 0 };
    match prop {
        0 => { if let Some(x) = sv { *url = x; return 1 } }
        1 => { if let Some(x) = sv { *method = x.to_uppercase(); return 1 } }
        2 => { if let Some(x) = sv { *headers = x; return 1 } }
        4 => { *follow = v.value != 0; return 1 }
        3 | 5 | 6 | 7 | 8 | 9 | 10 | 11 | 12 | 13 => return 1, // accepted, ignored
        _ => {}
    }
    0
}
unsafe extern "C" fn rq_append(r: PpResource, d: *const c_void, n: u32) -> PpBool { tr("rq_append");
    if let Some((Res::Request { body, .. }, _)) = st().res.get_mut(&r) {
        body.extend_from_slice(std::slice::from_raw_parts(d as *const u8, n as usize));
        1
    } else { 0 }
}
unsafe extern "C" fn rq_append_file(_r: PpResource, _f: PpResource, _a: i64, _b: i64, _t: f64) -> PpBool { tr("rq_append_file"); 0 }
static URLREQUEST: UrlReqI = UrlReqI { create: rq_create, is_req: rq_is, set_property: rq_set, append_data: rq_append, append_file: rq_append_file };

#[repr(C)]
struct UrlRespI {
    is_resp: unsafe extern "C" fn(PpResource) -> PpBool,
    get_property: unsafe extern "C" fn(PpResource, i32) -> PpVar,
    get_body_file: unsafe extern "C" fn(PpResource) -> PpResource,
}
unsafe extern "C" fn rs_is(r: PpResource) -> PpBool { tr("rs_is"); matches!(st().res.get(&r), Some((Res::Response { .. }, _))) as i32 }
unsafe extern "C" fn rs_get(r: PpResource, prop: i32) -> PpVar { tr("rs_get");
    let (url, status, headers) = match st().res.get(&r) {
        Some((Res::Response { url, status, headers }, _)) => (url.clone(), *status, headers.clone()),
        _ => return PpVar::UNDEFINED,
    };
    match prop {
        0 => str_var(&url),
        1 | 2 => str_var(""),
        3 => PpVar::int(status),
        4 => str_var(if status == 200 { "HTTP/1.1 200 OK" } else { "HTTP/1.1 404 Not Found" }),
        5 => str_var(&headers),
        _ => PpVar::UNDEFINED,
    }
}
unsafe extern "C" fn rs_file(_r: PpResource) -> PpResource { tr("rs_file"); 0 }
static URLRESPONSE: UrlRespI = UrlRespI { is_resp: rs_is, get_property: rs_get, get_body_file: rs_file };

#[repr(C)]
struct UrlLoaderI {
    create: unsafe extern "C" fn(PpInstance) -> PpResource,
    is_loader: unsafe extern "C" fn(PpResource) -> PpBool,
    open: unsafe extern "C" fn(PpResource, PpResource, Cb) -> i32,
    follow_redirect: unsafe extern "C" fn(PpResource, Cb) -> i32,
    upload_progress: unsafe extern "C" fn(PpResource, *mut i64, *mut i64) -> PpBool,
    download_progress: unsafe extern "C" fn(PpResource, *mut i64, *mut i64) -> PpBool,
    get_response: unsafe extern "C" fn(PpResource) -> PpResource,
    read: unsafe extern "C" fn(PpResource, *mut c_void, i32, Cb) -> i32,
    finish_to_file: unsafe extern "C" fn(PpResource, Cb) -> i32,
    close: unsafe extern "C" fn(PpResource),
}
unsafe extern "C" fn ul_create(_i: PpInstance) -> PpResource { tr("ul_create"); st().add(Res::Loader(Loader::default())) }
unsafe extern "C" fn ul_is(r: PpResource) -> PpBool { tr("ul_is"); matches!(st().res.get(&r), Some((Res::Loader(_), _))) as i32 }
unsafe extern "C" fn ul_open(l: PpResource, req: PpResource, cb: Cb) -> i32 { tr("ul_open");
    let mut s = st();
    let (url, method, headers, body) = match s.res.get(&req) {
        Some((Res::Request { url, method, headers, body, .. }, _)) => (url.clone(), method.clone(), headers.clone(), body.clone()),
        _ => return PP_ERROR_BADRESOURCE,
    };
    let id = s.next_net;
    s.next_net += 1;
    match s.res.get_mut(&l) {
        Some((Res::Loader(ld), _)) => {
            if ld.opened { return PP_ERROR_INPROGRESS; }
            ld.opened = true;
            ld.req = req;
            ld.net_id = id;
            ld.open_cb = Some(cb);
        }
        _ => return PP_ERROR_BADRESOURCE,
    }
    s.net.insert(id, l);
    drop(s);
    log(format!("[ppapi] URLLoader.Open {method} {url}"));
    send(WorkerToHost::UrlRequest { id, method, url, headers, body });
    PP_OK_COMPLETIONPENDING
}
unsafe extern "C" fn ul_follow(_l: PpResource, _cb: Cb) -> i32 { tr("ul_follow"); PP_ERROR_NOTSUPPORTED }
unsafe extern "C" fn ul_up_progress(_l: PpResource, a: *mut i64, b: *mut i64) -> PpBool { tr("ul_up_progress");
    *a = 0;
    *b = 0;
    0
}
unsafe extern "C" fn ul_dl_progress(l: PpResource, a: *mut i64, b: *mut i64) -> PpBool { tr("ul_dl_progress");
    if let Some((Res::Loader(ld), _)) = st().res.get(&l) {
        *a = ld.received;
        *b = ld.total;
        return 1;
    }
    0
}
unsafe extern "C" fn ul_resp(l: PpResource) -> PpResource { tr("ul_resp");
    let mut s = st();
    let r = match s.res.get(&l) { Some((Res::Loader(ld), _)) => ld.response, _ => 0 };
    if r != 0 { if let Some(e) = s.res.get_mut(&r) { e.1 += 1; } }
    r
}
unsafe extern "C" fn ul_read(l: PpResource, buf: *mut c_void, n: i32, cb: Cb) -> i32 { tr("ul_read");
    let mut s = st();
    let Some((Res::Loader(ld), _)) = s.res.get_mut(&l) else { return PP_ERROR_BADRESOURCE };
    if n <= 0 { return PP_ERROR_BADARGUMENT; }
    if !ld.buf.is_empty() {
        let k = (n as usize).min(ld.buf.len());
        std::ptr::copy_nonoverlapping(ld.buf.as_ptr(), buf as *mut u8, k);
        ld.buf.drain(..k);
        return k as i32;
    }
    if ld.eof {
        return ld.error;
    }
    if ld.read_cb.is_some() { return PP_ERROR_INPROGRESS; }
    ld.read_cb = Some((cb, buf as *mut u8, n));
    PP_OK_COMPLETIONPENDING
}
unsafe extern "C" fn ul_finish(_l: PpResource, _cb: Cb) -> i32 { tr("ul_finish"); PP_ERROR_NOTSUPPORTED }
unsafe extern "C" fn ul_close(l: PpResource) { tr("ul_close");
    let id = match st().res.get_mut(&l) { Some((Res::Loader(ld), _)) => { ld.eof = true; ld.net_id } _ => 0 };
    if id != 0 { send(WorkerToHost::UrlClose { id }); }
}
static URLLOADER: UrlLoaderI = UrlLoaderI { create: ul_create, is_loader: ul_is, open: ul_open, follow_redirect: ul_follow, upload_progress: ul_up_progress, download_progress: ul_dl_progress, get_response: ul_resp, read: ul_read, finish_to_file: ul_finish, close: ul_close };

pub fn url_response(id: u32, status: i32, final_url: String, headers: String, total: i64) {
    let mut s = st();
    let Some(&l) = s.net.get(&id) else { return };
    let resp = s.add(Res::Response { url: final_url, status, headers });
    let cb = match s.res.get_mut(&l) {
        Some((Res::Loader(ld), _)) => { ld.response = resp; ld.total = total; ld.open_cb.take() }
        _ => None,
    };
    drop(s);
    if let Some(cb) = cb { complete(cb, PP_OK); }
}

fn try_fulfill_read(s: &mut State, l: PpResource) {
    let Some((Res::Loader(ld), _)) = s.res.get_mut(&l) else { return };
    let Some((cb, buf, n)) = ld.read_cb else { return };
    if !ld.buf.is_empty() {
        let k = (n as usize).min(ld.buf.len());
        unsafe { std::ptr::copy_nonoverlapping(ld.buf.as_ptr(), buf, k) };
        ld.buf.drain(..k);
        ld.read_cb = None;
        complete(cb, k as i32);
    } else if ld.eof {
        ld.read_cb = None;
        complete(cb, ld.error);
    }
}

pub fn url_data(id: u32, data: Vec<u8>) {
    let mut s = st();
    let Some(&l) = s.net.get(&id) else { return };
    if let Some((Res::Loader(ld), _)) = s.res.get_mut(&l) {
        ld.received += data.len() as i64;
        ld.buf.extend_from_slice(&data);
    }
    try_fulfill_read(&mut s, l);
}

pub fn url_end(id: u32, error: i32) {
    let mut s = st();
    let Some(&l) = s.net.get(&id) else { return };
    let mut open_cb = None;
    if let Some((Res::Loader(ld), _)) = s.res.get_mut(&l) {
        ld.eof = true;
        ld.error = error;
        if ld.response == 0 { open_cb = ld.open_cb.take(); }
    }
    try_fulfill_read(&mut s, l);
    drop(s);
    if let Some(cb) = open_cb { complete(cb, if error != 0 { error } else { PP_ERROR_FAILED }); }
}

// ------------------------------------------------------------------ Input events

#[repr(C)]
struct InputI {
    request: unsafe extern "C" fn(PpInstance, u32) -> i32,
    request_filtering: unsafe extern "C" fn(PpInstance, u32) -> i32,
    clear: unsafe extern "C" fn(PpInstance, u32),
    is_input: unsafe extern "C" fn(PpResource) -> PpBool,
    get_type: unsafe extern "C" fn(PpResource) -> i32,
    get_time: unsafe extern "C" fn(PpResource) -> f64,
    get_mods: unsafe extern "C" fn(PpResource) -> u32,
}
unsafe extern "C" fn in_request(i: PpInstance, c: u32) -> i32 { tr("in_request");
    if let Some(x) = st().inst.get_mut(&i) { x.input_classes |= c; }
    PP_OK
}
unsafe extern "C" fn in_clear(i: PpInstance, c: u32) { tr("in_clear");
    if let Some(x) = st().inst.get_mut(&i) { x.input_classes &= !c; }
}
fn ev<T>(r: PpResource, f: impl FnOnce(&InputEv) -> T, d: T) -> T {
    match st().res.get(&r) { Some((Res::Input(e), _)) => f(e), _ => d }
}
unsafe extern "C" fn in_is(r: PpResource) -> PpBool { tr("in_is"); matches!(st().res.get(&r), Some((Res::Input(_), _))) as i32 }
unsafe extern "C" fn in_type(r: PpResource) -> i32 { tr("in_type"); ev(r, |e| e.ty, 0) }
unsafe extern "C" fn in_time(r: PpResource) -> f64 { tr("in_time"); ev(r, |e| e.time, 0.0) }
unsafe extern "C" fn in_mods(r: PpResource) -> u32 { tr("in_mods"); ev(r, |e| e.mods, 0) }
static INPUTEVENT: InputI = InputI { request: in_request, request_filtering: in_request, clear: in_clear, is_input: in_is, get_type: in_type, get_time: in_time, get_mods: in_mods };

#[repr(C)]
struct MouseI {
    create: unsafe extern "C" fn(PpInstance, i32, f64, u32, i32, *const PpPoint, i32, *const PpPoint) -> PpResource,
    is_mouse: unsafe extern "C" fn(PpResource) -> PpBool,
    button: unsafe extern "C" fn(PpResource) -> i32,
    position: unsafe extern "C" fn(PpResource) -> PpPoint,
    clicks: unsafe extern "C" fn(PpResource) -> i32,
    movement: unsafe extern "C" fn(PpResource) -> PpPoint,
}
unsafe extern "C" fn m_create(_: PpInstance, _t: i32, _tm: f64, _m: u32, _b: i32, _p: *const PpPoint, _c: i32, _mv: *const PpPoint) -> PpResource { tr("m_create"); 0 }
unsafe extern "C" fn m_button(r: PpResource) -> i32 { tr("m_button"); ev(r, |e| e.button, -1) }
unsafe extern "C" fn m_pos(r: PpResource) -> PpPoint { tr("m_pos"); ev(r, |e| PpPoint { x: e.pos.0, y: e.pos.1 }, PpPoint::default()) }
unsafe extern "C" fn m_clicks(r: PpResource) -> i32 { tr("m_clicks"); ev(r, |e| e.clicks, 0) }
unsafe extern "C" fn m_move(_r: PpResource) -> PpPoint { tr("m_move"); PpPoint::default() }
static MOUSEEVENT: MouseI = MouseI { create: m_create, is_mouse: in_is, button: m_button, position: m_pos, clicks: m_clicks, movement: m_move };

#[repr(C)]
struct WheelI {
    create: unsafe extern "C" fn(PpInstance, f64, u32, *const PpFloatPoint, *const PpFloatPoint, PpBool) -> PpResource,
    is_wheel: unsafe extern "C" fn(PpResource) -> PpBool,
    delta: unsafe extern "C" fn(PpResource) -> PpFloatPoint,
    ticks: unsafe extern "C" fn(PpResource) -> PpFloatPoint,
    by_page: unsafe extern "C" fn(PpResource) -> PpBool,
}
unsafe extern "C" fn w_create(_: PpInstance, _t: f64, _m: u32, _d: *const PpFloatPoint, _k: *const PpFloatPoint, _p: PpBool) -> PpResource { tr("w_create"); 0 }
unsafe extern "C" fn w_delta(r: PpResource) -> PpFloatPoint { tr("w_delta"); ev(r, |e| PpFloatPoint { x: e.wheel.0 * 40.0, y: e.wheel.1 * 40.0 }, PpFloatPoint::default()) }
unsafe extern "C" fn w_ticks(r: PpResource) -> PpFloatPoint { tr("w_ticks"); ev(r, |e| PpFloatPoint { x: e.wheel.0, y: e.wheel.1 }, PpFloatPoint::default()) }
static WHEELEVENT: WheelI = WheelI { create: w_create, is_wheel: in_is, delta: w_delta, ticks: w_ticks, by_page: v_false };

#[repr(C)]
struct KeyI {
    create: unsafe extern "C" fn(PpInstance, i32, f64, u32, u32, PpVar, PpVar) -> PpResource,
    is_key: unsafe extern "C" fn(PpResource) -> PpBool,
    key_code: unsafe extern "C" fn(PpResource) -> u32,
    text: unsafe extern "C" fn(PpResource) -> PpVar,
    code: unsafe extern "C" fn(PpResource) -> PpVar,
}
unsafe extern "C" fn k_create(_: PpInstance, _t: i32, _tm: f64, _m: u32, _k: u32, _c: PpVar, _code: PpVar) -> PpResource { tr("k_create"); 0 }
unsafe extern "C" fn k_code(r: PpResource) -> u32 { tr("k_code"); ev(r, |e| e.key, 0) }
unsafe extern "C" fn k_text(r: PpResource) -> PpVar { tr("k_text");
    let t = ev(r, |e| e.text.clone(), String::new());
    if t.is_empty() { PpVar::UNDEFINED } else { str_var(&t) }
}
unsafe extern "C" fn k_dom(_r: PpResource) -> PpVar { tr("k_dom"); str_var("") }
static KEYEVENT: KeyI = KeyI { create: k_create, is_key: in_is, key_code: k_code, text: k_text, code: k_dom };
