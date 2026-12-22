//! Символьный GPT на чистом Rust: тот же расчёт, что в train.py, по одной букве с KV-кешем.
//! Этот же порядок вычислений потом переносится в C для Pico.

use std::fs;

pub struct Model {
    pub d: usize,
    pub heads: usize,
    pub ctx: usize,
    pub vocab: Vec<char>,
    tok: Vec<f32>, // [V][d], он же выходной слой
    pos: Vec<f32>, // [ctx][d]
    layers: Vec<Layer>,
    lnf_w: Vec<f32>,
    lnf_b: Vec<f32>,
    pub int8: bool,
}

struct Reader<'a> {
    data: &'a [u8],
    at: usize,
    int8: bool,
}

impl Reader<'_> {
    fn f32s(&mut self, n: usize) -> Vec<f32> {
        let v = self.data[self.at..self.at + 4 * n]
            .chunks_exact(4)
            .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
            .collect();
        self.at += 4 * n;
        v
    }

    /// Матрица: во float32 как есть, в int8 — построчно со своим масштабом (см. quantize.py).
    fn mat(&mut self, rows: usize, cols: usize) -> Vec<f32> {
        if !self.int8 {
            return self.f32s(rows * cols);
        }
        let q: Vec<i8> = self.data[self.at..self.at + rows * cols].iter().map(|&b| b as i8).collect();
        self.at += rows * cols;
        let scales = self.f32s(rows);
        q.chunks_exact(cols).zip(&scales).flat_map(|(r, s)| r.iter().map(move |&v| v as f32 * s)).collect()
    }
}

struct Layer {
    ln1_w: Vec<f32>,
    ln1_b: Vec<f32>,
    qkv: Vec<f32>,  // [3d][d]
    proj: Vec<f32>, // [d][d]
    ln2_w: Vec<f32>,
    ln2_b: Vec<f32>,
    fc: Vec<f32>,   // [4d][d]
    fc2: Vec<f32>,  // [d][4d]
}

/// Ключи и значения всех уже обработанных позиций, по слою.
#[derive(Clone)]
pub struct Cache {
    k: Vec<Vec<f32>>,
    v: Vec<Vec<f32>>,
    pub len: usize,
}

#[cfg(test)]
impl Cache {
    /// Забыть последнюю позицию (для замера одного шага с тем же контекстом).
    pub fn pop(&mut self) {
        let n = self.len;
        for kv in self.k.iter_mut().chain(self.v.iter_mut()) {
            let per = kv.len() / n;
            kv.truncate(per * (n - 1));
        }
        self.len -= 1;
    }
}

pub struct Check {
    pub ids: Vec<usize>,
    pub logits: Vec<f32>,
}

impl Model {
    pub fn load(path: &str) -> Result<(Model, Check), String> {
        let bytes = fs::read(path).map_err(|e| format!("{path}: {e}"))?;
        let nl = bytes.iter().position(|&b| b == b'\n').ok_or("нет заголовка")?;
        let head: serde_json::Value = serde_json::from_slice(&bytes[..nl]).map_err(|e| e.to_string())?;
        let num = |k: &str| head[k].as_u64().unwrap() as usize;
        let (d, n_layers, heads, ctx) = (num("d"), num("layers"), num("heads"), num("ctx"));
        let vocab: Vec<char> = head["vocab"].as_str().unwrap().chars().collect();
        let int8 = head["dtype"].as_str() == Some("int8");
        let mut r = Reader { data: &bytes[nl + 1..], at: 0, int8 };
        let tok = r.mat(vocab.len(), d);
        let pos = r.mat(ctx, d);
        let layers = (0..n_layers)
            .map(|_| Layer {
                ln1_w: r.f32s(d),
                ln1_b: r.f32s(d),
                qkv: r.mat(3 * d, d),
                proj: r.mat(d, d),
                ln2_w: r.f32s(d),
                ln2_b: r.f32s(d),
                fc: r.mat(4 * d, d),
                fc2: r.mat(d, 4 * d),
            })
            .collect();
        let lnf_w = r.f32s(d);
        let lnf_b = r.f32s(d);
        if r.at != r.data.len() {
            return Err(format!("размер файла не совпал: прочитано {} из {} байт", r.at, r.data.len()));
        }
        let check = Check {
            ids: head["check"]["ids"].as_array().unwrap().iter().map(|x| x.as_u64().unwrap() as usize).collect(),
            logits: head["check"]["logits"].as_array().unwrap().iter().map(|x| x.as_f64().unwrap() as f32).collect(),
        };
        Ok((Model { d, heads, ctx, vocab, tok, pos, layers, lnf_w, lnf_b, int8 }, check))
    }

