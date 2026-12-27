use crate::{
    bundle::{Arch, UNIT},
    link,
    settings::{self, Preferences},
};
use anyhow::{Context, Result, bail, ensure};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use std::{
    env, fs,
    net::{Ipv4Addr, SocketAddr},
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{io::AsyncWriteExt, process::Command, time::timeout};
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

const INSTALL: &str = include_str!("../../linux/install.sh");
const PORT: u16 = 47831;
const PLATFORM_QUERY: &str = "uname -sm";

#[derive(Debug, Clone)]
pub struct Target {
    destination: String,
    address: Option<Ipv4Addr>,
}

impl Target {
    pub fn new(host: &str, user: &str, address: Option<Ipv4Addr>) -> Result<Self> {
        let (host, user) = match host.trim().split_once('@') {
            Some((name, h)) => {
                ensure!(
                    user.trim().is_empty() && !name.is_empty(),
                    "SSH 用户名只需填写一次"
                );
                (h, name)
            }
            None => (host.trim(), user.trim()),
        };
        let valid = |s: &str| {
            !s.is_empty()
                && !s.starts_with(['-', '.'])
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b))
        };
        ensure!(
            valid(host) && (user.is_empty() || valid(user)) && host.len() + user.len() < 150,
            "请输入 Linux 的 IPv4 或 SSH 别名，用户名可留空"
        );
        let ip = host.parse::<Ipv4Addr>().ok();
        ensure!(
            ip.is_some() || !host.bytes().all(|b| b.is_ascii_digit() || b == b'.'),
            "Linux 的 IPv4 地址无效"
        );
        let destination = if user.is_empty() {
            host.to_owned()
        } else {
            format!("{user}@{host}")
        };
        Ok(Self {
            destination,
            address: address.or(ip),
        })
    }

    fn remote_command(&self, elf: usize, cert: usize) -> String {
        let address = self.address.map_or("auto".into(), |ip| ip.to_string());
        // No user-supplied shell syntax. The destination is a separate OpenSSH argument.
        format!(
            "sh -c '{}' micdeck {elf} {} {cert} {address}",
            INSTALL.replace('\'', "'\\''"),
            UNIT.len()
        )
    }
}

fn ssh_exe() -> Result<PathBuf> {
    for (root, relative) in [
        ("SystemRoot", "System32/OpenSSH/ssh.exe"),
        ("ProgramFiles", "OpenSSH/ssh.exe"),
    ] {
        if let Some(p) = env::var_os(root)
            .map(|r| PathBuf::from(r).join(relative))
            .filter(|p| p.is_absolute() && p.is_file())
        {
            return Ok(p);
        }
    }
    bail!("请先安装 Windows OpenSSH 客户端")
}

fn diagnostic(stderr: &[u8]) -> &'static str {
    let message = String::from_utf8_lossy(stderr);
    match message
        .lines()
        .find_map(|s| s.strip_prefix("MICDECK_ERROR "))
    {
        Some("PLATFORM") => "请使用 64 位 Linux（x86-64 或 ARM64）的普通桌面用户登录",
        Some("BINARY") => "接收程序与目标系统不匹配或无法执行，请核对 Linux 架构和执行权限",
        Some("ADDRESS") => "请核对 Linux 的局域网 IPv4 和 SSH 目标",
        Some("SESSION" | "AUDIO") => "请登录 Linux 桌面，确认 PipeWire 和用户服务可用",
        Some("DEPENDENCY") => "Linux 缺少依赖，请按安装说明检查 pw-cat、pactl 和 OpenSSL",
        Some("PAIRED" | "CONFLICT") => "Linux 已有其他配对或安装，已停止以保留原配置",
        Some("SERVICE") => "接收端启动失败，请检查 Linux 用户服务和 UDP 47831",
        Some("BUSY") => "另一项配对正在进行，请稍后重试",
        Some("ROLLBACK") => "Linux 安装未能完全回滚，请检查用户服务和配对目录",
        Some("INPUT" | "INTERRUPTED") => "传输中断，请使用相同 SSH 目标重试",
        Some(_) => "Linux 安装失败，请检查用户目录权限和安装包完整性",
        None if message.contains("Host key verification failed")
            || message.contains("HOST IDENTIFICATION") =>
        {
            "SSH 主机身份未获信任或已变化，请先独立核对主机指纹"
        }
        None if message.contains("Permission denied") => {
            "SSH 登录失败，请检查用户名和已配置的密钥或 SSH 代理"
        }
        None => "SSH 连接失败，请检查地址和网络，并确认已能免交互登录",
    }
}

fn ssh(target: &Target, command: &str) -> Result<Command> {
    let mut process = Command::new(ssh_exe()?);
    process
        .creation_flags(CREATE_NO_WINDOW)
        .args([
            "-T",
            "-o",
            "BatchMode=yes",
            "-o",
            "StrictHostKeyChecking=yes",
            "-o",
            "ClearAllForwardings=yes",
            "-o",
            "ForwardAgent=no",
            "-o",
            "ConnectTimeout=10",
            "--",
        ])
        .arg(&target.destination)
        .arg(command)
        .kill_on_drop(true)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    Ok(process)
}

