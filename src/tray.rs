//! Значок в трее: левый клик — настройки, правый — меню (настройки, пауза, автозапуск, выход).
//! Плюс автозапуск с Windows через HKCU\...\Run.

use crate::STATE;
use eframe::egui;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Shell::{Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

/// Окно попросили открыть/закрыть настройки (клик по значку): виджет читает и сбрасывает.
pub static TOGGLE_SETTINGS: AtomicBool = AtomicBool::new(false);
pub static UI: OnceLock<egui::Context> = OnceLock::new();
static ICON: Mutex<Option<Nid>> = Mutex::new(None);

/// Данные значка храним между потоками: внутри только дескрипторы окна и иконки.
struct Nid(NOTIFYICONDATAW);
unsafe impl Send for Nid {}

const WM_TRAY: u32 = WM_APP + 1;
const ID_SETTINGS: usize = 1;
const ID_PAUSE: usize = 2;
const ID_AUTOSTART: usize = 3;
const ID_EXIT: usize = 4;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

pub fn run() {
    unsafe {
        let module = GetModuleHandleW(std::ptr::null());
        let class = wide("keyboard-lm-tray");
        let wc = WNDCLASSW { lpfnWndProc: Some(proc_), hInstance: module, lpszClassName: class.as_ptr(), ..std::mem::zeroed() };
        RegisterClassW(&wc);
        // невидимое окно: только чтобы получать события значка и показывать меню
        let hwnd = CreateWindowExW(0, class.as_ptr(), class.as_ptr(), 0, 0, 0, 0, 0, std::ptr::null_mut(), std::ptr::null_mut(), module, std::ptr::null());
        add_icon(hwnd);
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            DispatchMessageW(&msg);
        }
    }
}

unsafe fn add_icon(hwnd: HWND) {
    unsafe {
        // иконка из ресурсов .exe (type.png → app.ico, все размеры) — Windows выберет чёткий под масштаб;
        // если ресурса нет (например, сборка без build.rs) — из PNG
        let size = GetSystemMetrics(SM_CXSMICON);
        let mut icon = LoadImageW(GetModuleHandleW(std::ptr::null()), 1 as _, IMAGE_ICON, size, size, LR_DEFAULTCOLOR);
        if icon.is_null() {
            let png = include_bytes!("../assets/tray.png");
            icon = CreateIconFromResourceEx(png.as_ptr(), png.len() as u32, 1, 0x0003_0000, size, size, LR_DEFAULTCOLOR);
        }
        let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd;
        nid.uID = 1;
        nid.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
        nid.uCallbackMessage = WM_TRAY;
        nid.hIcon = icon;
        for (dst, src) in nid.szTip.iter_mut().zip(wide("Подсказки клавиатуры")) {
            *dst = src;
        }
        Shell_NotifyIconW(NIM_ADD, &nid);
        *ICON.lock().unwrap() = Some(Nid(nid));
    }
}

/// Убрать значок (при выходе), иначе он висит в трее, пока над ним не проведут мышью.
pub fn remove() {
    if let Some(Nid(nid)) = ICON.lock().unwrap().take() {
        unsafe { Shell_NotifyIconW(NIM_DELETE, &nid) };
    }
}

fn repaint() {
    if let Some(ctx) = UI.get() {
        ctx.request_repaint();
    }
}

pub fn quit() {
    remove();
    if let Some(ctx) = UI.get() {
        // закрываем через eframe: он сохранит настройки и завершит программу
        ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Close);
        ctx.request_repaint();
    } else {
        std::process::exit(0);
    }
}

unsafe extern "system" fn proc_(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        // проводник перезапустили — значок пропал, ставим заново
        static TASKBAR_CREATED: OnceLock<u32> = OnceLock::new();
        let created = *TASKBAR_CREATED.get_or_init(|| RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()));
        if msg == created {
            add_icon(hwnd);
            return 0;
        }
        if msg == WM_TRAY {
            match (lparam & 0xFFFF) as u32 {
                WM_LBUTTONUP => {
                    TOGGLE_SETTINGS.store(true, Ordering::SeqCst);
                    repaint();
                }
                WM_RBUTTONUP => show_menu(hwnd),
                _ => {}
            }
            return 0;
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}

unsafe fn show_menu(hwnd: HWND) {
    unsafe {
        let paused = STATE.get().map(|s| s.lock().unwrap().paused).unwrap_or(false);
        let menu = CreatePopupMenu();
        let item = |id: usize, text: &str, checked: bool| {
            let flags = MF_STRING | if checked { MF_CHECKED } else { MF_UNCHECKED };
            AppendMenuW(menu, flags, id, wide(text).as_ptr());
        };
        item(ID_SETTINGS, "Настройки", false);
        item(ID_PAUSE, "Пауза", paused);
        item(ID_AUTOSTART, "Запускать вместе с Windows", autostart_enabled());
        AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
        item(ID_EXIT, "Выход", false);
        let mut p = std::mem::zeroed();
        GetCursorPos(&mut p);
        SetForegroundWindow(hwnd); // иначе меню не закрывается кликом мимо
        let cmd = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN, p.x, p.y, 0, hwnd, std::ptr::null()) as usize;
        DestroyMenu(menu);
        match cmd {
            ID_SETTINGS => {
                TOGGLE_SETTINGS.store(true, Ordering::SeqCst);
                repaint();
            }
            ID_PAUSE => {
                if let Some(s) = STATE.get() {
                    let mut st = s.lock().unwrap();
                    st.paused = !st.paused;
                }
                repaint();
            }
            ID_AUTOSTART => set_autostart(!autostart_enabled()),
            ID_EXIT => quit(),
            _ => {}
        }
    }
}

// --- автозапуск: строка в HKCU\Software\Microsoft\Windows\CurrentVersion\Run ---

const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const RUN_NAME: &str = "keyboard-lm";

pub fn autostart_enabled() -> bool {
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_SZ};
    let mut size = 0u32;
    unsafe {
        RegGetValueW(HKEY_CURRENT_USER, wide(RUN_KEY).as_ptr(), wide(RUN_NAME).as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), std::ptr::null_mut(), &mut size) == 0
    }
}

pub fn set_autostart(on: bool) {
    use windows_sys::Win32::System::Registry::{RegDeleteKeyValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ};
    unsafe {
        if on {
            let Ok(exe) = std::env::current_exe() else { return };
            let value = wide(&format!("\"{}\"", exe.display()));
            RegSetKeyValueW(HKEY_CURRENT_USER, wide(RUN_KEY).as_ptr(), wide(RUN_NAME).as_ptr(), REG_SZ, value.as_ptr().cast(), (value.len() * 2) as u32);
        } else {
            RegDeleteKeyValueW(HKEY_CURRENT_USER, wide(RUN_KEY).as_ptr(), wide(RUN_NAME).as_ptr());
        }
    }
    crate::debug(format!("автозапуск: {}", if on { "включён" } else { "выключен" }));
}
