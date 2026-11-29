//! PPB_Flash_File_ModuleLocal;3 — persistent storage, brokered.
//! The worker has no file access: each call is an RPC to the broker, which
//! opens the file inside its private data dir and duplicates the handle here.
#![allow(non_snake_case)]

use super::types::*;
use super::*;
use std::collections::HashMap;
use std::ffi::{c_char, c_void};
use std::sync::mpsc::{channel, Sender};

type Reply = (i32, u64, Option<FileInfo>, Vec<(String, bool)>);
static PENDING: Mutex<Option<HashMap<u32, Sender<Reply>>>> = Mutex::new(None);
static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);

/// Called from the IPC forwarding thread (never the plugin thread that is waiting).
pub fn deliver(id: u32, r: Reply) {
    if let Some(tx) = PENDING.lock().unwrap().as_mut().and_then(|m| m.remove(&id)) {
        let _ = tx.send(r);
    }
}

fn rpc(op: FileOp) -> Reply {
    let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let (tx, rx) = channel();
    PENDING.lock().unwrap().get_or_insert_with(HashMap::new).insert(id, tx);
    send(WorkerToHost::File { id, op });
    match rx.recv_timeout(Duration::from_secs(30)) {
        Ok(r) => r,
        Err(_) => (PP_ERROR_FAILED, 0, None, vec![]),
    }
}

#[repr(C)]
pub struct PpFileInfo { size: i64, ty: i32, system_type: i32, created: f64, accessed: f64, modified: f64 }
#[repr(C)]
pub struct DirEntry { name: *const c_char, is_dir: PpBool }
#[repr(C)]
pub struct DirContents { count: i32, entries: *mut DirEntry }

#[repr(C)]
pub struct ModuleLocalI {
    create_adapter: unsafe extern "C" fn(PpInstance) -> PpBool,
    clear_adapter: unsafe extern "C" fn(PpInstance),
    open: unsafe extern "C" fn(PpInstance, *const c_char, i32, *mut isize) -> i32,
    rename: unsafe extern "C" fn(PpInstance, *const c_char, *const c_char) -> i32,
    delete: unsafe extern "C" fn(PpInstance, *const c_char, PpBool) -> i32,
    create_dir: unsafe extern "C" fn(PpInstance, *const c_char) -> i32,
    query: unsafe extern "C" fn(PpInstance, *const c_char, *mut PpFileInfo) -> i32,
    get_dir: unsafe extern "C" fn(PpInstance, *const c_char, *mut *mut DirContents) -> i32,
    free_dir: unsafe extern "C" fn(PpInstance, *mut DirContents),
    create_temp: unsafe extern "C" fn(PpInstance, *mut isize) -> i32,
}

