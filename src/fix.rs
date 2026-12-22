//! Исправление опечаток. Словарь предлагает замены, похожие на настоящий промах по клавишам,
//! а решает языковая модель по контексту (см. `decide` в main.rs). Главное правило: не мешать печатать.
//! Сомневаемся — не трогаем.

use std::collections::HashMap;
use std::fs;

const KNOWN: u32 = 50; // слово встречалось хотя бы столько раз: оно верное, не трогаем
const MIN_CANDIDATE: u32 = 200; // замена должна быть частым словом
const MAX_CANDIDATES: usize = 8; // столько самых частых замен проверяет модель

const COMPLETE_MIN: u32 = 30; // дописываем только до слова, которое реально встречается
const COMPLETE_RATIO: u32 = 200; // а само набранное — намного реже («спасиб» 69 → «спасибо» 25 тыс.; «дел» не трогаем)
const LAYOUT_RATIO: u32 = 20;

/// Что сделать со словом, когда пользователь его закончил (пробел или знак препинания).
#[derive(Clone, Debug, PartialEq)]
pub enum Change {
    Fix(String),      // опечатка: заменить на это слово
    Complete(String), // недописанное: дописать до этого слова
}

impl Change {
    pub fn target(&self) -> &str {
        match self {
            Change::Fix(w) | Change::Complete(w) => w,
        }
    }
}

pub struct Dict {
    counts: HashMap<String, u32>,
}

impl Dict {
    pub fn load(path: &str) -> Result<Dict, String> {
        let text = fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
        let counts = text
            .lines()
            .filter_map(|l| l.split_once('\t'))
            .map(|(w, c)| (w.to_string(), c.parse().unwrap_or(0)))
            .collect();
        Ok(Dict { counts })
    }

    #[cfg(test)]
    fn from_pairs(pairs: &[(&str, u32)]) -> Dict {
        Dict { counts: pairs.iter().map(|(w, c)| (w.to_string(), *c)).collect() }
    }

    pub fn len(&self) -> usize {
        self.counts.len()
    }

    /// Сколько раз слово встретилось в корпусе (для отладочного журнала).
    pub fn count(&self, word: &str) -> u32 {
        self.counts.get(word).copied().unwrap_or(0)
    }

    /// Слово не дописано? Модель уверена в продолжении, а целое слово встречается намного чаще набранного.
    pub fn complete(&self, word: &str, sugg: &str, p: f32, threshold: f32) -> Option<String> {
        if sugg.is_empty() || p < threshold || word.chars().count() < 3 || !is_russian(word) {
            return None;
        }
        let full = format!("{word}{sugg}");
        let (own, whole) = (self.count(word), self.count(&full));
        (whole >= COMPLETE_MIN && whole >= COMPLETE_RATIO * own).then_some(full)
    }

    /// Набрано в чужой раскладке? `typed` — как набрано, `other` — те же клавиши в другой раскладке
    /// («ghbdtn» / «привет»). Да, если в другой раскладке получается частое слово, а набранное
    /// почти не встречается (так «hello» не превратится в «руддщ»). `prev` — последняя буква перед словом:
    /// короткое слово на том же языке, что и предыдущее, не трогаем («react vs», а не «react мы»).
    pub fn wrong_layout(&self, typed: &str, other: &str, prev: Option<char>) -> bool {
        let core = |s: &str| s.trim_matches(|c: char| !c.is_alphabetic()).to_lowercase();
        let (a, b) = (core(typed), core(other));
        let len = b.chars().count();
        // одна буква со знаком («v,») — это буква со знаком, а не «мб»
        if len < 2 || a.chars().count() < 2 || !b.chars().all(char::is_alphabetic) {
            return false;
        }
        let same_script = prev.is_some_and(|p| p.is_ascii() == a.starts_with(|c: char| c.is_ascii()));
        if len <= 3 && same_script {
            return false;
        }
        let (own, conv) = (self.count(&a), self.count(&b));
        conv >= KNOWN && conv >= LAYOUT_RATIO * (own + 1)
    }

    /// Возможные исправления слова (в нижнем регистре): частые слова на расстоянии одного промаха
    /// и цена этого промаха. Пусто — слово не трогаем: оно верное, короткое или не русское.
    pub fn candidates(&self, word: &str) -> Vec<(String, f32)> {
        let w: Vec<char> = word.chars().collect();
        if w.len() < 3 || !is_russian(word) || self.count(word) >= KNOWN {
            return Vec::new();
        }
        let mut best: HashMap<String, f32> = HashMap::new();
        for (cand, cost) in slips(&w) {
            if self.count(&cand) >= MIN_CANDIDATE {
                let c = best.entry(cand).or_insert(cost);
                *c = c.min(cost);
            }
        }
        let mut out: Vec<(String, f32)> = best.into_iter().collect();
        out.sort_by_key(|(c, _)| std::cmp::Reverse(self.count(c)));
        out.truncate(MAX_CANDIDATES);
        out
    }
}

