//! Панель пометок сверху: всё, что умеют клавиши, можно нажать мышью.
use crate::{
    editor::Editor,
    gfx::{fade, Color, Face, Gfx, Look, Xf},
    marks::{Tool, PAINTS},
    scene::{AZURE, INK, NAVY, WHITE},
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Button {
    /// Выбор области, без пометок.
    Area,
    Tool(Tool),
    /// Запись вместо снимка.
    Gif,
    Paint(usize),
    Thinner,
    Thicker,
    Undo,
    Delete,
    Take,
}

type Spot = (Button, [f32; 4]);

const TOP: f32 = 16.0;
const TALL: f32 = 58.0; // верхний ряд
const LOW: f32 = 46.0; // нижний

/// Масштаб: на узком мониторе панель сжимается.
pub fn unit(w: f32, h: f32) -> f32 {
    (h / 1080.0).min(w / 700.0)
}

/// Кнопки и их места на мониторе: x0 y0 x1 y1. Нижний ряд — когда выбран инструмент.
pub fn layout(w: f32, h: f32, editing: bool) -> Vec<Spot> {
    let u = unit(w, h);
    let mut out = Vec::new();
    let mut row = |y: f32, tall: f32, items: &[(Button, f32, f32)]| {
        let wide: f32 = items.iter().map(|(_, gap, w)| gap + w).sum();
        let mut x = w / u * 0.5 - wide * 0.5;
        for (b, gap, wide) in items {
            x += gap;
            out.push((*b, [x, y, x + wide, y + tall].map(|v| v * u)));
            x += wide;
        }
    };
    let mut first = vec![(Button::Area, 0.0, 74.0)];
    first.extend(Tool::ALL.map(|t| (Button::Tool(t), 4.0, 74.0)));
    first.push((Button::Gif, 16.0, 84.0));
    row(TOP, TALL, &first);
    if editing {
        let mut second: Vec<_> = (0..PAINTS.len()).map(|i| (Button::Paint(i), 4.0, 42.0)).collect();
        second.extend([
            (Button::Thinner, 16.0, 46.0),
            (Button::Thicker, 4.0, 46.0),
            (Button::Undo, 16.0, 54.0),
            (Button::Delete, 4.0, 54.0),
            (Button::Take, 16.0, 116.0),
        ]);
        row(TOP + TALL + 8.0, LOW, &second);
    }
    out
}

/// Кнопка под курсором. Щель между кнопками отдана ближайшей: иначе щелчок в неё снял бы окно под панелью.
pub fn hit(spots: &[Spot], [x, y]: [f32; 2]) -> Option<Button> {
    let far = |r: &[f32; 4]| (r[0] - x).max(x - r[2]).max(0.0).hypot((r[1] - y).max(y - r[3]).max(0.0));
    let gap = spots.first().map_or(0.0, |(_, r)| (r[3] - r[1]) * 8.5 / TALL);
    spots.iter().map(|(b, r)| (*b, far(r))).filter(|(_, d)| *d <= gap).min_by(|a, b| a.1.total_cmp(&b.1)).map(|(b, _)| b)
}

fn title(b: Button) -> String {
    match b {
        Button::Area => "ВЫБОР ОБЛАСТИ — ESC".into(),
        Button::Tool(Tool::Move) => "ПРАВКА: ДВИГАТЬ И МЕНЯТЬ — 5".into(),
        Button::Tool(t) => format!("{} — {}", t.title(), Tool::ALL.iter().position(|o| *o == t).unwrap_or(0) + 1),
        Button::Gif => "ЗАПИСЬ GIF: 5 ИЛИ 10 СЕКУНД — G".into(),
        Button::Paint(_) => "ЦВЕТ — C".into(),
        Button::Thinner => "ТОНЬШЕ — КОЛЕСО".into(),
        Button::Thicker => "ТОЛЩЕ — КОЛЕСО".into(),
        Button::Undo => "ОТМЕНИТЬ — CTRL+Z".into(),
        Button::Delete => "УДАЛИТЬ ПОМЕТКУ — DELETE".into(),
        Button::Take => "СНЯТЬ ЭКРАН ИЛИ РАМКУ — ENTER".into(),
    }
}

/// `gif` — включена запись. `k` — насколько панель выехала: 0 — за краем, 1 — на месте.
pub fn draw(g: &mut Gfx, [w, h]: [f32; 2], ed: &Editor, gif: bool, mouse: [f32; 2], k: f32) {
    let u = unit(w, h);
    let a = k.clamp(0.0, 1.0);
    let spots = layout(w, h, ed.tool.is_some());
    let over = hit(&spots, mouse);
    let lift = (1.0 - k) * -110.0 * u;
    let id = Xf::new(0.0, 0.0, 0.0, 1.0);
    for (b, [x0, y0, x1, y1]) in &spots {
        let (y0, y1) = (y0 + lift, y1 + lift);
        let on = match b {
            Button::Area => ed.tool.is_none() && !gif,
            Button::Gif => gif,
            Button::Tool(t) => ed.tool == Some(*t),
            Button::Paint(i) => ed.pen.paint == *i,
            _ => false,
        };
        let live = match b {
            Button::Undo => ed.can_undo(),
            Button::Delete => ed.has_chosen(),
            _ => true,
        };
        let (back, ink) = match (on, over == Some(*b) && live) {
            (true, _) => (WHITE, NAVY),
            (_, true) => (AZURE, WHITE),
            _ => (INK, WHITE),
        };
        let skew = 9.0 * u;
        let (x, wide, tall) = (x0 - skew * 0.5, x1 - x0, y1 - y0);
        g.slab(id, x + 4.0 * u, y0 + 4.0 * u, wide, tall, skew, fade(AZURE, a * 0.8));
        g.slab(id, x, y0, wide, tall, skew, fade(back, a));
        let (cx, cy) = ((x0 + x1) * 0.5, (y0 + y1) * 0.5);
        let ink = fade(ink, if live { a } else { a * 0.35 });
        icon(g, *b, [cx, cy], u, ink, a);
        if let Button::Tool(t) = b {
            let n = Tool::ALL.iter().position(|o| o == t).unwrap_or(0) + 1;
            g.text(id, x1 - 16.0 * u, y1 - 7.0 * u, Face::Black, 18.0 * u, &n.to_string(), ink);
        }
    }
    // Что это за кнопка и какая у неё клавиша.
    if let (Some(b), Some(low)) = (over, spots.last().map(|(_, r)| r[3] + lift)) {
        let (text, px) = (title(b), 24.0 * u);
        let tw = g.text_width(Face::Black, px, &text) + 40.0 * u;
        let (x, y) = ((w - tw) * 0.5, low + 12.0 * u);
        g.slab(id, x, y, tw, 34.0 * u, 8.0 * u, fade(WHITE, a));
        g.text(id, x + 24.0 * u, y + 25.5 * u, Face::Black, px, &text, fade(NAVY, a));
    }
}

fn icon(g: &mut Gfx, b: Button, [cx, cy]: [f32; 2], u: f32, ink: Color, a: f32) {
    let p = |x: f32, y: f32| [cx + x * u, cy + y * u];
    let t = 4.0 * u;
    match b {
        Button::Area => {
            for (x, y) in [(-1f32, -1f32), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
                let (x, y) = (x * 18.0, y * 13.0);
                g.line(p(x - x.signum() * 9.0, y), p(x + x.signum() * 2.0, y), t, ink);
                g.line(p(x, y), p(x, y - y.signum() * 8.0), t, ink);
            }
        }
        Button::Tool(Tool::Arrow) => {
            g.line(p(-17.0, 13.0), p(6.0, -4.0), t * 1.3, ink);
            g.solid([p(17.0, -13.0), p(9.0, 6.0), p(3.0, -2.0), p(-3.0, -10.0)], ink);
        }
        Button::Tool(Tool::Frame) => {
            for (a, b) in [([-20.0, -13.0], [20.0, -13.0]), ([-20.0, 13.0], [20.0, 13.0])] {
                g.line(p(a[0], a[1]), p(b[0], b[1]), t, ink);
            }
            for x in [-18.0, 18.0] {
                g.line(p(x, -11.0), p(x, 11.0), t, ink);
            }
        }
        Button::Tool(Tool::Text) => {
            let id = Xf::new(0.0, 0.0, 0.0, 1.0);
            let w = g.text_width(Face::Black, 42.0 * u, "Т");
            g.text(id, cx - w * 0.5, cy + 15.0 * u, Face::Black, 42.0 * u, "Т", ink);
        }
        Button::Tool(Tool::Blur) => {
            for i in 0..12 {
                let (x, y) = ((i % 4) as f32 * 10.0 - 20.0, (i / 4) as f32 * 10.0 - 15.0);
                let [x0, y0] = p(x, y);
                let k = [0.9, 0.35, 0.6, 0.2, 0.3, 0.75, 0.25, 0.8, 0.65, 0.2, 0.9, 0.4][i as usize];
                g.rect(x0, y0, x0 + 10.0 * u, y0 + 10.0 * u, fade(ink, ink[3] * k));
            }
        }
        Button::Tool(Tool::Move) => {
            g.solid([p(-8.0, -17.0), p(13.0, 4.0), p(3.0, 5.0), p(-8.0, 13.0)], ink);
            g.line(p(0.0, 2.0), p(7.0, 16.0), t * 1.3, ink);
        }
        Button::Paint(i) => {
            // Краска настоящая: оттенок из настроек на пометки не действует.
            g.flush();
            let look = std::mem::replace(&mut g.look, Look::PLAIN);
            let id = Xf::new(0.0, 0.0, 0.0, 1.0);
            g.slab(id, cx - 16.0 * u, cy - 15.0 * u, 28.0 * u, 30.0 * u, 5.0 * u, fade(INK, a));
            g.slab(id, cx - 14.0 * u, cy - 13.0 * u, 24.0 * u, 26.0 * u, 4.0 * u, fade(PAINTS[i].fill, a));
            g.flush();
            g.look = look;
        }
        Button::Thinner | Button::Thicker => {
            g.line(p(-11.0, 0.0), p(11.0, 0.0), t, ink);
            if b == Button::Thicker {
                g.line(p(0.0, -11.0), p(0.0, 11.0), t, ink);
            }
        }
        Button::Undo => {
            let arc = |i: i32| {
                let (sin, cos) = (-2.6 + i as f32 * 0.42).sin_cos();
                p(2.0 + cos * 12.0, 2.0 + sin * 11.0)
            };
            for i in 0..9 {
                g.line(arc(i), arc(i + 1), t, ink);
            }
            g.solid([p(-17.0, -12.0), p(-15.0, 5.0), p(-1.0, -4.0), p(-1.0, -4.0)], ink);
        }
        Button::Delete => {
            g.line(p(-11.0, -11.0), p(11.0, 11.0), t * 1.2, ink);
            g.line(p(11.0, -11.0), p(-11.0, 11.0), t * 1.2, ink);
        }
        Button::Take | Button::Gif => {
            let id = Xf::new(0.0, 0.0, 0.0, 1.0);
            let text = if b == Button::Gif { "GIF" } else { "СНЯТЬ" };
            let w = g.text_width(Face::Black, 30.0 * u, text);
            g.text(id, cx - w * 0.5, cy + 10.5 * u, Face::Black, 30.0 * u, text, ink);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buttons_fit_every_monitor_and_do_not_overlap() {
        for (w, h) in [(1920.0, 1080.0), (1080.0, 1920.0), (3840.0, 2160.0), (1024.0, 768.0)] {
            let spots = layout(w, h, true);
            for (i, (b, r)) in spots.iter().enumerate() {
                assert!(r[0] >= 0.0 && r[1] >= 0.0 && r[2] <= w && r[3] <= h, "{b:?} за краем {w}×{h}");
                assert_eq!(hit(&spots, [(r[0] + r[2]) * 0.5, (r[1] + r[3]) * 0.5]), Some(*b), "№{i}");
            }
            assert_eq!(hit(&spots, [w * 0.5, h * 0.5]), None);
        }
    }
}
