//! Broker: owns the worker process, serves its URL requests, relays input/frames.

use crate::{sandbox, window};
use mfp_common::*;
use std::fs::File;
use std::io::Read;
use std::os::windows::io::{FromRawHandle, RawHandle};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::System::Memory::*;
use windows_sys::Win32::System::Pipes::CreatePipe;
use windows_sys::Win32::System::Threading::WaitForSingleObject;

pub struct Shared {
    pub shm: *mut u8,
    pub out: Arc<Mutex<File>>,
    /// Worker process handle (for duplicating file handles into it).
    pub worker: usize,
}

/// Cloneable sender used by helper threads.
pub struct OutSender(Arc<Mutex<File>>);
impl OutSender {
    pub fn send(&self, m: &HostToWorker) {
        if let Ok(mut f) = self.0.lock() {
            let _ = write_msg(&mut *f, m);
        }
    }
}
impl Shared {
    pub fn out_clone(&self) -> OutSender {
        OutSender(self.out.clone())
    }
}
unsafe impl Send for Shared {}
unsafe impl Sync for Shared {}

impl Shared {
    pub fn send(&self, m: &HostToWorker) {
        if let Ok(mut f) = self.out.lock() {
            let _ = write_msg(&mut *f, m);
        }
    }
}

fn inheritable_pipe() -> (HANDLE, HANDLE) {
    let sa = SECURITY_ATTRIBUTES { nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: null_mut(), bInheritHandle: 1 };
    let (mut r, mut w) = (null_mut(), null_mut());
    unsafe { CreatePipe(&mut r, &mut w, &sa, 1 << 20) };
    (r, w)
}

fn no_inherit(h: HANDLE) {
    unsafe { SetHandleInformation(h, 1 /*HANDLE_FLAG_INHERIT*/, 0) };
}

