use crate::glyph;
use anyhow::{Result, ensure};
use std::{
    cell::Cell,
    ptr::{null, null_mut},
};
use windows_sys::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, WPARAM},
        Graphics::Gdi::*,
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Controls::*,
            Input::KeyboardAndMouse::{EnableWindow, IsWindowEnabled, SetFocus},
            WindowsAndMessaging::*,
        },
    },
    core::w,
};

pub mod id {
    include!(concat!(env!("OUT_DIR"), "/ids.rs"));
}
use id::*;

pub const OPEN: i32 = -1;
const EVENT: u32 = WM_APP + 73;
const PROPERTY: *const u16 = w!("MicDeck.Settings.2");
thread_local! {
    static ACCENT:Cell<[u8;3]>=const {Cell::new(glyph::BLUE)};
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}
fn rgb([r, g, b]: [u8; 3]) -> u32 {
    u32::from_le_bytes([r, g, b, 0])
}

fn primary(item: &DRAWITEMSTRUCT) {
    let mut rect = item.rcItem;
    let dc = item.hDC;
    let disabled = item.itemState & ODS_DISABLED != 0;
    let color = if disabled {
        [220, 226, 235]
    } else if item.itemState & ODS_SELECTED != 0 {
        [9, 57, 128]
    } else if item.itemState & ODS_HOTLIGHT != 0 {
        [14, 75, 170]
    } else {
        glyph::BLUE
    };
    unsafe {
        let saved = SaveDC(dc);
        FillRect(dc, &rect, GetSysColorBrush(COLOR_WINDOW));
        SelectObject(dc, GetStockObject(NULL_PEN));
        SelectObject(dc, GetStockObject(DC_BRUSH));
        SetDCBrushColor(dc, rgb(color));
        let radius = (rect.bottom - rect.top) / 3;
        RoundRect(
            dc,
            rect.left,
            rect.top,
            rect.right + 1,
            rect.bottom + 1,
            radius,
            radius,
        );
        SelectObject(dc, SendMessageW(item.hwndItem, WM_GETFONT, 0, 0) as _);
        SetBkMode(dc, TRANSPARENT as i32);
        SetTextColor(dc, rgb(if disabled { [66, 80, 102] } else { [255; 3] }));
        let mut text = [0u16; 96];
        let n = GetWindowTextW(item.hwndItem, text.as_mut_ptr(), 96);
        DrawTextW(
            dc,
            text.as_ptr(),
            n,
            &mut rect,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        if item.itemState & ODS_FOCUS != 0 {
            InflateRect(&mut rect, -4, -4);
            DrawFocusRect(dc, &rect);
        }
        RestoreDC(dc, saved);
    }
}

// Only enqueue control actions here. The main loop owns app state even during
// nested modal dialogs, synchronous paint notifications and tray menus.
unsafe extern "system" fn dialog(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_INITDIALOG => 1,
            WM_CLOSE => {
                PostMessageW(hwnd, EVENT, IDCANCEL as usize, 0);
                1
            }
            WM_COMMAND => {
                let code = (w >> 16) as u32;
                let id = (w & 0xffff) as i32;
                if code == BN_CLICKED || (id == MIC && code == CBN_SELCHANGE) {
                    PostMessageW(hwnd, EVENT, id as usize, 0);
                    return 1;
                }
                0
            }
            WM_DRAWITEM if w as i32 == PRIMARY && l != 0 => {
                primary(&*(l as *const DRAWITEMSTRUCT));
                1
            }
            WM_CTLCOLORDLG => GetSysColorBrush(COLOR_WINDOW) as isize,
            WM_CTLCOLORSTATIC | WM_CTLCOLORBTN => {
                let dc = w as HDC;
                let id = GetDlgCtrlID(l as HWND);
                let color = match id {
                    TITLE => rgb(ACCENT.get()),
                    NOTE | HINT | WARNING | VOLUME_INFO => rgb([78, 92, 112]),
                    _ => GetSysColor(COLOR_WINDOWTEXT),
                };
                SetTextColor(dc, color);
                SetBkColor(dc, GetSysColor(COLOR_WINDOW));
                SetBkMode(dc, TRANSPARENT as i32);
                GetSysColorBrush(COLOR_WINDOW) as isize
            }
            _ => 0,
        }
    }
}

