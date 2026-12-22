//! Мелочи Windows для виджета: где панель задач, цвет акцента, шрифты Fluent,
//! окно на панели задач и без кражи фокуса (клик по виджету не уводит курсор из текста).

use eframe::egui;
use std::sync::Arc;
use windows_sys::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::Graphics::Dwm::DwmGetColorizationColor;
use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, GetWindowRgnBox, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST};
use windows_sys::Win32::UI::HiDpi::{GetDpiForSystem, GetDpiForWindow};
use windows_sys::Win32::UI::Shell::{SHAppBarMessage, ABM_GETTASKBARPOS, APPBARDATA};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

/// Прямоугольник панели задач в логических точках (left, top, right, bottom).
pub fn taskbar_rect() -> Option<egui::Rect> {
    unsafe {
        let mut data: APPBARDATA = std::mem::zeroed();
        data.cbSize = std::mem::size_of::<APPBARDATA>() as u32;
        if SHAppBarMessage(ABM_GETTASKBARPOS, &mut data) == 0 {
            return None;
        }
        let s = GetDpiForSystem() as f32 / 96.0;
        let r = data.rc;
        Some(egui::Rect::from_min_max(
            egui::pos2(r.left as f32 / s, r.top as f32 / s),
            egui::pos2(r.right as f32 / s, r.bottom as f32 / s),
        ))
    }
}

/// Цвет акцента Windows (как у кнопки «Пуск»), иначе голубой Fluent.
pub fn accent() -> egui::Color32 {
    unsafe {
        let (mut argb, mut opaque) = (0u32, 0i32);
        if DwmGetColorizationColor(&mut argb, &mut opaque) == 0 {
            let [b, g, r, _] = argb.to_le_bytes();
            // в тёмной теме Windows берёт светлый оттенок акцента
            let lift = |c: u8| c as u16 + (255 - c as u16) * 2 / 5;
            return egui::Color32::from_rgb(lift(r) as u8, lift(g) as u8, lift(b) as u8);
        }
    }
    egui::Color32::from_rgb(0x60, 0xCD, 0xFF)
}

/// Светлая ли панель задач (Параметры → Персонализация → Цвета → режим Windows).
pub fn taskbar_is_light() -> bool {
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
    let key: Vec<u16> = "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize".encode_utf16().chain([0]).collect();
    let name: Vec<u16> = "SystemUsesLightTheme".encode_utf16().chain([0]).collect();
    let (mut value, mut size) = (0u32, 4u32);
    let ok = unsafe {
        RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr(), RRF_RT_REG_DWORD, std::ptr::null_mut(),
                     (&mut value as *mut u32).cast(), &mut size)
    };
    ok == 0 && value == 1
}

/// Segoe UI Variable для текста и Segoe Fluent Icons для значков, если они есть в системе.
pub fn install_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let mut add = |name: &str, file: &str, family: egui::FontFamily, first: bool| {
        if let Ok(bytes) = std::fs::read(format!("C:\\Windows\\Fonts\\{file}")) {
            fonts.font_data.insert(name.into(), Arc::new(egui::FontData::from_owned(bytes)));
            let list = fonts.families.entry(family).or_default();
            if first {
                list.insert(0, name.into());
            } else {
                list.push(name.into());
            }
        }
    };
    add("segoe", "SegUIVar.ttf", egui::FontFamily::Proportional, true);
    add("segoe-bold", "segoeuib.ttf", egui::FontFamily::Name("bold".into()), true);
    add("icons", "SegoeIcons.ttf", egui::FontFamily::Name("icons".into()), true);
    // запасные шрифты egui, если системных нет
    for fam in ["bold", "icons"] {
        let fallback = fonts.families[&egui::FontFamily::Proportional].clone();
        fonts.families.entry(egui::FontFamily::Name(fam.into())).or_default().extend(fallback);
    }
    ctx.set_fonts(fonts);
}

