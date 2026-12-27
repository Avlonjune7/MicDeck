use anyhow::{Context, Result, ensure};
use std::{
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
};
use windows::{
    Win32::{System::Com::*, UI::Shell::*},
    core::{HSTRING, Interface, w},
};

#[derive(Clone, Debug, PartialEq)]
pub struct Preferences {
    pub silent: bool,
    pub reconnect: bool,
    pub close_to_tray: bool,
    pub auto_mic: bool,
    pub device: Option<String>,
}
impl Default for Preferences {
    fn default() -> Self {
        Self {
            silent: true,
            reconnect: true,
            close_to_tray: true,
            auto_mic: false,
            device: None,
        }
    }
}

impl Preferences {
    pub fn load(dir: &Path) -> Result<Self> {
        let mut prefs = Self::default();
        let text = match fs::read_to_string(dir.join("settings.ini")) {
            Ok(text) => text,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(prefs),
            Err(e) => return Err(e.into()),
        };
        let mut consent = false;
        for line in text.lines() {
            match line.split_once('=') {
                Some(("silent", v)) => prefs.silent = v.parse()?,
                Some(("reconnect", v)) => prefs.reconnect = v.parse()?,
                Some(("close_to_tray", v)) => prefs.close_to_tray = v.parse()?,
                Some(("auto_mic", v)) => consent = v.parse()?,
                Some(("device", v)) if !v.is_empty() => prefs.device = Some(v.into()),
                _ => {}
            }
        }
        prefs.auto_mic = consent && prefs.device.is_some();
        Ok(prefs)
    }

    pub fn save(&self, dir: &Path) -> Result<()> {
        let id = self.device.as_deref().unwrap_or("");
        ensure!(!id.contains(['\r', '\n']), "麦克风标识无效");
        ensure!(!self.auto_mic || !id.is_empty(), "自动开麦需要指定麦克风");
        let text = format!(
            "silent={}\nreconnect={}\nclose_to_tray={}\nauto_mic={}\ndevice={id}\n",
            self.silent, self.reconnect, self.close_to_tray, self.auto_mic
        );
        replace_file(&dir.join("settings.ini"), text.as_bytes())
    }
}

pub fn replace_file(path: &Path, data: &[u8]) -> Result<()> {
    let temp = path.with_extension("tmp");
    let mut f = fs::File::create(&temp)?;
    f.write_all(data)?;
    f.sync_all()?;
    drop(f);
    fs::rename(temp, path)?;
    Ok(())
}

pub fn profile() -> Result<PathBuf> {
    Ok(PathBuf::from(env::var_os("LOCALAPPDATA").context("缺少 LOCALAPPDATA")?).join("MicDeck"))
}

// Use the same per-user shortcut as 0.1. No scheduled task, registry entry or elevation.
#[derive(Clone)]
pub struct Startup {
    folder: Option<PathBuf>,
    exe: PathBuf,
}
impl Startup {
    pub fn current() -> Result<Self> {
        Ok(Self {
            folder: None,
            exe: env::current_exe()?,
        })
    }

    pub fn isolated(dir: PathBuf) -> Result<Self> {
        Ok(Self {
            folder: Some(dir),
            exe: env::current_exe()?,
        })
    }

    pub fn enabled(&self) -> Result<bool> {
        self.update(None)
    }
    pub fn set(&self, on: bool) -> Result<()> {
        self.update(Some(on)).map(|_| ())
    }

