use crate::{
    bundle,
    capture::{self, Mic},
    glyph,
    pair::{self, Target},
    panel::{self, Panel, id::*},
    settings::{self, Preferences, Startup},
    tray::{Event, Tray},
    worker::{self, Action, State},
};
use anyhow::{Context, Result, bail};
use std::{
    fs::{self, File},
    net::SocketAddr,
    path::{Path, PathBuf},
    thread::{self, JoinHandle},
};
use tokio::sync::{
    mpsc::{self, UnboundedReceiver, UnboundedSender},
    watch,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{IDCANCEL, IDOK};

#[derive(Clone, Copy, PartialEq)]
pub enum Launch {
    Manual,
    Startup,
    Silent,
}

pub struct Instance {
    _guard: File,
    handle: PathBuf,
}

impl Instance {
    pub fn claim(dir: &Path, activate: bool) -> Result<Option<Self>> {
        let guard = File::options()
            .write(true)
            .create(true)
            .truncate(false)
            .open(dir.with_extension("instance"))?;
        let handle = dir.with_extension("hwnd");
        match guard.try_lock() {
            Ok(()) => Ok(Some(Self {
                _guard: guard,
                handle,
            })),
            Err(std::fs::TryLockError::WouldBlock) => {
                if activate {
                    for _ in 0..12 {
                        if fs::read_to_string(&handle)
                            .ok()
                            .and_then(|s| s.parse().ok())
                            .is_some_and(panel::wake)
                        {
                            return Ok(None);
                        }
                        thread::sleep(std::time::Duration::from_millis(50));
                    }
                    bail!("MicDeck 正在启动或配对，请稍后再试")
                }
                Ok(None)
            }
            Err(e) => Err(e.into()),
        }
    }
}
impl Drop for Instance {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.handle);
    }
}