/// Стиль нашего окна: поверх всех, вне Alt+Tab, без перехвата фокуса и без системной рамки
/// (иначе Windows рисует в углу красную кнопку закрытия и серую кайму). winit может вернуть свой стиль,
/// поэтому зовём каждый кадр: если всё на месте, это две проверки.
pub fn dress(title: &str) {
    unsafe {
        let hwnd = find(title);
        if hwnd.is_null() {
            return;
        }
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let want = ex | (WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST) as isize;
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
        let frame = (WS_SYSMENU | WS_MINIMIZEBOX | WS_MAXIMIZEBOX) as isize;
        if ex == want && style & frame == 0 {
            return;
        }
        no_dwm_frame(hwnd);
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, want);
        SetWindowLongPtrW(hwnd, GWL_STYLE, style & !frame);
        let keep = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED;
        SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, keep);
    }
}

/// Показать окно, не забирая фокус у того, где печатают.
pub fn show(title: &str) {
    unsafe {
        let hwnd = find(title);
        if !hwnd.is_null() && IsWindowVisible(hwnd) == 0 {
            ShowWindow(hwnd, SW_SHOWNA);
        }
    }
}

fn find(title: &str) -> HWND {
    let wide: Vec<u16> = title.encode_utf16().chain([0]).collect();
    unsafe { FindWindowW(std::ptr::null(), wide.as_ptr()) }
}

/// Окно `a` лежит выше окна `b`?
unsafe fn is_above(a: HWND, b: HWND) -> bool {
    unsafe {
        let mut h = GetWindow(b, GW_HWNDPREV);
        while !h.is_null() && h != a {
            h = GetWindow(h, GW_HWNDPREV);
        }
        h == a
    }
}

/// Держит плашку на панели задач: на своём месте (в физических пикселях, чтобы не зависеть от масштаба)
/// и над самой панелью. Двигаем окно, только когда что-то изменилось: лишние SetWindowPos мигают
/// и поднимают плашку над чужими меню.
/// `place()` — сохранённое место плашки (левый край от начала панели, логические точки).
pub fn pin_pill(title: &'static str, place: fn() -> Option<f32>) {
    std::thread::spawn(|| loop {
        // UI Automation не трогаем, пока окно не показалось: иначе первая отрисовка не наступает
        std::thread::sleep(std::time::Duration::from_secs(2));
        refresh_busy();
    });
    std::thread::spawn(move || {
        let mut hidden = false; // прячем только показанное: до первого кадра окно прячет сам eframe
        loop {
            // чаще, чем заметит глаз: клик по панели задач поднимает её над плашкой
            std::thread::sleep(std::time::Duration::from_millis(30));
            unsafe {
                let hwnd = find(title);
                let Some(bar) = taskbar().filter(|_| !hwnd.is_null()) else { continue };
                // Поверх панели задач что-то на весь экран (игра, видео): Windows сама снимает с неё
                // «поверх всех». Плашка уходит и возвращается вместе с ней.
                let covered = GetWindowLongPtrW(bar.hwnd, GWL_EXSTYLE) & WS_EX_TOPMOST as isize == 0;
                if covered != hidden {
                    if covered && IsWindowVisible(hwnd) == 0 {
                        continue;
                    }
                    hidden = covered;
                    crate::debug(if hidden { "полный экран: плашка спрятана" } else { "плашка снова на месте" });
                    if hidden {
                        crate::ui::CLOSE_FLYOUT.store(true, std::sync::atomic::Ordering::SeqCst);
                    }
                    ShowWindow(hwnd, if hidden { SW_HIDE } else { SW_SHOWNA });
                }
                if hidden || DRAGGING.load(std::sync::atomic::Ordering::SeqCst) {
                    continue;
                }
                let Some(r) = pill_rect(place()) else { continue };
                let mut now: RECT = std::mem::zeroed();
                GetWindowRect(hwnd, &mut now);
                let moved = (now.left, now.top, now.right, now.bottom) != (r.left, r.top, r.right, r.bottom);
                if moved || !is_above(hwnd, bar.hwnd) {
                    SetWindowPos(hwnd, HWND_TOPMOST, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOACTIVATE);
                }
            }
        }
    });
}

