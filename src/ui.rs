//! Виджет в стиле Fluent: плашка на панели задач (как у FluentFlyout) и выдвижная панель.
//! Плашка: значок, хвост набранного текста с подсказкой акцентным цветом и строка состояния.
//! Клик открывает панель с настройками. Плашка стоит на месте; сдвиг по панели задач — в настройках.

use crate::{win, Event, STATE};
use eframe::egui::{self, pos2, vec2, Color32, CornerRadius, FontFamily, FontId, Rect, Sense, Stroke, StrokeKind, Vec2};
use std::time::{Duration, Instant};

pub const PILL_TITLE: &str = "keyboard-lm · подсказки";
pub const FLYOUT_TITLE: &str = "keyboard-lm · настройки";
/// Клик мимо панели и плашки (ловит хук мыши): панель закрывается, как всплывающие окна Windows.
pub static CLOSE_FLYOUT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
const PILL: Vec2 = vec2(win::PILL_W, 40.0);

const FLYOUT_W: f32 = 360.0;
const FLYOUT_PAD: f32 = 16.0;
const FLASH_SECS: f32 = 1.6; // сколько светится вставленное нами слово

// Тёмная тема Fluent
fn card() -> Color32 {
    Color32::from_rgba_unmultiplied(32, 32, 32, 242)
}
const TEXT: Color32 = Color32::from_rgb(255, 255, 255);
const DIM: Color32 = Color32::from_rgb(170, 170, 170);
fn border() -> Color32 {
    Color32::from_rgba_unmultiplied(255, 255, 255, 22)
}


/// Где поставить плашку при первом запуске: слева на панели задач, по центру по высоте.
pub fn pill_placement() -> (egui::Pos2, Vec2) {
    let pos = match win::taskbar_rect() {
        Some(t) if t.width() > t.height() => pos2(t.left() + 12.0, t.top() + (t.height() - PILL.y) / 2.0),
        _ => pos2(12.0, 12.0),
    };
    (pos, PILL)
}

pub struct Widget {
    info: String,
    accent: Color32,
    flyout: bool,
    styled: bool,
    last_sugg: String,
    sugg_changed: Instant,
    last_line: String,
    char_at: Instant,
    autostart: bool,
    right_side: bool,
    was_open: bool,
    open: f32, // насколько панель открыта, 0..1
    flyout_drawn: bool, // у панели уже есть первый кадр: можно показывать окно
    flyout_h: f32, // высота панели по содержимому, измерена в прошлом кадре
    light: bool,
    theme_checked: Instant,
}

impl Widget {
    pub fn new(info: String, storage: Option<&dyn eframe::Storage>) -> Self {
        // настройки (не текст!) переживают перезапуск
        if let Some(s) = storage {
            let mut st = STATE.get().unwrap().lock().unwrap();
            let get = |k: &str| s.get_string(k);
            if let Some(v) = get("auto") {
                st.apply = v == "1";
            }
            if let Some(v) = get("auto_threshold").and_then(|v| v.parse().ok()) {
                st.threshold = v;
            }
            if let Some(v) = get("fix_layout") {
                st.fix_layout = v == "1";
            }
            st.pill_pos = get("pos").and_then(|v| v.parse().ok());
            if let Some(h) = get("undo_key").and_then(|v| crate::Hotkey::load(&v)) {
                st.undo_key = h;
            }
        }
        // для проверки: KB_FLYOUT — открыть панель сразу, KB_APPLY — включить автоисправление, KB_DEBUG — журнал
        let env = |k: &str| std::env::var_os(k).is_some();
        if env("KB_APPLY") {
            STATE.get().unwrap().lock().unwrap().apply = true;
        }
        if env("KB_DEBUG") {
            STATE.get().unwrap().lock().unwrap().debug = true;
            crate::set_debug(true);
        }
        let flyout = env("KB_FLYOUT");
        let now = Instant::now();
        Widget {
            info,
            accent: win::accent(),
            flyout,
            styled: false,
            last_sugg: String::new(),
            sugg_changed: now,
            last_line: String::new(),
            char_at: now,
            autostart: crate::tray::autostart_enabled(),
            right_side: true,
            was_open: false,
            open: 0.0,
            flyout_drawn: false,
            flyout_h: 620.0,
            light: win::taskbar_is_light(),
            theme_checked: now,
        }
    }

