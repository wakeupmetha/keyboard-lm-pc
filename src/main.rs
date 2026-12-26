//! Тестовая оболочка на ПК: перехватывает клавиатуру, гоняет символьную модель и показывает
//! в виджете на панели задач подсказку и чем будет заменена опечатка.
//! По умолчанию только смотрит; «Применять» включает вставку (Tab) и исправление (пробел).
//! Ничего из набранного не пишет на диск и не отправляет в сеть: текст живёт только в памяти
//! (на диск eframe сохраняет лишь положение виджета).
//!
//! Запуск: cargo run --release -- [модель] [словарь]. По умолчанию ищет рядом с программой и выше
//! по папкам model_small_long_int8.bin (та, что пойдёт в Pico) и words.txt (оба — в релизе на GitHub).

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod fix;
mod hook;
mod model;
mod tray;
mod ui;
mod win;

use eframe::egui;
use std::collections::VecDeque;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

pub static STATE: OnceLock<Mutex<State>> = OnceLock::new();
pub static DICT: OnceLock<fix::Dict> = OnceLock::new();
static WAKE: OnceLock<Sender<()>> = OnceLock::new();

/// Что произошло: виджет показывает это с анимацией.
#[derive(Clone)]
pub enum Event {
    Fixed(String, String),  // исправлено: было, стало
    Found(String, String),  // нашлась опечатка, но «Применять» выключено
    Completed(String, String), // дописано: было, стало
    Layout(String, String),    // раскладка: набрано в чужой раскладке, стало
    Undone(String, String),    // отменено: было (вставлено нами), вернули как набрано
}

/// Клавиша текущего «слова» (всё от последнего пробела): из неё можно получить
/// символ в любой раскладке, чтобы исправить «ghbdtn» → «привет».
#[derive(Clone, Copy)]
pub struct KeyRec {
    pub vk: u16,
    pub scan: u32,
    pub shift: bool,
}

/// Сочетание клавиш (для отмены правки). По умолчанию Alt+Backspace — привычная «отмена» в Windows.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Hotkey {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub win: bool,
    pub vk: u16,
}

impl Default for Hotkey {
    fn default() -> Self {
        Hotkey { ctrl: false, alt: true, shift: false, win: false, vk: 0x08 }
    }
}

impl Hotkey {
    /// Для сохранения в настройках: «ctrl,alt,shift,win,vk».
    pub fn save(&self) -> String {
        let b = |v: bool| if v { "1" } else { "0" };
        format!("{},{},{},{},{}", b(self.ctrl), b(self.alt), b(self.shift), b(self.win), self.vk)
    }

    pub fn load(s: &str) -> Option<Hotkey> {
        let p: Vec<&str> = s.split(',').collect();
        let [c, a, sh, w, vk] = p[..] else { return None };
        Some(Hotkey { ctrl: c == "1", alt: a == "1", shift: sh == "1", win: w == "1", vk: vk.parse().ok()? })
    }

    /// Как показать пользователю: «Alt+Backspace».
    pub fn name(&self) -> String {
        let key = match self.vk {
            0x08 => "Backspace".to_string(),
            0x2E => "Delete".to_string(),
            0x20 => "Пробел".to_string(),
            0x1B => "Esc".to_string(),
            0x0D => "Enter".to_string(),
            0x30..=0x39 | 0x41..=0x5A => (self.vk as u8 as char).to_string(),
            0x70..=0x87 => format!("F{}", self.vk - 0x6F),
            vk => format!("клавиша {vk:#04x}"),
        };
        let mut parts = Vec::new();
        for (on, n) in [(self.ctrl, "Ctrl"), (self.alt, "Alt"), (self.shift, "Shift"), (self.win, "Win")] {
            if on {
                parts.push(n.to_string());
            }
        }
        parts.push(key);
        parts.join("+")
    }
}

/// Последняя правка, которую можно откатить: что набрал пользователь, что мы вставили,
/// каким знаком закончилось слово и что напечатано после.
pub struct Undo {
    pub original: String,
    pub inserted: String,
    pub sep: char,
    pub after: String,
    pub layout_back: Option<isize>, // раскладка, на которую вернуть, если мы её переключили
}

