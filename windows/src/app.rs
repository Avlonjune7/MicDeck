use crate::{
    bundle, capture,
    desktop::{self, Instance, Launch},
    pair::{self, Target},
    settings::{self, Preferences, Startup},
};
use anyhow::{Context, Result, ensure};
use std::{env, path::Path, time::Duration};
use windows_sys::Win32::{
    System::Console::*,
    UI::WindowsAndMessaging::{MB_ICONERROR, MessageBoxW},
};

const HELP: &str = "MicDeck [--settings | --startup | --silent | --version | licenses]
pair <[user@]host> [IPv4] [--no-startup] | devices | probe [name]
export-receiver <new-dir> [x86_64|aarch64] (default: x86_64)
init <dir> | tray <dir> <ip:port> | tone <dir> <ip:port> <seconds> <session>";

pub fn run() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    let mode = match args.first().map(String::as_str) {
        None | Some("--settings") => Some(Launch::Manual),
        Some("--startup") => Some(Launch::Startup),
        Some("--silent") => Some(Launch::Silent),
        _ => None,
    };
    if let Some(mode) = mode {
        if let Err(e) = desktop::run(mode) {
            if mode == Launch::Manual {
                let message: Vec<_> = format!("{e:#}\0").encode_utf16().collect();
                unsafe {
                    MessageBoxW(
                        std::ptr::null_mut(),
                        message.as_ptr(),
                        windows_sys::w!("MicDeck"),
                        MB_ICONERROR,
                    );
                }
            }
            return Err(e);
        }
        return Ok(());
    }
    // GUI subsystem avoids a console flash on every login. Preserve redirected CLI pipes.
    unsafe {
        if GetStdHandle(STD_OUTPUT_HANDLE).is_null() {
            AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
    match args.first().map(String::as_str) {
        Some("--help" | "-h") => {
            println!("{HELP}");
            Ok(())
        }
        Some("--version" | "-V") => {
            println!("MicDeck {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Some("licenses") => {
            print!("{}", bundle::licenses()?);
            Ok(())
        }
        Some("pair") => install(&args[1..]),
        Some("export-receiver") if (2..=3).contains(&args.len()) => {
            let arch = args
                .get(2)
                .map_or(Ok(bundle::Arch::X64), |name| bundle::Arch::parse(name))?;
            bundle::export(Path::new(&args[1]), arch)
        }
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
            desktop::isolated(args[1].clone().into(), args[2].parse()?)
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
                    for &x in f.pcm.as_chunks::<2>().0 {
                        peak = peak.max(i16::from_le_bytes(x).unsigned_abs());
                    }
                }
            }
            println!("frames={total} peak={peak}");
            anyhow::ensure!(total > 0, "no capture");
            Ok(())
        }
        _ => anyhow::bail!("{HELP}"),
    }
}

fn install(args: &[String]) -> Result<()> {
    let (args, login) = match args.split_last() {
        Some((flag, args)) if flag == "--no-startup" => (args, false),
        _ => (args, true),
    };
    ensure!((1..=2).contains(&args.len()), "{HELP}");
    let target = Target::new(&args[0], "", args.get(1).map(|ip| ip.parse()).transpose()?)?;
    let dir = settings::profile()?;
    let instance = Instance::claim(&dir, false)?.context("请先退出运行中的 MicDeck")?;
    let addr = pair::install(&dir, target, &Preferences::default())?;
    if login {
        Startup::current()?
            .set(true)
            .context("配对已保存，自启项创建失败，请双击程序打开设置")?;
    }
    drop(instance);
    std::process::Command::new(env::current_exe()?)
        .arg("--silent")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .context("配对已保存，请双击程序启动")?;
    println!("已验证 {addr} 的接收端，MicDeck 正在托盘启动，初始静音。");
    Ok(())
}
