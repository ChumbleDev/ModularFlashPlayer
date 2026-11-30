//! PPAPI host implementation (the "browser" side that pepflashplayer talks to).

use crate::host::*;
use mfp_common::*;
use std::collections::{BinaryHeap, HashMap};
use std::ffi::{c_char, c_void, CStr, CString};
use std::cmp::Reverse;
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

pub mod types;
pub mod ifaces;
pub mod flash;
pub mod files;
use types::*;

// ---------------------------------------------------------------- resources

pub enum Res {
    Image { w: i32, h: i32, data: Box<[u8]>, mapped: bool },
    G2d { w: i32, h: i32, opaque: bool, buf: Vec<u8>, ops: Vec<G2dOp>, bound: bool, scale: f32 },
    View { rect: PpRect },
    Request { url: String, method: String, headers: String, body: Vec<u8>, follow: bool },
    Loader(Loader),
    Response { url: String, status: i32, headers: String },
    Input(InputEv),
    FlashLoop { quit: bool, running: bool },
    AudioConfig { rate: u32, frames: u32 },
    Audio(flash::AudioState),
    Other(&'static str),
}

pub enum G2dOp {
    Paint { img: i32, x: i32, y: i32, src: PpRect },
    Replace { img: i32 },
    Scroll { clip: PpRect, dx: i32, dy: i32 },
}

#[derive(Default)]
pub struct Loader {
    pub req: i32,
    pub net_id: u32,
    pub opened: bool,
    pub response: i32,
    pub buf: Vec<u8>,
    pub eof: bool,
    pub error: i32,
    pub open_cb: Option<PpCompletionCallback>,
    pub read_cb: Option<(PpCompletionCallback, *mut u8, i32)>,
    pub total: i64,
    pub received: i64,
}
unsafe impl Send for Loader {}

#[derive(Clone, Default)]
pub struct InputEv {
    pub ty: i32,
    pub mods: u32,
    pub time: f64,
    pub button: i32,
    pub pos: (i32, i32),
    pub clicks: i32,
    pub wheel: (f32, f32),
    pub key: u32,
    pub text: String,
}

pub struct VarEntry {
    pub data: Box<[u8]>, // utf8 + trailing NUL
    pub rc: i32,
}

pub struct Inst {
    pub w: i32,
    pub h: i32,
    pub g2d: i32,
    pub input_classes: u32,
    pub focus: bool,
}

pub struct State {
    pub res: HashMap<i32, (Res, i32)>,
    pub next_res: i32,
    pub vars: HashMap<i64, VarEntry>,
    pub next_var: i64,
    pub inst: HashMap<i32, Inst>,
    pub net: HashMap<u32, i32>, // net id -> loader resource
    pub next_net: u32,
    pub warned: std::collections::HashSet<String>,
}

pub static STATE: OnceLock<Mutex<State>> = OnceLock::new();
pub fn st() -> std::sync::MutexGuard<'static, State> {
    STATE
        .get_or_init(|| {
            Mutex::new(State {
                res: HashMap::new(),
                next_res: 1,
                vars: HashMap::new(),
                next_var: 1,
                inst: HashMap::new(),
                net: HashMap::new(),
                next_net: 1,
                warned: Default::default(),
            })
        })
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

impl State {
    pub fn add(&mut self, r: Res) -> i32 {
        let id = self.next_res;
        self.next_res += 1;
        self.res.insert(id, (r, 1));
        id
    }
}

pub fn warn_once(key: &str) {
    let first = st().warned.insert(key.to_string());
    if first {
        log(format!("[ppapi] unimplemented: {key}"));
    }
}

// ---------------------------------------------------------------- scheduler

pub enum Task {
    Event(Event),
    Callback(PpCompletionCallback, i32),
    Wake,
}

struct Sched {
    q: Mutex<(BinaryHeap<Reverse<(Instant, u64)>>, HashMap<u64, Task>, u64)>,
    cv: Condvar,
}
static SCHED: OnceLock<Sched> = OnceLock::new();
fn sched() -> &'static Sched {
    SCHED.get_or_init(|| Sched { q: Mutex::new((BinaryHeap::new(), HashMap::new(), 0)), cv: Condvar::new() })
}

