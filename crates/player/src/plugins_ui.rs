//! "Manage Plugins" dialog: list, add, remove and choose the active pepflashplayer DLL.

use crate::plugins;
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::Dialogs::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const ID_LIST: isize = 10;
const ID_ADD: isize = 1;
const ID_SET: isize = 2;
const ID_REMOVE: isize = 3;
const ID_CLOSE: isize = 4;

struct Dlg {
    list: HWND,
    info: HWND,
    entries: Vec<plugins::Entry>,
}
thread_local! {
    static DLG: RefCell<Option<Dlg>> = const { RefCell::new(None) };
    static DONE: Cell<bool> = const { Cell::new(false) };
    static CHANGED: Cell<bool> = const { Cell::new(false) };
}

fn w(s: &str) -> Vec<u16> { s.encode_utf16().chain(Some(0)).collect() }

fn msgbox(owner: HWND, text: &str, flags: u32) -> i32 {
    unsafe { MessageBoxW(owner, w(text).as_ptr(), w("Plugins").as_ptr(), flags) }
}

unsafe fn child(parent: HWND, class: &str, text: &str, style: u32, id: isize, x: i32, y: i32, wd: i32, h: i32) -> HWND {
    let hi = GetModuleHandleW(null());
    let c = CreateWindowExW(if class == "LISTBOX" { WS_EX_CLIENTEDGE } else { 0 }, w(class).as_ptr(), w(text).as_ptr(), WS_CHILD | WS_VISIBLE | style, x, y, wd, h, parent, id as _, hi, null());
    SendMessageW(c, WM_SETFONT, GetStockObject(DEFAULT_GUI_FONT) as usize, 1);
    c
}

fn refresh() {
    DLG.with(|d| {
        let mut d = d.borrow_mut();
        let Some(d) = d.as_mut() else { return };
        d.entries = plugins::list();
        let act = plugins::active();
        unsafe {
            SendMessageW(d.list, LB_RESETCONTENT, 0, 0);
            for e in &d.entries {
                let label = if act.as_deref() == Some(&e.folder) { format!("{}   (active)", e.folder) } else { e.folder.clone() };
                SendMessageW(d.list, LB_ADDSTRING, 0, w(&label).as_ptr() as LPARAM);
            }
            let t = if d.entries.is_empty() { "No plugins imported yet. Click Add... to import a pepflashplayer DLL.".to_string() } else { "The active plugin is used the next time the player starts.".to_string() };
            SetWindowTextW(d.info, w(&t).as_ptr());
        }
    });
}

fn selected() -> Option<plugins::Entry> {
    DLG.with(|d| {
        let d = d.borrow();
        let d = d.as_ref()?;
        let i = unsafe { SendMessageW(d.list, LB_GETCURSEL, 0, 0) };
        if i < 0 { None } else { d.entries.get(i as usize).cloned() }
    })
}

fn pick_file(owner: HWND) -> Option<PathBuf> {
    unsafe {
        let mut buf = [0u16; 1024];
        let filter: Vec<u16> = "Flash plugin (*.dll)\0*.dll\0All files\0*.*\0\0".encode_utf16().collect();
        let title = w("Add pepflashplayer DLL");
        let mut ofn: OPENFILENAMEW = std::mem::zeroed();
        ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
        ofn.hwndOwner = owner;
        ofn.lpstrFilter = filter.as_ptr();
        ofn.lpstrFile = buf.as_mut_ptr();
        ofn.nMaxFile = buf.len() as u32;
        ofn.lpstrTitle = title.as_ptr();
        ofn.Flags = OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_EXPLORER | OFN_NOCHANGEDIR;
        if GetOpenFileNameW(&mut ofn) == 0 { return None; }
        let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(PathBuf::from(String::from_utf16_lossy(&buf[..n])))
    }
}

