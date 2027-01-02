//! Сборка GIF из кадров экрана, по мере их поступления.
//!
//! В кадр попадает только то, что изменилось с прошлого: остальное прозрачно. Так файл в разы меньше,
//! а неподвижные места не мерцают, хотя у каждого кадра своя палитра.
use std::{collections::HashMap, io::Write};

/// Насколько канал цвета может уйти, прежде чем точка перерисуется: шум видео файл только раздувает.
const SLACK: u8 = 6;
/// Цветов в кадре: ещё одно место занимает прозрачный.
const COLORS: usize = 255;
/// Быстрее браузеры GIF не показывают, сотых долей секунды.
const FASTEST: u64 = 2;

pub struct Reel<W: Write> {
    out: gif::Encoder<W>,
    size: (u16, u16),
    /// Что сейчас видно зрителю, BGRA. Пусто — кадров ещё не было.
    shown: Vec<u8>,
    /// Кадр ждёт следующего: только тогда известно, сколько его показывать.
    waiting: Option<(gif::Frame<'static>, u64)>,
}

impl<W: Write> Reel<W> {
    pub fn new(out: W, w: u16, h: u16) -> Result<Self, String> {
        let mut out = gif::Encoder::new(out, w, h, &[]).map_err(|e| e.to_string())?;
        out.set_repeat(gif::Repeat::Infinite).map_err(|e| e.to_string())?;
        Ok(Reel { out, size: (w, h), shown: Vec::new(), waiting: None })
    }

    /// Кадр BGRA, снятый через `at` миллисекунд от начала.
    pub fn add(&mut self, bgra: &[u8], at: u64) -> Result<(), String> {
        let (w, h) = (self.size.0 as usize, self.size.1 as usize);
        if bgra.len() != w * h * 4 {
            return Err("кадр другого размера".into());
        }
        let first = self.shown.is_empty();
        if first {
            self.shown = bgra.to_vec();
        }
        let moved = |i: usize, shown: &[u8]| first || (0..3).any(|c| bgra[i * 4 + c].abs_diff(shown[i * 4 + c]) > SLACK);
        // Прямоугольник, в котором что-то изменилось.
        let (mut x0, mut y0, mut x1, mut y1) = (w, h, 0, 0);
        for y in 0..h {
            let row = y * w..(y + 1) * w;
            if !first && bgra[row.start * 4..row.end * 4] == self.shown[row.start * 4..row.end * 4] {
                continue;
            }
            for x in 0..w {
                if moved(y * w + x, &self.shown) {
                    (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x + 1), y1.max(y + 1));
                }
            }
        }
        if x0 >= x1 {
            return Ok(()); // прежний кадр просто простоит дольше
        }
        let mut fresh = Vec::with_capacity((x1 - x0) * (y1 - y0));
        for y in y0..y1 {
            for x in x0..x1 {
                let i = y * w + x;
                fresh.push(moved(i, &self.shown).then(|| {
                    let p = &bgra[i * 4..i * 4 + 4];
                    self.shown[i * 4..i * 4 + 4].copy_from_slice(p);
                    [p[2], p[1], p[0]]
                }));
            }
        }
        let (mut palette, pixels) = quantize(&fresh);
        let clear = (palette.len() / 3) as u8;
        palette.extend([0; 3]);
        self.flush(at)?;
        let frame = gif::Frame {
            left: x0 as u16,
            top: y0 as u16,
            width: (x1 - x0) as u16,
            height: (y1 - y0) as u16,
            dispose: gif::DisposalMethod::Keep,
            transparent: Some(clear),
            palette: Some(palette),
            buffer: pixels.into_iter().map(|p| p.unwrap_or(clear)).collect::<Vec<_>>().into(),
            ..Default::default()
        };
        self.waiting = Some((frame, at));
        Ok(())
    }

    /// Запись закончилась на миллисекунде `at`.
    pub fn finish(mut self, at: u64) -> Result<W, String> {
        if self.waiting.is_none() {
            return Err("не снялось ни одного кадра".into());
        }
        self.flush(at)?;
        self.out.into_inner().map_err(|e| e.to_string())
    }

    fn flush(&mut self, until: u64) -> Result<(), String> {
        let Some((mut frame, from)) = self.waiting.take() else { return Ok(()) };
        // Сотые считаются от начала записи: ошибка округления не копится.
        let hundredths = |ms: u64| (ms + 5) / 10;
        frame.delay = (hundredths(until) - hundredths(from).min(hundredths(until))).clamp(FASTEST, u16::MAX as u64) as u16;
        self.out.write_frame(&frame).map_err(|e| e.to_string())
    }
}

/// Палитра и номера цветов. `None` — точка не изменилась, цвет ей не нужен.
fn quantize(pixels: &[Option<[u8; 3]>]) -> (Vec<u8>, Vec<Option<u8>>) {
    exact(pixels).unwrap_or_else(|| median_cut(pixels))
}