pub fn post(delay_ms: i32, t: Task) {
    let s = sched();
    let mut q = s.q.lock().unwrap();
    q.2 += 1;
    let id = q.2;
    q.0.push(Reverse((Instant::now() + Duration::from_millis(delay_ms.max(0) as u64), id)));
    q.1.insert(id, t);
    s.cv.notify_one();
}

/// Completes a plugin completion callback on the main thread.
pub fn complete(cb: PpCompletionCallback, result: i32) {
    if cb.func.is_some() {
        post(0, Task::Callback(cb, result));
    }
}

fn next_task() -> Task {
    let s = sched();
    let mut q = s.q.lock().unwrap();
    loop {
        let now = Instant::now();
        match q.0.peek().copied() {
            Some(Reverse((due, id))) if due <= now => {
                q.0.pop();
                if let Some(t) = q.1.remove(&id) {
                    return t;
                }
            }
            Some(Reverse((due, _))) => {
                q = s.cv.wait_timeout(q, due - now).unwrap().0;
            }
            None => q = s.cv.wait(q).unwrap(),
        }
    }
}

// ---------------------------------------------------------------- run

pub static MAIN_THREAD: OnceLock<std::thread::ThreadId> = OnceLock::new();
pub static CFG: OnceLock<Cfg> = OnceLock::new();
pub struct Cfg {
    pub swf_url: String,
}

pub struct Plugin {
    pub instance_iface: *const PppInstance,
    pub input_iface: *const PppInputEvent,
}
pub static PLUGIN: Mutex<Option<usize>> = Mutex::new(None);

type GetInterface = unsafe extern "C" fn(*const c_char) -> *const c_void;

pub fn run_plugin(path: &str, swf: &str, w: u32, h: u32, params: Vec<(String, String)>, rx: std::sync::mpsc::Receiver<Event>) -> i32 {
    let _ = MAIN_THREAD.set(std::thread::current().id());
    let _ = CFG.set(Cfg { swf_url: swf.to_string() });
    let lib = match load_library(path) {
        Ok(l) => l,
        Err(e) => {
            log(format!("LoadLibrary({path}) failed: {e}"));
            return 10;
        }
    };
    let Some(init) = symbol(lib, "PPP_InitializeModule") else { log("no PPP_InitializeModule"); return 11 };
    let Some(getif) = symbol(lib, "PPP_GetInterface") else { log("no PPP_GetInterface"); return 12 };
    if let Some(secs) = std::env::var("MFP_SAMPLE").ok().and_then(|v| v.parse::<u64>().ok()) { start_sampler(lib as usize, secs); }
    let init: unsafe extern "C" fn(i32, GetInterface) -> i32 = unsafe { std::mem::transmute(init) };
    let getif: unsafe extern "C" fn(*const c_char) -> *const c_void = unsafe { std::mem::transmute(getif) };
    let r = unsafe { init(1, ifaces::get_browser_interface) };
    if r != 0 {
        log(format!("PPP_InitializeModule failed: {r}"));
        send(WorkerToHost::Exited(20));
        return 20;
    }
    let inst_if = unsafe { getif(c"PPP_Instance;1.1".as_ptr()) } as *const PppInstance;
    if inst_if.is_null() {
        log("plugin lacks PPP_Instance;1.1");
        return 21;
    }
    let input_if = unsafe { getif(c"PPP_InputEvent;0.1".as_ptr()) } as *const PppInputEvent;
    log(format!("plugin ready (PPP_InputEvent: {})", !input_if.is_null()));

    // Forward IPC to the scheduler.
    std::thread::spawn(move || {
        while let Ok(e) = rx.recv() {
            // File replies unblock a plugin thread that may be the main thread's peer: bypass the queue.
            if let Event::Msg(HostToWorker::FileReply { id, result, handle, info, entries }) = e {
                files::deliver(id, (result, handle, info, entries));
                continue;
            }
            post(0, Task::Event(e));
        }
    });

    if std::env::var_os("MFP_SELFTEST").is_some() {
        files::selftest();
    }
    let inst = 1;
    st().inst.insert(inst, Inst { w: w as i32, h: h as i32, g2d: 0, input_classes: 0, focus: false });
    let mut args: Vec<(String, String)> = vec![
        ("src".into(), swf.into()),
        ("type".into(), "application/x-shockwave-flash".into()),
        ("width".into(), w.to_string()),
        ("height".into(), h.to_string()),
        ("allowscriptaccess".into(), "never".into()),
        ("allownetworking".into(), "all".into()),
    ];
    args.extend(params);
    let names: Vec<CString> = args.iter().map(|a| CString::new(a.0.clone()).unwrap()).collect();
    let vals: Vec<CString> = args.iter().map(|a| CString::new(a.1.clone()).unwrap()).collect();
    let np: Vec<*const c_char> = names.iter().map(|c| c.as_ptr()).collect();
    let vp: Vec<*const c_char> = vals.iter().map(|c| c.as_ptr()).collect();
    let ok = unsafe { ((*inst_if).did_create)(inst, np.len() as u32, np.as_ptr(), vp.as_ptr()) };
    log(format!("DidCreate -> {ok}"));
    if ok == 0 {
        send(WorkerToHost::Exited(22));
        return 22;
    }
    *PLUGIN.lock().unwrap() = Some(inst_if as usize | 0);
    INPUT_IF.store(input_if as usize, std::sync::atomic::Ordering::Relaxed);
    INST_IF.store(inst_if as usize, std::sync::atomic::Ordering::Relaxed);
    change_view(inst, w as i32, h as i32);
    unsafe { ((*inst_if).did_change_focus)(inst, 1) };
    send(WorkerToHost::Ready);
    main_loop(inst, None)
}

