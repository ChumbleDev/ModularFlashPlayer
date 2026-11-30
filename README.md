# Modular Flash Player

A standalone Flash Player written in Rust (no Electron, no CEF). It loads any
PPAPI Flash plugin (`pepflashplayer*.dll`) and runs the plugin in a sandboxed
worker process; the player process acts as a small "browser" that owns the
window, network and files.

```
 modular-flash-player.exe (broker)          mfp-worker.exe (sandboxed)
 ├ window, input, GDI blit      <─ shared ─  ├ PPAPI host (PPB_* interfaces)
 ├ URL/file policy + fetching   ── pipes ──> └ pepflashplayer.dll
 └ spawns worker in sandbox
```

## Sandbox

The worker is launched by `crates/player/src/sandbox.rs` with:

* **AppContainer** with no capabilities: no network, no access to user files,
  registry or other processes. Only the worker exe and the plugin DLL get a
  read/execute ACE for the container SID.
* **Job object**: kill-on-close, one process only (no child processes), UI
  restrictions (clipboard, desktop, handles, display settings, ...), memory cap.
* **Process mitigations**: child-process creation blocked, strict handle checks,
  heap-termination-on-corruption, high-entropy ASLR, no remote/low-label images.
* **Handle whitelist**: the worker inherits only its two pipes and framebuffer.
* **Brokered I/O**: every URL the plugin wants goes to the broker, which applies
  policy (currently `file://` only below the SWF's own folder). The clipboard,
  navigation, microphone/camera, sockets and file dialogs are denied.

`--win32k-lockdown` additionally blocks win32k syscalls, but current Flash DLLs
fail to load with it, so it is opt-in. See *Status*.

## Build & run

```powershell
cargo build --release
.\target\release\modular-flash-player.exe path\to\movie.swf
.\target\release\modular-flash-player.exe --plugin resources\extensions\adobeflash\pepflashplayer64.dll movie.swf
```

Plugins are managed from **Settings > Manage Plugins...** in the player window (list, Add..., Set active,
Remove). Each imported DLL is copied to `%LOCALAPPDATA%\ModularFlashPlayer\Plugins\<version>\`, named after
the file version in the DLL; a second copy of the same version goes to `<version>_2`, then `_3`, ... The active
plugin is used on the next start (the dialog offers to restart). Plugin choice order: `--plugin`, the active
plugin, then the first DLL under `resources/extensions/*/`. With nothing installed the dialog opens on startup.
Scriptable: `--add-plugin <dll>` and `--list-plugins`.
Plugin binaries are not committed (`resources/` is git-ignored).

Network policy: `http(s)://` is fetched by the broker, which refuses loopback, LAN
and link-local addresses unless `--allow-private-network` is given (checked at DNS
resolution time, so redirects/rebinding cannot bypass it).

Verify the sandbox yourself: `MFP_SELFTEST=<some user file> modular-flash-player --probe x.swf`
makes the worker try to read that file, write to the profile and `C:\Windows`, open a
socket and spawn a process, and reports what was blocked.

`resources/swfs/test.swf` (a compressed SWF6 "UltraSounds" vector animation) renders and
animates on both plugins with no crashes. Visual check: `MFP_PROBE_FRAMES=40 MFP_DUMP_BMP=f.bmp
modular-flash-player --probe x.swf`, then `python tools/bmp2png.py f.bmp f.png`.

Debugging: `--probe` runs headless and exits after the first non-blank frame
(`MFP_DUMP_BMP=out.bmp` saves it); `MFP_TRACE=1` logs every PPB call.

## Status

Working: sandbox launch, plugin load/init with both Adobe Flash and CleanFlash,
URLLoader via the broker, Graphics2D rendering to the window, input events.

Persistent storage (`PPB_Flash_File_ModuleLocal;3`, used for Flash shared objects) is
brokered: the worker sends a *relative* path, the broker confines it to
`%LOCALAPPDATA%\ModularFlashPlayer\FlashData` (rejecting `..`, drive letters, device
names), enforces a 256 MB quota, opens the file itself and duplicates the handle into the
worker. Verified with `samples/shared_object.swf` (hand-assembled ActionScript 2 that saves a
SharedObject): `tools/test_persistence.ps1` runs it twice per plugin and checks run 1 is red,
run 2 green. Passes on both Adobe Flash and CleanFlash.

Audio is shipped over the pipe and played by the broker via waveOut (written, but only
smoke-tested without a sound-producing SWF).

Cursors: `PPB_CursorControl` forwards the cursor type to the broker, which maps it to a system
cursor (custom cursor images are not forwarded; they fall back to the arrow).

Fullscreen: `PPB_FlashFullscreen` asks the broker, which makes the window borderless over its
monitor and sends the worker a state message plus a resize. Esc leaves fullscreen.

`resources/swfs/papaspizzeria_v2.swf` runs end to end on both plugins: preloader, menu, save
slots (SharedObjects persist), intro with streamed audio, and the in-game screen.

Headless input for testing: `MFP_PROBE_TIME="sec:action,..." modular-flash-player --probe ...`
where an action is `m@x@y` (move), `c@x@y` (click), `k@vk` (key), `t@text` (typed text) or
`s@file.bmp` (save the frame), `d@x1@y1@x2@y2` (drag), `D@x@y` / `U@x@y` (mouse down/up) or `kd@vk` / `ku@vk` (hold/release a key). Other debug env vars: `MFP_AUDIO_LOG`, `MFP_SAMPLE`.

TODO: clipboard through a broker prompt, text input/IME, custom cursors,
Flash_MessageLoop, Graphics3D (Stage3D), win32k lockdown, LPAC.