/// Цветов немного, как в обычных программах: все переходят без потерь.
fn exact(pixels: &[Option<[u8; 3]>]) -> Option<(Vec<u8>, Vec<Option<u8>>)> {
    let mut numbers: HashMap<[u8; 3], u8> = HashMap::new();
    let mut palette = Vec::new();
    let mut last = None; // соседние точки чаще всего одинаковые
    let mut out = Vec::with_capacity(pixels.len());
    for p in pixels {
        let Some(p) = p else {
            out.push(None);
            continue;
        };
        let n = match last {
            Some((color, n)) if color == *p => n,
            _ => match numbers.get(p) {
                Some(n) => *n,
                None if numbers.len() == COLORS => return None,
                None => {
                    let n = numbers.len() as u8;
                    numbers.insert(*p, n);
                    palette.extend(p);
                    n
                }
            },
        };
        last = Some((*p, n));
        out.push(Some(n));
    }
    Some((palette, out))
}

/// Ячейка цветов, одинаковых в старших пяти битах.
#[derive(Clone, Copy, Default)]
struct Cell {
    id: u16,
    count: u64,
    sum: [u64; 3],
}

impl Cell {
    fn mean(&self, c: usize) -> u64 {
        self.sum[c] / self.count
    }
}

fn cell_of([r, g, b]: [u8; 3]) -> usize {
    (r as usize >> 3) << 10 | (g as usize >> 3) << 5 | b as usize >> 3
}

/// Делит цвета на группы, каждый раз — ту, где разброс заметнее всего.
fn median_cut(pixels: &[Option<[u8; 3]>]) -> (Vec<u8>, Vec<Option<u8>>) {
    let mut all = vec![Cell::default(); 1 << 15];
    for p in pixels.iter().flatten() {
        let cell = &mut all[cell_of(*p)];
        cell.count += 1;
        for c in 0..3 {
            cell.sum[c] += p[c] as u64;
        }
    }
    all.iter_mut().enumerate().for_each(|(i, c)| c.id = i as u16);
    let mut cells: Vec<Cell> = all.into_iter().filter(|c| c.count > 0).collect();
    // Группа: её ячейки, самый широкий канал и насколько её пора делить.
    let weigh = |cells: &[Cell]| {
        let wide = |c: usize| {
            let values = cells.iter().map(|v| v.mean(c));
            values.clone().max().unwrap_or(0) - values.min().unwrap_or(0)
        };
        let c = (0..3).max_by_key(|c| wide(*c)).unwrap_or(0);
        let count: u64 = cells.iter().map(|v| v.count).sum();
        // Корень: большой ровный фон не должен забрать всю палитру.
        (c, if cells.len() > 1 { (wide(c) * wide(c)) as f64 * (count as f64).sqrt() } else { 0.0 })
    };
    let mut groups = vec![(0..cells.len(), weigh(&cells))];
    while groups.len() < COLORS {
        let Some(i) = (0..groups.len()).max_by(|a, b| groups[*a].1 .1.total_cmp(&groups[*b].1 .1)) else { break };
        let (range, (channel, weight)) = groups[i].clone();
        if weight <= 0.0 {
            break;
        }
        let part = &mut cells[range.clone()];
        part.sort_unstable_by_key(|c| c.mean(channel));
        let half = part.iter().map(|c| c.count).sum::<u64>() / 2;
        let mut seen = 0;
        let cut = part.iter().position(|c| {
            seen += c.count;
            seen > half
        });
        let cut = range.start + cut.unwrap_or(0).clamp(1, range.len() - 1);
        groups[i] = (range.start..cut, weigh(&cells[range.start..cut]));
        groups.push((cut..range.end, weigh(&cells[cut..range.end])));
    }
    let mut number = vec![0u8; 1 << 15];
    let mut palette = Vec::with_capacity(groups.len() * 3);
    for (n, (range, _)) in groups.iter().enumerate() {
        let part = &cells[range.clone()];
        let count: u64 = part.iter().map(|c| c.count).sum();
        palette.extend((0..3).map(|c| (part.iter().map(|v| v.sum[c]).sum::<u64>() / count.max(1)) as u8));
        part.iter().for_each(|c| number[c.id as usize] = n as u8);
    }
    (palette, pixels.iter().map(|p| p.map(|p| number[cell_of(p)])).collect())
}

