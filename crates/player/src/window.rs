//! Minimal Win32 window: blits the worker's framebuffer and forwards input.

use crate::broker::{serve_url, Shared};
use mfp_common::*;
use std::cell::RefCell;
use std::path::PathBuf;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

static HWND_G: AtomicIsize = AtomicIsize::new(0);
const WM_WORKER: u32 = WM_APP + 1;

struct State {
    shared: Arc<Shared>,
    rx: Receiver<WorkerToHost>,
    base: Option<PathBuf>,
    frame: (u32, u32),
    code: i32,
}
thread_local! { static ST: RefCell<Option<State>> = RefCell::new(None); }

pub fn wake() {
    let h = HWND_G.load(Ordering::Relaxed);
    if h != 0 {
        unsafe { PostMessageW(h as HWND, WM_WORKER, 0, 0) };
    }
}

fn mods() -> u32 {
    unsafe {
        let mut m = 0;
        if GetKeyState(VK_SHIFT as i32) < 0 { m |= 1; }
        if GetKeyState(VK_CONTROL as i32) < 0 { m |= 2; }
        if GetKeyState(VK_MENU as i32) < 0 { m |= 4; }
        m
    }
}

pub fn run(shared: Arc<Shared>, rx: Receiver<WorkerToHost>, w: u32, h: u32, base: Option<PathBuf>) -> i32 {
    unsafe {
        let hi = GetModuleHandleW(null());
        let cls: Vec<u16> = "MFPWindow\0".encode_utf16().collect();
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wndproc),
            hInstance: hi,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            lpszClassName: cls.as_ptr(),
            ..std::mem::zeroed()
        };
        RegisterClassW(&wc);
        let mut r = RECT { left: 0, top: 0, right: w as i32, bottom: h as i32 };
        AdjustWindowRect(&mut r, WS_OVERLAPPEDWINDOW, 0);
        let title: Vec<u16> = "Modular Flash Player\0".encode_utf16().collect();
        ST.with(|s| *s.borrow_mut() = Some(State { shared, rx, base, frame: (0, 0), code: 0 }));
        let hwnd = CreateWindowExW(0, cls.as_ptr(), title.as_ptr(), WS_OVERLAPPEDWINDOW | WS_VISIBLE, CW_USEDEFAULT, CW_USEDEFAULT, r.right - r.left, r.bottom - r.top, null_mut(), null_mut(), hi, null());
        HWND_G.store(hwnd as isize, Ordering::Relaxed);
        wake();
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        ST.with(|s| s.borrow().as_ref().map_or(0, |s| s.code))
    }
}

fn drain(hwnd: HWND) {
    ST.with(|s| {
        let mut s = s.borrow_mut();
        let Some(st) = s.as_mut() else { return };
        while let Ok(m) = st.rx.try_recv() {
            match m {
                WorkerToHost::Log(l) => eprintln!("[worker] {l}"),
                WorkerToHost::Frame { width, height } => {
                    st.frame = (width, height);
                    unsafe { InvalidateRect(hwnd, null(), 0) };
                }
                WorkerToHost::UrlRequest { id, url, .. } => {
                    match serve_url(&st.base, &url) {
                        Ok(data) => {
                            st.shared.send(&HostToWorker::UrlResponse { id, status: 200, final_url: url, headers: String::new(), total: data.len() as i64 });
                            for c in data.chunks(256 * 1024) {
                                st.shared.send(&HostToWorker::UrlData { id, data: c.to_vec() });
                            }
                            st.shared.send(&HostToWorker::UrlEnd { id, error: 0 });
                        }
                        Err(e) => {
                            eprintln!("[broker] denied/failed URL {url} ({e})");
                            st.shared.send(&HostToWorker::UrlResponse { id, status: 404, final_url: url, headers: String::new(), total: 0 });
                            st.shared.send(&HostToWorker::UrlEnd { id, error: e });
                        }
                    }
                }
                WorkerToHost::Exited(c) => {
                    st.code = c;
                    unsafe { PostMessageW(hwnd, WM_CLOSE, 0, 0) };
                }
                _ => {}
            }
        }
    });
}

