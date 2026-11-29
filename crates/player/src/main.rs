mod audio;
mod broker;
mod sandbox;
mod storage;
mod window;

use std::path::PathBuf;

fn usage() -> ! {
    eprintln!(
        "usage: modular-flash-player [options] <file.swf | http(s)://url.swf>\n\
         \n  --plugin <pepflashplayer.dll>   plugin to load (default: first found under resources/extensions)\n\
         \n  --size WxH                      initial size (default 800x600)\n\
         \n  --win32k-lockdown               block win32k syscalls in worker (breaks current Flash DLLs at load)\n\
         \n  --no-appcontainer               run worker without AppContainer (weaker, debug only)\n\
         \n  --probe                         load plugin, print what it asks for, exit"
    );
    std::process::exit(2)
}

fn find_default_plugin() -> Option<PathBuf> {
    let mut dir = std::env::current_exe().ok()?;
    for _ in 0..6 {
        dir.pop();
        let ext = dir.join("resources").join("extensions");
        if ext.is_dir() {
            for d in std::fs::read_dir(&ext).ok()?.flatten() {
                for f in std::fs::read_dir(d.path()).ok()?.flatten() {
                    if f.path().extension().map_or(false, |e| e == "dll") {
                        return Some(f.path());
                    }
                }
            }
        }
    }
    None
}

fn main() {
    let mut plugin: Option<PathBuf> = None;
    let mut swf: Option<String> = None;
    let (mut w, mut h) = (800u32, 600u32);
    let mut opts = sandbox::Options::default();
    let mut probe = false;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--plugin" => plugin = args.next().map(PathBuf::from),
            "--size" => {
                let v = args.next().unwrap_or_else(|| usage());
                let (a, b) = v.split_once('x').unwrap_or_else(|| usage());
                w = a.parse().unwrap_or_else(|_| usage());
                h = b.parse().unwrap_or_else(|_| usage());
            }
            "--win32k-lockdown" => opts.win32k_lockdown = true,
            "--no-appcontainer" => opts.appcontainer = false,
            "--probe" => probe = true,
            "--allow-private-network" => broker::ALLOW_PRIVATE.store(true, std::sync::atomic::Ordering::Relaxed),
            "-h" | "--help" => usage(),
            _ if swf.is_none() => swf = Some(a),
            _ => usage(),
        }
    }
    let plugin = plugin.or_else(find_default_plugin).unwrap_or_else(|| {
        eprintln!("no plugin found; pass --plugin <pepflashplayer.dll>");
        std::process::exit(1)
    });
    let swf = swf.unwrap_or_else(|| if probe { String::new() } else { usage() });
    let plugin = std::fs::canonicalize(&plugin).unwrap_or(plugin);
    let code = broker::run(&plugin, &swf, w, h, &opts, probe);
    std::process::exit(code);
}
