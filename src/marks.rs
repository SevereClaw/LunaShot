//! Пометки на снимке: стрелка, рамка, подпись, размытие.
//!
//! Готовая пометка сразу впечатывается в пиксели снимка, поэтому в файле, в буфере обмена,
//! на сайте и в анимации она одна и та же, а того, что под размытием, там уже нет.
use crate::{
    capture::{Rect, Shot},
    gfx::{fade, Color, Face, Gfx, Xf},
    scene::{RED, WHITE},
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Tool {
    Arrow,
    Frame,
    Text,
    Blur,
}

impl Tool {
    /// По порядку клавиш: `1`, `2`, `3`, `4`.
    pub const ALL: [Tool; 4] = [Tool::Arrow, Tool::Frame, Tool::Text, Tool::Blur];

    pub fn title(self) -> &'static str {
        match self {
            Tool::Arrow => "СТРЕЛКА",
            Tool::Frame => "РАМКА",
            Tool::Text => "ПОДПИСЬ",
            Tool::Blur => "РАЗМЫТИЕ",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Shape {
    Arrow([f32; 2], [f32; 2]),
    Frame(Rect),
    /// Левый край и середина строки по высоте.
    Text([f32; 2], String),
    Blur(Rect),
}

/// Пометка в пикселях снимка. `unit` — масштаб: 1 на мониторе высотой 1080.
#[derive(Clone, Debug, PartialEq)]
pub struct Mark {
    pub shape: Shape,
    pub unit: f32,
}

/// Что было под пометкой: чтобы её можно было убрать.
pub struct Patch {
    pub rect: Rect,
    pub bgra: Vec<u8>,
}

/// Плашка подписи: размер шрифта, высота, поля слева и справа, наклон.
struct Plate {
    px: f32,
    h: f32,
    pad: f32,
    skew: f32,
}

fn plate(u: f32) -> Plate {
    Plate { px: (40.0 * u).round().max(8.0), h: (54.0 * u).round(), pad: (20.0 * u).round(), skew: 12.0 * u }
}

/// Контур стрелки: остриё в `b`. Короткая стрелка уменьшается целиком.
fn arrow(a: [f32; 2], b: [f32; 2], u: f32) -> [[f32; 2]; 7] {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let len = dx.hypot(dy).max(1.0);
    let k = u.min(len / 60.0);
    let (head, wing, neck, tail) = (42.0 * k, 23.0 * k, 8.0 * k, 3.0 * k);
    let at = |along: f32, side: f32| {
        let (ex, ey) = (dx / len, dy / len);
        [a[0] + ex * along - ey * side, a[1] + ey * along + ex * side]
    };
    let base = len - head;
    [at(0.0, -tail), at(base, -neck), at(base, -wing), at(len, 0.0), at(base, wing), at(base, neck), at(0.0, tail)]
}

/// Расстояние до края многоугольника, внутри — со знаком минус.
fn to_polygon(p: [f32; 2], v: &[[f32; 2]]) -> f32 {
    let (mut near, mut inside) = (f32::MAX, false);
    let mut j = v.len() - 1;
    for i in 0..v.len() {
        let (a, b) = (v[i], v[j]);
        let (ex, ey, wx, wy) = (b[0] - a[0], b[1] - a[1], p[0] - a[0], p[1] - a[1]);
        let t = ((wx * ex + wy * ey) / (ex * ex + ey * ey).max(1e-6)).clamp(0.0, 1.0);
        near = near.min((wx - ex * t).powi(2) + (wy - ey * t).powi(2));
        if (a[1] > p[1]) != (b[1] > p[1]) && p[0] < a[0] + ex * (p[1] - a[1]) / ey {
            inside = !inside;
        }
        j = i;
    }
    if inside { -near.sqrt() } else { near.sqrt() }
}

fn bounds(points: &[[f32; 2]]) -> [f32; 4] {
    points.iter().fold([f32::MAX, f32::MAX, f32::MIN, f32::MIN], |b, p| {
        [b[0].min(p[0]), b[1].min(p[1]), b[2].max(p[0]), b[3].max(p[1])]
    })
}

/// Целые пиксели снимка, которые задевает область с запасом `pad`.
fn inside(shot: &Shot, [x0, y0, x1, y1]: [f32; 4], pad: f32) -> Option<Rect> {
    let axis = |lo: f32, hi: f32, len: u32| {
        let lo = (lo - pad).floor().clamp(0.0, len as f32) as u32;
        (lo, ((hi + pad).ceil().clamp(0.0, len as f32) as u32).saturating_sub(lo))
    };
    let ((x, w), (y, h)) = (axis(x0, x1, shot.w), axis(y0, y1, shot.h));
    (w > 0 && h > 0).then_some(Rect { x, y, w, h })
}

fn edges(r: Rect) -> [f32; 4] {
    [r.x as f32, r.y as f32, (r.x + r.w) as f32, (r.y + r.h) as f32]
}

fn blend(shot: &mut Shot, x: u32, y: u32, c: Color, a: f32) {
    let i = ((y * shot.w + x) * 4) as usize;
    for (to, c) in shot.bgra[i..i + 3].iter_mut().zip([c[2], c[1], c[0]]) {
        *to = (*to as f32 + (c * 255.0 - *to as f32) * a.clamp(0.0, 1.0)).round() as u8;
    }
}

/// Закрашивает фигуру красным с белой каймой шириной `rim`.
fn fill(shot: &mut Shot, area: Rect, rim: f32, distance: impl Fn([f32; 2]) -> f32) {
    for y in area.y..area.y + area.h {
        let mut x = area.x;
        while x < area.x + area.w {
            let d = distance([x as f32 + 0.5, y as f32 + 0.5]);
            if d >= rim + 0.5 {
                // Ближе этого расстояния красить нечего: пустоту перешагиваем.
                x += ((d - rim - 0.5) as u32).max(1);
                continue;
            }
            blend(shot, x, y, WHITE, rim + 0.5 - d);
            blend(shot, x, y, RED, 0.5 - d);
            x += 1;
        }
    }
}

/// Усредняет крупные клетки и плавно переходит между ними. Строка текста целиком попадает
/// в один ряд клеток, так что букв не остаётся. Соседние пиксели не участвуют.
fn blur(shot: &mut Shot, r: Rect, u: f32) {
    let cell = (r.w.min(r.h) as f32).clamp(16.0 * u, 40.0 * u).max(1.0);
    let count = |len: u32| ((len as f32 / cell).round() as u32).max(1);
    let (nx, ny) = (count(r.w), count(r.h));
    let at = |x: u32, y: u32| (((r.y + y) * shot.w + r.x + x) * 4) as usize;
    let mut sums = vec![[0u64; 4]; (nx * ny) as usize];
    for y in 0..r.h {
        let row = (y as u64 * ny as u64 / r.h as u64) as usize * nx as usize;
        for x in 0..r.w {
            let s = &mut sums[row + (x as u64 * nx as u64 / r.w as u64) as usize];
            let i = at(x, y);
            for (s, v) in s.iter_mut().zip(&shot.bgra[i..i + 3]) {
                *s += *v as u64;
            }
            s[3] += 1;
        }
    }
    let cells: Vec<[f32; 3]> =
        sums.iter().map(|s| std::array::from_fn(|i| s[i] as f32 / s[3].max(1) as f32)).collect();
    // Между какими двумя клетками точка и насколько она ближе ко второй.
    let between = |v: u32, len: u32, n: u32| {
        let p = ((v as f32 + 0.5) * n as f32 / len as f32 - 0.5).clamp(0.0, (n - 1) as f32);
        (p as usize, (p as usize + 1).min(n as usize - 1), p.fract())
    };
    for y in 0..r.h {
        let (y0, y1, ky) = between(y, r.h, ny);
        for x in 0..r.w {
            let (x0, x1, kx) = between(x, r.w, nx);
            let c = |x: usize, y: usize| cells[y * nx as usize + x];
            let (a, b, d, e) = (c(x0, y0), c(x1, y0), c(x0, y1), c(x1, y1));
            let i = (((r.y + y) * shot.w + r.x + x) * 4) as usize;
            for k in 0..3 {
                let (top, low) = (a[k] + (b[k] - a[k]) * kx, d[k] + (e[k] - d[k]) * kx);
                shot.bgra[i + k] = (top + (low - top) * ky).round() as u8;
            }
        }
    }
}

pub fn copy(shot: &Shot, r: Rect) -> Vec<u8> {
    let row = |y: u32| ((y * shot.w + r.x) * 4) as usize;
    (r.y..r.y + r.h).flat_map(|y| &shot.bgra[row(y)..row(y) + r.w as usize * 4]).copied().collect()
}

impl Patch {
    /// Возвращает снимку прежние пиксели.
    pub fn restore(&self, shot: &mut Shot) {
        let r = self.rect;
        for (y, line) in (r.y..).zip(self.bgra.chunks_exact(r.w as usize * 4)) {
            let i = ((y * shot.w + r.x) * 4) as usize;
            shot.bgra[i..i + line.len()].copy_from_slice(line);
        }
    }
}

impl Mark {
    /// Впечатывает пометку в снимок. `None` — она вся за его краем.
    pub fn stamp(&self, shot: &mut Shot, font: &fontdue::Font) -> Option<Patch> {
        let u = self.unit;
        let rim = 2.5 * u;
        let keep = |shot: &Shot, rect: Rect| Patch { rect, bgra: copy(shot, rect) };
        match &self.shape {
            Shape::Arrow(a, b) => {
                let points = arrow(*a, *b, u);
                let area = inside(shot, bounds(&points), rim + 1.0)?;
                let was = keep(shot, area);
                fill(shot, area, rim, |p| to_polygon(p, &points));
                Some(was)
            }
            Shape::Frame(r) => {
                let half = 3.0 * u;
                let area = inside(shot, edges(*r), half + rim + 1.0)?;
                let was = keep(shot, area);
                let [x0, y0, x1, y1] = edges(*r);
                fill(shot, area, rim, |[x, y]| {
                    let (dx, dy) = ((x0 - x).max(x - x1), (y0 - y).max(y - y1));
                    let d = dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0);
                    d.abs() - half
                });
                Some(was)
            }
            Shape::Blur(r) => {
                let area = inside(shot, edges(*r), 0.0)?;
                let was = keep(shot, area);
                blur(shot, area, u);
                Some(was)
            }
            Shape::Text(at, text) => {
                let p = plate(u);
                let (x, y) = (at[0].round(), (at[1] - p.h * 0.5).round());
                let w: f32 = text.chars().map(|c| font.metrics(c, p.px).advance_width).sum::<f32>() + p.pad * 2.0;
                let points = [[x + p.skew, y], [x + w + p.skew, y], [x + w, y + p.h], [x, y + p.h]];
                let area = inside(shot, bounds(&points), rim + 1.0)?;
                let was = keep(shot, area);
                fill(shot, area, rim, |p| to_polygon(p, &points));
                let (mut pen, base) = (x + p.pad + p.skew * 0.5, baseline(y, &p));
                for ch in text.chars() {
                    let (m, bits) = font.rasterize(ch, p.px);
                    let left = pen.round() as i32 + m.xmin;
                    let top = base as i32 - m.ymin - m.height as i32;
                    for (i, a) in bits.iter().enumerate().filter(|(_, a)| **a > 0) {
                        let (gx, gy) = (left + (i % m.width) as i32, top + (i / m.width) as i32);
                        // За пределами плашки прежние пиксели не запомнены.
                        if area.has([gx as f32, gy as f32]) {
                            blend(shot, gx as u32, gy as u32, WHITE, *a as f32 / 255.0);
                        }
                    }
                    pen += m.advance_width;
                }
                Some(was)
            }
        }
    }

    /// Показывает ещё не готовую пометку. `from` — угол монитора на снимке.
    /// Краски настоящие: оттенок из настроек на снимок не действует.
    pub fn preview(&self, g: &mut Gfx, from: [f32; 2], caret: bool) {
        let u = self.unit;
        let rim = 2.5 * u;
        let move_in = |p: [f32; 2]| [p[0] - from[0], p[1] - from[1]];
        match &self.shape {
            Shape::Arrow(a, b) => {
                let p = arrow(move_in(*a), move_in(*b), u);
                for i in 0..p.len() {
                    g.line(p[i], p[(i + 1) % p.len()], rim * 2.0, WHITE);
                }
                g.solid([p[0], p[1], p[5], p[6]], RED);
                g.solid([p[2], p[3], p[4], p[4]], RED);
            }
            Shape::Frame(r) => {
                let [x0, y0, x1, y1] = edges(*r);
                let ([x0, y0], [x1, y1]) = (move_in([x0, y0]), move_in([x1, y1]));
                for (half, c) in [(3.0 * u + rim, WHITE), (3.0 * u, RED)] {
                    g.rect(x0 - half, y0 - half, x1 + half, y0 + half, c);
                    g.rect(x0 - half, y1 - half, x1 + half, y1 + half, c);
                    g.rect(x0 - half, y0, x0 + half, y1, c);
                    g.rect(x1 - half, y0, x1 + half, y1, c);
                }
            }
            Shape::Blur(r) => {
                let [x0, y0, x1, y1] = edges(*r);
                let ([x0, y0], [x1, y1]) = (move_in([x0, y0]), move_in([x1, y1]));
                let b = (2.0 * u).max(1.0);
                g.rect(x0, y0, x1, y1, fade(WHITE, 0.45));
                g.rect(x0 - b, y0 - b, x1 + b, y0, WHITE);
                g.rect(x0 - b, y1, x1 + b, y1 + b, WHITE);
                g.rect(x0 - b, y0, x0, y1, WHITE);
                g.rect(x1, y0, x1 + b, y1, WHITE);
            }
            Shape::Text(at, text) => {
                let p = plate(u);
                let [x, y] = move_in([at[0].round(), (at[1] - p.h * 0.5).round()]);
                let id = Xf::new(0.0, 0.0, 0.0, 1.0);
                let tw = g.text_width(Face::Semi, p.px, text);
                let w = tw + p.pad * 2.0;
                g.slab(id, x - rim, y - rim, w + rim * 2.0, p.h + rim * 2.0, p.skew, WHITE);
                g.slab(id, x, y, w, p.h, p.skew, RED);
                let pen = x + p.pad + p.skew * 0.5;
                g.text(id, pen, baseline(y, &p), Face::Semi, p.px, text, WHITE);
                if caret {
                    let (x, lean) = (pen + tw + 3.0 * u, p.skew * 0.3);
                    g.line([x + lean, y + 10.0 * u], [x - lean, y + p.h - 10.0 * u], (3.0 * u).max(1.0), WHITE);
                }
            }
        }
    }
}

fn baseline(top: f32, p: &Plate) -> f32 {
    (top + p.h * 0.5 + p.px * 0.34).round()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn font() -> fontdue::Font {
        let bytes: &[u8] = include_bytes!("../assets/FiraSansExtraCondensed-SemiBoldItalic.ttf");
        fontdue::Font::from_bytes(bytes, fontdue::FontSettings::default()).unwrap()
    }

    /// Чёрно-белая рябь: на ней видно любое изменение.
    fn shot(w: u32, h: u32) -> Shot {
        let px = |i: u32| if (i % w / 2 + i / w / 2) % 2 == 0 { [0, 0, 0, 255] } else { [255; 4] };
        Shot { x: 0, y: 0, w, h, bgra: (0..w * h).flat_map(px).collect(), screens: Vec::new() }
    }
    fn at(s: &Shot, x: u32, y: u32) -> [u8; 3] {
        let i = ((y * s.w + x) * 4) as usize;
        [s.bgra[i + 2], s.bgra[i + 1], s.bgra[i]]
    }
    const RED_PX: [u8; 3] = [237, 18, 64];

    fn all() -> Vec<Shape> {
        let r = Rect { x: 40, y: 30, w: 120, h: 50 };
        vec![
            Shape::Arrow([20.0, 20.0], [200.0, 90.0]),
            Shape::Frame(r),
            Shape::Text([30.0, 60.0], "Ёж, 42".into()),
            Shape::Blur(r),
        ]
    }

    #[test]
    fn undo_returns_every_pixel() {
        let clean = shot(240, 120).bgra;
        let mut s = shot(240, 120);
        let mut was = Vec::new();
        for shape in all() {
            let before = s.bgra.clone();
            was.push(Mark { shape, unit: 1.0 }.stamp(&mut s, &font()).unwrap());
            assert!(s.bgra != before);
        }
        while let Some(p) = was.pop() {
            p.restore(&mut s);
        }
        assert!(s.bgra == clean);
    }

    #[test]
    fn marks_over_the_edge_are_cut_and_undone() {
        let far = Rect { x: 200, y: 100, w: 40, h: 20 };
        for shape in [
            Shape::Arrow([-500.0, 60.0], [900.0, 70.0]),
            Shape::Arrow([10.0, 10.0], [10.0, 10.0]),
            Shape::Frame(far),
            Shape::Blur(far),
            Shape::Blur(Rect { x: 5, y: 5, w: 1, h: 1 }),
            Shape::Text([200.0, 2.0], "Длинная подпись за край".into()),
            Shape::Text([-60.0, 118.0], "ЩЩЩЩЩЩ".into()),
        ] {
            let mut s = shot(240, 120);
            if let Some(p) = (Mark { shape, unit: 2.0 }).stamp(&mut s, &font()) {
                p.restore(&mut s);
            }
            assert!(s.bgra == shot(240, 120).bgra);
        }
        let gone = Mark { shape: Shape::Text([900.0, 60.0], "нет".into()), unit: 1.0 };
        assert!(gone.stamp(&mut shot(240, 120), &font()).is_none());
    }

    #[test]
    fn arrow_and_frame_are_where_they_were_drawn() {
        let mut s = shot(240, 120);
        Mark { shape: Shape::Arrow([20.0, 60.0], [200.0, 60.0]), unit: 1.0 }.stamp(&mut s, &font());
        assert_eq!(at(&s, 190, 60), RED_PX);
        assert_eq!(at(&s, 120, 60), RED_PX);
        assert_eq!(at(&s, 120, 90), at(&shot(240, 120), 120, 90));
        let mut s = shot(240, 120);
        Mark { shape: Shape::Frame(Rect { x: 40, y: 30, w: 120, h: 50 }), unit: 1.0 }.stamp(&mut s, &font());
        assert_eq!(at(&s, 40, 50), RED_PX);
        assert_eq!(at(&s, 100, 79), RED_PX);
        assert_eq!(at(&s, 100, 55), at(&shot(240, 120), 100, 55), "внутри рамки снимок не тронут");
    }

    #[test]
    fn blur_leaves_no_detail_and_stays_inside() {
        let r = Rect { x: 40, y: 30, w: 120, h: 24 };
        let (clean, mut s) = (shot(240, 120), shot(240, 120));
        Mark { shape: Shape::Blur(r), unit: 1.0 }.stamp(&mut s, &font());
        for y in 0..s.h {
            for x in 0..s.w {
                if r.has([x as f32, y as f32]) {
                    assert!(at(&s, x, y).iter().all(|v| v.abs_diff(127) < 12));
                } else {
                    assert_eq!(at(&s, x, y), at(&clean, x, y));
                }
            }
        }
    }
}
