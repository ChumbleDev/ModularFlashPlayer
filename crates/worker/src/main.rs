#![windows_subsystem = "windows"]
//! Sandboxed worker: hosts pepflashplayer.dll and speaks PPAPI to it.
//! Runs inside an AppContainer with no file/network access; all I/O is brokered.

mod host;
mod ppapi;

fn main() {
    std::process::exit(host::run());
}