/// Первый кадр в RGBA — для страницы «Снимки».
pub fn first_frame(file: impl std::io::Read) -> Result<(Vec<u8>, u32, u32), String> {
    let mut options = gif::DecodeOptions::new();
    options.set_color_output(gif::ColorOutput::RGBA);
    let mut dec = options.read_info(file).map_err(|e| e.to_string())?;
    let (w, h) = (dec.width() as u32, dec.height() as u32);
    let frame = dec.read_next_frame().map_err(|e| e.to_string())?.ok_or("в файле нет кадров")?;
    if (frame.width as u32, frame.height as u32) != (w, h) {
        return Err("первый кадр неполный".into()); // наши всегда полные
    }
    Ok((frame.buffer.to_vec(), w, h))
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: usize = 40;
    const H: usize = 30;

    fn screen(at: impl Fn(usize, usize) -> [u8; 3]) -> Vec<u8> {
        (0..W * H).flat_map(|i| { let [r, g, b] = at(i % W, i / W); [b, g, r, 0] }).collect()
    }

    /// Проигрывает GIF: картинка после каждого кадра, его время и размер.
    fn play(bytes: &[u8]) -> Vec<(Vec<[u8; 3]>, u16, (u16, u16))> {
        let mut options = gif::DecodeOptions::new();
        options.set_color_output(gif::ColorOutput::RGBA);
        let mut dec = options.read_info(bytes).unwrap();
        let mut seen = vec![[0; 3]; W * H];
        let mut out = Vec::new();
        while let Some(f) = dec.read_next_frame().unwrap() {
            for (i, p) in f.buffer.chunks_exact(4).enumerate().filter(|(_, p)| p[3] > 0) {
                let (x, y) = (i % f.width as usize + f.left as usize, i / f.width as usize + f.top as usize);
                seen[y * W + x] = [p[0], p[1], p[2]];
            }
            out.push((seen.clone(), f.delay, (f.width, f.height)));
        }
        out
    }

    #[test]
    fn plain_colors_survive_and_only_changes_are_stored() {
        let back = |x: usize, _| if x < 20 { [250, 250, 250] } else { [13, 110, 253] };
        let square = |left: usize| move |x: usize, y: usize| {
            if (left..left + 5).contains(&x) && (10..15).contains(&y) { [200, 0, 0] } else { back(x, y) }
        };
        let frames = [screen(square(3)), screen(square(3)), screen(square(6))];
        let mut r = Reel::new(Vec::new(), W as u16, H as u16).unwrap();
        for (i, f) in frames.iter().enumerate() {
            r.add(f, i as u64 * 67).unwrap();
        }
        let bytes = r.finish(300).unwrap();
        let seen = play(&bytes);
        assert_eq!(seen.len(), 2, "одинаковые кадры слились");
        assert_eq!((seen[0].1, seen[1].1), (13, 17), "вместе ровно 0,3 секунды");
        assert_eq!(seen[1].2, (8, 5), "перерисовано только место квадрата");
        for ((picture, ..), source) in seen.iter().zip([&frames[0], &frames[2]]) {
            assert!(picture.iter().zip(source.chunks_exact(4)).all(|(p, s)| *p == [s[2], s[1], s[0]]));
        }
        let (rgba, w, h) = first_frame(&bytes[..]).unwrap();
        assert_eq!((w, h, rgba.len()), (W as u32, H as u32, W * H * 4));
        assert_eq!(&rgba[..4], &[250, 250, 250, 255]);
    }

    #[test]
    fn many_colors_stay_close() {
        let picture = |k: usize| screen(move |x, y| [(x * 6 + k) as u8, (y * 8) as u8, ((x * y) % 256) as u8]);
        let mut r = Reel::new(Vec::new(), W as u16, H as u16).unwrap();
        r.add(&picture(0), 0).unwrap();
        r.add(&picture(20), 100).unwrap();
        let seen = play(&r.finish(200).unwrap());
        for ((got, ..), k) in seen.iter().zip([0, 20]) {
            let source = picture(k);
            let error: u32 = got.iter().zip(source.chunks_exact(4))
                .flat_map(|(p, s)| [p[0].abs_diff(s[2]), p[1].abs_diff(s[1]), p[2].abs_diff(s[0])])
                .map(u32::from).sum();
            let mean = error as f32 / (W * H * 3) as f32;
            assert!(mean < 8.0, "средняя ошибка {mean}");
        }
    }

    #[test]
    fn slow_fade_is_not_lost() {
        let mut r = Reel::new(Vec::new(), W as u16, H as u16).unwrap();
        for k in 0..40u64 {
            r.add(&screen(|_, _| [k as u8 * 2; 3]), k * 67).unwrap();
        }
        let last = play(&r.finish(40 * 67).unwrap()).pop().unwrap().0[0];
        assert!(last[0].abs_diff(78) <= SLACK, "мелкие шаги накопились: {last:?}");
    }

    #[test]
    fn nothing_recorded_is_an_error() {
        assert!(Reel::new(Vec::new(), 4, 4).unwrap().finish(100).is_err());
        assert!(Reel::new(Vec::new(), 4, 4).unwrap().add(&[0; 4], 0).is_err());
    }
}