fn platform(bytes: &[u8]) -> Result<Arch> {
    let mut fields = std::str::from_utf8(bytes)?.split_ascii_whitespace();
    let (Some("Linux"), Some(machine), None) = (fields.next(), fields.next(), fields.next()) else {
        bail!("无法识别 Linux 架构，请检查 SSH 目标和登录输出");
    };
    Arch::parse(machine)
}

// Probe before generating a local identity or sending a payload. The installer
// checks the ELF against the remote machine again on the second connection.
async fn detect(target: &Target, query: &str) -> Result<Arch> {
    let mut command = ssh(target, query)?;
    let output = timeout(
        Duration::from_secs(15),
        command.stdin(Stdio::null()).output(),
    )
    .await
    .context("SSH 查询架构超时，请检查目标地址和网络")?
    .context("无法启动 OpenSSH")?;
    ensure!(output.status.success(), "{}", diagnostic(&output.stderr));
    platform(&output.stdout)
}

// Write all three blobs while draining SSH output. Closing stdin is part of the protocol.
async fn send(target: &Target, receiver: &[u8], cert: &[u8], command: &str) -> Result<Vec<u8>> {
    let mut child = ssh(target, command)?
        .stdin(Stdio::piped())
        .spawn()
        .context("无法启动 OpenSSH")?;
    let mut stdin = child.stdin.take().context("无法打开 SSH 输入流")?;
    let write = async move {
        stdin.write_all(receiver).await?;
        stdin.write_all(UNIT).await?;
        stdin.write_all(cert).await?;
        stdin.shutdown().await
    };
    let (sent, output) = tokio::join!(write, child.wait_with_output());
    let output = output?;
    ensure!(output.status.success(), "{}", diagnostic(&output.stderr));
    sent.context("SSH 传输中断，请重试")?;
    Ok(output.stdout)
}

fn reply(bytes: &[u8], expected: Option<Ipv4Addr>) -> Result<(SocketAddr, Vec<u8>)> {
    ensure!(bytes.len() <= 32768, "接收端响应过长");
    let mut fields = std::str::from_utf8(bytes)?.split_ascii_whitespace();
    ensure!(
        fields.next() == Some("MICDECK/1"),
        "接收端响应格式错误，请检查 SSH 登录输出"
    );
    let ip: Ipv4Addr = fields.next().context("缺少接收地址")?.parse()?;
    ensure!(
        !ip.is_unspecified() && !ip.is_multicast() && expected.is_none_or(|addr| addr == ip),
        "接收端地址不一致"
    );
    let cert = STANDARD.decode(fields.next().context("缺少接收端公证书")?)?;
    ensure!(
        !cert.is_empty() && cert.len() <= 16384 && fields.next().is_none(),
        "接收端响应无效"
    );
    Ok(((ip, PORT).into(), cert))
}

fn pending(dir: &Path, target: &Target) -> Result<PathBuf> {
    ensure!(!dir.try_exists()?, "本机已有 MicDeck 配对，未覆盖现有文件");
    let key = URL_SAFE_NO_PAD.encode(&target.destination);
    let stage = dir.with_file_name(format!("MicDeck.pending-{key}"));
    if !stage.try_exists()? {
        fs::create_dir(&stage)?;
        fs::write(stage.join("target.txt"), &target.destination)?;
        micdeck_core::init_identity(&stage)?;
    }
    ensure!(
        fs::read_to_string(stage.join("target.txt"))? == target.destination
            && stage.join("key.der").is_file()
            && stage.join("cert.der").is_file(),
        "上次配对文件不完整，请保留原文件并检查配对目录"
    );
    Ok(stage)
}

pub fn install(dir: &Path, target: Target, prefs: &Preferences) -> Result<SocketAddr> {
    ensure!(!dir.try_exists()?, "本机已有 MicDeck 配对，未覆盖现有文件");
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let receiver = detect(&target, PLATFORM_QUERY).await?.receiver()?;
            let stage = pending(dir, &target)?;
            let cert = fs::read(stage.join("cert.der"))?;
            let command = target.remote_command(receiver.len(), cert.len());
            let data = timeout(
                Duration::from_secs(90),
                send(&target, &receiver, &cert, &command),
            )
            .await
            .context("SSH 安装超时，请使用相同目标重试")??;
            let (addr, peer) = reply(&data, target.address)?;
            finish(&stage, dir, addr, &peer, prefs).await?;
            Ok(addr)
        })
}

