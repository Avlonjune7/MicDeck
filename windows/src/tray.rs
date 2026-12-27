use crate::{
    capture::{self, Mic},
    worker::{self, Action, State},
};
use anyhow::{Context, Result, bail};
use std::{net::SocketAddr, path::PathBuf, ptr::null_mut, thread};
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use tray_icon::{
    Icon, TrayIconBuilder,
    menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem},
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

fn icon(state: &State) -> Result<Icon> {
    let base = match state {
        State::Offline(_) => [97, 106, 123, 255],
        State::Muted(..) => [23, 91, 185, 255],
        State::Live => [201, 29, 56, 255],
    };
    let mut rgba = Vec::with_capacity(4096);
    for y in 0i32..32 {
        for x in 0i32..32 {
            let dx = x - 16;
            let r = dx * dx + (y - 15) * (y - 15);
            let capsule = dx * dx + (y - y.clamp(9, 15)).pow(2) <= 16;
            let arc = (y >= 15 && (42..=76).contains(&r))
                || (y >= 12 && y < 15 && (7..=8).contains(&dx.abs()));
            let stand = (23..=26).contains(&y) && (dx.abs() <= 1 || (y >= 25 && dx.abs() <= 5));
            let slash = !matches!(state, State::Live) && (x + y - 31).abs() <= 1;
            let gap = !matches!(state, State::Live) && (x + y - 31).abs() <= 3;
            rgba.extend_from_slice(if r > 240 {
                &[0; 4]
            } else if slash || (!gap && (capsule || arc || stand)) {
                &[255; 4]
            } else {
                &base
            });
        }
    }
    Ok(Icon::from_rgba(rgba, 32, 32)?)
}

pub fn run(dir: PathBuf, addr: SocketAddr) -> Result<()> {
    let guard = std::fs::File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join("tray.lock"))?;
    guard
        .try_lock()
        .context("MicDeck 已在运行，请查看系统托盘")?;
    let (commands, rx) = mpsc::unbounded_channel();
    let (tx, mut states) = mpsc::unbounded_channel();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let worker = thread::spawn(move || runtime.block_on(worker::run(dir, addr, rx, tx)));
    let result = show(addr, &commands, &mut states);
    let _ = commands.send(Action::Quit);
    drop(commands);
    worker
        .join()
        .map_err(|_| anyhow::anyhow!("发送线程异常"))??;
    result
}

struct Choices {
    devices: Vec<(Mic, CheckMenuItem)>,
    selected: Option<String>,
}
impl Choices {
    fn refresh(&mut self, menu: &Menu) -> Result<()> {
        let mics = capture::inputs()?;
        for (_, item) in self.devices.drain(..) {
            menu.remove(&item)?;
        }
        if self.selected.is_none() {
            self.selected = mics.iter().find(|m| m.default).map(|m| m.id.clone());
        }
        for mic in mics {
            let label = mic.name.replace('&', "&&") + if mic.default { "（默认）" } else { "" };
            let item =
                CheckMenuItem::new(label, true, Some(&mic.id) == self.selected.as_ref(), None);
            menu.insert(&item, 3 + self.devices.len())?;
            self.devices.push((mic, item));
        }
        Ok(())
    }
    fn selected(&self) -> Option<&Mic> {
        self.devices
            .iter()
            .find(|(m, _)| Some(&m.id) == self.selected.as_ref())
            .map(|(m, _)| m)
    }
}