use std::sync::atomic::{AtomicUsize, Ordering};
pub static FULLSCREEN_ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub static SCREEN_W: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(1920);
pub static SCREEN_H: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(1080);
pub static INPUT_IF: AtomicUsize = AtomicUsize::new(0);
pub static INST_IF: AtomicUsize = AtomicUsize::new(0);

pub fn change_view(inst: i32, w: i32, h: i32) {
    let view = {
        let mut s = st();
        if let Some(i) = s.inst.get_mut(&inst) {
            i.w = w;
            i.h = h;
        }
        s.add(Res::View { rect: PpRect { x: 0, y: 0, w, h } })
    };
    let ii = INST_IF.load(Ordering::Relaxed) as *const PppInstance;
    unsafe { ((*ii).did_change_view)(inst, view) };
}

/// Runs the main thread loop. With `until`, it is a nested loop (Flash message loop)
/// that returns when the predicate reports quit.
pub fn main_loop(inst: i32, until: Option<i32>) -> i32 {
    loop {
        if let Some(l) = until {
            if matches!(st().res.get(&l), Some((Res::FlashLoop { quit: true, .. }, _))) {
                return 0;
            }
        }
        match next_task() {
            Task::Wake => {}
            Task::Callback(cb, result) => unsafe {
                if let Some(f) = cb.func {
                    f(cb.user_data, result);
                }
            },
            Task::Event(Event::Closed) | Task::Event(Event::Msg(HostToWorker::Shutdown)) => {
                let ii = INST_IF.load(Ordering::Relaxed) as *const PppInstance;
                unsafe { ((*ii).did_destroy)(inst) };
                send(WorkerToHost::Exited(0));
                std::process::exit(0);
            }
            Task::Event(Event::Msg(m)) => handle_msg(inst, m),
        }
    }
}

fn handle_msg(inst: i32, m: HostToWorker) {
    let ii = INST_IF.load(Ordering::Relaxed) as *const PppInstance;
    match m {
        HostToWorker::Fullscreen { on, screen_w, screen_h } => {
            FULLSCREEN_ON.store(on, Ordering::Relaxed);
            SCREEN_W.store(screen_w as i32, Ordering::Relaxed);
            SCREEN_H.store(screen_h as i32, Ordering::Relaxed);
        }
        HostToWorker::Resize { width, height } => change_view(inst, width as i32, height as i32),
        HostToWorker::Focus(f) => unsafe { ((*ii).did_change_focus)(inst, f as i32) },
        HostToWorker::Mouse { kind, x, y, button, modifiers } => {
            let (ty, down) = match kind {
                MouseKind::Down => (0, true),
                MouseKind::Up => (1, false),
                MouseKind::Move => (2, false),
                MouseKind::Enter => (3, false),
                MouseKind::Leave => (4, false),
            };
            let _ = down;
            let btn = if matches!(kind, MouseKind::Move | MouseKind::Enter | MouseKind::Leave) { -1 } else { button as i32 };
            dispatch_input(inst, 1, InputEv { ty, mods: modifiers, button: btn, pos: (x, y), clicks: 1, ..Default::default() });
        }
        HostToWorker::Wheel { dx, dy, x, y, modifiers } => {
            dispatch_input(inst, 4, InputEv { ty: 5, mods: modifiers, pos: (x, y), wheel: (dx, dy), ..Default::default() })
        }
        HostToWorker::Key { down, vk, modifiers } => {
            let ty = if down { 6 } else { 8 };
            dispatch_input(inst, 2, InputEv { ty, mods: modifiers, key: vk, ..Default::default() })
        }
        HostToWorker::Char { text, modifiers } => dispatch_input(inst, 2, InputEv { ty: 9, mods: modifiers, text, ..Default::default() }),
        HostToWorker::UrlResponse { id, status, final_url, headers, total } => ifaces::url_response(id, status, final_url, headers, total),
        HostToWorker::UrlData { id, data } => ifaces::url_data(id, data),
        HostToWorker::UrlEnd { id, error } => ifaces::url_end(id, error),
        _ => {}
    }
}

