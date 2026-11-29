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
    pub out: Mutex<File>,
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
        out: Mutex::new(unsafe { File::from_raw_handle(h2w_w as RawHandle) }),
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
        loop {
            match rx.recv_timeout(std::time::Duration::from_secs(20)) {
                Ok(WorkerToHost::Log(s)) => println!("[worker] {s}"),
                Ok(WorkerToHost::Exited(c)) => {
                    code = c;
                    break;
                }
                Ok(WorkerToHost::UrlRequest { id, url, .. }) => handle_url_request(&shared, &swf_base(&swf_url), id, url),
                Ok(WorkerToHost::Frame { width, height }) => {
                    let px = unsafe { std::slice::from_raw_parts(shared.shm, (width * height * 4) as usize) };
                    let c = ((height / 2) * width + width / 2) as usize * 4;
                    println!("[probe] frame {width}x{height}, centre BGRA = {:?}", &px[c..c + 4]);
                    if px[c..c + 4] == [255, 255, 255, 255] { continue; }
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
pub fn serve_url(base: &Option<PathBuf>, url: &str) -> Result<Vec<u8>, i32> {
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

pub fn handle_url_request(shared: &Shared, base: &Option<PathBuf>, id: u32, url: String) {
    match serve_url(base, &url) {
        Ok(data) => {
            shared.send(&HostToWorker::UrlResponse { id, status: 200, final_url: url, headers: String::new(), total: data.len() as i64 });
            for c in data.chunks(256 * 1024) {
                shared.send(&HostToWorker::UrlData { id, data: c.to_vec() });
            }
            shared.send(&HostToWorker::UrlEnd { id, error: 0 });
        }
        Err(e) => {
            eprintln!("[broker] denied/failed URL {url} ({e})");
            shared.send(&HostToWorker::UrlResponse { id, status: 404, final_url: url, headers: String::new(), total: 0 });
            shared.send(&HostToWorker::UrlEnd { id, error: e });
        }
    }
}