struct Connection {
    _lock: File,
    addr: SocketAddr,
    commands: UnboundedSender<Action>,
    states: UnboundedReceiver<State>,
    retry: watch::Sender<bool>,
    thread: Option<JoinHandle<Result<()>>>,
}
impl Connection {
    fn start(dir: &Path, addr: SocketAddr, auto: bool) -> Result<Self> {
        // Keep the 0.1 lock so two versions can never capture for the same peer.
        let lock = File::options()
            .write(true)
            .create(true)
            .truncate(false)
            .open(dir.join("tray.lock"))?;
        lock.try_lock()
            .context("已有 MicDeck 在运行，请先从托盘退出旧版。原配对会保留")?;
        let (commands, rx) = mpsc::unbounded_channel();
        let (tx, states) = mpsc::unbounded_channel();
        let (retry, reconnect) = watch::channel(auto);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let dir = dir.to_owned();
        let thread =
            thread::spawn(move || runtime.block_on(worker::run(dir, addr, rx, tx, reconnect)));
        Ok(Self {
            _lock: lock,
            addr,
            commands,
            states,
            retry,
            thread: Some(thread),
        })
    }
    fn stop(&mut self) -> Result<()> {
        let _ = self.commands.send(Action::Quit);
        if let Some(thread) = self.thread.take() {
            thread
                .join()
                .map_err(|_| anyhow::anyhow!("音频线程异常"))??;
        }
        Ok(())
    }
}
impl Drop for Connection {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

pub fn run(mode: Launch) -> Result<()> {
    let dir = settings::profile()?;
    let Some(instance) = Instance::claim(&dir, mode == Launch::Manual)? else {
        return Ok(());
    };
    let peer = if dir.try_exists()? {
        let text = fs::read_to_string(dir.join("peer.txt"))
            .context("配对目录不完整，已保留原文件。请检查 peer.txt")?;
        Some(text.trim().parse().context("peer.txt 应为 IP:端口")?)
    } else {
        None
    };
    run_profile(instance, dir, peer, mode, Startup::current()?)
}

pub fn isolated(dir: PathBuf, addr: SocketAddr) -> Result<()> {
    let startup = Startup::isolated(dir.join("test-startup"))?;
    let instance = Instance::claim(&dir, false)?.context("测试实例已运行")?;
    run_profile(instance, dir, Some(addr), Launch::Silent, startup)
}

fn run_profile(
    instance: Instance,
    dir: PathBuf,
    addr: Option<SocketAddr>,
    mode: Launch,
    startup: Startup,
) -> Result<()> {
    let prefs = Preferences::load(&dir)?;
    let link = addr
        .map(|addr| Connection::start(&dir, addr, prefs.reconnect))
        .transpose()?;
    let panel = Panel::create()?;
    fs::write(&instance.handle, panel.handle().to_string())?;
    let mut app = App {
        panel,
        tray: Tray::create()?,
        dir,
        startup,
        login: addr.is_none(),
        login_available: true,
        auto_once: addr.is_some() && prefs.auto_mic,
        prefs,
        link,
        job: None,
        devices: Vec::new(),
        state: State::Connecting,
        pending: false,
    };
    if let Some(addr) = addr {
        app.panel.paired(&addr.to_string());
        match app.startup.enabled() {
            Ok(value) => app.login = value,
            Err(e) => {
                app.login_available = false;
                app.panel.label(LOGIN, "自启项不可用");
                eprintln!("startup: {e:#}");
            }
        }
    }
    // The Windows audio service can still be starting at logon. Leave the
    // refresh control usable and skip automatic capture on this launch.
    if let Err(e) = app.refresh() {
        app.auto_once = false;
        eprintln!("input enumeration: {e:#}");
    }
    app.render()?;
    if addr.is_none() || mode == Launch::Manual || (mode == Launch::Startup && !app.prefs.silent) {
        app.panel.show(addr.is_none());
    }
    app.event_loop()
}

struct App {
    panel: Panel,
    tray: Tray,
    dir: PathBuf,
    startup: Startup,
    login: bool,
    login_available: bool,
    prefs: Preferences,
    auto_once: bool,
    link: Option<Connection>,
    job: Option<JoinHandle<Result<SocketAddr>>>,
    devices: Vec<Mic>,
    state: State,
    pending: bool,
}

impl App {
    fn selected(&self) -> Option<usize> {
        self.devices
            .iter()
            .position(|m| Some(&m.id) == self.prefs.device.as_ref())
    }
    fn refresh(&mut self) -> Result<()> {
        self.devices = capture::inputs()?;
        if self.prefs.device.is_none() {
            self.prefs.device = self
                .devices
                .iter()
                .find(|m| m.default)
                .map(|m| m.id.clone());
        }
        #[cfg(test)]
        if let Ok(name) = std::env::var("MD_TEST_MIC") {
            self.prefs.device = Some(
                self.devices
                    .iter()
                    .find(|m| m.name == name)
                    .context("test microphone not found")?
                    .id
                    .clone(),
            );
        }
        self.tray.devices(&self.devices)?;
        self.panel
            .devices(self.devices.iter().map(Mic::label), self.selected());
        Ok(())
    }
    fn choose(&mut self, index: usize) -> Result<()> {
        let id = self
            .devices
            .get(index)
            .context("请刷新麦克风列表")?
            .id
            .clone();
        if self.prefs.device.as_ref() != Some(&id) {
            let mut next = self.prefs.clone();
            next.device = Some(id);
            next.auto_mic = false;
            self.auto_once = false;
            self.save(next)?;
        }
        self.panel
            .devices(self.devices.iter().map(Mic::label), self.selected());
        Ok(())
    }

    fn save(&mut self, next: Preferences) -> Result<()> {
        if let Some(link) = &self.link {
            next.save(&self.dir)?;
            if next.reconnect != self.prefs.reconnect {
                link.retry.send(next.reconnect)?;
            }
        }
        self.prefs = next;
        Ok(())
    }

    fn preference(&mut self, id: i32) -> Result<()> {
        let on = self.panel.checked(id);
        let mut next = self.prefs.clone();
        match id {
            LOGIN => {
                if self.link.is_some() {
                    self.startup.set(on).context("更新 Windows 启动项失败")?;
                }
                self.login = on;
            }
            SILENT => next.silent = on,
            RETRY => next.reconnect = on,
            CLOSE_TRAY => next.close_to_tray = on,
            AUTO_MIC => {
                if on && !self.panel.consent() {
                    return Ok(());
                }
                next.auto_mic = on;
                self.auto_once = false;
            }
            _ => return Ok(()),
        }
        self.save(next)
    }