pub fn run(plugin: &Path, swf: &str, w: u32, h: u32, opts: &sandbox::Options, probe: bool) -> i32 {
    let worker_exe = {
        let mut p = std::env::current_exe().unwrap();
        p.set_file_name("mfp-worker.exe");
        p
    };
    if !worker_exe.exists() {
        eprintln!("worker not found at {}", worker_exe.display());
        return 1;
    }
    // host->worker and worker->host pipes
    let (h2w_r, h2w_w) = inheritable_pipe();
    let (w2h_r, w2h_w) = inheritable_pipe();
    no_inherit(h2w_w);
    no_inherit(w2h_r);

    // shared framebuffer
    let sa = SECURITY_ATTRIBUTES { nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: null_mut(), bInheritHandle: 1 };
    let shm_h = unsafe { CreateFileMappingW(INVALID_HANDLE_VALUE, &sa, PAGE_READWRITE, 0, SHM_SIZE as u32, null()) };
    let shm = unsafe { MapViewOfFile(shm_h, FILE_MAP_WRITE | FILE_MAP_READ, 0, 0, SHM_SIZE) };
    if shm.Value.is_null() {
        eprintln!("cannot create framebuffer");
        return 1;
    }

    let args = format!("--in {} --out {} --shm {}", h2w_r as usize, w2h_w as usize, shm_h as usize);
    let plugin_s = plugin.to_string_lossy().trim_start_matches(r"\\?\").to_string();
    let worker_s = worker_exe.to_string_lossy().to_string();
    let sb = match sandbox::spawn(&worker_s, &args, &[&worker_s, &plugin_s], &[h2w_r, w2h_w, shm_h], opts) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("sandbox launch failed: {e}");
            return 1;
        }
    };
    unsafe {
        CloseHandle(h2w_r);
        CloseHandle(w2h_w);
        CloseHandle(shm_h);
    }
    let shared = Arc::new(Shared {
        shm: shm.Value as *mut u8,
        worker: sb.process as usize,
        out: Arc::new(Mutex::new(unsafe { File::from_raw_handle(h2w_w as RawHandle) })),
    });
    let mut from_worker = unsafe { File::from_raw_handle(w2h_r as RawHandle) };

    let swf_url = resolve_swf(swf);
    shared.send(&HostToWorker::Start {
        plugin_path: plugin_s,
        swf_url: swf_url.clone(),
        width: w,
        height: h,
        params: vec![],
    });

    let (tx, rx): (Sender<WorkerToHost>, Receiver<WorkerToHost>) = channel();
    std::thread::spawn(move || {
        while let Ok(m) = read_msg::<WorkerToHost, _>(&mut from_worker) {
            if tx.send(m).is_err() {
                break;
            }
            window::wake();
        }
        let _ = tx.send(WorkerToHost::Exited(-1));
        window::wake();
    });

    let code = if probe {
        let code;
        let mut frames = 0u32; let t0 = std::time::Instant::now();
        // MFP_PROBE_SCRIPT="frame:action,..." with actions m@x@y (move), c@x@y (click),
        // k@vk (key press), s@path (save frame as BMP); the probe ends after the last one.
        let script: Vec<(u32, String)> = std::env::var("MFP_PROBE_SCRIPT").map(|v| v.split(',').filter_map(|e| { let (f, a) = e.split_once(':')?; Some((f.parse().ok()?, a.to_string())) }).collect()).unwrap_or_default();
        let last = script.iter().map(|e| e.0).max();
        // MFP_PROBE_TIME="seconds:action,..." runs the same actions on a wall-clock timer, which
        // keeps working when the plugin stops producing frames.
        if let Ok(v) = std::env::var("MFP_PROBE_TIME") {
            let items: Vec<(f64, String)> = v.split(',').filter_map(|e| { let (t, a) = e.split_once(':')?; Some((t.parse().ok()?, a.to_string())) }).collect();
            let tx = shared.out_clone();
            let shm = shared.shm as usize;
            std::thread::spawn(move || {
                let t0 = std::time::Instant::now();
                for (t, a) in items {
                    let due = std::time::Duration::from_secs_f64(t);
                    if let Some(d) = due.checked_sub(t0.elapsed()) { std::thread::sleep(d); }
                    let p: Vec<&str> = a.split('@').collect();
                    let n = |i: usize| p.get(i).and_then(|v| v.parse::<i32>().ok()).unwrap_or(0);
                    match p[0] {
                        "m" => tx.send(&HostToWorker::Mouse { kind: MouseKind::Move, x: n(1), y: n(2), button: 0, modifiers: 0 }),
                        "c" => for k in [MouseKind::Move, MouseKind::Down, MouseKind::Up] { tx.send(&HostToWorker::Mouse { kind: k, x: n(1), y: n(2), button: 0, modifiers: 0 }) },
                        "k" => { tx.send(&HostToWorker::Key { down: true, vk: n(1) as u32, modifiers: 0 }); tx.send(&HostToWorker::Key { down: false, vk: n(1) as u32, modifiers: 0 }); }
                        // d@x1@y1@x2@y2: press at (x1,y1), glide to (x2,y2) in 12 steps, release.
                        "d" => {
                            let ms = |k: MouseKind, x: i32, y: i32| tx.send(&HostToWorker::Mouse { kind: k, x, y, button: 0, modifiers: 0 });
                            ms(MouseKind::Move, n(1), n(2));
                            std::thread::sleep(std::time::Duration::from_millis(50));
                            ms(MouseKind::Down, n(1), n(2));
                            for i in 1..=12 {
                                std::thread::sleep(std::time::Duration::from_millis(40));
                                ms(MouseKind::Move, n(1) + (n(3) - n(1)) * i / 12, n(2) + (n(4) - n(2)) * i / 12);
                            }
                            std::thread::sleep(std::time::Duration::from_millis(50));
                            ms(MouseKind::Up, n(3), n(4));
                        }
                        "D" => tx.send(&HostToWorker::Mouse { kind: MouseKind::Down, x: n(1), y: n(2), button: 0, modifiers: 0 }),
                        "U" => tx.send(&HostToWorker::Mouse { kind: MouseKind::Up, x: n(1), y: n(2), button: 0, modifiers: 0 }),
                        "kd" => tx.send(&HostToWorker::Key { down: true, vk: n(1) as u32, modifiers: 0 }),
                        "ku" => tx.send(&HostToWorker::Key { down: false, vk: n(1) as u32, modifiers: 0 }),
                        "t" => for ch in p[1].chars() {
                            let vk = ch.to_ascii_uppercase() as u32;
                            tx.send(&HostToWorker::Key { down: true, vk, modifiers: 0 });
                            tx.send(&HostToWorker::Char { text: ch.to_string(), modifiers: 0 });
                            tx.send(&HostToWorker::Key { down: false, vk, modifiers: 0 });
                        },
                        "s" => { let px = unsafe { std::slice::from_raw_parts(shm as *const u8, 800 * 600 * 4) }; write_bmp(p[1], 800, 600, px); }
                        _ => {}
                    }
                    println!("[probe] t={t}s: {a}");
                }
                std::thread::sleep(std::time::Duration::from_millis(500));
                std::process::exit(0);
            });
        }
        loop {
            match rx.recv_timeout(std::time::Duration::from_secs(if std::env::var_os("MFP_PROBE_TIME").is_some() { 600 } else { 20 })) {
                Ok(WorkerToHost::Log(s)) => println!("[worker] {s}"),
                Ok(WorkerToHost::Exited(c)) => {
                    code = c;
                    break;
                }
                Ok(WorkerToHost::UrlRequest { id, method, url, headers, body }) => handle_url_request(&shared, &swf_base(&swf_url), id, method, url, headers, body),
                Ok(WorkerToHost::File { id, op }) => handle_file_request(&shared, id, op),
                Ok(WorkerToHost::Frame { width, height }) => {
                    let px = unsafe { std::slice::from_raw_parts(shared.shm, (width * height * 4) as usize) };
                    let c = ((height / 2) * width + width / 2) as usize * 4;
                    if frames % 20 == 0 || std::env::var_os("MFP_PROBE_FRAMES").is_none() { println!("[probe] t={:?} frame #{frames} {width}x{height}, centre BGRA = {:?}", t0.elapsed(), &px[c..c + 4]); }
                    frames += 1;
                    if std::env::var_os("MFP_PROBE_TIME").is_some() { continue; }
                    if let Some(last) = last {
                        for (f, a) in script.iter().filter(|e| e.0 == frames) {
                            let p: Vec<&str> = a.split('@').collect();
                            let n = |i: usize| p.get(i).and_then(|v| v.parse::<i32>().ok()).unwrap_or(0);
                            match p[0] {
                                "m" => shared.send(&HostToWorker::Mouse { kind: MouseKind::Move, x: n(1), y: n(2), button: 0, modifiers: 0 }),
                                "c" => {
                                    shared.send(&HostToWorker::Mouse { kind: MouseKind::Move, x: n(1), y: n(2), button: 0, modifiers: 0 });
                                    shared.send(&HostToWorker::Mouse { kind: MouseKind::Down, x: n(1), y: n(2), button: 0, modifiers: 0 });
                                    shared.send(&HostToWorker::Mouse { kind: MouseKind::Up, x: n(1), y: n(2), button: 0, modifiers: 0 });
                                }
                                "k" => {
                                    shared.send(&HostToWorker::Key { down: true, vk: n(1) as u32, modifiers: 0 });
                                    shared.send(&HostToWorker::Key { down: false, vk: n(1) as u32, modifiers: 0 });
                                }
                                "t" => {
                                    for ch in p[1].chars() {
                                        let vk = ch.to_ascii_uppercase() as u32;
                                        shared.send(&HostToWorker::Key { down: true, vk, modifiers: 0 });
                                        shared.send(&HostToWorker::Char { text: ch.to_string(), modifiers: 0 });
                                        shared.send(&HostToWorker::Key { down: false, vk, modifiers: 0 });
                                    }
                                }
                                "s" => write_bmp(p[1], width, height, px),
                                _ => {}
                            }
                            println!("[probe] frame {f}: {a}");
                        }
                        if frames >= last { code = 0; break; }
                        continue;
                    }
                    let want: Option<u32> = std::env::var("MFP_PROBE_FRAMES").ok().and_then(|v| v.parse().ok());
                    if want.map_or(px[c..c + 4] == [255, 255, 255, 255], |n| frames < n) { continue; }
                    if let Ok(path) = std::env::var("MFP_DUMP_BMP") {
                        write_bmp(&path, width, height, px);
                    }
                    code = 0;
                    break;
                }
                Ok(_) => {}
                Err(_) => {
                    println!("probe timeout");
                    code = 1;
                    break;
                }
            }
        }
        code
    } else {
        let base = swf_base(&swf_url);
        window::run(shared.clone(), rx, w, h, base)
    };
    unsafe {
        WaitForSingleObject(sb.process, 500);
        CloseHandle(sb.job); // kill-on-close takes down anything left
    }
    code
}