/// Латиницу не правим и не дописываем: в словаре её мало, а набирают ею код, команды и названия.
fn is_russian(w: &str) -> bool {
    w.chars().all(|c| matches!(c, 'а'..='я' | 'ё'))
}

/// Соседние клавиши русской раскладки: ряды сдвинуты на полклавиши, как на настоящей клавиатуре.
fn near(a: char, b: char) -> bool {
    let at = |c: char| {
        ["йцукенгшщзхъ", "фывапролджэ", "ячсмитьбю"].iter().enumerate().find_map(|(row, keys)| {
            let col = keys.chars().position(|k| k == c)?;
            Some((row as f32, col as f32 + [0.0, 0.25, 0.75][row]))
        })
    };
    let (Some((r1, x1)), Some((r2, x2))) = (at(a), at(b)) else { return false };
    a != b && (r1 - r2).abs() <= 1.0 && (x1 - x2).abs() <= 1.0
}

/// Пишут на слух: безударные гласные, парные согласные.
fn sounds_like(a: char, b: char) -> bool {
    ["оа", "еи", "ея", "иы", "её", "эе", "шщ", "ьъ", "зс", "дт", "бп", "гк", "вф", "жш"]
        .iter()
        .any(|p| p.contains(a) && p.contains(b))
}

// цена промаха: насколько увереннее должна быть модель (в единицах ln P)
const EASY: f32 = 1.0; // две буквы местами, задвоенная буква
const USUAL: f32 = 2.0; // соседняя клавиша, пропущенная буква, написание на слух

/// Что могли хотеть набрать, если в `w` ровно один промах, и цена промаха.
/// Замены, не похожие на промах («сквад» → «склад»), сюда не попадают.
fn slips(w: &[char]) -> Vec<(String, f32)> {
    let mut out = Vec::new();
    let mut add = |v: Vec<char>, cost: f32| out.push((v.into_iter().collect::<String>(), cost));
    let n = w.len();
    let alphabet = || ('а'..='я').chain(['ё']);
    for i in 0..n {
        // лишняя буква: задвоилась или задели соседнюю клавишу
        let around = [i.checked_sub(1).map(|j| w[j]), w.get(i + 1).copied()];
        let without = || [&w[..i], &w[i + 1..]].concat();
        if around.contains(&Some(w[i])) {
            add(without(), EASY);
        } else if around.iter().flatten().any(|&c| near(c, w[i])) {
            add(without(), USUAL);
        }
        // две буквы местами
        if i + 1 < n {
            let mut v = w.to_vec();
            v.swap(i, i + 1);
            add(v, EASY);
        }
        // не та буква; в первой ошибаются редко, зато новые слова отличаются часто: «деплой» — не «теплой»
        for c in alphabet().filter(|&c| i > 0 && (near(c, w[i]) || sounds_like(c, w[i]))) {
            let mut v = w.to_vec();
            v[i] = c;
            add(v, USUAL);
        }
    }
    // пропущенная буква
    for i in 0..=n {
        for c in alphabet() {
            let mut v = w.to_vec();
            v.insert(i, c);
            add(v, USUAL);
        }
    }
    out
}

/// Обычное ли это слово. `token` — всё от последнего пробела, `before` — текст до слова.
/// Не трогаем части адресов, путей, команд и слов с дефисом («/деплой», «кто-т»), сокращения («МГУ»)
/// и имена: слово с большой буквы не в начале фразы.
pub fn is_plain(token: &str, word: &str, before: &str) -> bool {
    let mut letters = word.chars();
    let capital = letters.next().is_some_and(char::is_uppercase);
    let phrase_start = before.trim_end_matches(' ').chars().last().is_none_or(|c| "\n.!?…".contains(c));
    token.trim_start_matches(['"', '«', '„', '“', '(']) == word
        && !letters.any(char::is_uppercase)
        && (!capital || phrase_start)
}