pub fn wake(handle: usize) -> bool {
    let hwnd = handle as HWND;
    unsafe {
        !hwnd.is_null()
            && !GetPropW(hwnd, PROPERTY).is_null()
            && PostMessageW(hwnd, EVENT, OPEN as usize, 0) != 0
    }
}

pub struct Panel {
    hwnd: HWND,
    fonts: Vec<HFONT>,
}

impl Panel {
    pub fn create() -> Result<Self> {
        unsafe {
            let controls = INITCOMMONCONTROLSEX {
                dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
                dwICC: ICC_STANDARD_CLASSES,
            };
            InitCommonControlsEx(&controls);
            let module = GetModuleHandleW(null());
            let hwnd = CreateDialogParamW(module, PANEL as *const u16, null_mut(), Some(dialog), 0);
            ensure!(
                !hwnd.is_null(),
                "无法创建 MicDeck 窗口 · {}",
                std::io::Error::last_os_error()
            );
            let mut panel = Self {
                hwnd,
                fonts: Vec::new(),
            };
            SetPropW(hwnd, PROPERTY, 1usize as _);
            let icon = LoadIconW(module, LOGO as *const u16);
            SendMessageW(hwnd, WM_SETICON, ICON_BIG as usize, icon as isize);
            SendMessageW(hwnd, WM_SETICON, ICON_SMALL as usize, icon as isize);
            for (id, hint) in [
                (HOST, "例如 debian 或 192.168.1.20"),
                (USER, "使用 SSH 配置"),
            ] {
                SendMessageW(
                    panel.item(id),
                    EM_SETCUEBANNER,
                    1,
                    wide(hint).as_ptr() as isize,
                );
                SendMessageW(panel.item(id), EM_SETLIMITTEXT, 150, 0);
            }
            for (id, scale) in [(TITLE, 155), (PREFS, 105), (PRIMARY, 105)] {
                let control = panel.item(id);
                let font = SendMessageW(control, WM_GETFONT, 0, 0);
                let mut spec = LOGFONTW::default();
                if GetObjectW(
                    font as _,
                    size_of::<LOGFONTW>() as i32,
                    (&mut spec as *mut LOGFONTW).cast(),
                ) != 0
                {
                    spec.lfHeight = spec.lfHeight * scale / 100;
                    spec.lfWeight = 600;
                    let face = CreateFontIndirectW(&spec);
                    if !face.is_null() {
                        SendMessageW(control, WM_SETFONT, face as usize, 1);
                        panel.fonts.push(face);
                    }
                }
            }
            Ok(panel)
        }
    }
    pub fn handle(&self) -> usize {
        self.hwnd as usize
    }
    fn item(&self, id: i32) -> HWND {
        unsafe { GetDlgItem(self.hwnd, id) }
    }
    pub fn text(&self, id: i32) -> String {
        unsafe {
            let item = self.item(id);
            let mut buf = vec![0u16; GetWindowTextLengthW(item) as usize + 1];
            let n = GetWindowTextW(item, buf.as_mut_ptr(), buf.len() as i32);
            String::from_utf16_lossy(&buf[..n as usize])
        }
    }
    pub fn label(&self, id: i32, text: &str) {
        if self.text(id) != text {
            unsafe {
                SetDlgItemTextW(self.hwnd, id, wide(text).as_ptr());
            }
        }
    }
    pub fn heading(&self, title: &str, subtitle: &str, color: [u8; 3], paired: bool) {
        ACCENT.set(if paired { color } else { [24, 43, 71] });
        self.label(TITLE, title);
        self.label(NOTE, subtitle);
        unsafe {
            let resource = if !paired {
                LOGO
            } else {
                match color {
                    glyph::RED => OFFLINE_ICON,
                    glyph::GREEN => LIVE_ICON,
                    _ => MUTED_ICON,
                }
            };
            let image = LoadImageW(
                GetModuleHandleW(null()),
                resource as *const u16,
                IMAGE_ICON,
                64,
                64,
                LR_SHARED,
            );
            SendMessageW(self.item(BADGE), STM_SETICON, image as usize, 0);
            InvalidateRect(self.item(TITLE), null(), 1);
        }
    }
    pub fn enable(&self, id: i32, on: bool) {
        unsafe {
            EnableWindow(self.item(id), i32::from(on));
        }
    }
    pub fn enabled(&self, id: i32) -> bool {
        unsafe { IsWindowEnabled(self.item(id)) != 0 }
    }
    pub fn check(&self, id: i32, on: bool) {
        unsafe {
            CheckDlgButton(self.hwnd, id, if on { BST_CHECKED } else { BST_UNCHECKED });
        }
    }
    pub fn checked(&self, id: i32) -> bool {
        unsafe { IsDlgButtonChecked(self.hwnd, id) == BST_CHECKED }
    }
    pub fn paired(&self, addr: &str) {
        for id in [HOST_LABEL, HOST, USER_LABEL, USER, HINT] {
            unsafe {
                ShowWindow(self.item(id), SW_HIDE);
            }
        }
        self.label(ADDRESS, addr);
        for id in [ENDPOINT, ADDRESS, VOLUME_INFO] {
            unsafe {
                ShowWindow(self.item(id), SW_SHOW);
            }
        }
    }
    pub fn devices(&self, names: impl Iterator<Item = String>, selected: Option<usize>) {
        unsafe {
            let box_ = self.item(MIC);
            SendMessageW(box_, CB_RESETCONTENT, 0, 0);
            for name in names {
                SendMessageW(box_, CB_ADDSTRING, 0, wide(&name).as_ptr() as isize);
            }
            SendMessageW(box_, CB_SETCURSEL, selected.unwrap_or(usize::MAX), 0);
        }
    }
    pub fn selected(&self) -> Option<usize> {
        usize::try_from(unsafe { SendMessageW(self.item(MIC), CB_GETCURSEL, 0, 0) }).ok()
    }
    pub fn show(&self, first: bool) {
        unsafe {
            ShowWindow(self.hwnd, SW_RESTORE);
            SetForegroundWindow(self.hwnd);
            SetFocus(self.item(if first { HOST } else { MIC }));
        }
    }
    pub fn hide(&self) {
        unsafe {
            ShowWindow(self.hwnd, SW_HIDE);
        }
    }
    pub fn error(&self, message: &str) {
        unsafe {
            MessageBoxW(
                self.hwnd,
                wide(message).as_ptr(),
                w!("MicDeck"),
                MB_ICONWARNING,
            );
        }
    }
    pub fn consent(&self) -> bool {
        unsafe {
            MessageBoxW(
                self.hwnd,
                w!(
                    "以后启动 MicDeck 时，若首次连接成功，将自动把选中麦克风的声音传到 Debian。静默启动也会传音。\n\n仅对当前设备生效，断线重连保持静音。确定开启吗？"
                ),
                w!("允许启动后自动开麦？"),
                MB_ICONWARNING | MB_YESNO | MB_DEFBUTTON2,
            ) == IDYES
        }
    }
    pub fn events(&self) -> Vec<i32> {
        let mut events = Vec::new();
        unsafe {
            MsgWaitForMultipleObjects(0, null(), 0, 60, QS_ALLINPUT);
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                if msg.message == WM_QUIT {
                    events.push(EXIT_APP);
                    break;
                }
                if msg.hwnd == self.hwnd && msg.message == EVENT {
                    events.push(msg.wParam as i32);
                    continue;
                }
                if IsDialogMessageW(self.hwnd, &msg) == 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        }
        events
    }
}
impl Drop for Panel {
    fn drop(&mut self) {
        unsafe {
            RemovePropW(self.hwnd, PROPERTY);
            DestroyWindow(self.hwnd);
            for font in self.fonts.drain(..) {
                DeleteObject(font);
            }
        }
    }
}