/// Makes the SWF argument a URL the broker can serve.
fn resolve_swf(s: &str) -> String {
    if s.is_empty() || s.starts_with("http://") || s.starts_with("https://") {
        return s.to_string();
    }
    let p = std::fs::canonicalize(s).unwrap_or_else(|_| PathBuf::from(s));
    let p = p.to_string_lossy().trim_start_matches(r"\\?\").replace('\\', "/");
    format!("file:///{p}")
}

fn swf_base(url: &str) -> Option<PathBuf> {
    url.strip_prefix("file:///").and_then(|p| Path::new(p).parent().map(|d| d.to_path_buf()))
}

/// Broker-side policy for a worker URL request. Local files are only served
/// from the SWF's own directory tree; http(s) is fetched by the broker.
pub struct UrlReply {
    pub status: i32,
    pub headers: String,
    pub data: Vec<u8>,
}

pub static ALLOW_PRIVATE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn is_public(ip: std::net::IpAddr) -> bool {
    use std::net::IpAddr::*;
    match ip {
        V4(a) => {
            let o = a.octets();
            !(a.is_loopback() || a.is_private() || a.is_link_local() || a.is_unspecified() || a.is_broadcast() || a.is_documentation()
                || (o[0] == 100 && (o[1] & 0xC0) == 64) || o[0] == 0 || o[0] >= 224)
        }
        V6(a) => {
            if let Some(v4) = a.to_ipv4_mapped() {
                return is_public(V4(v4));
            }
            let s = a.segments();
            !(a.is_loopback() || a.is_unspecified() || (s[0] & 0xfe00) == 0xfc00 || (s[0] & 0xffc0) == 0xfe80 || a.is_multicast())
        }
    }
}

/// DNS resolver that refuses loopback/private/link-local targets, so a SWF from the
/// internet cannot probe the user's LAN (checked at connect time, so no rebinding gap).
struct PublicOnly;
impl ureq::Resolver for PublicOnly {
    fn resolve(&self, netloc: &str) -> std::io::Result<Vec<std::net::SocketAddr>> {
        use std::net::ToSocketAddrs;
        let allow = ALLOW_PRIVATE.load(std::sync::atomic::Ordering::Relaxed);
        let v: Vec<_> = netloc.to_socket_addrs()?.filter(|a| allow || is_public(a.ip())).collect();
        if v.is_empty() {
            Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "blocked by sandbox network policy"))
        } else {
            Ok(v)
        }
    }
}

