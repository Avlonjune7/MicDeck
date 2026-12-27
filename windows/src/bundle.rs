use anyhow::{Context, Result, ensure};
use std::ptr::{null, null_mut};
use windows_sys::Win32::Storage::Compression::*;

const RECEIVER: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/receiver"));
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

pub fn receiver() -> Result<Vec<u8>> {
    ensure!(
        !RECEIVER.is_empty(),
        "当前开发版未嵌入接收端，请使用 GitHub Releases 中的 MicDeck.exe"
    );
    unpack(RECEIVER)
}

pub fn export(dir: &std::path::Path) -> Result<()> {
    let bytes = receiver()?;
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
    for (key, bytes) in [("MICDECK_RECEIVER", RECEIVER), ("MICDECK_NOTICES", NOTICES)] {
        if let Some(path) = std::env::var_os(key) {
            assert_eq!(unpack(bytes)?, std::fs::read(path)?);
        } else {
            assert!(bytes.is_empty());
        }
    }
    assert!(licenses()?.starts_with("MIT License"));
    Ok(())
}
