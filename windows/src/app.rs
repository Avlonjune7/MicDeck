use crate::capture;
use anyhow::{Context, Result};
use std::{env, path::Path, time::Duration};

pub fn run() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    if args.is_empty() {
        use windows_sys::Win32::{
            System::Console::FreeConsole,
            UI::WindowsAndMessaging::{MB_ICONERROR, MessageBoxW},
        };
        // Detach only on GUI launch. Keep stdout/stderr usable for scripts.
        unsafe {
            FreeConsole();
        }
        if let Err(error) = launch() {
            let message: Vec<_> = format!("{error:#}\0").encode_utf16().collect();
            unsafe {
                MessageBoxW(
                    std::ptr::null_mut(),
                    message.as_ptr(),
                    windows_sys::w!("MicDeck"),
                    MB_ICONERROR,
                );
            }
            return Err(error);
        }
        return Ok(());
    }
    match args.first().map(String::as_str) {
        Some("init") => micdeck_core::init_identity(Path::new(args.get(1).context("init <dir>")?)),
        Some("tone") if args.len() == 5 => tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(crate::link::tone(
                Path::new(&args[1]),
                args[2].parse()?,
                args[3].parse()?,
                args[4].parse()?,
            )),
        Some("tray") if args.len() == 3 => {
            crate::tray::run(args[1].clone().into(), args[2].parse()?)
        }
        Some("devices") => {
            for mic in capture::inputs()? {
                println!("{} {}", if mic.default { "*" } else { "-" }, mic.name);
            }
            Ok(())
        }
        Some("probe") => {
            let mic = capture::inputs()?
                .into_iter()
                .find(|m| args.get(1).map_or(m.default, |name| &m.name == name))
                .context("请指定可用的麦克风")?;
            println!("验证 {}，仅统计帧数与峰值", mic.name);
            let mut cap = capture::start(&mic.id, 1)?;
            let mut peak = 0;
            let mut total = 0;
            for _ in 0..100 {
                std::thread::sleep(Duration::from_millis(10));
                if let Ok(e) = cap.errors.try_recv() {
                    anyhow::bail!(e);
                }
                while let Ok(f) = cap.frames.try_recv() {
                    total += 1;
                    for x in f.pcm.chunks_exact(2) {
                        peak = peak.max(i16::from_le_bytes([x[0], x[1]]).unsigned_abs());
                    }
                }
            }
            println!("frames={total} peak={peak}");
            anyhow::ensure!(total > 0, "no capture");
            Ok(())
        }
        _ => anyhow::bail!(
            "devices | probe [name] | init <dir> | tray <dir> <ip:port> | tone <dir> <ip:port> <seconds> <session>"
        ),
    }
}

fn launch() -> Result<()> {
    let dir = std::path::PathBuf::from(env::var_os("LOCALAPPDATA").context("缺少 LOCALAPPDATA")?)
        .join("MicDeck");
    let addr =
        std::fs::read_to_string(dir.join("peer.txt")).context("请先运行配对脚本 Pair.ps1")?;
    crate::tray::run(dir, addr.trim().parse().context("peer.txt 应为 IP:端口")?)
}