    fn style(&mut self, ctx: &egui::Context) {
        let mut v = egui::Visuals::dark();
        v.selection.bg_fill = self.accent;
        v.selection.stroke = Stroke::new(1.0, Color32::BLACK);
        v.widgets.inactive.bg_fill = Color32::from_gray(60);
        v.widgets.hovered.bg_fill = Color32::from_gray(75);
        v.slider_trailing_fill = true;
        ctx.set_visuals(v);
        self.styled = true;
    }
}

fn font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}
fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("bold".into()))
}

/// Хвост текущей строки: что пользователь видит у себя слева от курсора.
/// Только последние `words` слова текущей строки: длинный хвост текста здесь не нужен.
fn tail(text: &str, word: &str, words: usize) -> String {
    let line = text.rsplit('\n').next().unwrap_or("");
    let mut s: String = line.to_string();
    let lw = word.to_lowercase();
    if !word.is_empty() && s.ends_with(&lw) {
        s.truncate(s.len() - lw.len());
        s.push_str(word); // текущее слово с тем регистром, как набрано
    }
    let trailing_space = s.ends_with(' ');
    let parts: Vec<&str> = s.split_whitespace().collect();
    let mut out = parts[parts.len().saturating_sub(words)..].join(" ");
    if trailing_space && !out.is_empty() {
        out.push(' ');
    }
    out
}

/// Остаток подсказки, если пользователь печатает ровно то, что она предлагала.
fn carry(sugg: &str, old_line: &str, line: &str) -> String {
    let typed = line.strip_prefix(old_line).unwrap_or("\0").to_lowercase();
    sugg.strip_prefix(typed.as_str()).unwrap_or_default().to_string()
}