#[derive(Default)]
pub struct State {
    // ведёт хук
    pub text: String, // последние ~300 символов в нижнем регистре, '\n' = новая реплика
    pub word: String, // текущее слово как набрано (с регистром)
    pub token: Vec<KeyRec>, // клавиши от последнего пробела (для исправления раскладки)
    pub token_text: String, // те же клавиши символами, как набрано
    pub undo: Option<Undo>,
    pub ignore: std::collections::HashSet<String>, // слова, правку которых отменили: больше не трогаем
    pub select_all: bool, // был Ctrl+A: следующая печать заменит весь текст
    pub undo_key: Hotkey,    // сочетание «отменить последнюю правку»
    pub recording_key: bool, // ждём новое сочетание из настроек (его перехватит хук)
    pub key_times: VecDeque<Instant>, // время нажатий за последние ~30 с: скорость печати
    pub version: u64,
    pub layout: String,
    pub vocab: String,
    // настройки из виджета
    pub apply: bool,
    pub fix_layout: bool,
    pub paused: bool,
    pub threshold: f32,
    pub pill_pos: Option<f32>, // левый край плашки от начала панели задач (точки); None — у трея
    pub debug: bool,
    // считает модель
    pub sugg: String,
    pub sugg_p: f32,
    pub sugg_version: u64,
    pub next: Vec<(char, f32)>,
    pub change: Option<fix::Change>, // что случится, если сейчас закончить слово
    pub infer_ms: f32,
    // для виджета
    pub event: Option<(Instant, Event)>,
    pub log: VecDeque<String>,
}

impl State {
    pub fn event(&mut self, e: Event) {
        let line = match &e {
            Event::Fixed(a, b) => format!("исправлено: {a} → {b}"),
            Event::Found(a, b) => format!("опечатка (не применено): {a} → {b}"),
            Event::Completed(a, b) => format!("дописано: {a} → {b}"),
            Event::Layout(a, b) => format!("раскладка: {a} → {b}"),
            Event::Undone(a, b) => format!("отменено: {a} → {b}"),
        };
        self.log.push_front(line);
        self.log.truncate(12);
        self.event = Some((Instant::now(), e));
    }

    /// Что сделать с текущим словом, если оно закончилось. Модель не успела посчитать — ничего.
    pub fn word_end_change(&self) -> Option<fix::Change> {
        let lower = self.word.to_lowercase();
        if self.sugg_version != self.version || self.ignore.contains(&lower) {
            return None;
        }
        let before = self.text.strip_suffix(&lower)?;
        self.change.clone().filter(|_| fix::is_plain(&self.token_text, &self.word, before))
    }

    /// Подсказка после набранного: ровно то, что допишет пробел.
    pub fn shown_suggestion(&self) -> Option<&str> {
        matches!(self.word_end_change(), Some(fix::Change::Complete(_))).then_some(self.sugg.as_str())
    }
}

// --- отладочный журнал: включается в панели, пишет в debug.log рядом с программой ---
// В нём есть набранный текст, поэтому по умолчанию выключен и не включается сам при запуске.
static DEBUG_LOG: Mutex<Option<std::fs::File>> = Mutex::new(None);
static START: OnceLock<Instant> = OnceLock::new();
/// Папка проекта, где лежат модель и словарь: от неё же пишется debug.log.
pub static ROOT: OnceLock<std::path::PathBuf> = OnceLock::new();

/// Ищем файл рядом с программой и выше по папкам (exe лежит в target/release или рядом с моделью из релиза),
/// а не в текущей папке: при автозапуске с Windows текущая папка — System32.
fn find_near_exe(name: &str) -> Option<std::path::PathBuf> {
    let exe = std::env::current_exe().ok()?;
    exe.ancestors().skip(1).take(5).map(|d| d.join(name)).find(|p| p.exists())
}

pub fn debug(line: impl AsRef<str>) {
    use std::io::Write;
    if let Some(f) = DEBUG_LOG.lock().unwrap().as_mut() {
        let t = START.get_or_init(Instant::now).elapsed().as_secs_f32();
        let _ = writeln!(f, "[{t:9.3}] {}", line.as_ref());
    }
}

pub fn set_debug(on: bool) {
    let file = on
        .then(|| {
            let path = ROOT.get().map(|r| r.join("debug.log")).unwrap_or_else(|| "debug.log".into());
            std::fs::OpenOptions::new().create(true).append(true).open(path).ok()
        })
        .flatten();
    *DEBUG_LOG.lock().unwrap() = file;
    debug(if on { "--- журнал включён ---" } else { "--- журнал выключен ---" });
}

/// Текст поменялся: модель пересчитает подсказку.
pub fn bump(st: &mut State) {
    st.version += 1;
    if let Some(tx) = WAKE.get() {
        let _ = tx.send(());
    }
}

const MAX_COMPLETION: usize = 20;