fn fetch_http(method: &str, url: &str, headers: &str, body: &[u8]) -> Result<UrlReply, i32> {
    let agent = ureq::AgentBuilder::new()
        .resolver(PublicOnly)
        .redirects(5)
        .timeout_connect(std::time::Duration::from_secs(15))
        .timeout(std::time::Duration::from_secs(120))
        .build();
    if !matches!(method, "GET" | "POST" | "HEAD") {
        return Err(-12);
    }
    let mut req = agent.request(method, url);
    for line in headers.lines() {
        if let Some((k, v)) = line.split_once(':') {
            let k = k.trim();
            // Hop-by-hop / identity headers stay under broker control.
            if !["host", "content-length", "connection", "cookie", "authorization"].contains(&k.to_lowercase().as_str()) {
                req = req.set(k, v.trim());
            }
        }
    }
    let resp = match if body.is_empty() && method != "POST" { req.call() } else { req.send_bytes(body) } {
        Ok(r) => r,
        Err(ureq::Error::Status(_, r)) => r,
        Err(_) => return Err(-2),
    };
    let status = resp.status() as i32;
    let mut headers = String::new();
    for n in resp.headers_names() {
        if let Some(v) = resp.header(&n) {
            headers.push_str(&format!("{n}: {v}
"));
        }
    }
    let mut data = Vec::new();
    resp.into_reader().take(512 << 20).read_to_end(&mut data).map_err(|_| -2)?;
    Ok(UrlReply { status, headers, data })
}

pub fn serve_url(base: &Option<PathBuf>, method: &str, url: &str, headers: &str, body: &[u8]) -> Result<UrlReply, i32> {
    if url.starts_with("http://") || url.starts_with("https://") {
        return fetch_http(method, url, headers, body);
    }
    serve_file(base, url).map(|data| UrlReply { status: 200, headers: String::new(), data })
}

fn serve_file(base: &Option<PathBuf>, url: &str) -> Result<Vec<u8>, i32> {
    if let Some(path) = url.strip_prefix("file:///") {
        let path = percent_decode(path);
        let canon = std::fs::canonicalize(&path).map_err(|_| -100)?;
        let canon_s = canon.to_string_lossy().trim_start_matches(r"\\?\").to_string();
        let root = base.as_ref().and_then(|b| std::fs::canonicalize(b).ok()).ok_or(-7)?;
        let root_s = root.to_string_lossy().trim_start_matches(r"\\?\").to_string();
        if !canon_s.to_lowercase().starts_with(&root_s.to_lowercase()) {
            return Err(-7); // PP_ERROR_NOACCESS
        }
        let mut v = Vec::new();
        File::open(&canon).and_then(|mut f| f.read_to_end(&mut v)).map_err(|_| -100)?;
        return Ok(v);
    }
    Err(-7)
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut o = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() + 0 {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                o.push(v);
                i += 3;
                continue;
            }
        }
        o.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&o).into_owned()
}

fn write_bmp(path: &str, w: u32, h: u32, px: &[u8]) {
    let mut v = Vec::with_capacity(54 + px.len());
    v.extend_from_slice(b"BM");
    v.extend_from_slice(&((54 + px.len()) as u32).to_le_bytes());
    v.extend_from_slice(&[0; 4]);
    v.extend_from_slice(&54u32.to_le_bytes());
    v.extend_from_slice(&40u32.to_le_bytes());
    v.extend_from_slice(&(w as i32).to_le_bytes());
    v.extend_from_slice(&(-(h as i32)).to_le_bytes());
    v.extend_from_slice(&1u16.to_le_bytes());
    v.extend_from_slice(&32u16.to_le_bytes());
    v.extend_from_slice(&[0; 24]);
    v.extend_from_slice(px);
    let _ = std::fs::write(path, v);
}

pub fn handle_file_request(shared: &Shared, id: u32, op: FileOp) {
    shared.send(&crate::storage::handle(shared.worker as HANDLE, id, op));
}

pub fn handle_url_request(shared: &Shared, base: &Option<PathBuf>, id: u32, method: String, url: String, headers: String, body: Vec<u8>) {
    // Serve off-thread so a slow server never freezes the window.
    let shared_tx = shared.out_clone();
    let base = base.clone();
    std::thread::spawn(move || {
        match serve_url(&base, &method, &url, &headers, &body) {
            Ok(r) => {
                shared_tx.send(&HostToWorker::UrlResponse { id, status: r.status, final_url: url, headers: r.headers, total: r.data.len() as i64 });
                for c in r.data.chunks(256 * 1024) {
                    shared_tx.send(&HostToWorker::UrlData { id, data: c.to_vec() });
                }
                shared_tx.send(&HostToWorker::UrlEnd { id, error: 0 });
            }
            Err(e) => {
                eprintln!("[broker] denied/failed URL {url} ({e})");
                shared_tx.send(&HostToWorker::UrlResponse { id, status: 404, final_url: url, headers: String::new(), total: 0 });
                shared_tx.send(&HostToWorker::UrlEnd { id, error: e });
            }
        }
    });
}
