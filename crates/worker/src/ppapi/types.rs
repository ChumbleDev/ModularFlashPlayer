//! C ABI types from the PPAPI headers.
#![allow(dead_code)]
use std::ffi::{c_char, c_void};

pub type PpInstance = i32;
pub type PpResource = i32;
pub type PpBool = i32;

pub const PP_OK: i32 = 0;
pub const PP_OK_COMPLETIONPENDING: i32 = -1;
pub const PP_ERROR_FAILED: i32 = -2;
pub const PP_ERROR_ABORTED: i32 = -3;
pub const PP_ERROR_BADARGUMENT: i32 = -4;
pub const PP_ERROR_BADRESOURCE: i32 = -5;
pub const PP_ERROR_NOINTERFACE: i32 = -6;
pub const PP_ERROR_NOACCESS: i32 = -7;
pub const PP_ERROR_INPROGRESS: i32 = -11;
pub const PP_ERROR_NOTSUPPORTED: i32 = -12;
pub const PP_ERROR_BLOCKS_MAIN_THREAD: i32 = -13;
pub const PP_ERROR_FILENOTFOUND: i32 = -100;

#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct PpPoint { pub x: i32, pub y: i32 }
#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct PpFloatPoint { pub x: f32, pub y: f32 }
#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct PpSize { pub w: i32, pub h: i32 }
#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct PpRect { pub x: i32, pub y: i32, pub w: i32, pub h: i32 }

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PpCompletionCallback {
    pub func: Option<unsafe extern "C" fn(*mut c_void, i32)>,
    pub user_data: *mut c_void,
    pub flags: i32,
}
unsafe impl Send for PpCompletionCallback {}

pub const VAR_UNDEFINED: i32 = 0;
pub const VAR_NULL: i32 = 1;
pub const VAR_BOOL: i32 = 2;
pub const VAR_INT32: i32 = 3;
pub const VAR_DOUBLE: i32 = 4;
pub const VAR_STRING: i32 = 5;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PpVar { pub ty: i32, pub pad: i32, pub value: i64 }
impl PpVar {
    pub const UNDEFINED: PpVar = PpVar { ty: 0, pad: 0, value: 0 };
    pub const NULL: PpVar = PpVar { ty: 1, pad: 0, value: 0 };
    pub fn bool(b: bool) -> PpVar { PpVar { ty: VAR_BOOL, pad: 0, value: b as i64 } }
    pub fn int(i: i32) -> PpVar { PpVar { ty: VAR_INT32, pad: 0, value: i as i64 } }
    pub fn double(d: f64) -> PpVar { PpVar { ty: VAR_DOUBLE, pad: 0, value: d.to_bits() as i64 } }
}

#[repr(C)]
pub struct PppInstance {
    pub did_create: unsafe extern "C" fn(PpInstance, u32, *const *const c_char, *const *const c_char) -> PpBool,
    pub did_destroy: unsafe extern "C" fn(PpInstance),
    pub did_change_view: unsafe extern "C" fn(PpInstance, PpResource),
    pub did_change_focus: unsafe extern "C" fn(PpInstance, PpBool),
    pub handle_document_load: unsafe extern "C" fn(PpInstance, PpResource) -> PpBool,
}

#[repr(C)]
pub struct PppInputEvent {
    pub handle_input_event: unsafe extern "C" fn(PpInstance, PpResource) -> PpBool,
}

#[repr(C)]
pub struct PpImageDataDesc { pub format: i32, pub size: PpSize, pub stride: i32 }