fn dispatch_input(inst: i32, class: u32, ev: InputEv) {
    let ip = INPUT_IF.load(Ordering::Relaxed) as *const PppInputEvent;
    if ip.is_null() {
        return;
    }
    let (want, res) = {
        let mut s = st();
        let want = s.inst.get(&inst).map_or(false, |i| i.input_classes & class != 0);
        let res = if want { s.add(Res::Input(ev)) } else { 0 };
        (want, res)
    };
    if want {
        unsafe { ((*ip).handle_input_event)(inst, res) };
        ifaces::release(res);
    }
}

pub fn cstr(p: *const c_char) -> String {
    if p.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
    }
}

/// Call tracing for plugin->browser calls (set MFP_TRACE=1).
pub fn tr(name: &str) {
    static ON: OnceLock<bool> = OnceLock::new();
    if *ON.get_or_init(|| std::env::var_os("MFP_TRACE").is_some()) {
        log(format!("[trace] {name}"));
    }
}

pub static AUDIO_TID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
/// Debug aid (MFP_SAMPLE=<start_secs>): samples the main thread's instruction pointer and
/// the plugin return addresses on its stack, then logs the busiest offsets.
fn start_sampler(module: usize, start_secs: u64) {
    use windows_sys::Win32::System::Diagnostics::Debug::{GetThreadContext, CONTEXT};
    use windows_sys::Win32::System::Threading::*;
    let main_tid = unsafe { GetCurrentThreadId() };
    std::thread::spawn(move || unsafe {
        std::thread::sleep(Duration::from_secs(start_secs));
        let tid = if std::env::var_os("MFP_SAMPLE_AUDIO").is_some() { AUDIO_TID.load(Ordering::Relaxed) } else { main_tid };
        let h = OpenThread(0x0002 | 0x0008 | 0x0040, 0, tid);
        let mut rips: HashMap<usize, u32> = HashMap::new();
        let mut rets: HashMap<usize, u32> = HashMap::new();
        let mut ctx: Box<CONTEXT> = Box::new(std::mem::zeroed());
        let size = 0x2000000usize; // plugin image size upper bound for the "is in module" test
        for _ in 0..600 {
            std::thread::sleep(Duration::from_millis(5));
            if SuspendThread(h) == u32::MAX { continue; }
            ctx.ContextFlags = 0x10001f; // CONTEXT_ALL (amd64)
            if GetThreadContext(h, &mut *ctx) != 0 {
                *rips.entry((ctx.Rip as usize).wrapping_sub(module)).or_default() += 1;
                let sp = ctx.Rsp as *const usize;
                let mut n = 0;
                for i in 0..256 {
                    let v = std::ptr::read_volatile(sp.add(i));
                    if v >= module && v < module + size { *rets.entry(v - module).or_default() += 1; n += 1; if n >= 12 { break; } }
                }
            }
            ResumeThread(h);
        }
        let top = |m: &HashMap<usize, u32>| { let mut v: Vec<_> = m.iter().collect(); v.sort_by(|a, b| b.1.cmp(a.1)); v.into_iter().take(14).map(|(k, c)| format!("{k:#x}:{c}")).collect::<Vec<_>>().join(" ") };
        log(format!("[sample] rip: {}", top(&rips)));
        log(format!("[sample] stack: {}", top(&rets)));
    });
}
