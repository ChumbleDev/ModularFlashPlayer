//! Wire protocol between the broker (player) and the sandboxed worker.
//!
//! The worker has no file or network access; everything it needs is requested
//! through this protocol and mediated by the broker.

use serde::{Deserialize, Serialize};
use std::io::{self, Read, Write};

/// Max frame size the shared-memory framebuffer can hold.
pub const MAX_W: u32 = 4096;
pub const MAX_H: u32 = 2304;
pub const SHM_SIZE: usize = (MAX_W * MAX_H * 4) as usize;

#[derive(Serialize, Deserialize, Debug, Clone)]
pub enum HostToWorker {
    Start {
        plugin_path: String,
        swf_url: String,
        width: u32,
        height: u32,
        params: Vec<(String, String)>,
    },
    Resize { width: u32, height: u32 },
    /// Fullscreen state of the window plus the screen size (sent before the matching Resize).
    Fullscreen { on: bool, screen_w: u32, screen_h: u32 },
    Mouse { kind: MouseKind, x: i32, y: i32, button: u8, modifiers: u32 },
    Wheel { dx: f32, dy: f32, x: i32, y: i32, modifiers: u32 },
    Key { down: bool, vk: u32, modifiers: u32 },
    Char { text: String, modifiers: u32 },
    Focus(bool),
    /// First message of a URL response.
    UrlResponse { id: u32, status: i32, final_url: String, headers: String, total: i64 },
    UrlData { id: u32, data: Vec<u8> },
    /// `error` is 0 on clean EOF, otherwise a PP_Error code.
    UrlEnd { id: u32, error: i32 },
    /// Answer to a `WorkerToHost::File` request.
    FileReply { id: u32, result: i32, handle: u64, info: Option<FileInfo>, entries: Vec<(String, bool)> },
    Shutdown,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub enum FileOp {
    /// `flags`: PP_FileOpenFlags (1 read, 2 write, 4 create, 8 truncate, 16 exclusive).
    Open { path: String, flags: i32 },
    Rename { from: String, to: String },
    Delete { path: String, recursive: bool },
    CreateDir { path: String },
    Query { path: String },
    List { path: String },
    CreateTemp,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, Default)]
pub struct FileInfo { pub size: i64, pub is_dir: bool, pub created: f64, pub accessed: f64, pub modified: f64 }

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseKind { Down, Up, Move, Enter, Leave }

#[derive(Serialize, Deserialize, Debug, Clone)]
pub enum WorkerToHost {
    Log(String),
    Ready,
    /// A new frame is in the shared buffer (BGRA premultiplied, stride = w*4).
    Frame { width: u32, height: u32 },
    UrlRequest { id: u32, method: String, url: String, headers: String, body: Vec<u8> },
    UrlClose { id: u32 },
    /// Persistent-storage request; paths are relative to the broker's private data dir.
    File { id: u32, op: FileOp },
    /// PP_CursorType_Dev value requested by the plugin.
    Cursor(i32),
    /// Plugin asks to enter/leave fullscreen.
    SetFullscreen(bool),
    /// Interleaved stereo s16le audio from the plugin.
    Audio { rate: u32, data: Vec<u8> },
    Exited(i32),
}

pub fn write_msg<T: Serialize, W: Write>(w: &mut W, msg: &T) -> io::Result<()> {
    let buf = bincode::serialize(msg).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    w.write_all(&(buf.len() as u32).to_le_bytes())?;
    w.write_all(&buf)?;
    w.flush()
}

/// Reads one message. The length is capped: the peer may be hostile.
pub fn read_msg<T: for<'a> Deserialize<'a>, R: Read>(r: &mut R) -> io::Result<T> {
    let mut len = [0u8; 4];
    r.read_exact(&mut len)?;
    let len = u32::from_le_bytes(len) as usize;
    if len > 64 * 1024 * 1024 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "message too large"));
    }
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf)?;
    bincode::deserialize(&buf).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}