unsafe extern "C" fn adapter(_i: PpInstance) -> PpBool { tr("fl_adapter"); 1 }
unsafe extern "C" fn clear(_i: PpInstance) { tr("fl_clear"); }
unsafe extern "C" fn open(_i: PpInstance, p: *const c_char, flags: i32, out: *mut isize) -> i32 {
    tr("fl_open");
    let (r, h, ..) = rpc(FileOp::Open { path: cstr(p), flags });
    if r == 0 { *out = h as isize; } else { *out = -1; }
    r
}
unsafe extern "C" fn rename(_i: PpInstance, a: *const c_char, b: *const c_char) -> i32 { tr("fl_rename"); rpc(FileOp::Rename { from: cstr(a), to: cstr(b) }).0 }
unsafe extern "C" fn delete(_i: PpInstance, p: *const c_char, rec: PpBool) -> i32 { tr("fl_delete"); rpc(FileOp::Delete { path: cstr(p), recursive: rec != 0 }).0 }
unsafe extern "C" fn mkdir(_i: PpInstance, p: *const c_char) -> i32 { tr("fl_mkdir"); rpc(FileOp::CreateDir { path: cstr(p) }).0 }
unsafe extern "C" fn query(_i: PpInstance, p: *const c_char, out: *mut PpFileInfo) -> i32 {
    tr("fl_query");
    let (r, _, info, _) = rpc(FileOp::Query { path: cstr(p) });
    if let (0, Some(i)) = (r, info) {
        *out = PpFileInfo { size: i.size, ty: i.is_dir as i32, system_type: 1, created: i.created, accessed: i.accessed, modified: i.modified };
        return 0;
    }
    if r == 0 { PP_ERROR_FAILED } else { r }
}
unsafe extern "C" fn get_dir(_i: PpInstance, p: *const c_char, out: *mut *mut DirContents) -> i32 {
    tr("fl_getdir");
    let (r, _, _, entries) = rpc(FileOp::List { path: cstr(p) });
    if r != 0 { return r; }
    let v: Vec<DirEntry> = entries.iter().filter_map(|(n, d)| std::ffi::CString::new(n.as_str()).ok().map(|c| DirEntry { name: c.into_raw(), is_dir: *d as i32 })).collect();
    let mut v = v.into_boxed_slice();
    let dc = Box::new(DirContents { count: v.len() as i32, entries: v.as_mut_ptr() });
    std::mem::forget(v);
    *out = Box::into_raw(dc);
    0
}
unsafe extern "C" fn free_dir(_i: PpInstance, dc: *mut DirContents) {
    tr("fl_freedir");
    if dc.is_null() { return; }
    let dc = Box::from_raw(dc);
    let v = Vec::from_raw_parts(dc.entries, dc.count as usize, dc.count as usize);
    for e in v { drop(std::ffi::CString::from_raw(e.name as *mut c_char)); }
}
unsafe extern "C" fn temp(_i: PpInstance, out: *mut isize) -> i32 {
    tr("fl_temp");
    let (r, h, ..) = rpc(FileOp::CreateTemp);
    if r == 0 { *out = h as isize; } else { *out = -1; }
    r
}

pub static MODULE_LOCAL: ModuleLocalI = ModuleLocalI { create_adapter: adapter, clear_adapter: clear, open, rename, delete, create_dir: mkdir, query, get_dir, free_dir, create_temp: temp };
pub fn table() -> *const c_void { &MODULE_LOCAL as *const _ as _ }

/// Exercises the storage path end to end (MFP_SELFTEST).
pub fn selftest() {
    use std::io::{Read, Write};
    use std::os::windows::io::FromRawHandle;
    unsafe {
        let i = 1;
        let mut h: isize = -1;
        let r = open(i, c"selftest/a.txt".as_ptr(), 1 | 2 | 4 | 8, &mut h);
        log(format!("[selftest] storage open rw: result={r} handle_valid={}", h > 0));
        if r == 0 {
            let mut f = std::fs::File::from_raw_handle(h as *mut c_void);
            let w = f.write_all(b"persisted").is_ok();
            use std::io::Seek;
            let _ = f.seek(std::io::SeekFrom::Start(0));
            let mut b = String::new();
            let _ = f.read_to_string(&mut b);
            log(format!("[selftest] storage write+readback via duplicated handle: {w} {b:?}"));
        }
        log(format!("[selftest] storage escape '../x': {}", open(i, c"../x".as_ptr(), 7, &mut h)));
        log(format!("[selftest] storage escape 'C:/x': {}", open(i, c"C:/x".as_ptr(), 7, &mut h)));
        log(format!("[selftest] storage rename: {}", rename(i, c"selftest/a.txt".as_ptr(), c"selftest/b.txt".as_ptr())));
        let mut info = std::mem::zeroed::<PpFileInfo>();
        let q = query(i, c"selftest/b.txt".as_ptr(), &mut info);
        log(format!("[selftest] storage query: {q} size={}", info.size));
        let mut dc: *mut DirContents = std::ptr::null_mut();
        let l = get_dir(i, c"selftest".as_ptr(), &mut dc);
        log(format!("[selftest] storage list: {l} count={}", if l == 0 { (*dc).count } else { -1 }));
        if l == 0 { free_dir(i, dc); }
        log(format!("[selftest] storage delete: {}", delete(i, c"selftest".as_ptr(), 1)));
    }
}
