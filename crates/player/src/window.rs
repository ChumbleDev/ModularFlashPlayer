//! Minimal Win32 window: blits the worker's framebuffer and forwards input.

use crate::broker::Shared;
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
static MENU: AtomicIsize = AtomicIsize::new(0);
/// Set when the user changed the active plugin and chose to restart; main relaunches after exit.
pub static RESTART: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
const ID_MANAGE_PLUGINS: usize = 100;
const WM_WORKER: u32 = WM_APP + 1;

struct State {
    shared: Arc<Shared>,
    rx: Receiver<WorkerToHost>,
    base: Option<PathBuf>,
    frame: (u32, u32),
    code: i32,
    audio: crate::audio::Player,
    cursor: HCURSOR,
    fs: Option<(WINDOW_STYLE, RECT)>,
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
        AdjustWindowRect(&mut r, WS_OVERLAPPEDWINDOW, 1);
        let bar = CreateMenu();
        let settings = CreatePopupMenu();
        AppendMenuW(settings, MF_STRING, ID_MANAGE_PLUGINS, "Manage Plugins...\0".encode_utf16().collect::<Vec<u16>>().as_ptr());
        AppendMenuW(bar, MF_POPUP, settings as usize, "Settings\0".encode_utf16().collect::<Vec<u16>>().as_ptr());
        MENU.store(bar as isize, Ordering::Relaxed);
        let title: Vec<u16> = "Modular Flash Player\0".encode_utf16().collect();
        ST.with(|s| *s.borrow_mut() = Some(State { shared, rx, base, frame: (0, 0), code: 0, audio: crate::audio::Player::new(), cursor: LoadCursorW(null_mut(), IDC_ARROW), fs: None }));
        let hwnd = CreateWindowExW(0, cls.as_ptr(), title.as_ptr(), WS_OVERLAPPEDWINDOW | WS_VISIBLE, CW_USEDEFAULT, CW_USEDEFAULT, r.right - r.left, r.bottom - r.top, null_mut(), bar, hi, null());
        HWND_G.store(hwnd as isize, Ordering::Relaxed);
        send(HostToWorker::Fullscreen { on: false, screen_w: (GetSystemMetrics(SM_CXSCREEN) as u32).min(MAX_W), screen_h: (GetSystemMetrics(SM_CYSCREEN) as u32).min(MAX_H) });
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
                WorkerToHost::UrlRequest { id, method, url, headers, body } => crate::broker::handle_url_request(&st.shared, &st.base, id, method, url, headers, body),
                WorkerToHost::File { id, op } => crate::broker::handle_file_request(&st.shared, id, op),
                WorkerToHost::Audio { rate, data } => st.audio.play(rate, &data),
                WorkerToHost::Cursor(t) => unsafe {
                    st.cursor = cursor_for(t);
                    SetCursor(st.cursor);
                },
                WorkerToHost::SetFullscreen(on) => FS_REQ.with(|r| r.set(Some(on))),
                WorkerToHost::Exited(c) => {
                    st.code = c;
                    unsafe { PostMessageW(hwnd, WM_CLOSE, 0, 0) };
                }
                _ => {}
            }
        }
    });
}

fn cursor_for(t: i32) -> HCURSOR {
    // PP_CursorType_Dev -> system cursor. Custom (-1) and unknown values use the arrow.
    let id = match t {
        1 => IDC_CROSS,
        2 => IDC_HAND,
        3 => IDC_IBEAM,
        4 | 34 => IDC_WAIT,
        5 => IDC_HELP,
        6 | 13 | 15 | 18 => IDC_SIZEWE,
        7 | 10 | 14 | 19 => IDC_SIZENS,
        8 | 12 | 16 => IDC_SIZENESW,
        9 | 11 | 17 => IDC_SIZENWSE,
        20..=29 => IDC_SIZEALL,
        35 | 38 => IDC_NO,
        37 => return null_mut(),
        41 | 42 => IDC_HAND,
        _ => IDC_ARROW,
    };
    unsafe { LoadCursorW(null_mut(), id) }
}