/// Жадно дописываем текущее слово: берём самую вероятную букву, пока модель не захочет пробел или знак.
fn greedy_word(m: &model::Model, cache: &mut model::Cache, mut probs: Vec<f32>) -> (String, f32) {
    let (mut sugg, mut p) = (String::new(), 1.0);
    for _ in 0..MAX_COMPLETION {
        let best = (0..probs.len()).max_by(|&a, &b| probs[a].total_cmp(&probs[b])).unwrap();
        if !m.vocab[best].is_alphabetic() {
            break;
        }
        sugg.push(m.vocab[best]);
        p *= probs[best];
        probs = model::softmax(&m.step(cache, best));
    }
    (sugg, p)
}

/// ln P(слово целиком и конец слова | контекст) для каждого из слов.
fn word_scores(m: &model::Model, ctx: &str, words: &[&str]) -> Vec<f32> {
    let longest = words.iter().map(|w| w.chars().count()).max().unwrap_or(0);
    let (start, logits) = m.prefill(ctx, longest + 1);
    let first = model::softmax(&logits);
    words
        .iter()
        .map(|w| {
            let (mut cache, mut probs, mut ln) = (start.clone(), first.clone(), 0.0);
            for c in w.chars() {
                let Some(id) = m.id(c) else { return f32::MIN };
                ln += probs[id].ln();
                probs = model::softmax(&m.step(&mut cache, id));
            }
            let end: f32 = probs.iter().zip(&m.vocab).filter(|(_, c)| !c.is_alphabetic()).map(|(p, _)| p).sum();
            ln + end.ln()
        })
        .collect()
}

/// Во сколько раз замена должна быть вероятнее набранного (в единицах ln P). Подобрано на чатах, Пикабу
/// и Википедии: выше — меньше правок, ниже — чаще портит верные слова. Второй порог — для слов, которые
/// в словаре есть, но редки: «таск» и «ноды» верные, а «елси» и «сколкьо» просто частые опечатки.
const MARGIN_UNKNOWN: f32 = 8.0;
const MARGIN_RARE: f32 = 14.0;

/// Что сделать с законченным словом. Исправляем, только если замена в этом контексте намного
/// вероятнее набранного, даже с поправкой на цену промаха; иначе дописываем или не трогаем.
fn decide(m: &model::Model, dict: &fix::Dict, ctx: &str, word: &str, sugg: &str, p: f32, threshold: f32) -> Option<fix::Change> {
    let cands = dict.candidates(word);
    if !cands.is_empty() && word.chars().count() < 20 {
        let words: Vec<&str> = std::iter::once(word).chain(cands.iter().map(|(w, _)| w.as_str())).collect();
        let ln = word_scores(m, ctx, &words);
        let best = cands
            .iter()
            .zip(&ln[1..])
            // маленькая модель недооценивает частые слова: добавляем частоту из словаря
            .map(|((w, cost), l)| (w, l - ln[0] - cost + 0.5 * (dict.count(w) as f32 / 1000.0).ln()))
            .max_by(|a, b| a.1.total_cmp(&b.1));
        let margin = if dict.count(word) == 0 { MARGIN_UNKNOWN } else { MARGIN_RARE };
        if let Some((w, _)) = best.filter(|(_, gain)| *gain >= margin) {
            return Some(fix::Change::Fix(w.clone()));
        }
    }
    dict.complete(word, sugg, p, threshold).map(fix::Change::Complete)
}

fn engine(m: model::Model, rx: Receiver<()>, ui: egui::Context) {
    while rx.recv().is_ok() {
        while rx.try_recv().is_ok() {} // пачку нажатий считаем один раз
        let (text, word, version, threshold) = {
            let st = STATE.get().unwrap().lock().unwrap();
            (st.text.clone(), st.word.clone(), st.version, st.threshold)
        };
        let t0 = Instant::now();
        let (mut cache, logits) = m.prefill(&text, MAX_COMPLETION);
        let probs = model::softmax(&logits);
        let mut order: Vec<usize> = (0..probs.len()).collect();
        order.sort_by(|&a, &b| probs[b].total_cmp(&probs[a]));
        let next = order[..5].iter().map(|&i| (m.vocab[i], probs[i])).collect();

        let (sugg, p) = if word.is_empty() { (String::new(), 1.0) } else { greedy_word(&m, &mut cache, probs) };
        let lower = word.to_lowercase();
        let change = text
            .strip_suffix(&lower)
            .filter(|_| !word.is_empty())
            .and_then(|ctx| decide(&m, DICT.get().unwrap(), ctx, &lower, &sugg, p, threshold));

        let ms = t0.elapsed().as_secs_f32() * 1000.0;
        if !word.is_empty() {
            let tail: String = text.chars().rev().take(24).collect::<Vec<_>>().into_iter().rev().collect();
            debug(format!("модель: «{}» → подсказка «{sugg}» {:.0}% за {ms:.1} мс", tail.replace('\n', "⏎"), p * 100.0));
        }
        let mut st = STATE.get().unwrap().lock().unwrap();
        st.sugg = sugg;
        st.sugg_p = p;
        st.sugg_version = version;
        st.next = next;
        st.change = change;
        st.infer_ms = ms;
        drop(st);
        ui.request_repaint();
    }
}

