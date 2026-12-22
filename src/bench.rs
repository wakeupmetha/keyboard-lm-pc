//! Правила правок на настоящей модели и синтетический тест без клавиатуры и экрана: скорость, память, качество.
//! KB_BENCH=модель1.bin,модель2.bin KB_BENCH_TEXT=реплики.txt [KB_BENCH_OUT=итог.jsonl]
//! cargo test --release bench -- --ignored --nocapture --test-threads=1

use crate::fix::{Change, Dict};
use crate::{decide, greedy_word, model, MAX_COMPLETION};
use std::time::Instant;

const THRESHOLD: f32 = 0.6; // порог по умолчанию в оболочке
const ROWS: [&str; 3] = ["йцукенгшщзхъ", "фывапролджэ", "ячсмитьбю"];

/// Простой детерминированный генератор, чтобы прогоны совпадали.
struct Rng(u64);
impl Rng {
    fn next(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((self.0 >> 33) as usize) % n
    }
}

fn neighbour(c: char, rng: &mut Rng) -> char {
    for row in ROWS {
        let r: Vec<char> = row.chars().collect();
        if let Some(i) = r.iter().position(|&x| x == c) {
            return if i == 0 { r[1] } else if i + 1 == r.len() || rng.next(2) == 0 { r[i - 1] } else { r[i + 1] };
        }
    }
    c
}

/// Одна случайная опечатка не в первой букве: соседняя клавиша, пропуск, перестановка или лишняя буква.
fn typo(w: &str, rng: &mut Rng) -> String {
    let mut v: Vec<char> = w.chars().collect();
    let i = 1 + rng.next(v.len() - 1);
    match rng.next(4) {
        0 => v[i] = neighbour(v[i], rng),
        1 => drop(v.remove(i)),
        2 if i + 1 < v.len() => v.swap(i, i + 1),
        2 => v.swap(i - 1, i),
        _ => v.insert(i, neighbour(v[i], rng)),
    }
    v.into_iter().collect()
}

#[derive(Default)]
struct Score {
    right: u32,
    wrong: u32,
    total: u32,
}
impl Score {
    fn add(&mut self, got: Option<Change>, want: &str) {
        self.total += 1;
        match got {
            Some(c) if c.target() == want => self.right += 1,
            Some(_) => self.wrong += 1,
            None => {}
        }
    }
    fn pct(&self, n: u32) -> f32 {
        100.0 * n as f32 / self.total.max(1) as f32
    }
}

/// То же, что делает оболочка, когда слово закончилось.
fn change(m: &model::Model, dict: &Dict, ctx: &str, word: &str) -> Option<Change> {
    let (mut cache, logits) = m.prefill(&format!("{ctx}{word}"), MAX_COMPLETION);
    let (sugg, p) = greedy_word(m, &mut cache, model::softmax(&logits));
    decide(m, dict, ctx, word, &sugg, p, THRESHOLD)
}

/// На настоящих модели и словаре: опечатки чинятся, а верные, новые и разговорные слова не трогаются.
#[test]
fn fixes_typos_and_leaves_the_rest() {
    let (Ok((m, _)), Ok(dict)) = (model::Model::load("model_small_long_int8.bin"), Dict::load("words.txt")) else { return };
    for (ctx, typo, want) in [
        ("", "превет", "привет"), ("увидимся ", "зватра", "завтра"), ("я ", "сегодя", "сегодня"), ("большое ", "спасибл", "спасибо"),
        ("", "пожалуйтса", "пожалуйста"), ("не ", "рабоатет", "работает"), ("3. ", "правела", "правила"), ("а ", "елси", "если"),
    ] {
        assert_eq!(change(&m, &dict, &format!("\n{ctx}"), typo), Some(Change::Fix(want.into())), "{typo}");
    }
    for ok in "деплой задеплой коммит пофиксил мердж редизайн промпт плашка трей фуллскрин чекни затести вебхук бэкенд апишка сквад \
               ноды таск таски стейт кастомный деплоим ретрай юзай загуглю логи хостов занимаю подтверждаем чеках \
               щас лол норм кринж хз спс имхо github commit deploy use tee cwd"
        .split_whitespace()
    {
        for ctx in ["\n", "\nпроверь ", "\nну а "] {
            let got = change(&m, &dict, ctx, ok).filter(|c| matches!(c, Change::Fix(_)));
            assert_eq!(got, None, "{ok} не опечатка");
        }
    }
}