async fn finish(
    stage: &Path,
    dir: &Path,
    addr: SocketAddr,
    peer: &[u8],
    prefs: &Preferences,
) -> Result<()> {
    let path = stage.join("peer.der");
    if path.try_exists()? {
        ensure!(fs::read(&path)? == peer, "接收端证书已变化，未覆盖现有配对");
    } else {
        settings::replace_file(&path, peer)?;
    }
    let ep = link::endpoint(stage, addr)?;
    let mut link = link::Link::connect(&ep, addr)
        .await
        .context("Linux 已配置，音频连接未通过。请检查局域网 UDP 47831 后重试")?;
    link.command(micdeck_core::Control::Bye).await?;
    link.conn.close(0u32.into(), b"verified");
    ep.wait_idle().await;
    settings::replace_file(&stage.join("peer.txt"), format!("{addr}\n").as_bytes())?;
    prefs.save(stage)?;
    ensure!(!dir.try_exists()?, "本机配对已变化，未覆盖现有文件");
    fs::rename(stage, dir).context("无法保存本机配对，请关闭其他 MicDeck 实例后重试")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn select_only_supported_linux_targets() -> Result<()> {
        assert_eq!(platform(b"Linux x86_64\n")?, Arch::X64);
        assert_eq!(platform(b"Linux aarch64\r\n")?, Arch::Arm64);
        assert_eq!(platform(b"Linux arm64\n")?, Arch::Arm64);
        for line in [
            "",
            "Linux",
            "x86_64",
            "Darwin arm64",
            "Linux i686",
            "Linux armv7l",
            "Linux aarch64_be",
            "Linux riscv64",
            "banner\nLinux x86_64",
            "Linux x86_64 extra",
        ] {
            assert!(platform(line.as_bytes()).is_err(), "{line:?}");
        }
        Ok(())
    }
    #[test]
    fn target_and_reply() -> Result<()> {
        let target = Target::new("alice@laptop", "", None)?;
        assert_eq!(target.destination, "alice@laptop");
        assert_eq!(
            Target::new("laptop", "alice", None)?.destination,
            target.destination
        );
        for h in [
            "-o",
            "bad name",
            "🙃",
            "0.0.0.9.0",
            "user@@machine",
            "ssh://test",
            "foo\nid",
        ] {
            assert!(Target::new(h, "", None).is_err());
        }
        assert!(Target::new("user@host", "bob", None).is_err());
        assert!(!target.remote_command(1, 1).contains("alice@laptop"));
        let line = b"MICDECK/1 192.0.2.6 YWI=\n";
        assert_eq!(reply(line, None)?.1, b"ab");
        assert!(reply(line, Some("192.0.2.7".parse()?)).is_err());
        for invalid in [
            "",
            "MICDECK/1 192.0.2.6 **",
            "banner\nMICDECK/1 192.0.2.6 YQ==",
            "MICDECK/1 192.0.2.6 YQ== extra",
        ] {
            assert!(reply(invalid.as_bytes(), None).is_err());
        }
        Ok(())
    }
    #[test]
    fn interrupted_install_keeps_same_identity() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path().join("MicDeck");
        let t = Target::new("laptop", "", None)?;
        let a = pending(&dir, &t)?;
        let before = fs::read(a.join("cert.der"))?;
        assert_eq!(fs::read(pending(&dir, &t)?.join("cert.der"))?, before);
        assert_ne!(pending(&dir, &Target::new("other", "", None)?)?, a);
        fs::create_dir(&dir)?;
        assert!(pending(&dir, &t).is_err());
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires a disposable SSH installation sandbox and isolated UDP 47832 or 47834"]
    async fn isolated_install() -> Result<()> {
        let fixture = env::var("MD_INSTALL_FIXTURE")?;
        ensure!(
            fixture.starts_with('/')
                && fixture.ends_with("/isolated-install")
                && fixture
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"/_.-".contains(&b))
        );
        let target = Target::new(&env::var("MD_TEST_SSH")?, "", None)?;
        let dir = PathBuf::from(env::var_os("MD_DIR").context("missing MD_DIR")?);
        ensure!(
            dir.is_absolute()
                && dir.starts_with(env::current_dir()?.parent().unwrap().join(".tmp"))
        );
        let addr: SocketAddr = env::var("MD_ADDR")?.parse()?;
        let arch = detect(&target, &format!("{fixture} {PLATFORM_QUERY}")).await?;
        let port = match arch {
            Arch::X64 => 47832,
            Arch::Arm64 => 47834,
        };
        ensure!(addr.port() == port);
        let receiver = arch.receiver()?;
        let stage = pending(&dir, &target)?;
        let cert = fs::read(stage.join("cert.der"))?;
        let command = format!(
            "{} {}",
            fixture,
            target.remote_command(receiver.len(), cert.len())
        );
        let first = timeout(
            Duration::from_secs(45),
            send(&target, &receiver, &cert, &command),
        )
        .await??;
        let retry = timeout(
            Duration::from_secs(45),
            send(&target, &receiver, &cert, &command),
        )
        .await??;
        ensure!(first == retry, "retry changed reply");
        let (peer, der) = reply(&first, None)?;
        ensure!(peer.ip() == addr.ip());
        finish(&stage, &dir, addr, &der, &Preferences::default()).await?;
        ensure!(Preferences::load(&dir)? == Preferences::default());
        Ok(())
    }
}