    fn primary(&mut self) -> Result<()> {
        if self.pending || self.job.is_some() {
            return Ok(());
        }
        if let Some(link) = &self.link {
            let action = match &self.state {
                State::Muted(g, _) => {
                    let i = self.selected().context("请先选择可用的麦克风")?;
                    Action::Start(*g, self.devices[i].id.clone())
                }
                State::Live => Action::Mute,
                State::Offline(_) => Action::Retry,
                State::Connecting => return Ok(()),
            };
            link.commands.send(action)?;
            self.pending = true;
        } else {
            let target = Target::new(&self.panel.text(HOST), &self.panel.text(USER), None)?;
            let dir = self.dir.clone();
            let prefs = self.prefs.clone();
            self.job = Some(thread::spawn(move || pair::install(&dir, target, &prefs)));
        }
        Ok(())
    }

    fn finish_pair(&mut self) -> Result<()> {
        let job = self.job.take().unwrap();
        let addr = job.join().map_err(|_| anyhow::anyhow!("配对线程异常"))??;
        self.link = Some(Connection::start(&self.dir, addr, self.prefs.reconnect)?);
        self.panel.paired(&addr.to_string());
        self.panel.show(false);
        if self.login {
            if let Err(e) = self.startup.set(true) {
                self.login = false;
                self.panel
                    .error(&format!("配对已完成，但创建自启项失败。\n{e:#}"));
            }
        }
        Ok(())
    }

    fn render(&mut self) -> Result<()> {
        let busy = self.job.is_some();
        let live = matches!(self.state, State::Live);
        let editable = !busy && !live && !self.pending;
        let selected = self.selected();
        let (title, note, color, action, can) = match (&self.link, &self.state) {
            (None, _) if busy => (
                "正在配置",
                "正在通过 SSH 安装并核对音频连接…",
                glyph::BLUE,
                "正在配对…",
                false,
            ),
            (None, _) => (
                "连接 Debian",
                "通过局域网共享这台电脑的麦克风",
                glyph::RED,
                "连接并配置",
                true,
            ),
            (_, State::Live) => (
                "正在传音",
                "Debian 可以听到声音。关闭远控窗口不会停麦。",
                glyph::GREEN,
                "立即静音",
                true,
            ),
            (_, State::Muted(_, label)) => {
                let hint = if selected.is_none() {
                    "所选麦克风不可用，请刷新或重新选择"
                } else if label == "已连接 · 静音" {
                    "已停止采集，需要时再开启麦克风"
                } else {
                    label.as_str()
                };
                (
                    "已连接 · 静音",
                    hint,
                    glyph::BLUE,
                    "开启麦克风",
                    selected.is_some(),
                )
            }
            (_, State::Connecting) => (
                "正在连接",
                "正在连接 Debian 接收端…",
                glyph::RED,
                "正在连接…",
                false,
            ),
            (_, State::Offline(_)) => {
                let hint = if self.prefs.reconnect {
                    "已停麦，正在自动重连。请检查网络和接收端。"
                } else {
                    "已停麦。请检查网络和接收端，然后重试。"
                };
                ("未连接", hint, glyph::RED, "立即重连", true)
            }
        };
        let button = if self.pending { "请稍候…" } else { action };
        let active = can && !self.pending;
        self.panel.heading(title, note, color, self.link.is_some());
        self.panel.label(PRIMARY, button);
        self.panel.enable(PRIMARY, active);
        self.panel.enable(LOGIN, !busy && self.login_available);
        for id in [HOST, USER, SILENT, RETRY, CLOSE_TRAY, EXIT_APP] {
            self.panel.enable(id, !busy);
        }
        for id in [MIC, REFRESH] {
            self.panel.enable(id, editable);
        }
        self.panel.enable(
            AUTO_MIC,
            !busy && (self.prefs.auto_mic || selected.is_some()),
        );
        for (id, on) in [
            (LOGIN, self.login),
            (SILENT, self.prefs.silent),
            (RETRY, self.prefs.reconnect),
            (CLOSE_TRAY, self.prefs.close_to_tray),
            (AUTO_MIC, self.prefs.auto_mic),
        ] {
            self.panel.check(id, on);
        }
        let status = self.link.as_ref().map_or_else(
            || "未配对".into(),
            |link| {
                let detail = match &self.state {
                    State::Offline(reason) => reason.as_str(),
                    _ => title,
                };
                let short: String = detail.chars().take(44).collect();
                format!("{short} · {}", link.addr)
            },
        );
        self.tray.allow_exit(!busy);
        self.tray.update(
            &status,
            button,
            active && self.link.is_some(),
            editable,
            selected,
            color,
        )
    }

