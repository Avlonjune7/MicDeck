use anyhow::{Context, Result, bail, ensure};
use std::ptr::{null, null_mut};
use windows_sys::Win32::Storage::Compression::*;

const RECEIVER: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/receiver"));
const ARM64: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/receiver-arm64"));
const NOTICES: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/notices"));
pub const UNIT: &[u8] = include_bytes!("../../linux/systemd/micdeck-linux.service");

fn unpack(input: &[u8]) -> Result<Vec<u8>> {
    let mut handle = null_mut();
    let mut size = 0;
    unsafe {
        ensure!(
            CreateDecompressor(COMPRESS_ALGORITHM_LZMS, null(), &mut handle) != 0,
            "无法初始化 Windows 解压组件"
        );
        Decompress(
            handle,
            input.as_ptr().cast(),
            input.len(),
            null_mut(),
            0,
            &mut size,
        );
        if size == 0 || size > 64 * 1024 * 1024 {
            CloseDecompressor(handle);
            anyhow::bail!("内嵌资源长度无效")
        }
        let mut bytes = vec![0u8; size];
        let ok = Decompress(
            handle,
            input.as_ptr().cast(),
            input.len(),
            bytes.as_mut_ptr().cast(),
            bytes.len(),
            &mut size,
        );
        CloseDecompressor(handle);
        ensure!(ok != 0 && size == bytes.len(), "内嵌资源读取失败");
        Ok(bytes)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arch {
    X64,
    Arm64,
}

impl Arch {
    pub fn parse(name: &str) -> Result<Self> {
        match name {
            "x86_64" => Ok(Self::X64),
            "aarch64" | "arm64" => Ok(Self::Arm64),
            _ => bail!("接收端仅支持 Linux x86-64 和 ARM64，不支持 32 位系统"),
        }
    }

    pub fn receiver(self) -> Result<Vec<u8>> {
        let bytes = match self {
            Self::X64 => RECEIVER,
            Self::Arm64 => ARM64,
        };
        ensure!(
            !bytes.is_empty(),
            "当前开发版未嵌入对应架构的接收端，请使用 GitHub Releases 中的 MicDeck.exe"
        );
        unpack(bytes)
    }
}

pub fn export(dir: &std::path::Path, arch: Arch) -> Result<()> {
    let bytes = arch.receiver()?;
    std::fs::create_dir(dir).context("导出目录必须是不存在的新目录")?;
    std::fs::write(dir.join("micdeck-linux"), bytes)?;
    std::fs::write(dir.join("micdeck-linux.service"), UNIT)?;
    Ok(())
}

pub fn licenses() -> Result<String> {
    let mut text = String::from(include_str!("../../LICENSE"));
    if !NOTICES.is_empty() {
        text.push('\n');
        text.push_str(&String::from_utf8(unpack(NOTICES)?).context("无法读取开源许可")?);
    }
    Ok(text)
}

#[test]
fn payloads_match_build_inputs() -> Result<()> {
    if let Some(path) = std::env::var_os("MICDECK_NOTICES") {
        assert_eq!(unpack(NOTICES)?, std::fs::read(path)?);
    } else {
        assert!(NOTICES.is_empty());
    }
    assert!(licenses()?.starts_with("MIT License"));
    for (arch, key) in [
        (Arch::X64, "MICDECK_RECEIVER"),
        (Arch::Arm64, "MICDECK_RECEIVER_ARM64"),
    ] {
        if let Some(path) = std::env::var_os(key) {
            assert_eq!(arch.receiver()?, std::fs::read(path)?);
        } else {
            assert!(arch.receiver().is_err());
        }
    }
    Ok(())
}
