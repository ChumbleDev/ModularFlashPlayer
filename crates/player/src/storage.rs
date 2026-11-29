//! Brokered persistent storage for the plugin (Flash local shared objects etc.).
//!
//! The worker never sees a real path. It asks for a *relative* path; the broker
//! confines it to a private data directory, opens the file itself and duplicates
//! the handle into the worker. Total size is capped.

use mfp_common::*;
use std::fs::{self, OpenOptions};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::IntoRawHandle;
use std::path::{Component, Path, PathBuf};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::System::Threading::GetCurrentProcess;

const QUOTA: u64 = 256 << 20;

pub fn data_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let d = base.join("ModularFlashPlayer").join("FlashData");
    let _ = fs::create_dir_all(d.join("tmp"));
    d
}

/// Maps a plugin-supplied relative path into the data dir, or None if it tries to escape.
fn confine(root: &Path, rel: &str) -> Option<PathBuf> {
    let rel = rel.replace('\\', "/");
    if rel.contains(':') || rel.starts_with("//") {
        return None;
    }
    let mut out = root.to_path_buf();
    for c in Path::new(rel.trim_start_matches('/')).components() {
        match c {
            Component::Normal(n) => {
                let n = n.to_string_lossy();
                // Reserved device names / trailing dots are a classic escape on Windows.
                let stem = n.split('.').next().unwrap_or("").to_uppercase();
                if n.ends_with('.') || n.ends_with(' ') || matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
                    || (stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")))
                {
                    return None;
                }
                out.push(&*n)
            }
            Component::CurDir => {}
            _ => return None,
        }
    }
    Some(out)
}

fn dir_size(p: &Path) -> u64 {
    fs::read_dir(p).map_or(0, |rd| {
        rd.flatten().map(|e| match e.metadata() {
            Ok(m) if m.is_dir() => dir_size(&e.path()),
            Ok(m) => m.len(),
            Err(_) => 0,
        }).sum()
    })
}

fn secs(t: std::io::Result<std::time::SystemTime>) -> f64 {
    t.ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0.0, |d| d.as_secs_f64())
}

fn dup_into(worker: HANDLE, f: fs::File) -> Result<u64, i32> {
    let h = f.into_raw_handle() as HANDLE;
    let mut out: HANDLE = std::ptr::null_mut();
    let ok = unsafe { DuplicateHandle(GetCurrentProcess(), h, worker, &mut out, 0, 0, DUPLICATE_SAME_ACCESS) };
    unsafe { CloseHandle(h) };
    if ok == 0 { Err(-2) } else { Ok(out as usize as u64) }
}

fn err(e: &std::io::Error) -> i32 {
    match e.kind() {
        std::io::ErrorKind::NotFound => -100,
        std::io::ErrorKind::AlreadyExists => -101,
        std::io::ErrorKind::PermissionDenied => -7,
        _ => -2,
    }
}

pub fn handle(worker: HANDLE, id: u32, op: FileOp) -> HostToWorker {
    let r = handle_inner(worker, id, op.clone());
    if let HostToWorker::FileReply { result, .. } = &r {
        if std::env::var_os("MFP_TRACE").is_some() {
            eprintln!("[storage] {op:?} -> {result}");
        }
    }
    r
}

fn handle_inner(worker: HANDLE, id: u32, op: FileOp) -> HostToWorker {
    let root = data_dir();
    let mut reply = HostToWorker::FileReply { id, result: 0, handle: 0, info: None, entries: vec![] };
    let HostToWorker::FileReply { result, handle, info, entries, .. } = &mut reply else { unreachable!() };
    macro_rules! path { ($p:expr) => { match confine(&root, &$p) { Some(p) => p, None => { *result = -7; return reply; } } } }
    match op {
        FileOp::Open { path, flags } => {
            let p = path!(path);
            let write = flags & 2 != 0;
            if write && dir_size(&root) > QUOTA {
                *result = -9; // PP_ERROR_NOSPACE
                return reply;
            }
            if flags & 4 != 0 {
                if let Some(parent) = p.parent() { let _ = fs::create_dir_all(parent); }
            }
            let mut o = OpenOptions::new();
            o.read(flags & 1 != 0).write(write);
            if flags & 16 != 0 && flags & 4 != 0 { o.create_new(true); } else if flags & 4 != 0 { o.create(true); }
            if flags & 8 != 0 { o.truncate(true); }
            o.share_mode(7);
            match o.open(&p) {
                Ok(f) => match dup_into(worker, f) { Ok(h) => *handle = h, Err(e) => *result = e },
                Err(e) => *result = err(&e),
            }
        }
        FileOp::CreateTemp => {
            if dir_size(&root) > QUOTA { *result = -9; return reply; }
            let name = format!("tmp/{:x}-{:x}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos()));
            let p = root.join(name);
            match OpenOptions::new().read(true).write(true).create_new(true).share_mode(7).custom_flags(0x0400_0000 /* DELETE_ON_CLOSE */).open(&p) {
                Ok(f) => match dup_into(worker, f) { Ok(h) => *handle = h, Err(e) => *result = e },
                Err(e) => *result = err(&e),
            }
        }
        FileOp::Rename { from, to } => {
            let (a, b) = (path!(from), path!(to));
            if let Some(parent) = b.parent() { let _ = fs::create_dir_all(parent); }
            if let Err(e) = fs::rename(a, b) { *result = err(&e); }
        }
        FileOp::Delete { path, recursive } => {
            let p = path!(path);
            let r = if p.is_dir() { if recursive { fs::remove_dir_all(&p) } else { fs::remove_dir(&p) } } else { fs::remove_file(&p) };
            if let Err(e) = r { *result = err(&e); }
        }
        FileOp::CreateDir { path } => {
            let p = path!(path);
            if p.is_dir() { /* already exists: Flash treats an error here as "storage unavailable" */ } else if let Err(e) = fs::create_dir_all(&p) { *result = err(&e); }
        }
        FileOp::Query { path } => match fs::metadata(path!(path)) {
            Ok(m) => *info = Some(FileInfo { size: m.len() as i64, is_dir: m.is_dir(), created: secs(m.created()), accessed: secs(m.accessed()), modified: secs(m.modified()) }),
            Err(e) => *result = err(&e),
        },
        FileOp::List { path } => match fs::read_dir(path!(path)) {
            Ok(rd) => *entries = rd.flatten().map(|e| (e.file_name().to_string_lossy().into_owned(), e.path().is_dir())).collect(),
            Err(e) => *result = err(&e),
        },
    }
    reply
}
