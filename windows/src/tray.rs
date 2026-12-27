use crate::{
    capture::Mic,
    glyph,
    panel::{self, id::*},
    worker::State,
};
use anyhow::Result;
use std::time::{Duration, Instant};
use tray_icon::{
    Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent,
    menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem},
};

fn icon(color: [u8; 3]) -> Result<Icon> {
    Ok(Icon::from_rgba(glyph::pixels(32, color, true), 32, 32)?)
}

pub struct Tray {
    icon: TrayIcon,
    menu: Menu,
    status: MenuItem,
    toggle: MenuItem,
    refresh: MenuItem,
    settings: MenuItem,
    quit: MenuItem,
    devices: Vec<CheckMenuItem>,
    color: [u8; 3],
    retry_at: Option<Instant>,
}

pub enum Event {
    Control(i32),
    Device(usize),
}

impl Tray {
    pub fn create() -> Result<Self> {
        let menu = Menu::new();
        let status = MenuItem::new("未连接", false, None);
        let toggle = MenuItem::new("开启麦克风", false, None);
        let refresh = MenuItem::new("刷新麦克风列表", true, None);
        let settings = MenuItem::new("打开设置", true, None);
        let quit = MenuItem::new("退出 MicDeck", true, None);
        menu.append_items(&[
            &status,
            &toggle,
            &PredefinedMenuItem::separator(),
            &refresh,
            &PredefinedMenuItem::separator(),
            &settings,
            &quit,
        ])?;
        let color = glyph::RED;
        let icon = TrayIconBuilder::new()
            .with_icon(icon(color)?)
            .with_tooltip("MicDeck · 未连接")
            .with_menu(Box::new(menu.clone()))
            .with_menu_on_left_click(false)
            .build()?;
        Ok(Self {
            icon,
            menu,
            status,
            toggle,
            refresh,
            settings,
            quit,
            devices: Vec::new(),
            color,
            retry_at: None,
        })
    }
    pub fn devices(&mut self, mics: &[Mic]) -> Result<()> {
        for item in self.devices.drain(..) {
            self.menu.remove(&item)?;
        }
        for mic in mics {
            let item = CheckMenuItem::new(mic.label().replace('&', "&&"), true, false, None);
            self.menu.insert(&item, 3 + self.devices.len())?;
            self.devices.push(item);
        }
        Ok(())
    }
    pub fn update(
        &mut self,
        label: &str,
        action: &str,
        on: bool,
        editable: bool,
        selected: Option<usize>,
        color: [u8; 3],
    ) -> Result<()> {
        self.status.set_text(label.replace('&', "&&"));
        self.toggle.set_text(action);
        self.toggle.set_enabled(on);
        self.refresh.set_enabled(editable);
        for (i, item) in self.devices.iter().enumerate() {
            item.set_checked(Some(i) == selected);
            item.set_enabled(editable);
        }
        // Explorer may not have created the taskbar yet. tray-icon listens for
        // TaskbarCreated, then we reapply changes made during that gap.
        self.retry_at = Some(Instant::now() + Duration::from_secs(2));
        if self.color != color {
            if self.icon.set_icon(Some(icon(color)?)).is_err() {
                return Ok(());
            }
            self.color = color;
        }
        let tip = format!("MicDeck · {label}")
            .chars()
            .take(90)
            .collect::<String>();
        if self.icon.set_tooltip(Some(tip)).is_ok() {
            self.retry_at = None;
        }
        Ok(())
    }
    pub fn ready(&self) -> bool {
        self.retry_at.is_none()
    }
    pub fn allow_exit(&self, yes: bool) {
        self.quit.set_enabled(yes);
    }
    pub fn retry_due(&self) -> bool {
        self.retry_at.is_some_and(|due| Instant::now() >= due)
    }
    pub fn events(&self, _state: &State) -> Vec<Event> {
        let mut out = Vec::new();
        for event in TrayIconEvent::receiver().try_iter() {
            if matches!(
                event,
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                }
            ) {
                out.push(Event::Control(panel::OPEN));
            }
        }
        let events = MenuEvent::receiver().try_iter();
        #[cfg(test)]
        let events = events.chain(smoke_event(_state, &self.toggle, &self.quit));
        for e in events {
            let id = e.id();
            if id == self.toggle.id() && self.toggle.is_enabled() {
                out.push(Event::Control(PRIMARY))
            } else if id == self.settings.id() {
                out.push(Event::Control(panel::OPEN))
            } else if id == self.quit.id() {
                out.push(Event::Control(EXIT_APP))
            } else if id == self.refresh.id() && self.refresh.is_enabled() {
                out.push(Event::Control(REFRESH))
            } else if let Some(i) = self
                .devices
                .iter()
                .position(|item| item.id() == id && item.is_enabled())
            {
                out.push(Event::Device(i))
            }
        }
        out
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
    crate::desktop::isolated(
        std::env::var("MD_DIR")?.into(),
        std::env::var("MD_ADDR")?.parse()?,
    )?;
    assert_eq!(SCRIPT.take().unwrap().1, 3);
    Ok(())
}