/// Ширина плашки в логических точках; высота — по панели задач.
pub const PILL_W: f32 = 300.0;
const GAP: f32 = 12.0; // отступ от соседей: значков, трея, виджета FluentFlyout

/// Занятые места на панели задач (физические x): кнопка «Пуск», поиск, значки приложений, трей,
/// виджеты. Обновляет поток закрепления раз в пару секунд, перетаскивание берёт отсюда.
static BUSY: std::sync::Mutex<Vec<(i32, i32)>> = std::sync::Mutex::new(Vec::new());
pub static DRAGGING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static DRAG_FROM: std::sync::Mutex<Option<(i32, i32)>> = std::sync::Mutex::new(None); // (курсор x, окно x)

/// Ближайшее к `want` место для отрезка шириной `w` внутри [lo, hi], которое не задевает занятые
/// промежутки с отступом `gap`. None — свободного места такой ширины нет.
pub fn nearest_free(want: i32, w: i32, lo: i32, hi: i32, busy: &[(i32, i32)], gap: i32) -> Option<i32> {
    let mut b: Vec<(i32, i32)> = busy.iter().map(|&(a, c)| (a - gap, c + gap)).collect();
    b.sort();
    let mut free = Vec::new();
    let mut cur = lo;
    for (a, c) in b {
        if a > cur {
            free.push((cur, a.min(hi)));
        }
        cur = cur.max(c);
    }
    if cur < hi {
        free.push((cur, hi));
    }
    free.into_iter()
        .filter(|(a, c)| c - a >= w)
        .map(|(a, c)| want.clamp(a, c - w))
        .min_by_key(|x| (x - want).abs())
}

struct Bar {
    hwnd: HWND,
    rect: RECT,
    scale: f32,
}

unsafe fn taskbar() -> Option<Bar> {
    let name: Vec<u16> = "Shell_TrayWnd".encode_utf16().chain([0]).collect();
    unsafe {
        let hwnd = FindWindowW(name.as_ptr(), std::ptr::null());
        if hwnd.is_null() {
            return None;
        }
        let mut rect: RECT = std::mem::zeroed();
        GetWindowRect(hwnd, &mut rect);
        if rect.right - rect.left < rect.bottom - rect.top {
            return None; // вертикальная панель: не трогаем
        }
        Some(Bar { hwnd, rect, scale: GetDpiForWindow(hwnd) as f32 / 96.0 })
    }
}

/// Пересобрать список занятых мест: UI Automation видит кнопки новой панели Windows 11
/// (сами окна там одним куском), плюс регион виджета FluentFlyout и трей.
pub fn refresh_busy() {
    use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED};
    use windows::Win32::UI::Accessibility::{CUIAutomation, IUIAutomation, TreeScope_Descendants};
    let Some(bar) = (unsafe { taskbar() }) else { return };
    let width = bar.rect.right - bar.rect.left;
    let mut busy = Vec::new();
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let seen = (|| -> windows::core::Result<()> {
            let uia: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)?;
            let root = uia.ElementFromHandle(windows::Win32::Foundation::HWND(bar.hwnd as _))?;
            let all = root.FindAll(TreeScope_Descendants, &uia.CreateTrueCondition()?)?;
            for i in 0..all.Length()? {
                // кнопка могла исчезнуть, пока мы обходим список: пропускаем её, а не бросаем остальные
                let Ok(r) = all.GetElement(i).and_then(|e| e.CurrentBoundingRectangle()) else { continue };
                let (w, h) = (r.right - r.left, r.bottom - r.top);
                // большие контейнеры во всю панель (сама панель, мост XAML, окно FluentFlyout) — не препятствия
                if w > 0 && h > 16 && w < width / 2 {
                    busy.push((r.left, r.right));
                }
            }
            Ok(())
        })();
        // Проводник занят и не ответил: верим прошлому списку, иначе плашка прыгнет на значки и обратно.
        // Списка ещё не было — останутся хотя бы трей и FluentFlyout
        if seen.is_err() && !BUSY.lock().unwrap().is_empty() {
            return;
        }
        if let Some(f) = fluent_widget(bar.hwnd) {
            busy.push((f.left, f.right));
        }
        if let Some(t) = tray_left() {
            busy.push((t, bar.rect.right));
        }
    }
    busy.sort();
    let mut old = BUSY.lock().unwrap();
    if *old != busy {
        crate::debug(format!("занято на панели задач (px): {busy:?}"));
        *old = busy;
    }
}