impl eframe::App for Widget {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0; 4] // прозрачное окно: панель задач видна насквозь
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        let st = STATE.get().unwrap().lock().unwrap();
        storage.set_string("auto", if st.apply { "1" } else { "0" }.into());
        storage.set_string("auto_threshold", st.threshold.to_string());
        storage.set_string("fix_layout", if st.fix_layout { "1" } else { "0" }.into());
        storage.set_string("undo_key", st.undo_key.save());
        if let Some(p) = st.pill_pos {
            storage.set_string("pos", p.to_string());
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        win::dress(PILL_TITLE);
        if !self.styled {
            self.style(&ctx);
        }
        let accent = self.accent;
        let now = Instant::now();
        let mut animating = false;

        // --- плашка: одна строка набора + скорость печати справа, без своей карточки (как у FluentFlyout) ---
        if now.duration_since(self.theme_checked) > Duration::from_secs(5) {
            self.light = win::taskbar_is_light();
            self.theme_checked = now;
        }
        let fg = if self.light { Color32::from_rgba_unmultiplied(28, 28, 28, 228) } else { TEXT };
        if crate::tray::TOGGLE_SETTINGS.swap(false, std::sync::atomic::Ordering::SeqCst) {
            self.flyout = !self.flyout;
        }
        if CLOSE_FLYOUT.swap(false, std::sync::atomic::Ordering::SeqCst) {
            if self.flyout {
                crate::debug("настройки закрыты: клик мимо");
            }
            self.flyout = false;
        }
        if self.flyout && !self.was_open {
            self.autostart = crate::tray::autostart_enabled(); // могли поменять из меню в трее
        }
        self.was_open = self.flyout;
        if !self.flyout {
            STATE.get().unwrap().lock().unwrap().recording_key = false; // панель закрыли — запись сочетания отменяется
        }
        let st = STATE.get().unwrap().lock().unwrap();
        let since_event = st.event.as_ref().map(|(t, _)| now.duration_since(*t).as_secs_f32()).unwrap_or(f32::MAX);
        animating |= since_event < FLASH_SECS;
        let line = tail(&st.text, &st.word, 3);
        // пока модель считает новую букву, держим остаток прежней подсказки: иначе она мигает на каждой клавише
        let sugg = if st.sugg_version == st.version {
            st.shown_suggestion().filter(|_| !st.paused).unwrap_or_default().to_string()
        } else {
            carry(&self.last_sugg, &self.last_line, &line)
        };
        if sugg != self.last_sugg {
            if sugg.is_empty() || !self.last_sugg.ends_with(&sugg) {
                self.sugg_changed = now; // новая подсказка проявляется, продолжение старой — нет
            }
            self.last_sugg = sugg.clone();
        }
        // слово, которое мы только что вставили: подсветим его акцентом и подчеркнём
        let flash_word = st.event.as_ref().filter(|_| since_event < FLASH_SECS).and_then(|(_, e)| match e {
            Event::Fixed(_, b) | Event::Completed(_, b) | Event::Layout(_, b) => Some(b.clone()),
            _ => None,
        });
        // скорость: знаков в минуту за последние 10 с; столбики — по 2 с за последние 20 с
        let cpm = st.key_times.iter().filter(|t| now.duration_since(**t).as_secs_f32() < 10.0).count() as f32 * 6.0;
        let mut bars = [0.0f32; 10];
        for t in &st.key_times {
            let age = now.duration_since(*t).as_secs_f32();
            if age < 20.0 {
                bars[9 - (age / 2.0) as usize] += 30.0; // одна клавиша за 2 с = 30 зн/мин
            }
        }
        let last_key = st.key_times.back().map(|t| now.duration_since(*t).as_secs_f32()).unwrap_or(f32::MAX);
        let paused = st.paused;
        drop(st);
        if line != self.last_line {
            if line.chars().count() == self.last_line.chars().count() + 1 {
                self.char_at = now; // напечатана одна буква: она «проявится» из акцента
            }
            self.last_line = line.clone();
        }

        let rect = ui.max_rect();
        let p = ui.painter().clone();

        // в покое — никакой подложки, только текст поверх панели задач; при наведении — тонкая рамка
        // и едва заметный фон (200 мс), чтобы было видно, что сюда можно нажать
        // клик — настройки; зажать и потянуть — двигать плашку по панели задач (только в свободные места)
        let resp = ui.interact(rect, egui::Id::unique("pill"), Sense::click_and_drag());
        if resp.clicked() {
            self.flyout = !self.flyout;
        }
        if resp.drag_started() {
            win::drag_begin(PILL_TITLE);
            self.flyout = false;
        }
        if resp.dragged() {
            if let Some(pos) = win::drag_move(PILL_TITLE) {
                STATE.get().unwrap().lock().unwrap().pill_pos = Some(pos);
            }
            ctx.request_repaint();
        }
        if resp.drag_stopped() {
            win::drag_end();
        }
        // панель настроек открываем у того края, где больше места
        if let Some(r) = ctx.input(|i| i.viewport().outer_rect) {
            self.right_side = r.center().x > ctx.input(|i| i.viewport().monitor_size).map_or(1280.0, |m| m.x / 2.0);
        }
        let over = win::cursor_over(PILL_TITLE);
        let hover = ctx.animate_bool_with_time(resp.id, over, 0.2);
        if over || hover > 0.0 {
            ctx.request_repaint_after(Duration::from_millis(60)); // заметить, что мышь ушла
        }
        let hover = 1.0 - (1.0 - hover).powi(3);
        if hover > 0.0 {
            let (fill_a, edge_a) = if self.light { (40.0, 70.0) } else { (6.0, 38.0) };
            let tint = if self.light { Color32::from_black_alpha((edge_a * hover) as u8) } else { Color32::from_white_alpha((edge_a * hover) as u8) };
            p.rect(
                rect.shrink(0.5),
                CornerRadius::same(6),
                Color32::from_white_alpha((fill_a * hover) as u8),
                Stroke::new(1.0, tint),
                StrokeKind::Inside,
            );
        }

        // --- справа: скорость печати ---
        let metric_w = 104.0;
        let active = last_key < 60.0;
        if active {
            let dim = if last_key < 5.0 { 1.0 } else { 0.45 }; // замерли — метрика притухает
            let shown_cpm = ctx.animate_value_with_time(egui::Id::unique("cpm"), cpm, 0.4);
            let right = rect.right() - 10.0;
            let g_num = p.layout_no_wrap(format!("{:.0}", shown_cpm), bold(15.0), fg.gamma_multiply(dim));
            let num_pos = pos2(right - g_num.size().x, rect.center().y - 15.0);
            p.galley(num_pos, g_num, fg);
            p.text(pos2(right, rect.center().y + 3.0), egui::Align2::RIGHT_TOP, "зн/мин", font(10.0), fg.gamma_multiply(0.5 * dim));
            // столбики за 20 с: самый правый — сейчас
            let top_v = bars.iter().cloned().fold(120.0, f32::max);
            let (bw, gap, h) = (3.0, 2.0, 16.0);
            let x_end = right - 46.0;
            for (k, v) in bars.iter().enumerate() {
                let v = ctx.animate_value_with_time(egui::Id::unique(("bar-cpm", k)), *v, 0.3);
                let bh = (v / top_v * h).max(1.5);
                let x = x_end - (10 - k) as f32 * (bw + gap);
                let r = Rect::from_min_max(pos2(x, rect.center().y + h / 2.0 - bh), pos2(x + bw, rect.center().y + h / 2.0));
                let a = if k == 9 { 1.0 } else { 0.45 };
                p.rect_filled(r, CornerRadius::same(1), accent.gamma_multiply(a * dim));
            }
            animating |= last_key < 21.0;
        }

        // --- слева: набираемый текст одной строкой ---
        let x0 = rect.left() + 10.0;
        let max_text = rect.right() - 10.0 - if active { metric_w } else { 0.0 } - x0;
        let size = 15.0;
        if paused || (line.trim().is_empty() && sugg.is_empty()) {
            let hint = if paused { "Пауза" } else { "Печатайте…" };
            p.text(pos2(x0, rect.center().y), egui::Align2::LEFT_CENTER, hint, font(size), fg.gamma_multiply(0.4));
        } else {
            // цвет каждой буквы: прошлые слова приглушены, текущее — ярко, свежая буква проявляется
            // из акцента, вставленное нами слово вспыхивает акцентом и гаснет
            let chars: Vec<char> = line.chars().collect();
            let cur_start = chars.iter().rposition(|c| *c == ' ').map_or(0, |i| i + 1);
            let flash = (1.0 - since_event / FLASH_SECS).clamp(0.0, 1.0);
            let flash_range = flash_word.as_ref().and_then(|w| {
                let low: String = line.to_lowercase();
                let at = low.rfind(&w.to_lowercase())?;
                let start = low[..at].chars().count();
                Some(start..start + w.chars().count())
            });
            let fresh = (now.duration_since(self.char_at).as_secs_f32() / 0.22).clamp(0.0, 1.0);
            animating |= fresh < 1.0;
            let colors: Vec<Color32> = (0..chars.len())
                .map(|i| {
                    let base = if i >= cur_start { fg } else { fg.gamma_multiply(0.5) };
                    if flash_range.as_ref().is_some_and(|r| r.contains(&i)) {
                        accent.lerp_to_gamma(base, 1.0 - flash)
                    } else if i + 1 == chars.len() && fresh < 1.0 {
                        accent.lerp_to_gamma(base, fresh)
                    } else {
                        base
                    }
                })
                .collect();
            // что не влезает — режем слева, без многоточия
            let sugg_w = if sugg.is_empty() { 0.0 } else { p.layout_no_wrap(sugg.clone(), font(size), fg).size().x };
            let width = |from: usize| p.layout_no_wrap(chars[from..].iter().collect(), font(size), fg).size().x;
            let mut from = 0;
            while from + 1 < chars.len() && width(from) + sugg_w + 6.0 > max_text {
                from += 1;
            }
            let mut job = egui::text::LayoutJob::default();
            for (c, col) in chars[from..].iter().zip(&colors[from..]) {
                job.append(&c.to_string(), 0.0, egui::TextFormat::simple(font(size), *col));
            }
            let g = p.layout_job(job);
            let text_w = g.size().x;
            let y = rect.center().y - g.size().y / 2.0;
            p.galley(pos2(x0, y), g, fg);
            // подчёркивание вставленного слова «пробегает» слева направо
            if let Some(r) = flash_range.filter(|r| r.start >= from && flash > 0.0) {
                let w_before = if r.start > from { p.layout_no_wrap(chars[from..r.start].iter().collect(), font(size), fg).size().x } else { 0.0 };
                let w_word = p.layout_no_wrap(chars[r.clone()].iter().collect(), font(size), fg).size().x;
                let sweep = (since_event / 0.25).clamp(0.0, 1.0);
                let uy = y + size + 3.0;
                p.rect_filled(
                    Rect::from_min_size(pos2(x0 + w_before, uy), vec2(w_word * sweep, 1.5)),
                    CornerRadius::same(1),
                    accent.gamma_multiply(flash),
                );
            }
            // курсор: тонкая полоска акцентом, мигает, пока не печатают
            let caret_x = x0 + text_w + 1.0;
            let typing = last_key < 0.6;
            let blink = typing || (now.duration_since(self.char_at).as_millis() / 530) % 2 == 0;
            if blink && !paused {
                p.rect_filled(
                    Rect::from_min_size(pos2(caret_x, rect.center().y - 8.0), vec2(1.5, 16.0)),
                    CornerRadius::same(1),
                    accent,
                );
            }
            ctx.request_repaint_after(Duration::from_millis(530));
            // подсказка: продолжение слова акцентом, проявляется за 200 мс
            if !sugg.is_empty() {
                let t = (now.duration_since(self.sugg_changed).as_secs_f32() / 0.2).clamp(0.0, 1.0);
                animating |= t < 1.0;
                let e = 1.0 - (1.0 - t).powi(2);
                p.text(pos2(caret_x + 3.0, y), egui::Align2::LEFT_TOP, &sugg, font(size), accent.gamma_multiply(0.55 * e));
            }
        }

        // свой шаг, а не animate_bool: после простоя egui отдаёт шаг длиннее всей анимации, и панель прыгает
        let step = ctx.input(|i| i.unstable_dt).min(1.0 / 30.0) / 0.18;
        self.open = (self.open + if self.flyout { step } else { -step }).clamp(0.0, 1.0);
        if self.flyout || self.open > 0.0 {
            self.show_flyout(&ctx);
        } else {
            self.flyout_drawn = false;
        }
        if animating {
            ctx.request_repaint_after(Duration::from_millis(16));
        }
    }
}

