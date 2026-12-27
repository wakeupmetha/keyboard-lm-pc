//! Перехват клавиатуры Windows: то же, что будет делать переходник на Pico, только на ПК.
//! Буквы берём через раскладку активного окна, поэтому RU/EN определяются сами.
//! Наши собственные нажатия (SendInput) помечены OUR_MARK и пропускаются.

use crate::fix::{match_case, Change};
use crate::{bump, debug, Event, Hotkey, KeyRec, State, Undo, DICT, STATE};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicU32, Ordering};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::SystemInformation::GetTickCount;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

/// Метка наших вставок в dwExtraInfo («KBLM»), чтобы хук не обрабатывал их второй раз.
const OUR_MARK: usize = 0x4B42_4C4D;

/// Когда хук вызывали в последний раз (GetTickCount, мс).
static LAST_SEEN: AtomicU32 = AtomicU32::new(0);

pub fn run() {
    unsafe {
        let mut hooks = install();
        SetTimer(null_mut(), 0, 2000, None);
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            if msg.message == WM_TIMER {
                revive(&mut hooks);
            }
        }
    }
}

fn seen() {
    LAST_SEEN.store(unsafe { GetTickCount() }, Ordering::Relaxed);
}

fn install() -> [HHOOK; 2] {
    seen();
    unsafe {
        let module = GetModuleHandleW(std::ptr::null());
        [
            SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_proc), module, 0),
            SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_proc), module, 0),
        ]
    }
}

