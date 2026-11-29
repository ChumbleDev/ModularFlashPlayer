//! Process bootstrap: IPC plumbing, plugin loading, main loop.

use mfp_common::*;
use std::ffi::{c_void, CString};
use std::fs::File;
use std::os::windows::io::FromRawHandle;
use std::sync::{mpsc, Mutex, OnceLock};
use windows_sys::Win32::System::LibraryLoader::*;

pub static OUT: OnceLock<Mutex<File>> = OnceLock::new();
pub static SHM: OnceLock<usize> = OnceLock::new();

pub fn send(msg: WorkerToHost) {
    if let Some(o) = OUT.get() {
        if let Ok(mut f) = o.lock() {
            let _ = write_msg(&mut *f, &msg);
        }
    }
}

pub fn log(s: impl Into<String>) {
    send(WorkerToHost::Log(s.into()));
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn arg(name: &str) -> Option<usize> {
    let a: Vec<String> = std::env::args().collect();
    a.iter().position(|x| x == name).and_then(|i| a.get(i + 1)).and_then(|v| v.parse().ok())
}

pub enum Event {
    Msg(HostToWorker),
    Closed,
}

pub fn run() -> i32 {
    let (Some(hin), Some(hout), Some(hshm)) = (arg("--in"), arg("--out"), arg("--shm")) else {
        return 2;
    };
    let mut input = unsafe { File::from_raw_handle(hin as *mut c_void) };
    let out = unsafe { File::from_raw_handle(hout as *mut c_void) };
    let _ = OUT.set(Mutex::new(out));

    // Map the shared framebuffer.
    let view = unsafe {
        windows_sys::Win32::System::Memory::MapViewOfFile(
            hshm as *mut c_void,
            windows_sys::Win32::System::Memory::FILE_MAP_WRITE,
            0,
            0,
            SHM_SIZE,
        )
    };
    if view.Value.is_null() {
        log("MapViewOfFile failed");
        return 3;
    }
    let _ = SHM.set(view.Value as usize);

    std::panic::set_hook(Box::new(|info| log(format!("PANIC: {info}"))));
    unsafe { windows_sys::Win32::System::Diagnostics::Debug::AddVectoredExceptionHandler(1, Some(crash_handler)) };

    let (tx, rx) = mpsc::channel::<Event>();
    std::thread::spawn(move || loop {
        match read_msg::<HostToWorker, _>(&mut input) {
            Ok(m) => {
                if tx.send(Event::Msg(m)).is_err() {
                    break;
                }
            }
            Err(_) => {
                let _ = tx.send(Event::Closed);
                break;
            }
        }
    });

    let start = match rx.recv() {
        Ok(Event::Msg(m @ HostToWorker::Start { .. })) => m,
        _ => return 4,
    };
    let HostToWorker::Start { plugin_path, swf_url, width, height, params } = start else { return 4 };
    crate::ppapi::run_plugin(&plugin_path, &swf_url, width, height, params, rx)
}

pub fn load_library(path: &str) -> Result<*mut c_void, u32> {
    let w = wide(path);
    let h = unsafe { LoadLibraryExW(w.as_ptr(), std::ptr::null_mut(), LOAD_WITH_ALTERED_SEARCH_PATH) };
    if h.is_null() {
        Err(unsafe { windows_sys::Win32::Foundation::GetLastError() })
    } else {
        Ok(h)
    }
}

pub fn symbol(h: *mut c_void, name: &str) -> Option<*const c_void> {
    let c = CString::new(name).unwrap();
    unsafe { GetProcAddress(h, c.as_ptr() as *const u8).map(|f| f as *const c_void) }
}

/// Reports fatal exceptions to the broker before the process dies.
unsafe extern "system" fn crash_handler(info: *mut windows_sys::Win32::System::Diagnostics::Debug::EXCEPTION_POINTERS) -> i32 {
    let rec = &*(*info).ExceptionRecord;
    let code = rec.ExceptionCode as u32;
    // Ignore benign/first-chance codes (C++ exceptions, debug prints, etc.).
    let fatal = matches!(code, 0xC0000005 | 0xC000001D | 0xC0000094 | 0xC00000FD | 0xC0000409 | 0xC000008C | 0xC0000096 | 0xC0000025);
    if fatal {
        let addr = rec.ExceptionAddress as usize;
        let mut hm = std::ptr::null_mut();
        let mut name = String::from("?");
        let mut base = 0usize;
        if GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, addr as *const u16, &mut hm) != 0 {
            let mut buf = [0u16; 260];
            let n = GetModuleFileNameW(hm, buf.as_mut_ptr(), 260) as usize;
            name = String::from_utf16_lossy(&buf[..n]);
            base = hm as usize;
        }
        let extra = if rec.NumberParameters >= 2 { format!(" info=[{:#x},{:#x}]", rec.ExceptionInformation[0], rec.ExceptionInformation[1]) } else { String::new() };
        log(format!("FATAL exception {code:#010x} at {addr:#x} ({name}+{:#x}){extra}", addr.wrapping_sub(base)));
    }
    0 // EXCEPTION_CONTINUE_SEARCH
}