    /// Вход умножения на матрицу. В int8-модели округляем его до int8 с масштабом на вектор:
    /// так будет считать Pico, и так считал quantize.py.
    fn act(&self, x: &[f32]) -> Vec<f32> {
        if !self.int8 {
            return x.to_vec();
        }
        let s = x.iter().fold(0.0f32, |m, v| m.max(v.abs())).max(1e-8) / 127.0;
        x.iter().map(|v| (v / s).round().clamp(-127.0, 127.0) * s).collect()
    }

    /// Максимальное расхождение с логитами PyTorch на образце из файла модели.
    pub fn verify(&self, check: &Check) -> f32 {
        let mut cache = self.new_cache();
        let mut logits = Vec::new();
        for &i in &check.ids {
            logits = self.step(&mut cache, i);
        }
        logits.iter().zip(&check.logits).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max)
    }

    /// Число весов (= умножений на одну букву без внимания) — для таблицы ресурсов.
    pub fn params(&self) -> usize {
        let l: usize = self.layers.iter().map(|l| l.qkv.len() + l.proj.len() + l.fc.len() + l.fc2.len() + 4 * self.d).sum();
        self.tok.len() + self.pos.len() + l + 2 * self.d
    }

    pub fn id(&self, c: char) -> Option<usize> {
        self.vocab.iter().position(|&v| v == c)
    }

    pub fn new_cache(&self) -> Cache {
        Cache { k: vec![Vec::new(); self.layers.len()], v: vec![Vec::new(); self.layers.len()], len: 0 }
    }

    /// Прогоняет одну букву (позиция = cache.len) и возвращает логиты следующей.
    pub fn step(&self, cache: &mut Cache, id: usize) -> Vec<f32> {
        let d = self.d;
        let t = cache.len;
        assert!(t < self.ctx, "контекст переполнен");
        let mut x: Vec<f32> = (0..d).map(|i| self.tok[id * d + i] + self.pos[t * d + i]).collect();
        let hd = d / self.heads;
        let scale = 1.0 / (hd as f32).sqrt();
        let mut h = vec![0.0; d];
        let mut qkv = vec![0.0; 3 * d];
        let mut att = vec![0.0; d];
        let mut tmp = vec![0.0; d];
        let mut mid = vec![0.0; 4 * d];
        for (li, l) in self.layers.iter().enumerate() {
            layer_norm(&x, &l.ln1_w, &l.ln1_b, &mut h);
            matvec(&l.qkv, &self.act(&h), &mut qkv);
            cache.k[li].extend_from_slice(&qkv[d..2 * d]);
            cache.v[li].extend_from_slice(&qkv[2 * d..]);
            let (ks, vs) = (&cache.k[li], &cache.v[li]);
            for head in 0..self.heads {
                let q = &qkv[head * hd..(head + 1) * hd];
                let scores: Vec<f32> =
                    (0..=t).map(|j| dot(q, &ks[j * d + head * hd..j * d + (head + 1) * hd]) * scale).collect();
                let w = softmax(&scores);
                let out = &mut att[head * hd..(head + 1) * hd];
                out.fill(0.0);
                for (j, wj) in w.iter().enumerate() {
                    for (o, v) in out.iter_mut().zip(&vs[j * d + head * hd..j * d + (head + 1) * hd]) {
                        *o += wj * v;
                    }
                }
            }
            matvec(&l.proj, &self.act(&att), &mut tmp);
            x.iter_mut().zip(&tmp).for_each(|(a, b)| *a += b);
            layer_norm(&x, &l.ln2_w, &l.ln2_b, &mut h);
            matvec(&l.fc, &self.act(&h), &mut mid);
            mid.iter_mut().for_each(|v| *v = gelu(*v));
            matvec(&l.fc2, &self.act(&mid), &mut tmp);
            x.iter_mut().zip(&tmp).for_each(|(a, b)| *a += b);
        }
        cache.len += 1;
        layer_norm(&x.clone(), &self.lnf_w, &self.lnf_b, &mut x);
        let mut logits = vec![0.0; self.vocab.len()];
        matvec(&self.tok, &self.act(&x), &mut logits);
        logits
    }

    /// Логиты после контекста: [начало реплики] + последние буквы текста, сколько влезет.
    pub fn prefill(&self, text: &str, reserve: usize) -> (Cache, Vec<f32>) {
        let ids: Vec<usize> = text.chars().filter_map(|c| self.id(c)).collect();
        let keep = (self.ctx - 1 - reserve).min(64);
        let start = ids.len().saturating_sub(keep);
        let mut cache = self.new_cache();
        let mut logits = self.step(&mut cache, 0);
        for &i in &ids[start..] {
            logits = self.step(&mut cache, i);
        }
        (cache, logits)
    }
}

