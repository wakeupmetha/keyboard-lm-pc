//! Исправление опечаток по словарю: если слово редкое, а на расстоянии одной правки есть
//! частое слово, предлагаем его (как Fix в makes-sense, только со словоформами русского).

use std::collections::HashMap;
use std::fs;

const KNOWN: u32 = 50; // слово встречалось хотя бы столько раз: считаем его верным
const MIN_CANDIDATE: u32 = 200; // замена должна быть частым словом
const RATIO: u32 = 20; // и намного частее исходного

const COMPLETE_MIN: u32 = 30; // дописываем только до слова, которое реально встречается
const COMPLETE_RATIO: u32 = 20; // и намного частее набранного («спасиб» 69 → «спасибо» 25 тыс.; «дел» не трогаем)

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

    /// Конец слова: сначала опечатка по словарю; если её нет, модель уверена в продолжении,
    /// а целое слово встречается намного чаще набранного — значит, слово не дописано: дописываем.
    pub fn word_end(&self, word: &str, sugg: &str, p: f32, threshold: f32) -> Option<Change> {
        if let Some(f) = self.correct(word) {
            return Some(Change::Fix(f));
        }
        if sugg.is_empty() || p < threshold || word.chars().count() < 2 {
            return None;
        }
        let full = format!("{word}{sugg}");
        let (own, whole) = (self.count(word), self.count(&full));
        (whole >= COMPLETE_MIN && whole >= COMPLETE_RATIO * (own + 1)).then_some(Change::Complete(full))
    }

    /// Набрано в чужой раскладке? `typed` — как набрано, `other` — те же клавиши в другой раскладке
    /// («ghbdtn» / «привет»). Да, если в другой раскладке получается частое слово, а набранное
    /// почти не встречается (так «hello» не превратится в «руддщ»).
    pub fn wrong_layout(&self, typed: &str, other: &str) -> bool {
        let core = |s: &str| s.trim_matches(|c: char| !c.is_alphabetic()).to_lowercase();
        let (a, b) = (core(typed), core(other));
        if b.chars().count() < 2 || !b.chars().all(char::is_alphabetic) {
            return false;
        }
        let (own, conv) = (self.count(&a), self.count(&b));
        conv >= KNOWN && conv >= COMPLETE_RATIO * (own + 1)
    }

    /// Слово в нижнем регистре -> исправление, если оно нужно.
    pub fn correct(&self, word: &str) -> Option<String> {
        let chars: Vec<char> = word.chars().collect();
        if chars.len() < 3 || !chars.iter().all(|c| c.is_alphabetic()) {
            return None;
        }
        let own = self.counts.get(word).copied().unwrap_or(0);
        if own >= KNOWN {
            return None;
        }
        let alphabet: Vec<char> = if chars.iter().any(|c| ('а'..='я').contains(c) || *c == 'ё') {
            ('а'..='я').chain(['ё']).collect()
        } else {
            ('a'..='z').collect()
        };
        edits1(&chars, &alphabet)
            .filter_map(|(w, at)| self.counts.get(&w).map(|&c| (w, at, c)))
            .filter(|(_, _, c)| *c >= MIN_CANDIDATE && *c >= RATIO * (own + 1))
            // первую букву люди ошибаются редко: «востановить» — это «восстановить», а не «остановить»
            .max_by_key(|(_, at, c)| if *at == 0 { c / FIRST_LETTER_PENALTY } else { *c })
            .map(|(w, _, _)| w)
    }
}

const FIRST_LETTER_PENALTY: u32 = 10;