fn main() {
    // в релизе консоли нет: ошибку показываем окном, иначе программа просто молча не откроется
    if let Err(e) = run() {
        let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
        let (text, title) = (wide(&e), wide("keyboard-lm"));
        unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::MessageBoxW(std::ptr::null_mut(), text.as_ptr(), title.as_ptr(), 0x10);
        }
    }
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().collect();
    let pick = |i: usize, name: &str| -> Result<String, String> {
        match args.get(i) {
            Some(a) => Ok(a.clone()),
            None => find_near_exe(name)
                .map(|p| p.to_string_lossy().into_owned())
                .ok_or(format!("не нашла {name} рядом с программой: скачайте его из релиза в папку проекта")),
        }
    };
    let model_path = pick(1, "model_small_long_int8.bin")?;
    let dict_path = pick(2, "words.txt")?;
    if let Some(root) = std::path::Path::new(&dict_path).parent() {
        ROOT.set(root.to_path_buf()).ok();
    }
    let (model_path, dict_path) = (model_path.as_str(), dict_path.as_str());
    let (m, check) = model::Model::load(model_path)?;
    let err = m.verify(&check);
    if err > if m.int8 { 1e-2 } else { 1e-3 } {
        return Err(format!("модель считает не так, как PyTorch: расхождение {err}"));
    }
    let model_name = std::path::Path::new(model_path).file_stem().unwrap().to_string_lossy().replace("model_", "");
    let dict = fix::Dict::load(dict_path)?;
    let info = format!("{model_name} · словарь {} тыс. слов", dict.len() / 1000);
    DICT.set(dict).ok();
    STATE
        .set(Mutex::new(State {
            vocab: m.vocab.iter().collect(),
            threshold: 0.6,
            apply: true,
            fix_layout: true,
            undo_key: Hotkey::default(),
            layout: "—".into(),
            text: "\n".into(),
            ..Default::default()
        }))
        .ok();
    let (tx, rx) = channel();
    WAKE.set(tx).ok();
    std::thread::spawn(hook::run);
    std::thread::spawn(tray::run);
    win::pin_pill(ui::PILL_TITLE, || STATE.get().unwrap().lock().unwrap().pill_pos);

    let (pos, size) = ui::pill_placement();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(ui::PILL_TITLE)
            .with_inner_size(size)
            .with_position(pos)
            .with_decorations(false)
            .with_transparent(true)
            .with_resizable(false)
            .with_taskbar(false)
            .with_always_on_top(),
        persist_window: false, // место плашки задаём сами, а не по последнему перетаскиванию
        ..Default::default()
    };
    eframe::run_native(
        "keyboard-lm",
        options,
        Box::new(move |cc| {
            win::install_fonts(&cc.egui_ctx);
            // egui-winit сам включает тень окнам без рамки, а на панели задач она лишняя
            if let Some(w) = cc.winit_window() {
                use winit::platform::windows::WindowExtWindows;
                w.set_undecorated_shadow(false);
            }
            let ui = cc.egui_ctx.clone();
            tray::UI.set(ui.clone()).ok();
            std::thread::spawn(move || engine(m, rx, ui));
            Ok(Box::new(ui::Widget::new(info, cc.storage)))
        }),
    )
    .map_err(|e| e.to_string())?;
    tray::remove();
    Ok(())
}

#[cfg(test)]
mod bench;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hotkey_roundtrip_and_name() {
        let d = Hotkey::default();
        assert_eq!(d.name(), "Alt+Backspace");
        assert_eq!(Hotkey::load(&d.save()), Some(d));
        let h = Hotkey { ctrl: true, alt: false, shift: true, win: false, vk: 0x5A };
        assert_eq!(h.name(), "Ctrl+Shift+Z");
        assert_eq!(Hotkey::load(&h.save()), Some(h));
        assert_eq!(Hotkey::load("мусор"), None);
    }
}
