//! Plugin store: every imported pepflashplayer DLL lives in its own folder under
//! `%LOCALAPPDATA%\ModularFlashPlayer\Plugins\<version>\`. The folder is named after the
//! file version read from the DLL; a second copy of the same version becomes `<version>_2`,
//! then `_3`, and so on. `active.txt` holds the folder name of the plugin to launch by default.

use std::path::{Path, PathBuf};
use windows_sys::Win32::Storage::FileSystem::*;

#[derive(Clone)]
pub struct Entry {
    pub folder: String,
    pub dll: PathBuf,
}

pub fn root() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    base.join("ModularFlashPlayer").join("Plugins")
}

fn wide(p: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    p.as_os_str().encode_wide().chain(Some(0)).collect()
}

/// File version of a PE file ("34.0.0.376"), from its VERSIONINFO resource.
pub fn read_version(path: &Path) -> Option<String> {
    unsafe {
        let w = wide(path);
        let mut h = 0u32;
        let size = GetFileVersionInfoSizeW(w.as_ptr(), &mut h);
        if size == 0 { return None; }
        let mut buf = vec![0u8; size as usize];
        if GetFileVersionInfoW(w.as_ptr(), 0, size, buf.as_mut_ptr() as _) == 0 { return None; }
        let sub: Vec<u16> = "\\\0".encode_utf16().collect();
        let mut p: *mut core::ffi::c_void = std::ptr::null_mut();
        let mut len = 0u32;
        if VerQueryValueW(buf.as_ptr() as _, sub.as_ptr(), &mut p, &mut len) == 0 || p.is_null() || (len as usize) < std::mem::size_of::<VS_FIXEDFILEINFO>() {
            return None;
        }
        let f = &*(p as *const VS_FIXEDFILEINFO);
        if f.dwSignature != 0xFEEF04BD { return None; }
        Some(format!("{}.{}.{}.{}", f.dwFileVersionMS >> 16, f.dwFileVersionMS & 0xffff, f.dwFileVersionLS >> 16, f.dwFileVersionLS & 0xffff))
    }
}

fn dll_in(dir: &Path) -> Option<PathBuf> {
    std::fs::read_dir(dir).ok()?.flatten().map(|e| e.path()).find(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("dll")))
}

pub fn list() -> Vec<Entry> {
    let mut v: Vec<Entry> = std::fs::read_dir(root())
        .map(|rd| rd.flatten().filter(|d| d.path().is_dir()).filter_map(|d| Some(Entry { folder: d.file_name().to_string_lossy().into_owned(), dll: dll_in(&d.path())? })).collect())
        .unwrap_or_default();
    v.sort_by(|a, b| a.folder.cmp(&b.folder));
    v
}

pub fn active() -> Option<String> {
    let s = std::fs::read_to_string(root().join("active.txt")).ok()?;
    let s = s.trim();
    (!s.is_empty()).then(|| s.to_string())
}

pub fn set_active(folder: &str) -> std::io::Result<()> {
    std::fs::create_dir_all(root())?;
    std::fs::write(root().join("active.txt"), folder)
}

pub fn active_plugin() -> Option<PathBuf> {
    let a = active()?;
    list().into_iter().find(|e| e.folder == a).map(|e| e.dll)
}

/// Copies `src` into a fresh version-named folder. Returns the new entry.
pub fn add(src: &Path) -> Result<Entry, String> {
    let head = std::fs::read(src).map_err(|e| format!("cannot read file: {e}"))?;
    if head.len() < 1024 || &head[..2] != b"MZ" {
        return Err("not a Windows DLL".into());
    }
    drop(head);
    let version = read_version(src).unwrap_or_else(|| "unknown".into());
    let version: String = version.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '.').collect();
    let r = root();
    let mut folder = version.clone();
    let mut n = 2;
    while r.join(&folder).exists() {
        folder = format!("{version}_{n}");
        n += 1;
    }
    let dir = r.join(&folder);
    std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create folder: {e}"))?;
    let name = src.file_name().ok_or("bad file name")?;
    let dll = dir.join(name);
    if let Err(e) = std::fs::copy(src, &dll) {
        let _ = std::fs::remove_dir_all(&dir);
        return Err(format!("copy failed: {e}"));
    }
    Ok(Entry { folder, dll })
}

pub fn remove(folder: &str) -> Result<(), String> {
    if folder.is_empty() || folder.contains(['/', '\\', ':']) || folder.starts_with('.') {
        return Err("invalid folder".into());
    }
    std::fs::remove_dir_all(root().join(folder)).map_err(|e| e.to_string())?;
    if active().as_deref() == Some(folder) {
        let _ = std::fs::remove_file(root().join("active.txt"));
    }
    Ok(())
}