/// Все слова на расстоянии одной правки (удаление, перестановка соседних, замена, вставка)
/// вместе с позицией правки.
fn edits1<'a>(w: &'a [char], alphabet: &'a [char]) -> impl Iterator<Item = (String, usize)> + 'a {
    let n = w.len();
    let s = |v: Vec<char>| v.into_iter().collect::<String>();
    let deletes = (0..n).map(move |i| (s([&w[..i], &w[i + 1..]].concat()), i));
    let swaps = (0..n.saturating_sub(1)).map(move |i| {
        let mut v = w.to_vec();
        v.swap(i, i + 1);
        (s(v), i)
    });
    let replaces = (0..n).flat_map(move |i| {
        alphabet.iter().map(move |&c| {
            let mut v = w.to_vec();
            v[i] = c;
            (s(v), i)
        })
    });
    let inserts = (0..=n).flat_map(move |i| {
        alphabet.iter().map(move |&c| {
            let mut v = w.to_vec();
            v.insert(i, c);
            (s(v), i)
        })
    });
    deletes.chain(swaps).chain(replaces).chain(inserts)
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
    fn fixes_typos_keeps_known_words() {
        let d = Dict::from_pairs(&[("привет", 7680), ("завтра", 3963), ("превед", 40), ("кот", 900)]);
        assert_eq!(d.correct("превет").as_deref(), Some("привет")); // замена
        assert_eq!(d.correct("зватра").as_deref(), Some("завтра")); // перестановка
        assert_eq!(d.correct("завтрра").as_deref(), Some("завтра")); // лишняя буква
        assert_eq!(d.correct("привет"), None); // и так верно
        assert_eq!(d.correct("кт"), None); // слишком короткое
        assert_eq!(d.correct("абвгд"), None); // не на что заменить
        assert_eq!(match_case("Превет", "привет"), "Привет");
        assert_eq!(match_case("ПРЕВЕТ", "привет"), "ПРИВЕТ");
    }

    #[test]
    fn detects_wrong_layout() {
        let d = Dict::from_pairs(&[("привет", 7680), ("обувь", 300), ("hello", 500), ("да", 90000), ("lf", 3)]);
        assert!(d.wrong_layout("ghbdtn", "привет"));
        assert!(d.wrong_layout("Ghbdtn,", "Привет,")); // регистр и знак по краям не мешают
        assert!(d.wrong_layout("j,elm", "обувь")); // «б» в английской раскладке — запятая
        assert!(d.wrong_layout("lf", "да"));
        assert!(!d.wrong_layout("hello", "руддщ")); // настоящее английское слово
        assert!(d.wrong_layout("руддщ", "hello"));
        assert!(!d.wrong_layout("qwzx", "йцяч")); // мусор в обе стороны
    }

    #[test]
    fn word_end_completes_unfinished_words() {
        let d = Dict::from_pairs(&[
            ("привет", 7680), ("завтра", 3963), ("кот", 900), ("котлета", 300),
            ("спасиб", 69), ("спасибо", 25231), ("дел", 2966), ("дела", 7072), ("встретимся", 93),
        ]);
        let c = |w: &str, s: &str, p: f32| d.word_end(w, s, p, 0.6);
        assert_eq!(c("зав", "тра", 0.8), Some(Change::Complete("завтра".into()))); // дописали
        assert_eq!(c("зав", "тра", 0.4), None); // модель не уверена
        assert_eq!(c("кот", "лета", 0.9), None); // «кот» — уже готовое слово
        assert_eq!(c("зав", "трак", 0.9), None); // такого слова нет в словаре
        assert_eq!(c("з", "автра", 0.9), None); // одна буква — рано
        assert_eq!(c("спасиб", "о", 1.0), Some(Change::Complete("спасибо".into()))); // частая недописка
        assert_eq!(c("встретимс", "я", 1.0), Some(Change::Complete("встретимся".into())));
        assert_eq!(c("дел", "а", 0.7), None); // «дел» — настоящее слово
        assert_eq!(c("превет", "", 0.0), Some(Change::Fix("привет".into()))); // опечатка важнее
    }

    /// На настоящем словаре: частые опечатки чинятся, разговорные слова не трогаются.
    #[test]
    fn real_dictionary() {
        let Ok(d) = Dict::load("words.txt") else { return };
        for (typo, want) in [("превет", "привет"), ("сегодя", "сегодня"), ("спасибл", "спасибо"), ("каг", "как"),
                             ("зватра", "завтра"), ("пожалуйтса", "пожалуйста"), ("востановить", "восстановить")] {
            assert_eq!(d.correct(typo).as_deref(), Some(want), "{typo}");
        }
        for ok in ["щас", "лол", "норм", "кринж", "спасибо", "завтра", "github"] {
            assert_eq!(d.correct(ok), None, "{ok} не опечатка");
        }
    }
}