/// Прямоугольник плашки в физических пикселях, строго внутри главной панели задач: по высоте с полями
/// 4 точки, по ширине — в ближайшем к сохранённому месту свободном промежутке.
/// `pos` — левый край от начала панели в логических точках; None — по умолчанию, у трея.
unsafe fn pill_rect(pos: Option<f32>) -> Option<RECT> {
    unsafe {
        let bar = taskbar()?;
        let (tb, scale) = (bar.rect, bar.scale);
        let px = |v: f32| (v * scale).round() as i32;
        let (w, h) = (px(PILL_W), tb.bottom - tb.top - px(8.0));
        let tray = tray_left().unwrap_or(tb.right);
        let want = pos.map_or(tray - px(GAP) - w, |p| tb.left + px(p));
        let busy = BUSY.lock().unwrap().clone();
        let x = nearest_free(want, w, tb.left, tb.right, &busy, px(GAP)).unwrap_or(want.clamp(tb.left, tb.right - w));
        let y = tb.top + (tb.bottom - tb.top - h) / 2;
        Some(RECT { left: x, top: y, right: x + w, bottom: y + h })
    }
}

/// Начало перетаскивания плашки: запоминаем, где были курсор и окно.
pub fn drag_begin(title: &str) {
    unsafe {
        let hwnd = find(title);
        let (mut r, mut p): (RECT, _) = (std::mem::zeroed(), std::mem::zeroed());
        if !hwnd.is_null() && GetWindowRect(hwnd, &mut r) != 0 && GetCursorPos(&mut p) != 0 {
            *DRAG_FROM.lock().unwrap() = Some((p.x, r.left));
            DRAGGING.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }
}

/// Плашка едет за курсором, но встаёт только в свободные места. Возвращает новое место
/// (левый край от начала панели, логические точки), чтобы сохранить.
pub fn drag_move(title: &str) -> Option<f32> {
    let (cx0, wx0) = (*DRAG_FROM.lock().unwrap())?;
    unsafe {
        let bar = taskbar()?;
        let hwnd = find(title);
        let mut p = std::mem::zeroed();
        if hwnd.is_null() || GetCursorPos(&mut p) == 0 {
            return None;
        }
        let pos = (wx0 + p.x - cx0 - bar.rect.left) as f32 / bar.scale;
        let r = pill_rect(Some(pos))?;
        SetWindowPos(hwnd, HWND_TOPMOST, r.left, r.top, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE);
        Some((r.left - bar.rect.left) as f32 / bar.scale)
    }
}

pub fn drag_end() {
    *DRAG_FROM.lock().unwrap() = None;
    DRAGGING.store(false, std::sync::atomic::Ordering::SeqCst);
}

/// Виджет FluentFlyout на панели задач. Он встроен в окно панели (WPF-окно HwndWrapper[FluentFlyout…])
/// размером во всю панель, а видимую часть задаёт регионом окна — по нему и берём место.
unsafe fn fluent_widget(bar: HWND) -> Option<RECT> {
    unsafe extern "system" fn each(child: HWND, out: isize) -> i32 {
        unsafe {
            let mut class = [0u16; 128];
            let n = GetClassNameW(child, class.as_mut_ptr(), 128) as usize;
            let class = String::from_utf16_lossy(&class[..n]);
            if !class.starts_with("HwndWrapper[FluentFlyout") || IsWindowVisible(child) == 0 {
                return 1;
            }
            let mut win: RECT = std::mem::zeroed();
            let mut rgn: RECT = std::mem::zeroed();
            GetWindowRect(child, &mut win);
            // 2 — простой регион, 3 — составной (виджет + визуализатор): берём общий прямоугольник
            if GetWindowRgnBox(child, &mut rgn) >= 2 && rgn.right > rgn.left {
                *(out as *mut Option<RECT>) = Some(RECT {
                    left: win.left + rgn.left,
                    top: win.top + rgn.top,
                    right: win.left + rgn.right,
                    bottom: win.top + rgn.bottom,
                });
                return 0;
            }
            1
        }
    }
    let mut found: Option<RECT> = None;
    unsafe { EnumChildWindows(bar, Some(each), (&mut found as *mut Option<RECT>) as isize) };
    found
}

/// Windows 11 сама рисует вокруг окна серую рамку в 1 px и скругляет углы. Для виджета на
/// панели задач это лишнее: убираем рамку (цвет «нет») и скругление DWM, своё скругление рисуем сами.
unsafe fn no_dwm_frame(hwnd: HWND) {
    use windows_sys::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_WINDOW_CORNER_PREFERENCE};
    const DWMWA_COLOR_NONE: u32 = 0xFFFF_FFFE;
    const DWMWCP_DONOTROUND: u32 = 1;
    unsafe {
        let set = |attr: u32, v: u32| DwmSetWindowAttribute(hwnd, attr as _, (&v as *const u32).cast(), 4);
        set(DWMWA_BORDER_COLOR as u32, DWMWA_COLOR_NONE);
        set(DWMWA_WINDOW_CORNER_PREFERENCE as u32, DWMWCP_DONOTROUND);
    }
}