    fn update(&self, change: Option<bool>) -> Result<bool> {
        // Keep shell COM objects in their own STA, independent of WASAPI's apartment.
        let startup = self.clone();
        std::thread::spawn(move || unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
            let result = startup.shortcut(change);
            CoUninitialize();
            result
        })
        .join()
        .map_err(|_| anyhow::anyhow!("无法读取登录启动项"))?
    }

    fn shortcut(&self, change: Option<bool>) -> Result<bool> {
        let folder = match &self.folder {
            Some(p) => p.clone(),
            None => unsafe {
                let path = SHGetKnownFolderPath(&FOLDERID_Startup, KF_FLAG_DEFAULT, None)?;
                let value = path.to_string();
                CoTaskMemFree(Some(path.0.cast()));
                PathBuf::from(value?)
            },
        };
        let path = folder.join("MicDeck.lnk");
        let existing = path.try_exists()?;
        if !existing && change != Some(true) {
            return Ok(false);
        }
        unsafe {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            let file: IPersistFile = link.cast()?;
            if existing {
                ensure!(!path.is_symlink(), "自启项是符号链接，未修改");
                file.Load(&HSTRING::from(path.as_path()), STGM_READ)?;
                let mut target = [0u16; 1024];
                link.GetPath(&mut target, std::ptr::null_mut(), SLGP_RAWPATH.0 as u32)?;
                let end = target
                    .iter()
                    .position(|x| *x == 0)
                    .context("自启路径过长")?;
                let current = PathBuf::from(String::from_utf16(&target[..end])?);
                ensure!(
                    current == self.exe
                        || current
                            .file_name()
                            .is_some_and(|n| n.eq_ignore_ascii_case("MicDeck.exe")),
                    "已有其他程序使用 MicDeck.lnk，未修改"
                );
            }
            match change {
                None => return Ok(existing),
                Some(false) => {
                    drop(file);
                    drop(link);
                    fs::remove_file(path)?;
                    return Ok(false);
                }
                Some(true) => {}
            }
            // A fresh link never inherits a previous shortcut's run-as flags.
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            link.SetPath(&HSTRING::from(self.exe.as_path()))?;
            link.SetArguments(w!("--startup"))?;
            link.SetWorkingDirectory(&HSTRING::from(self.exe.parent().context("程序路径无效")?))?;
            link.SetDescription(w!("MicDeck"))?;
            let file: IPersistFile = link.cast()?;
            fs::create_dir_all(&folder)?;
            let temp = folder.join(format!("MicDeck-{}.tmp", std::process::id()));
            ensure!(!temp.try_exists()?, "自启项暂存文件已存在");
            file.Save(&HSTRING::from(temp.as_path()), true)?;
            drop(file);
            drop(link);
            if let Err(e) = fs::rename(&temp, &path) {
                let _ = fs::remove_file(temp);
                return Err(e.into());
            }
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn defaults_and_consent() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path();
        let mut prefs = Preferences::load(dir)?;
        assert!(prefs.silent && prefs.reconnect && prefs.close_to_tray && !prefs.auto_mic);
        prefs.auto_mic = true;
        assert!(prefs.save(dir).is_err());
        prefs.device = Some("音频=123".into());
        prefs.reconnect = false;
        prefs.save(dir)?;
        assert_eq!(Preferences::load(dir)?, prefs);
        prefs.silent = false;
        prefs.save(dir)?;
        assert_eq!(Preferences::load(dir)?, prefs);
        fs::write(dir.join("settings.ini"), "auto_mic=true\n")?;
        assert!(!Preferences::load(dir)?.auto_mic);
        Ok(())
    }

    #[test]
    fn actual_shortcut_in_temporary_folder() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let startup = Startup::isolated(temp.path().join("启动 目录"))?;
        assert!(!startup.enabled()?);
        startup.set(true)?;
        assert!(startup.enabled()?);
        let path = temp.path().join("启动 目录/MicDeck.lnk");
        let bytes = fs::read(&path)?;
        assert_eq!(bytes[21] & 32, 0);
        assert!(
            bytes
                .windows(18)
                .any(|w| w == b"-\0-\0s\0t\0a\0r\0t\0u\0p\0")
        );
        startup.set(true)?;
        startup.set(false)?;
        assert!(!startup.enabled()?);
        fs::write(&path, b"unrelated")?;
        assert!(startup.set(false).is_err());
        assert_eq!(fs::read(path)?, b"unrelated");
        Ok(())
    }
}