impl Widget {
    fn show_flyout(&mut self, ctx: &egui::Context) {
        let t = self.open;
        let pill = ctx.input(|i| i.viewport().outer_rect).unwrap_or(Rect::from_min_size(pos2(12.0, 900.0), PILL));
        let size = vec2(FLYOUT_W, self.flyout_h);
        let above = pill.top() > size.y + 16.0;
        let y = if above { pill.top() - size.y - 8.0 } else { pill.bottom() + 8.0 };
        let builder = egui::ViewportBuilder::default()
            .with_title(FLYOUT_TITLE)
            .with_inner_size(size)
            // панель выровнена по краю плашки, ближнему к трею или к левому краю
            .with_position(pos2(if self.right_side { pill.right() - size.x } else { pill.left() }, y))
            .with_decorations(false)
            .with_transparent(true)
            .with_resizable(false)
            .with_taskbar(false)
            .with_visible(false) // показываем сами, когда готов первый кадр и убрана рамка
            .with_always_on_top();
        let accent = self.accent;
        let info = self.info.clone();
        let mut close = false;
        let mut autostart = self.autostart;
        let mut height = size.y;
        ctx.show_viewport_immediate(egui::ViewportId::from_hash_of("flyout"), builder, |ui, _| {
            if ui.input(|i| i.viewport().close_requested()) {
                close = true;
            }
            let ease = 1.0 - (1.0 - t).powi(3);
            let full = ui.max_rect();
            let rect = full.translate(vec2(0.0, if above { 12.0 } else { -12.0 } * (1.0 - ease)));
            ui.painter().rect(
                rect.shrink(0.5),
                CornerRadius::same(10),
                card().gamma_multiply(ease),
                Stroke::new(1.0, border().gamma_multiply(ease)),
                StrokeKind::Inside,
            );
            ui.set_opacity(ease);
            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect.shrink(FLYOUT_PAD)));
            flyout_contents(&mut child, accent, &info, &mut autostart);
            height = (child.min_rect().height() + 2.0 * FLYOUT_PAD).ceil();
        });
        // содержимое другой высоты (прибавилась правка в списке): следующий кадр будет по размеру
        let fits = height == self.flyout_h;
        self.flyout_h = height;
        win::dress(FLYOUT_TITLE);
        if self.flyout_drawn && fits {
            win::show(FLYOUT_TITLE);
        }
        self.flyout_drawn = true;
        if t < 1.0 || !fits {
            ctx.request_repaint();
        }
        self.autostart = autostart;
        if close {
            crate::debug("настройки закрыты: окно попросили закрыть");
            self.flyout = false;
        }
    }
}