    fn event(&mut self, event: Event) -> Result<bool> {
        match event {
            Event::Control(panel::OPEN) => self.panel.show(self.link.is_none()),
            Event::Control(IDCANCEL)
                if self.job.is_some() || (self.link.is_some() && self.prefs.close_to_tray) =>
            {
                self.panel.hide()
            }
            Event::Control(EXIT_APP | IDCANCEL) if self.job.is_none() => return Ok(true),
            Event::Control(LICENSES) => show_licenses(&self.dir)?,
            _ if self.job.is_some() => {}
            Event::Control(IDOK) if self.link.is_none() => self.primary()?,
            Event::Control(PRIMARY) if self.panel.enabled(PRIMARY) => self.primary()?,
            Event::Control(REFRESH) if self.panel.enabled(REFRESH) => self.refresh()?,
            Event::Control(MIC) if self.panel.enabled(MIC) => {
                if let Some(i) = self.panel.selected() {
                    self.choose(i)?
                }
            }
            Event::Device(i) if self.panel.enabled(MIC) => self.choose(i)?,
            Event::Control(id @ (LOGIN | SILENT | RETRY | CLOSE_TRAY | AUTO_MIC))
                if self.panel.enabled(id) =>
            {
                self.preference(id)?
            }
            _ => {}
        }
        Ok(false)
    }

    fn event_loop(&mut self) -> Result<()> {
        loop {
            let events = self
                .panel
                .events()
                .into_iter()
                .map(Event::Control)
                .chain(self.tray.events(&self.state));
            let mut dirty = self.tray.retry_due();
            for event in events {
                match self.event(event) {
                    Ok(true) => {
                        if let Some(link) = self.link.as_mut() {
                            link.stop()?;
                        }
                        return Ok(());
                    }
                    Err(e) => {
                        self.panel.error(&format!("{e:#}"));
                        self.panel
                            .devices(self.devices.iter().map(Mic::label), self.selected());
                    }
                    Ok(false) => {}
                }
                dirty = true;
            }
            if self.job.as_ref().is_some_and(|job| job.is_finished()) {
                if let Err(e) = self.finish_pair() {
                    self.panel.show(true);
                    self.panel.error(&format!("{e:#}"));
                }
                dirty = true;
            }
            while let Some(next) = self.link.as_mut().and_then(|c| c.states.try_recv().ok()) {
                self.pending = false;
                self.state = next;
                let ready = self.tray.ready() && self.selected().is_some();
                if start_on_launch(&mut self.auto_once, &self.state, ready) {
                    self.primary()?;
                }
                dirty = true;
            }
            if let Some(c) = &mut self.link
                && c.states.is_closed()
            {
                c.stop()?;
                bail!("连接线程已退出")
            }
            if dirty {
                self.render()?
            }
        }
    }
}

// A stored opt-in is consumed exactly once, even if the first attempt failed.
fn start_on_launch(enabled: &mut bool, state: &State, ready: bool) -> bool {
    std::mem::take(enabled) && matches!(state, State::Muted(1, _)) && ready
}

#[test]
fn only_initial_ready_connection_can_open_capture() {
    let first = State::Muted(1, "已连接 · 静音".into());
    let later = State::Muted(2, "已连接 · 静音".into());
    let mut enabled = false;
    assert!(!start_on_launch(&mut enabled, &first, true));
    enabled = true;
    assert!(start_on_launch(&mut enabled, &first, true));
    assert!(!start_on_launch(&mut enabled, &first, true));
    for (event, ready) in [
        (&State::Offline("断开".into()), true),
        (&first, false),
        (&later, true),
    ] {
        enabled = true;
        assert!(!start_on_launch(&mut enabled, event, ready));
        assert!(!start_on_launch(&mut enabled, &later, true));
    }
}

fn show_licenses(dir: &Path) -> Result<()> {
    let path = dir.with_extension("licenses.txt");
    settings::replace_file(&path, bundle::licenses()?.as_bytes())?;
    let root = std::env::var_os("SystemRoot").context("缺少 SystemRoot")?;
    std::process::Command::new(PathBuf::from(root).join("System32/notepad.exe"))
        .arg(path)
        .spawn()?;
    Ok(())
}