fn show(
    addr: SocketAddr,
    commands: &UnboundedSender<Action>,
    states: &mut UnboundedReceiver<State>,
) -> Result<()> {
    let menu = Menu::new();
    let status = MenuItem::new("正在连接", false, None);
    let toggle = MenuItem::new("开启麦克风", false, None);
    let refresh = MenuItem::new("刷新麦克风列表", true, None);
    let quit = MenuItem::new("退出 MicDeck", true, None);
    menu.append_items(&[
        &status,
        &toggle,
        &PredefinedMenuItem::separator(),
        &refresh,
        &PredefinedMenuItem::separator(),
        &quit,
    ])?;
    let mut choices = Choices {
        devices: Vec::new(),
        selected: None,
    };
    choices.refresh(&menu)?;
    #[cfg(test)]
    if let Ok(name) = std::env::var("MD_TEST_MIC") {
        choices.selected = Some(
            choices
                .devices
                .iter()
                .find(|(mic, _)| mic.name == name)
                .context("test microphone not found")?
                .0
                .id
                .clone(),
        );
    }
    let mut state = State::Offline("正在连接".into());
    let tray = TrayIconBuilder::new()
        .with_icon(icon(&state)?)
        .with_tooltip("MicDeck · 正在连接")
        .with_menu(Box::new(menu.clone()))
        .with_menu_on_left_click(true)
        .build()?;
    let mut dirty = true;
    loop {
        // Only this thread owns the native menu, icon and Win32 message queue.
        unsafe {
            MsgWaitForMultipleObjects(0, std::ptr::null(), 0, 50, QS_ALLINPUT);
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                if msg.message == WM_QUIT {
                    return Ok(());
                }
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        let events = MenuEvent::receiver().try_iter();
        #[cfg(test)]
        let events = events.chain(smoke_event(&state, &toggle, &quit));
        for event in events {
            if event.id() == quit.id() {
                return Ok(());
            }
            if event.id() == toggle.id() && toggle.is_enabled() {
                let action = match &state {
                    State::Muted(g, _) => Action::Start(
                        *g,
                        choices.selected().context("请重新选择麦克风")?.id.clone(),
                    ),
                    State::Live => Action::Mute,
                    _ => continue,
                };
                toggle.set_enabled(false);
                refresh.set_enabled(false);
                for (_, item) in &choices.devices {
                    item.set_enabled(false);
                }
                commands.send(action)?;
            } else if refresh.is_enabled() && !matches!(state, State::Live) {
                if event.id() == refresh.id() {
                    choices.refresh(&menu)?;
                }
                for (mic, item) in &choices.devices {
                    if event.id() == item.id() {
                        choices.selected = Some(mic.id.clone());
                    }
                }
                dirty = true;
            }
        }
        while let Ok(next) = states.try_recv() {
            state = next;
            dirty = true;
        }
        if states.is_closed() {
            bail!("连接线程已退出")
        }
        if dirty {
            let live = matches!(state, State::Live);
            let selected = choices.selected();
            let label = match &state {
                State::Live => "正在传音",
                State::Muted(_, _) if selected.is_none() => "请选择可用的麦克风",
                State::Muted(_, s) | State::Offline(s) => s.as_str(),
            };
            let short: String = label.chars().take(48).collect();
            status.set_text(format!("{short}  ·  {addr}"));
            toggle.set_text(if live {
                "立即静音"
            } else {
                "开启麦克风"
            });
            toggle.set_enabled(live || (matches!(state, State::Muted(..)) && selected.is_some()));
            refresh.set_enabled(!live);
            for (mic, item) in &choices.devices {
                item.set_checked(Some(&mic.id) == choices.selected.as_ref());
                item.set_enabled(!live);
            }
            tray.set_icon(Some(icon(&state)?))?;
            let name = selected.map_or("", |m| &m.name);
            tray.set_tooltip(Some(
                format!("MicDeck · {short}\n{name}")
                    .chars()
                    .take(90)
                    .collect::<String>(),
            ))?;
            dirty = false;
        }
    }
}

#[cfg(test)]
thread_local! {
    static SCRIPT: std::cell::RefCell<Option<(std::time::Instant,u8)>> = const {std::cell::RefCell::new(None)};
}

#[cfg(test)]
fn smoke_event(state: &State, toggle: &MenuItem, quit: &MenuItem) -> Option<MenuEvent> {
    SCRIPT.with_borrow_mut(|slot| {
        let (since, step) = slot.as_mut()?;
        let seconds = since.elapsed().as_secs_f32();
        let action = match (*step, state) {
            (0, State::Muted(_, _)) if seconds >= 0.6 && toggle.is_enabled() => toggle,
            (1, State::Live) if seconds >= 2.2 && toggle.is_enabled() => toggle,
            (2, State::Muted(_, s)) if seconds >= 0.8 && s == "已连接 · 静音" => quit,
            _ if seconds > 8.0 => {
                return Some(MenuEvent {
                    id: quit.id().clone(),
                });
            }
            _ => return None,
        };
        eprintln!(
            "tray step {} state {state:?}, action {}",
            *step,
            action.text()
        );
        *step += 1;
        *since = std::time::Instant::now();
        Some(MenuEvent {
            id: action.id().clone(),
        })
    })
}

#[test]
#[ignore = "creates the real tray and sends 2.2 seconds of microphone audio to the paired test receiver"]
fn paired_tray() -> Result<()> {
    SCRIPT.set(Some((std::time::Instant::now(), 0)));
    run(
        std::env::var("MD_DIR")?.into(),
        std::env::var("MD_ADDR")?.parse()?,
    )?;
    assert_eq!(SCRIPT.take().unwrap().1, 3);
    Ok(())
}