fn flyout_contents(ui: &mut egui::Ui, accent: Color32, info: &str, autostart: &mut bool) {
    let mut guard = STATE.get().unwrap().lock().unwrap();
    let st = &mut *guard;
    ui.label(egui::RichText::new("Подсказки клавиатуры").font(bold(16.0)).color(TEXT));
    ui.label(egui::RichText::new(info).font(font(11.0)).color(DIM));
    ui.add_space(10.0);

    group(ui, "Исправление", |ui| {
        setting(ui, accent, &mut st.apply, "Исправлять сама", "При пробеле: опечатки и недописанные слова");
        setting(ui, accent, &mut st.fix_layout, "Исправлять раскладку", "ghbdtn → привет, раскладка переключится");
        ui.label(egui::RichText::new("Уверенность для дописывания").font(font(13.0)).color(TEXT));
        ui.add(egui::Slider::new(&mut st.threshold, 0.1..=0.9).custom_formatter(|v, _| format!("{:.0}%", v * 100.0)));
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(egui::RichText::new("Отменить правку").font(font(13.5)).color(TEXT));
                ui.label(egui::RichText::new("Нажмите кнопку и новое сочетание").font(font(11.0)).color(DIM));
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if st.undo_key != crate::Hotkey::default() && !st.recording_key {
                    if ui.small_button("↺").on_hover_text("Вернуть Alt+Backspace").clicked() {
                        st.undo_key = crate::Hotkey::default();
                    }
                }
                let label = if st.recording_key { "Нажмите… (Esc — отмена)".to_string() } else { st.undo_key.name() };
                let text = egui::RichText::new(label).font(font(12.5)).color(if st.recording_key { accent } else { TEXT });
                if ui.add(egui::Button::new(text).min_size(vec2(110.0, 26.0))).clicked() {
                    st.recording_key = !st.recording_key;
                }
            });
        });
        ui.add_space(6.0);
    });
    group(ui, "Программа", |ui| {
        let was = *autostart;
        setting(ui, accent, autostart, "Запускать вместе с Windows", "Сразу после входа в систему");
        if *autostart != was {
            crate::tray::set_autostart(*autostart);
        }
        setting(ui, accent, &mut st.paused, "Пауза", "При вводе паролей. В играх на весь экран — сама");
        let was = st.debug;
        setting(ui, accent, &mut st.debug, "Отладочный журнал", "debug.log в папке проекта, в нём набранный текст");
        if st.debug != was {
            crate::set_debug(st.debug);
        }
    });

    section(ui, "Последние правки");
    if st.log.is_empty() {
        ui.label(egui::RichText::new("Пока пусто").font(font(11.5)).color(DIM));
    }
    for l in st.log.iter().take(3) {
        ui.label(egui::RichText::new(l).font(font(11.5)).color(DIM));
    }
    let ms = st.infer_ms;
    drop(guard);
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(format!("{ms:.1} мс на нажатие · текст только в памяти")).font(font(10.5)).color(DIM));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.add(egui::Button::new(egui::RichText::new("Выйти").font(font(12.5)).color(TEXT))).clicked() {
                crate::tray::quit();
            }
        });
    });
}