/// Переносит регистр набранного слова на исправленное: «Превет» -> «Привет».
pub fn match_case(typed: &str, fixed: &str) -> String {
    let first_upper = typed.chars().next().is_some_and(|c| c.is_uppercase());
    let all_upper = typed.chars().count() > 1 && typed.chars().all(|c| c.is_uppercase());
    if all_upper {
        fixed.to_uppercase()
    } else if first_upper {
        let mut c = fixed.chars();
        c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
    } else {
        fixed.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offers_only_likely_slips() {
        let d = Dict::from_pairs(&[("привет", 7680), ("завтра", 3963), ("склад", 900), ("теплой", 900), ("так", 9000),
                                   ("таск", 60), ("правила", 5000)]);
        let c = |w: &str| d.candidates(w).into_iter().map(|(w, _)| w).collect::<Vec<_>>();
        assert_eq!(c("превет"), ["привет"]); // на слух
        assert_eq!(c("поивет"), ["привет"]); // соседняя клавиша
        assert_eq!(c("зватра"), ["завтра"]); // перестановка
        assert_eq!(c("завтрра"), ["завтра"]); // лишняя буква
        assert_eq!(c("зватр"), Vec::<String>::new()); // два промаха — уже гадание
        for ok in ["привет", "таск", "сквад", "деплой", "github", "па"] {
            assert_eq!(c(ok), Vec::<String>::new(), "{ok} не трогаем");
        }
        assert_eq!(match_case("Превет", "привет"), "Привет");
    }

    #[test]
    fn plain_words_only() {
        assert!(is_plain("превет", "превет", "\nну "));
        assert!(is_plain("(превет", "превет", "\nну ("));
        assert!(is_plain("Превет", "Превет", "\n")); // начало фразы
        assert!(is_plain("Превет", "Превет", "\nну да. "));
        assert!(!is_plain("Иванов", "Иванов", "\nпишет ")); // имя
        assert!(!is_plain("МГУ", "МГУ", "\n")); // сокращение
        assert!(!is_plain("/деплой", "деплой", "\n/")); // команда
        assert!(!is_plain("кто-т", "т", "\nкто-")); // дефис
        assert!(!is_plain("", "превет", "\n")); // вернулись Backspace в старое слово: правят руками
    }

    #[test]
    fn detects_wrong_layout() {
        let d = Dict::from_pairs(&[("привет", 7680), ("обувь", 300), ("hello", 500), ("да", 90000), ("lf", 3), ("мб", 1379)]);
        assert!(d.wrong_layout("ghbdtn", "привет", None));
        assert!(d.wrong_layout("Ghbdtn,", "Привет,", None)); // регистр и знак по краям не мешают
        assert!(d.wrong_layout("j,elm", "обувь", None)); // «б» в английской раскладке — запятая
        assert!(d.wrong_layout("lf", "да", None));
        assert!(!d.wrong_layout("hello", "руддщ", None)); // настоящее английское слово
        assert!(d.wrong_layout("руддщ", "hello", None));
        assert!(!d.wrong_layout("qwzx", "йцяч", None)); // мусор в обе стороны
        assert!(!d.wrong_layout("v,", "мб", None)); // буква со знаком
        assert!(!d.wrong_layout("lf", "да", Some('t'))); // короткое слово посреди английского текста
        assert!(d.wrong_layout("lf", "да", Some('у')));
    }

    #[test]
    fn completes_unfinished_words() {
        let d = Dict::from_pairs(&[
            ("привет", 7680), ("завтра", 3963), ("кот", 900), ("котлета", 300),
            ("спасиб", 69), ("спасибо", 25231), ("дел", 2966), ("дела", 7072), ("встретимся", 93),
        ]);
        let c = |w: &str, s: &str, p: f32| d.complete(w, s, p, 0.6).map(Change::Complete);
        assert_eq!(c("зав", "тра", 0.8), Some(Change::Complete("завтра".into()))); // дописали
        assert_eq!(c("зав", "тра", 0.4), None); // модель не уверена
        assert_eq!(c("кот", "лета", 0.9), None); // «кот» — уже готовое слово
        assert_eq!(c("зав", "трак", 0.9), None); // такого слова нет в словаре
        assert_eq!(c("з", "автра", 0.9), None); // одна-две буквы — рано
        assert_eq!(c("за", "втра", 0.9), None);
        assert_eq!(c("спасиб", "о", 1.0), Some(Change::Complete("спасибо".into()))); // частая недописка
        assert_eq!(c("встретимс", "я", 1.0), Some(Change::Complete("встретимся".into())));
        assert_eq!(c("дел", "а", 0.7), None); // «дел» — настоящее слово
    }

}
