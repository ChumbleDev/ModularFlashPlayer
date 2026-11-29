use crate::host::*;
use mfp_common::*;
use std::ffi::{c_char, c_void, CStr};
use std::sync::mpsc::Receiver;

type GetInterface = unsafe extern "C" fn(*const c_char) -> *const c_void;

unsafe extern "C" fn get_browser_interface(name: *const c_char) -> *const c_void {
    let n = CStr::from_ptr(name).to_string_lossy();
    log(format!("plugin requested interface: {n}"));
    std::ptr::null()
}

pub fn run_plugin(path: &str, _swf: &str, _w: u32, _h: u32, _params: Vec<(String, String)>, _rx: Receiver<Event>) -> i32 {
    let lib = match load_library(path) {
        Ok(l) => l,
        Err(e) => {
            log(format!("LoadLibrary({path}) failed: {e}"));
            return 10;
        }
    };
    log("plugin loaded");
    let Some(init) = symbol(lib, "PPP_InitializeModule") else { log("no PPP_InitializeModule"); return 11 };
    let Some(getif) = symbol(lib, "PPP_GetInterface") else { log("no PPP_GetInterface"); return 12 };
    let init: unsafe extern "C" fn(i32, GetInterface) -> i32 = unsafe { std::mem::transmute(init) };
    let getif: unsafe extern "C" fn(*const c_char) -> *const c_void = unsafe { std::mem::transmute(getif) };
    let r = unsafe { init(1, get_browser_interface) };
    log(format!("PPP_InitializeModule -> {r}"));
    for n in [c"PPP_Instance;1.1", c"PPP_InputEvent;0.1", c"PPP_Messaging;1.0"] {
        let p = unsafe { getif(n.as_ptr()) };
        log(format!("PPP_GetInterface({}) = {:?}", n.to_string_lossy(), p));
    }
    send(WorkerToHost::Exited(0));
    0
}