/// Не успели ответить за LowLevelHooksTimeout (компьютер был занят) — Windows молча снимает хук, и узнать
/// об этом можно только косвенно: ввод в системе был, а нас не вызвали. Тогда ставим хуки заново.
/// Лишний раз сработает, если печатают в окне администратора (его клавиш мы не видим), это безвредно.
fn revive(hooks: &mut [HHOOK; 2]) -> bool {
    let mut last = LASTINPUTINFO { cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    let missed = unsafe { GetLastInputInfo(&mut last) } != 0
        && last.dwTime.wrapping_sub(LAST_SEEN.load(Ordering::Relaxed)) as i32 > 1000;
    if missed {
        for h in hooks.iter().filter(|h| !h.is_null()) {
            unsafe { UnhookWindowsHookEx(*h) };
        }
        *hooks = install();
        // часть букв прошла мимо: правка по старому слову стёрла бы не то
        new_line(&mut STATE.get().unwrap().lock().unwrap());
        debug("хук не получал ввод: поставлен заново");
    }
    missed
}

unsafe extern "system" fn keyboard_proc(code: i32, wparam: usize, lparam: isize) -> isize {
    seen();
    if code == HC_ACTION as i32 && (wparam == WM_KEYDOWN as usize || wparam == WM_SYSKEYDOWN as usize) {
        let kb = unsafe { &*(lparam as *const KBDLLHOOKSTRUCT) };
        // свои вставки помечены OUR_MARK: их не обрабатываем, остальной ввод (в т.ч. программный) — да
        if kb.dwExtraInfo != OUR_MARK && handle_key(kb.vkCode as u16, kb.scanCode) {
            return 1; // клавишу съели: вместо неё напечатали своё
        }
    }
    unsafe { CallNextHookEx(null_mut(), code, wparam, lparam) }
}

unsafe extern "system" fn mouse_proc(code: i32, wparam: usize, lparam: isize) -> isize {
    seen();
    if code == HC_ACTION as i32 && (wparam == WM_LBUTTONDOWN as usize || wparam == WM_RBUTTONDOWN as usize) {
        // клик мимо настроек и плашки закрывает настройки (кроме панели задач: там значок в трее)
        use crate::{ui, win};
        if !win::cursor_over(ui::FLYOUT_TITLE) && !win::cursor_over(ui::PILL_TITLE) && !win::cursor_over_taskbar() {
            ui::CLOSE_FLYOUT.store(true, std::sync::atomic::Ordering::SeqCst);
            if let Some(ctx) = crate::tray::UI.get() {
                ctx.request_repaint();
            }
        }
        // клик переносит курсор: начинаем новую реплику
        let mut st = STATE.get().unwrap().lock().unwrap();
        if !st.paused {
            new_line(&mut st);
        }
    }
    unsafe { CallNextHookEx(null_mut(), code, wparam, lparam) }
}

fn pressed(vk: u16) -> bool {
    unsafe { GetAsyncKeyState(vk as i32) < 0 }
}

fn new_line(st: &mut State) {
    st.word.clear();
    st.token.clear();
    st.token_text.clear();
    st.undo = None;
    st.select_all = false;
    if !st.text.ends_with('\n') {
        st.text.push('\n');
    }
    bump(st);
}

/// Текст в поле стёрт целиком (Ctrl+A и удаление/печать поверх): контекст начинаем заново.
fn clear_all(st: &mut State) {
    st.text = "\n".into();
    new_line(st);
    debug("весь текст выделен и заменён: контекст очищен");
}

/// Текущее слово по хвосту текста (после Backspace на границе слова).
fn resync_word(st: &mut State) {
    let tail: Vec<char> = st.text.chars().rev().take_while(|c| c.is_alphabetic()).collect();
    st.word = tail.into_iter().rev().collect();
}

fn pop_text(st: &mut State, n: usize) {
    for _ in 0..n {
        st.text.pop();
    }
}

/// Символы, как они лягут в текст модели: нижний регистр, незнакомые — пробел.
fn push_text(st: &mut State, s: &str) {
    for c in s.chars() {
        let lc = c.to_lowercase().next().unwrap_or(c);
        let ch = if st.vocab.contains(lc) { lc } else { ' ' };
        st.text.push(ch);
    }
}

/// Откатить последнюю правку. `keep_sep`: вернуть и знак после слова, и напечатанное после него
/// (Ctrl+Shift+Backspace); иначе (Backspace сразу после правки) — только само слово.
fn undo_last(st: &mut State, keep_sep: bool) -> bool {
    let Some(u) = st.undo.take() else { return false };
    let erase = u.inserted.chars().count() + 1 + u.after.chars().count();
    let restore = if keep_sep { format!("{}{}{}", u.original, u.sep, u.after) } else { u.original.clone() };
    send_when_released(erase, &restore);
    pop_text(st, erase);
    push_text(st, &restore);
    if let Some(hkl) = u.layout_back {
        crate::win::switch_layout(hkl);
    }
    st.ignore.insert(u.original.to_lowercase());
    if keep_sep {
        st.word.clear();
    } else {
        st.word = u.original.clone();
    }
    st.token.clear();
    st.token_text.clear();
    st.event(Event::Undone(u.inserted, u.original));
    bump(st);
    true
}

/// Ctrl+Backspace удаляет слово слева: убираем его и из контекста.
fn delete_word(st: &mut State) {
    while st.text.ends_with(' ') {
        st.text.pop();
    }
    while st.text.chars().last().is_some_and(char::is_alphanumeric) {
        st.text.pop();
    }
    st.word.clear();
    st.token.clear();
    st.token_text.clear();
    st.undo = None;
    bump(st);
}

/// true: клавишу не пропускать дальше.
fn handle_key(vk: u16, scan: u32) -> bool {
    let mut st = STATE.get().unwrap().lock().unwrap();
    if st.paused {
        return false;
    }
    if crate::win::foreground_fullscreen() {
        // игра или видео на весь экран: не подсказываем и ничего не вставляем
        if !st.word.is_empty() {
            debug("окно на весь экран: подсказки выключены");
            st.word.clear();
        }
        return false;
    }
    // сами Shift/Ctrl/Alt/Win ничего не значат, пока не нажата вторая клавиша
    if matches!(vk, VK_SHIFT | VK_LSHIFT | VK_RSHIFT | VK_CONTROL | VK_LCONTROL | VK_RCONTROL | VK_MENU | VK_LMENU
        | VK_RMENU | VK_LWIN | VK_RWIN | VK_CAPITAL)
    {
        return false;
    }
    let (ctrl, shift, alt) = (pressed(VK_CONTROL), pressed(VK_SHIFT), pressed(VK_MENU));
    let combo = Hotkey { ctrl, alt, shift, win: pressed(VK_LWIN) || pressed(VK_RWIN), vk };
    // запись нового сочетания из настроек: первое нажатие с клавишей (Esc — отмена записи)
    if st.recording_key {
        st.recording_key = false;
        if vk != VK_ESCAPE {
            st.undo_key = combo;
            debug(format!("новое сочетание отмены: {}", combo.name()));
        }
        if let Some(ctx) = crate::tray::UI.get() {
            ctx.request_repaint();
        }
        mask_alt_menu(alt);
        return true;
    }
    // отмена последней правки (по умолчанию Alt+Backspace). Нечего отменять — клавиша идёт в программу
    if combo == st.undo_key && st.undo.is_some() {
        mask_alt_menu(alt);
        undo_last(&mut st, true);
        debug(format!("{}: правка отменена", combo.name()));
        return true;
    }
    if ctrl && !alt {
        match vk {
            VK_BACK => delete_word(&mut st),
            0x41 => {
                // Ctrl+A: если дальше удалят или напечатают — значит, текст заменён целиком
                st.select_all = true;
                st.word.clear();
            }
            0x58 | 0x56 | 0x5A | 0x59 => new_line(&mut st), // Ctrl+X/V/Z/Y: текст поменялся непредсказуемо
            _ => {}                                          // Ctrl+C, Ctrl+S и т.п. текст не меняют
        }
        return false;
    }
    if [VK_MENU, VK_LWIN, VK_RWIN].iter().any(|&k| pressed(k)) {
        new_line(&mut st); // Alt+Tab, Win+… — скорее всего другое окно
        return false;
    }
    match vk {
        VK_BACK | VK_DELETE if st.select_all => clear_all(&mut st),
        VK_BACK => {
            // Backspace сразу после правки — вернуть как было набрано
            if st.undo.as_ref().is_some_and(|u| u.after.is_empty()) && undo_last(&mut st, false) {
                debug("Backspace сразу после правки: отменена");
                return true;
            }
            if let Some(u) = st.undo.as_mut() {
                u.after.pop();
            }
            st.text.pop();
            st.token.pop();
            st.token_text.pop();
            if st.word.pop().is_none() || st.word.is_empty() {
                resync_word(&mut st);
            }
            bump(&mut st);
        }
        VK_RETURN | VK_TAB => new_line(&mut st),
        VK_LEFT | VK_RIGHT | VK_UP | VK_DOWN | VK_HOME | VK_END | VK_PRIOR | VK_NEXT | VK_DELETE | VK_ESCAPE => {
            new_line(&mut st)
        }
        _ => {
            // VK_PACKET: программа ввела символ напрямую (экранная клавиатура, автотесты), он лежит в scan
            let c = if vk == VK_PACKET { char::from_u32(scan & 0xFFFF) } else { to_char(&mut st, vk, scan) };
            if let Some(c) = c {
                if st.select_all {
                    clear_all(&mut st);
                }
                let now = std::time::Instant::now();
                st.key_times.push_back(now);
                while st.key_times.front().is_some_and(|t| now.duration_since(*t).as_secs() > 30) {
                    st.key_times.pop_front();
                }
                debug(format!("клавиша {vk:#04x} → «{c}» ({}), слово «{}»", st.layout, st.word));
                if vk != VK_PACKET && c != ' ' {
                    st.token.push(KeyRec { vk, scan, shift });
                }
                return on_char(&mut st, c);
            }
        }
    }
    false
}

fn on_char(st: &mut State, c: char) -> bool {
    let lc = c.to_lowercase().next().unwrap_or(c);
    let known = st.vocab.contains(lc);
    if let Some(u) = st.undo.as_mut() {
        u.after.push(c);
        if u.after.chars().count() > 40 {
            st.undo = None; // слишком далеко ушли: откат уже не нужен
        }
    }
    if lc.is_alphabetic() && known {
        st.token_text.push(c);
        st.text.push(lc);
        st.word.push(c);
        bump(st);
        return false;
    }
    let mut swallowed = false;
    // пробел: сначала проверяем, не набрано ли всё слово в чужой раскладке
    if c == ' ' && st.fix_layout && st.apply && !st.token.is_empty() {
        swallowed = fix_layout(st);
    }
    // слово закончилось: сама исправляет опечатку или дописывает недописанное
    if !swallowed && !st.word.is_empty() && " ,.!?;:".contains(c) {
        swallowed = fix_word(st, c);
    }
    if !swallowed {
        st.text.push(if known { lc } else { ' ' });
    }
    st.word.clear();
    if c == ' ' || swallowed {
        st.token.clear();
        st.token_text.clear();
    } else {
        st.token_text.push(c);
    }
    let extra = st.text.chars().count().saturating_sub(300);
    if extra > 0 {
        st.text = st.text.chars().skip(extra).collect();
    }
    bump(st);
    swallowed
}

/// «ghbdtn» + пробел → «привет », и раскладка окна переключается на русскую (и наоборот).
fn fix_layout(st: &mut State) -> bool {
    let typed = st.token_text.clone();
    let (cur, ru, en) = (crate::win::current_layout(), crate::win::layout_for(0x419), crate::win::layout_for(0x409));
    let target = if (cur as usize) & 0xFFFF == 0x419 { en } else { ru };
    let Some(target) = target else { return false };
    let other = crate::win::keys_in_layout(&st.token, target);
    let dict = DICT.get().unwrap();
    let n = typed.chars().count();
    let prev = st.text.chars().rev().skip(n).take_while(|c| *c != '\n').find(|c| c.is_alphabetic());
    if st.ignore.contains(&typed.to_lowercase()) || !dict.wrong_layout(&typed, &other, prev) {
        return false;
    }
    debug(format!("раскладка: «{typed}» → «{other}», переключаю раскладку окна"));
    send(n, &format!("{other} "));
    crate::win::switch_layout(target);
    pop_text(st, n);
    push_text(st, &other);
    st.text.push(' ');
    st.undo = Some(Undo { original: typed.clone(), inserted: other.clone(), sep: ' ', after: String::new(), layout_back: Some(cur) });
    st.event(Event::Layout(typed, other));
    true
}

fn fix_word(st: &mut State, c: char) -> bool {
    let dict = DICT.get().unwrap();
    let lower = st.word.to_lowercase();
    let change = st.word_end_change();
    debug(format!(
        "конец слова «{}» (в словаре {} раз), подсказка «{}» {:.0}% (порог {:.0}%, свежая: {}) → {}",
        st.word,
        dict.count(&lower),
        st.sugg,
        st.sugg_p * 100.0,
        st.threshold * 100.0,
        st.sugg_version == st.version,
        match &change {
            None => "оставляю как есть".to_string(),
            Some(ch) => format!(
                "{:?} ({} раз){}",
                ch,
                dict.count(ch.target()),
                if st.apply { "" } else { ", но автоисправление выключено" }
            ),
        }
    ));
    let Some(change) = change else { return false };
    let shown = match_case(&st.word, change.target());
    if !st.apply {
        st.event(Event::Found(st.word.clone(), shown));
        return false;
    }
    let n = st.word.chars().count();
    send(n, &format!("{shown}{c}"));
    pop_text(st, n);
    st.text.push_str(change.target());
    push_text(st, &c.to_string());
    let word = st.word.clone();
    st.undo = Some(Undo { original: word.clone(), inserted: shown.clone(), sep: c, after: String::new(), layout_back: None });
    st.event(match change {
        Change::Fix(_) => Event::Fixed(word, shown),
        Change::Complete(_) => Event::Completed(word, shown),
    });
    true
}

/// Код клавиши -> символ по раскладке активного окна (+ запоминаем, какая раскладка).
fn to_char(st: &mut State, vk: u16, scan: u32) -> Option<char> {
    unsafe {
        let thread = GetWindowThreadProcessId(GetForegroundWindow(), null_mut());
        let layout = GetKeyboardLayout(thread);
        st.layout = match (layout as usize) & 0xFFFF {
            0x419 => "RU".into(),
            0x409 | 0x809 => "EN".into(),
            other => format!("{other:04x}"),
        };
        let mut keys = [0u8; 256];
        if pressed(VK_SHIFT) {
            keys[VK_SHIFT as usize] = 0x80;
        }
        keys[VK_CAPITAL as usize] = (GetKeyState(VK_CAPITAL as i32) & 1) as u8;
        let mut buf = [0u16; 8];
        // флаг 4: не трогать состояние клавиатуры (мёртвые клавиши и т.п.)
        let n = ToUnicodeEx(vk as u32, scan, keys.as_ptr(), buf.as_mut_ptr(), 8, 4, layout);
        if n == 1 {
            char::from_u32(buf[0] as u32).filter(|c| !c.is_control())
        } else {
            None
        }
    }
}

/// Отпускание Alt без другой клавиши открывает меню программы. Мы «съели» клавишу сочетания —
/// поэтому вставляем пустую клавишу 0xE8 (её нет на клавиатуре, так делает и AutoHotkey).
fn mask_alt_menu(alt: bool) {
    if alt {
        let key = |flags: u32| INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: 0xE8, wScan: 0, dwFlags: flags, time: 0, dwExtraInfo: OUR_MARK } },
        };
        let inputs = [key(0), key(KEYEVENTF_KEYUP)];
        unsafe { SendInput(2, inputs.as_ptr(), std::mem::size_of::<INPUT>() as i32) };
    }
}

