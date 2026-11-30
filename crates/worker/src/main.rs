#![windows_subsystem = "windows"]
//! Sandboxed worker: hosts pepflashplayer.dll and speaks PPAPI to it.
//! Runs inside an AppContainer with no file/network access; all I/O is brokered.

mod host;
mod ppapi;

#[link(name = "winmm")]
extern "system" { fn timeBeginPeriod(ms: u32) -> u32; }

fn main() {
    unsafe { timeBeginPeriod(1) }; // 1 ms sleeps/timers instead of the 15.6 ms default
    std::process::exit(host::run());
}