fn send(m: HostToWorker) {
    ST.with(|s| {
        if let Some(st) = s.borrow().as_ref() {
            st.shared.send(&m);
        }
    });
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let (x, y) = ((lp & 0xffff) as i16 as i32, ((lp >> 16) & 0xffff) as i16 as i32);
    match msg {
        WM_WORKER => { drain(hwnd); 0 }
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let dc = BeginPaint(hwnd, &mut ps);
            ST.with(|s| {
                if let Some(st) = s.borrow().as_ref() {
                    let (w, h) = st.frame;
                    if w > 0 && h > 0 {
                        let mut bi: BITMAPINFO = std::mem::zeroed();
                        bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
                        bi.bmiHeader.biWidth = w as i32;
                        bi.bmiHeader.biHeight = -(h as i32);
                        bi.bmiHeader.biPlanes = 1;
                        bi.bmiHeader.biBitCount = 32;
                        bi.bmiHeader.biCompression = BI_RGB;
                        SetDIBitsToDevice(dc, 0, 0, w, h, 0, 0, 0, h, st.shared.shm as _, &bi, DIB_RGB_COLORS);
                    }
                }
            });
            EndPaint(hwnd, &ps);
            0
        }
        WM_SIZE => {
            let (w, h) = ((lp & 0xffff) as u32, ((lp >> 16) & 0xffff) as u32);
            if w > 0 && h > 0 && w <= MAX_W && h <= MAX_H {
                send(HostToWorker::Resize { width: w, height: h });
            }
            0
        }
        WM_MOUSEMOVE => { send(HostToWorker::Mouse { kind: MouseKind::Move, x, y, button: 0, modifiers: mods() }); 0 }
        WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN => {
            SetCapture(hwnd);
            SetFocus(hwnd);
            let b = match msg { WM_LBUTTONDOWN => 0, WM_MBUTTONDOWN => 1, _ => 2 };
            send(HostToWorker::Mouse { kind: MouseKind::Down, x, y, button: b, modifiers: mods() });
            0
        }
        WM_LBUTTONUP | WM_RBUTTONUP | WM_MBUTTONUP => {
            ReleaseCapture();
            let b = match msg { WM_LBUTTONUP => 0, WM_MBUTTONUP => 1, _ => 2 };
            send(HostToWorker::Mouse { kind: MouseKind::Up, x, y, button: b, modifiers: mods() });
            0
        }
        WM_MOUSEWHEEL => {
            let d = ((wp >> 16) & 0xffff) as i16 as f32 / 120.0;
            let mut pt = windows_sys::Win32::Foundation::POINT { x, y };
            ScreenToClient(hwnd, &mut pt);
            send(HostToWorker::Wheel { dx: 0.0, dy: d, x: pt.x, y: pt.y, modifiers: mods() });
            0
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => { send(HostToWorker::Key { down: true, vk: wp as u32, modifiers: mods() }); DefWindowProcW(hwnd, msg, wp, lp) }
        WM_KEYUP | WM_SYSKEYUP => { send(HostToWorker::Key { down: false, vk: wp as u32, modifiers: mods() }); DefWindowProcW(hwnd, msg, wp, lp) }
        WM_CHAR => {
            if let Some(c) = char::from_u32(wp as u32) {
                if !c.is_control() || c == '\r' || c == '\t' {
                    send(HostToWorker::Char { text: c.to_string(), modifiers: mods() });
                }
            }
            0
        }
        WM_SETFOCUS => { send(HostToWorker::Focus(true)); 0 }
        WM_KILLFOCUS => { send(HostToWorker::Focus(false)); 0 }
        WM_ERASEBKGND => 1,
        WM_DESTROY => {
            send(HostToWorker::Shutdown);
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}