/// Группа настроек карточкой, как в Параметрах Windows 11.
fn group(ui: &mut egui::Ui, title: &str, body: impl FnOnce(&mut egui::Ui)) {
    section(ui, title);
    egui::Frame::new()
        .fill(Color32::from_white_alpha(8))
        .stroke(Stroke::new(1.0, Color32::from_white_alpha(14)))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(egui::Margin { bottom: 4, ..egui::Margin::same(10) }) // остальное — отступ последней строки
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            body(ui)
        });
    ui.add_space(10.0);
}

fn section(ui: &mut egui::Ui, title: &str) {
    ui.label(egui::RichText::new(title).font(bold(12.5)).color(TEXT));
    ui.add_space(2.0);
}

/// Строка настройки с переключателем в стиле Fluent.
fn setting(ui: &mut egui::Ui, accent: Color32, on: &mut bool, title: &str, hint: &str) {
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.label(egui::RichText::new(title).font(font(13.5)).color(TEXT));
            ui.label(egui::RichText::new(hint).font(font(11.0)).color(DIM));
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| toggle(ui, accent, on));
    });
    ui.add_space(6.0);
}

fn toggle(ui: &mut egui::Ui, accent: Color32, on: &mut bool) -> egui::Response {
    let (rect, mut resp) = ui.allocate_exact_size(vec2(40.0, 20.0), Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    let t = ui.ctx().animate_bool_with_time(resp.id, *on, 0.15);
    let hover = ui.ctx().animate_bool_with_time(resp.id.with("hover"), resp.hovered(), 0.1);
    let p = ui.painter();
    let off_stroke = Color32::from_gray(160);
    p.rect(
        rect,
        CornerRadius::same(10),
        Color32::TRANSPARENT.lerp_to_gamma(accent, t),
        Stroke::new(1.0, off_stroke.lerp_to_gamma(accent, t)),
        StrokeKind::Inside,
    );
    let x = egui::lerp((rect.left() + 10.0)..=(rect.right() - 10.0), t);
    let knob = Color32::from_gray(200).lerp_to_gamma(Color32::from_rgb(20, 20, 20), t);
    p.circle_filled(pos2(x, rect.center().y), 5.0 + 1.5 * hover, knob);
    resp
}

#[cfg(test)]
mod tests {
    use super::carry;

    #[test]
    fn suggestion_survives_matching_keys() {
        assert_eq!(carry("ивет", "ну пр", "ну при"), "вет");
        assert_eq!(carry("ивет", "ну пр", "ну пр"), "ивет"); // текст не менялся
        assert_eq!(carry("ивет", "ну пр", "ну про"), ""); // печатают другое
        assert_eq!(carry("ивет", "ну при", "ну пр"), ""); // стёрли букву
    }
}