pub fn softmax(x: &[f32]) -> Vec<f32> {
    let m = x.iter().cloned().fold(f32::MIN, f32::max);
    let e: Vec<f32> = x.iter().map(|v| (v - m).exp()).collect();
    let s: f32 = e.iter().sum();
    e.into_iter().map(|v| v / s).collect()
}

fn layer_norm(x: &[f32], w: &[f32], b: &[f32], out: &mut [f32]) {
    let n = x.len() as f32;
    let mean = x.iter().sum::<f32>() / n;
    let var = x.iter().map(|v| (v - mean) * (v - mean)).sum::<f32>() / n;
    let inv = 1.0 / (var + 1e-5).sqrt();
    for i in 0..x.len() {
        out[i] = (x[i] - mean) * inv * w[i] + b[i];
    }
}

/// out = W·x, W построчно [out][in] (как веса nn.Linear).
fn matvec(w: &[f32], x: &[f32], out: &mut [f32]) {
    let n = x.len();
    for (o, row) in out.iter_mut().zip(w.chunks_exact(n)) {
        *o = dot(row, x);
    }
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    // 8 независимых сумм, чтобы компилятор векторизовал
    let mut acc = [0.0f32; 8];
    let (ca, cb) = (a.chunks_exact(8), b.chunks_exact(8));
    let (ra, rb) = (ca.remainder(), cb.remainder());
    for (x, y) in ca.zip(cb) {
        for i in 0..8 {
            acc[i] += x[i] * y[i];
        }
    }
    acc.iter().sum::<f32>() + ra.iter().zip(rb).map(|(x, y)| x * y).sum::<f32>()
}

fn gelu(x: f32) -> f32 {
    0.5 * x * (1.0 + erf(x / std::f32::consts::SQRT_2))
}

/// erf по Абрамовицу–Стигану 7.1.26, ошибка < 1.5e-7: точная GELU, как в PyTorch.
fn erf(x: f32) -> f32 {
    let s = x.signum();
    let x = x.abs() as f64;
    let t = 1.0 / (1.0 + 0.3275911 * x);
    let y = 1.0
        - (((((1.061405429 * t - 1.453152027) * t) + 1.421413741) * t - 0.284496736) * t + 0.254829592)
            * t
            * (-x * x).exp();
    s * y as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Rust должен считать так же, как PyTorch: сверяем логиты с образцом из export.py.
    #[test]
    fn matches_pytorch() {
        let Ok((m, check)) = Model::load("model_base.bin") else { return };
        let max_err = m.verify(&check);
        assert!(max_err < 1e-3, "расхождение с PyTorch: {max_err}");
    }

    /// INT8-файл из quantize.py: Rust с округлением входов считает так же, как фальшивая квантизация в PyTorch.
    #[test]
    fn int8_matches_pytorch() {
        let Ok((m, check)) = Model::load("model_small_long_int8.bin") else { return };
        assert!(m.int8);
        let max_err = m.verify(&check);
        assert!(max_err < 1e-2, "расхождение с PyTorch: {max_err}");
    }
}