/// Курсор сейчас над окном с таким заголовком? Окно не забирает фокус, поэтому Windows не шлёт ему
/// «мышь ушла», и egui считает наведение залипшим. Спрашиваем у системы напрямую.
pub fn cursor_over(title: &str) -> bool {
    unsafe {
        let hwnd = find(title);
        let mut r: RECT = std::mem::zeroed();
        let mut p = std::mem::zeroed();
        !hwnd.is_null() && GetWindowRect(hwnd, &mut r) != 0 && GetCursorPos(&mut p) != 0
            && p.x >= r.left && p.x < r.right && p.y >= r.top && p.y < r.bottom
    }
}

/// Курсор над главной панелью задач.
pub fn cursor_over_taskbar() -> bool {
    let bar: Vec<u16> = "Shell_TrayWnd".encode_utf16().chain([0]).collect();
    unsafe {
        let hwnd = FindWindowW(bar.as_ptr(), std::ptr::null());
        let mut r: RECT = std::mem::zeroed();
        let mut p = std::mem::zeroed();
        !hwnd.is_null() && GetWindowRect(hwnd, &mut r) != 0 && GetCursorPos(&mut p) != 0
            && p.x >= r.left && p.x < r.right && p.y >= r.top && p.y < r.bottom
    }
}

/// Левый край трея (значки, язык, часы) главной панели задач, в физических пикселях.
fn tray_left() -> Option<i32> {
    let w = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    unsafe {
        let bar = FindWindowW(w("Shell_TrayWnd").as_ptr(), std::ptr::null());
        if bar.is_null() {
            return None;
        }
        let tray = FindWindowExW(bar, std::ptr::null_mut(), w("TrayNotifyWnd").as_ptr(), std::ptr::null());
        if tray.is_null() {
            return None;
        }
        let mut r: RECT = std::mem::zeroed();
        (GetWindowRect(tray, &mut r) != 0).then_some(r.left)
    }
}

/// Активное окно на весь экран (игра, видео): там подсказки и правки не нужны и опасны.
pub fn foreground_fullscreen() -> bool {
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_null() || hwnd == GetShellWindow() || hwnd == GetDesktopWindow() {
            return false;
        }
        // развёрнутое окно с рамкой — не полный экран, даже если на его мониторе нет панели задач
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
        if style & WS_MAXIMIZE != 0 && style & WS_THICKFRAME != 0 {
            return false;
        }
        let mut r: RECT = std::mem::zeroed();
        if GetWindowRect(hwnd, &mut r) == 0 {
            return false;
        }
        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut mi) == 0 {
            return false;
        }
        let m = mi.rcMonitor;
        r.left <= m.left && r.top <= m.top && r.right >= m.right && r.bottom >= m.bottom
    }
}