unsafe extern "system" fn dlgproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_COMMAND => {
            let id = (wp & 0xffff) as isize;
            match id {
                ID_ADD => {
                    if let Some(p) = pick_file(hwnd) {
                        match plugins::add(&p) {
                            Ok(e) => {
                                if plugins::active_plugin().is_none() {
                                    let _ = plugins::set_active(&e.folder);
                                    CHANGED.with(|c| c.set(true));
                                }
                                refresh();
                                msgbox(hwnd, &format!("Saved as \"{}\".", e.folder), MB_OK | MB_ICONINFORMATION);
                            }
                            Err(e) => { msgbox(hwnd, &format!("Could not add plugin: {e}"), MB_OK | MB_ICONERROR); }
                        }
                    }
                }
                ID_SET => match selected() {
                    Some(e) => {
                        if plugins::set_active(&e.folder).is_ok() { CHANGED.with(|c| c.set(true)); }
                        refresh();
                    }
                    None => { msgbox(hwnd, "Select a plugin first.", MB_OK | MB_ICONINFORMATION); }
                },
                ID_REMOVE => match selected() {
                    Some(e) => {
                        if msgbox(hwnd, &format!("Delete plugin \"{}\" and its folder?", e.folder), MB_YESNO | MB_ICONQUESTION) == IDYES {
                            if let Err(err) = plugins::remove(&e.folder) { msgbox(hwnd, &format!("Could not remove: {err}"), MB_OK | MB_ICONERROR); }
                            CHANGED.with(|c| c.set(true));
                            refresh();
                        }
                    }
                    None => { msgbox(hwnd, "Select a plugin first.", MB_OK | MB_ICONINFORMATION); }
                },
                ID_CLOSE => DONE.with(|d| d.set(true)),
                _ => {}
            }
            0
        }
        WM_CLOSE => { DONE.with(|d| d.set(true)); 0 }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

/// Shows the dialog modally. Returns true if the plugin set or the active choice changed.
pub fn manage(owner: HWND) -> bool {
    unsafe {
        let hi = GetModuleHandleW(null());
        let cls = w("MFPPlugins");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(dlgproc),
            hInstance: hi,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: (COLOR_BTNFACE + 1) as HBRUSH,
            lpszClassName: cls.as_ptr(),
            ..std::mem::zeroed()
        };
        RegisterClassW(&wc);
        DONE.with(|d| d.set(false));
        CHANGED.with(|c| c.set(false));
        let style = WS_CAPTION | WS_SYSMENU | WS_POPUP;
        let mut r = RECT { left: 0, top: 0, right: 470, bottom: 290 };
        AdjustWindowRect(&mut r, style, 0);
        let dlg = CreateWindowExW(WS_EX_DLGMODALFRAME | WS_EX_CONTROLPARENT, cls.as_ptr(), w("Manage Plugins").as_ptr(), style | WS_VISIBLE, CW_USEDEFAULT, CW_USEDEFAULT, r.right - r.left, r.bottom - r.top, owner, null_mut(), hi, null());
        if dlg.is_null() { return false; }
        let list = child(dlg, "LISTBOX", "", (WS_VSCROLL | WS_TABSTOP) as u32 | LBS_NOTIFY as u32, ID_LIST, 10, 10, 350, 240);
        let tab = WS_TABSTOP as u32;
        child(dlg, "BUTTON", "Add...", tab | BS_PUSHBUTTON as u32, ID_ADD, 370, 10, 90, 28);
        child(dlg, "BUTTON", "Set active", tab | BS_PUSHBUTTON as u32, ID_SET, 370, 46, 90, 28);
        child(dlg, "BUTTON", "Remove", tab | BS_PUSHBUTTON as u32, ID_REMOVE, 370, 82, 90, 28);
        child(dlg, "BUTTON", "Close", tab | BS_DEFPUSHBUTTON as u32, ID_CLOSE, 370, 222, 90, 28);
        let info = child(dlg, "STATIC", "", 0u32, 0, 10, 258, 450, 24);
        DLG.with(|d| *d.borrow_mut() = Some(Dlg { list, info, entries: vec![] }));
        refresh();
        if !owner.is_null() { EnableWindow(owner, 0); }
        let mut msg: MSG = std::mem::zeroed();
        while !DONE.with(|d| d.get()) && GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            if IsDialogMessageW(dlg, &msg) == 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        if !owner.is_null() { EnableWindow(owner, 1); }
        DestroyWindow(dlg);
        DLG.with(|d| *d.borrow_mut() = None);
        CHANGED.with(|c| c.get())
    }
}