/// Как `send`, но ждёт, пока отпустят Ctrl/Alt/Shift/Win: иначе наш Backspace с зажатым Alt
/// программа поймёт как Alt+Backspace (у неё это своя «отмена»).
fn send_when_released(backspaces: usize, text: &str) {
    let text = text.to_string();
    std::thread::spawn(move || {
        for _ in 0..200 {
            if ![VK_CONTROL, VK_MENU, VK_SHIFT, VK_LWIN, VK_RWIN].iter().any(|&k| pressed(k)) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        send(backspaces, &text);
    });
}

/// Стереть n символов и напечатать text. Прямо из хука: пока он не вернулся, Windows держит следующую
/// клавишу, и быстрая печать не вклинивается между нашими Backspace и вставкой.
fn send(backspaces: usize, text: &str) {
    let key = |vk: u16, scan: u16, flags: u32| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: vk, wScan: scan, dwFlags: flags, time: 0, dwExtraInfo: OUR_MARK } },
    };
    let mut inputs = Vec::new();
    for _ in 0..backspaces {
        inputs.push(key(VK_BACK, 0, 0));
        inputs.push(key(VK_BACK, 0, KEYEVENTF_KEYUP));
    }
    for u in text.encode_utf16() {
        inputs.push(key(0, u, KEYEVENTF_UNICODE));
        inputs.push(key(0, u, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP));
    }
    let sent = unsafe { SendInput(inputs.len() as u32, inputs.as_ptr(), std::mem::size_of::<INPUT>() as i32) };
    let note = if sent as usize == inputs.len() {
        String::new()
    } else {
        // обычно значит: окно запущено от администратора, а мы нет (Windows блокирует ввод)
        format!(" — ОШИБКА, ошибка Windows {}", unsafe { windows_sys::Win32::Foundation::GetLastError() })
    };
    debug(format!("вставка: ⌫×{backspaces} + «{text}», отправлено {sent} из {} событий{note}", inputs.len()));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Пустая клавиша 0xE8 с нашей меткой: ничего не печатает, но в системе это настоящий ввод.
    /// Возвращает, увидел ли её хук.
    fn tap_is_seen() -> bool {
        std::thread::sleep(std::time::Duration::from_millis(1200));
        let before = LAST_SEEN.load(Ordering::Relaxed);
        mask_alt_menu(true);
        let mut msg: MSG = unsafe { std::mem::zeroed() };
        for _ in 0..20 {
            unsafe { PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) };
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        LAST_SEEN.load(Ordering::Relaxed) != before
    }

    /// Настоящий хук Windows: сняли его за спиной у программы — он возвращается, а живой не трогаем.
    #[test]
    fn removed_hook_is_revived() {
        STATE.set(std::sync::Mutex::new(State { paused: true, word: "при".into(), ..Default::default() })).ok();
        let mut hooks = install();
        assert!(tap_is_seen());
        assert!(!revive(&mut hooks), "живой хук переставлять незачем");
        hooks.iter().for_each(|h| unsafe { assert!(UnhookWindowsHookEx(*h) != 0) });
        assert!(!tap_is_seen());
        assert!(revive(&mut hooks));
        assert!(STATE.get().unwrap().lock().unwrap().word.is_empty());
        assert!(tap_is_seen());
        hooks.iter().for_each(|h| unsafe { assert!(UnhookWindowsHookEx(*h) != 0) });
    }
}