thread_local! { static FS_REQ: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) }; }

/// Runs outside any ST borrow: SetWindowPos re-enters wndproc (WM_SIZE -> send()).
fn apply_fullscreen(hwnd: HWND, on: bool) {
    unsafe {
        let cur = ST.with(|s| s.borrow().as_ref().and_then(|s| s.fs));
        if on == cur.is_some() { return; }
        if on {
            let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
            let mut rc: RECT = std::mem::zeroed();
            GetWindowRect(hwnd, &mut rc);
            let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
            let mut mi: MONITORINFO = std::mem::zeroed();
            mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
            GetMonitorInfoW(mon, &mut mi);
            let r = mi.rcMonitor;
            let (sw, sh) = (((r.right - r.left) as u32).min(MAX_W), ((r.bottom - r.top) as u32).min(MAX_H));
            ST.with(|s| if let Some(st) = s.borrow_mut().as_mut() { st.fs = Some((style, rc)); });
            send(HostToWorker::Fullscreen { on: true, screen_w: sw, screen_h: sh });
            SetMenu(hwnd, null_mut());
            SetWindowLongW(hwnd, GWL_STYLE, (style & !WS_OVERLAPPEDWINDOW) as i32);
            SetWindowPos(hwnd, HWND_TOP, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_FRAMECHANGED | SWP_NOOWNERZORDER);
        } else if let Some((style, rc)) = cur {
            ST.with(|s| if let Some(st) = s.borrow_mut().as_mut() { st.fs = None; });
            let (sw, sh) = (GetSystemMetrics(SM_CXSCREEN) as u32, GetSystemMetrics(SM_CYSCREEN) as u32);
            send(HostToWorker::Fullscreen { on: false, screen_w: sw.min(MAX_W), screen_h: sh.min(MAX_H) });
            SetMenu(hwnd, MENU.load(Ordering::Relaxed) as _);
            SetWindowLongW(hwnd, GWL_STYLE, style as i32);
            SetWindowPos(hwnd, null_mut(), rc.left, rc.top, rc.right - rc.left, rc.bottom - rc.top, SWP_FRAMECHANGED | SWP_NOZORDER | SWP_NOOWNERZORDER);
        }
    }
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
        WM_WORKER => {
            drain(hwnd);
            if let Some(on) = FS_REQ.with(|r| r.take()) { apply_fullscreen(hwnd, on); }
            0
        }
        WM_COMMAND if (wp & 0xffff) == ID_MANAGE_PLUGINS => {
            if crate::plugins_ui::manage(hwnd) {
                let q = "The plugin list changed. Restart the player now to use the active plugin?\0".encode_utf16().collect::<Vec<u16>>();
                let t = "Plugins\0".encode_utf16().collect::<Vec<u16>>();
                if MessageBoxW(hwnd, q.as_ptr(), t.as_ptr(), MB_YESNO | MB_ICONQUESTION) == IDYES {
                    RESTART.store(true, Ordering::Relaxed);
                    PostMessageW(hwnd, WM_CLOSE, 0, 0);
                }
            }
            SetFocus(hwnd);
            0
        }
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
            if w > 0 && h > 0 {
                send(HostToWorker::Resize { width: w.min(MAX_W), height: h.min(MAX_H) });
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
        WM_SETCURSOR if (lp & 0xffff) as u32 == HTCLIENT => {
            ST.with(|s| if let Some(st) = s.borrow().as_ref() { SetCursor(st.cursor); });
            1
        }
        WM_KEYDOWN if wp as u32 == VK_ESCAPE as u32 && ST.with(|s| s.borrow().as_ref().is_some_and(|s| s.fs.is_some())) => {
            apply_fullscreen(hwnd, false);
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