// --- раскладки: «ghbdtn» → «привет» ---

/// Установленные раскладки по коду языка (0x419 — русская, 0x409 — английская).
pub fn layout_for(lang: usize) -> Option<isize> {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetKeyboardLayoutList;
    let mut list = [std::ptr::null_mut(); 16];
    let n = unsafe { GetKeyboardLayoutList(16, list.as_mut_ptr()) } as usize;
    list[..n].iter().map(|&h| h as isize).find(|&h| (h as usize) & 0xFFFF == lang)
}

/// Те же клавиши, напечатанные в раскладке `hkl` (с учётом Shift).
pub fn keys_in_layout(keys: &[crate::KeyRec], hkl: isize) -> String {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{ToUnicodeEx, VK_SHIFT};
    keys.iter()
        .filter_map(|k| {
            let mut state = [0u8; 256];
            if k.shift {
                state[VK_SHIFT as usize] = 0x80;
            }
            let mut buf = [0u16; 8];
            let n = unsafe { ToUnicodeEx(k.vk as u32, k.scan, state.as_ptr(), buf.as_mut_ptr(), 8, 4, hkl as _) };
            (n == 1).then(|| char::from_u32(buf[0] as u32)).flatten()
        })
        .collect()
}

/// Переключить раскладку у активного окна (как Alt+Shift, но сразу на нужную).
pub fn switch_layout(hkl: isize) {
    const WM_INPUTLANGCHANGEREQUEST: u32 = 0x0050;
    unsafe {
        let hwnd = GetForegroundWindow();
        if !hwnd.is_null() {
            PostMessageW(hwnd, WM_INPUTLANGCHANGEREQUEST, 0, hkl);
        }
    }
}

/// Раскладка активного окна сейчас.
pub fn current_layout() -> isize {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetKeyboardLayout;
    unsafe { GetKeyboardLayout(GetWindowThreadProcessId(GetForegroundWindow(), std::ptr::null_mut())) as isize }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Плашка встаёт только в свободные места: между FluentFlyout, значками и треем, с отступом.
    #[test]
    fn pill_never_overlaps_neighbours() {
        let busy = [(20, 122), (1082, 1479), (2270, 2560)];
        let free = |want| nearest_free(want, 300, 0, 2560, &busy, 12);
        assert_eq!(free(1300), Some(1491)); // посреди значков — к ближнему краю справа
        assert_eq!(free(1000), Some(770)); // ближе к левому промежутку
        assert_eq!(free(2200), Some(1958)); // упёрлась в трей
        assert_eq!(free(-50), Some(134)); // левее FluentFlyout места нет — встаёт правее него
        assert_eq!(nearest_free(100, 300, 0, 400, &[(150, 250)], 12), None); // некуда
    }

    /// На настоящих раскладках Windows: клавиши G H B D T N в русской раскладке — «привет»,
    /// а Shift+G и запятая (клавиша «Б») тоже переводятся.
    #[test]
    fn keys_convert_between_layouts() {
        let (Some(ru), Some(en)) = (layout_for(0x419), layout_for(0x409)) else { return };
        let rec = |vk: u16, shift: bool| crate::KeyRec { vk, scan: 0, shift };
        let ghbdtn: Vec<_> = "GHBDTN".bytes().map(|b| rec(b as u16, false)).collect();
        assert_eq!(keys_in_layout(&ghbdtn, ru), "привет");
        assert_eq!(keys_in_layout(&ghbdtn, en), "ghbdtn");
        let obuv = [rec(b'J' as u16, true), rec(0xBC, false), rec(b'E' as u16, false), rec(b'D' as u16, false), rec(b'M' as u16, false)];
        assert_eq!(keys_in_layout(&obuv, ru), "Обувь"); // 0xBC — клавиша «, / Б»
    }
}