#[test]
#[ignore]
fn bench() {
    let (Ok(models), Ok(text_path)) = (std::env::var("KB_BENCH"), std::env::var("KB_BENCH_TEXT")) else { return };
    let dict = Dict::load("words.txt").expect("words.txt из релиза модели");
    let text = std::fs::read_to_string(text_path).unwrap();
    let lines: Vec<&str> = text.lines().filter(|l| l.chars().count() > 20).collect();
    let mut out = String::new();
    for path in models.split(',') {
        let t0 = Instant::now();
        let (m, _) = model::Model::load(path).unwrap();
        let load_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let file_kb = std::fs::metadata(path).unwrap().len() as f64 / 1024.0;

        // скорость: ровно то, что оболочка делает на каждое нажатие — контекст и дописывание слова
        let mut times = Vec::new();
        let (mut fix, mut done, mut clean) = (Score::default(), Score::default(), Score::default());
        let mut saved: i64 = 0;
        let mut changed = Vec::new();
        let mut done_by_fix = 0; // недописанное слово словарь принял за опечатку
        let mut rng = Rng(7);
        let run = |ctx: &str, word: &str, times: &mut Vec<f64>| {
            let t = Instant::now();
            let got = change(&m, &dict, ctx, word);
            times.push(t.elapsed().as_secs_f64() * 1000.0);
            got
        };
        for line in &lines {
            let mut ctx = String::new();
            for w in line.split(' ') {
                let n = w.chars().count();
                let russian = w.chars().all(|c| ('а'..='я').contains(&c) || c == 'ё');
                if n >= 2 && russian {
                    // слово как есть, в том числе редкое: любая правка — ложная
                    // (немного завышает: в живом тексте есть и настоящие опечатки)
                    let got = run(&ctx, w, &mut times);
                    if let Some(c) = &got {
                        saved -= 2;
                        changed.push(format!("{w}→{}", c.target()));
                    }
                    clean.add(got, "\u{0}");
                }
                if n >= 4 && russian && dict.count(w) >= 50 {
                    // опечатка
                    fix.add(run(&ctx, &typo(w, &mut rng), &mut times), w);
                    // недописанное слово: обрываем на 1..3 буквы раньше
                    let cut = n - 1 - rng.next(3.min(n - 3));
                    let prefix: String = w.chars().take(cut).collect();
                    let got = run(&ctx, &prefix, &mut times);
                    match &got {
                        Some(c) if c.target() == w => saved += (n - cut) as i64,
                        Some(c) => {
                            saved -= 2;
                            done_by_fix += matches!(c, Change::Fix(_)) as u32;
                        }
                        None => {}
                    }
                    done.add(got, w);
                }
                ctx.push_str(w);
                ctx.push(' ');
            }
        }
        times.sort_by(f64::total_cmp);
        let mean = times.iter().sum::<f64>() / times.len() as f64;
        let p95 = times[times.len() * 95 / 100];
        // одна буква отдельно: шаг с полным контекстом
        let (mut cache, _) = m.prefill(&"а".repeat(64), 1);
        let t = Instant::now();
        for _ in 0..50 {
            m.step(&mut cache, 1);
            cache.pop();
        }
        let step_ms = t.elapsed().as_secs_f64() * 1000.0 / 50.0;
        let ram_mb = (m.params() * 4) as f64 / 1e6;
        let words = clean.total.max(1) as f64;
        let row = serde_json::json!({
            "model": path, "params": m.params(), "file_kb": file_kb.round(), "ram_mb": ram_mb,
            "load_ms": load_ms, "key_ms_mean": mean, "key_ms_p95": p95, "step_ms": step_ms,
            "cpu_pct_at_300cpm": mean * 5.0 / 10.0, "words": clean.total,
            "typo_fixed_pct": fix.pct(fix.right), "typo_wrong_pct": fix.pct(fix.wrong),
            "complete_right_pct": done.pct(done.right), "complete_wrong_pct": done.pct(done.wrong), "complete_wrong_by_fix_pct": done.pct(done_by_fix),
            "false_change_per_100": clean.pct(clean.wrong), "saved_keys_per_100_words": saved as f64 * 100.0 / words,
        });
        println!("{row}\nизменённые слова живого текста: {}", changed.join(", "));
        out.push_str(&format!("{row}\n"));
    }
    if let Ok(p) = std::env::var("KB_BENCH_OUT") {
        std::fs::write(p, out).unwrap();
    }
}

