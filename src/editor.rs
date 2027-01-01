//! Работа с пометками до снимка: что выбрано, что рисуют, что двигают, отмена.
//! Список пометок здесь — единственный верный; в пиксели снимка их впечатывает `main`.
use crate::{
    capture::Rect,
    marks::{Mark, Shape, Tool, PAINTS},
};

/// Каким будет следующее: номер краски и толщина.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pen {
    pub paint: usize,
    pub size: f32,
}

impl Default for Pen {
    fn default() -> Self {
        Pen { paint: 0, size: 1.0 }
    }
}

const SIZES: (f32, f32) = (0.5, 3.0);
const GRAB: f32 = 10.0; // с какого расстояния берётся край
const SLOP: f32 = 5.0; // ближе этого — щелчок, а не линия

/// Какие края прямоугольника тянут: лево, верх, право, низ.
pub type Edges = [bool; 4];
pub const WHOLE: Edges = [true; 4];

/// Где сейчас мышь и на чём рисуют.
#[derive(Clone, Copy)]
pub struct At {
    pub mouse: [f32; 2],
    /// Масштаб монитора: 1 при высоте 1080.
    pub unit: f32,
    /// Весь снимок.
    pub full: Rect,
    /// Зажат Shift: стрелка идёт ровно.
    pub straight: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Part {
    Whole,
    Tail,
    Tip,
    Edges(Edges),
}

enum Act {
    Draw([f32; 2]),
    Edit { index: usize, part: Part, from: [f32; 2] },
    Type { at: [f32; 2], unit: f32, text: String, index: Option<usize> },
}

#[derive(Default)]
pub struct Editor {
    /// Выбранный инструмент: мышь работает им, а не выбирает область.
    pub tool: Option<Tool>,
    pub pen: Pen,
    marks: Vec<Mark>,
    /// Какими пометки были перед каждым изменением.
    history: Vec<Vec<Mark>>,
    chosen: Option<usize>,
    act: Option<Act>,
    /// Колесо ещё крутят: вся прокрутка отменяется разом.
    sizing: bool,
    /// Ширина надписей: её знает только шрифт.
    pub widths: Vec<f32>,
}

fn far(a: [f32; 2], b: [f32; 2]) -> f32 {
    (a[0] - b[0]).abs().max((a[1] - b[1]).abs())
}

/// Прямоугольник между двумя точками, не выходящий за снимок.
pub fn between(a: [f32; 2], b: [f32; 2], all: Rect) -> Rect {
    let axis = |a: f32, b: f32, start: u32, len: u32| {
        let (min, max) = (start as f32, (start + len) as f32 - 1.0);
        let lo = a.min(b).floor().clamp(min, max);
        let hi = a.max(b).floor().clamp(min, max);
        (lo as u32, (hi - lo) as u32 + 1)
    };
    let (x, w) = axis(a[0], b[0], all.x, all.w);
    let (y, h) = axis(a[1], b[1], all.y, all.h);
    Rect { x, y, w, h }
}

/// Двигает края прямоугольника, не выпуская его за снимок и не выворачивая.
pub fn moved(r: Rect, edges: Edges, by: [i64; 2], all: Rect) -> Rect {
    let axis = |at: u32, len: u32, start: u32, room: u32, near: bool, far: bool, by: i64| {
        let (mut a, mut b) = (at as i64, (at + len) as i64);
        let (min, max) = (start as i64, (start + room) as i64);
        if near && far {
            let by = by.clamp(min - a, max - b);
            (a, b) = (a + by, b + by);
        } else if near {
            a = (a + by).clamp(min, b - 1);
        } else if far {
            b = (b + by).clamp(a + 1, max);
        }
        (a as u32, (b - a) as u32)
    };
    let (x, w) = axis(r.x, r.w, all.x, all.w, edges[0], edges[2], by[0]);
    let (y, h) = axis(r.y, r.h, all.y, all.h, edges[1], edges[3], by[1]);
    Rect { x, y, w, h }
}

/// Какие края прямоугольника под точкой; внутри него — все сразу.
pub fn edges_at(r: Rect, p: [f32; 2], unit: f32) -> Option<Edges> {
    let g = GRAB * unit.max(1.0);
    let axis = |v: f32, at: u32, len: u32| {
        let (a, b) = ((v - at as f32).abs(), (v - (at + len) as f32).abs());
        (v >= at as f32 - g && v <= (at + len) as f32 + g).then_some((a <= g && a <= b, b <= g && b < a))
    };
    let (left, right) = axis(p[0], r.x, r.w)?;
    let (top, bottom) = axis(p[1], r.y, r.h)?;
    let edges = [left, top, right, bottom];
    Some(if edges.contains(&true) { edges } else { WHOLE })
}

/// Конец стрелки; `straight` — ровно по горизонтали, вертикали или диагонали.
fn aim(from: [f32; 2], to: [f32; 2], straight: bool) -> [f32; 2] {
    if !straight {
        return to;
    }
    let (dx, dy) = (to[0] - from[0], to[1] - from[1]);
    let step = std::f32::consts::FRAC_PI_4;
    let (sin, cos) = ((dy.atan2(dx) / step).round() * step).sin_cos();
    let len = dx * cos + dy * sin;
    [from[0] + cos * len, from[1] + sin * len]
}

impl Editor {
    pub fn pick(&mut self, tool: Option<Tool>) {
        if !self.is_dragging() {
            self.finish_text();
            self.tool = tool;
            // Только что поставленную сразу можно поправить.
            if let (Some(Tool::Move), Some(i)) = (tool, self.chosen) {
                self.choose(i);
            }
        }
    }

    pub fn is_typing(&self) -> bool {
        matches!(self.act, Some(Act::Type { .. }))
    }

    /// Мышью рисуют или двигают пометку.
    pub fn is_dragging(&self) -> bool {
        matches!(self.act, Some(Act::Draw(_) | Act::Edit { .. }))
    }

    pub fn can_undo(&self) -> bool {
        self.act.is_some() || !self.history.is_empty()
    }

    pub fn has_chosen(&self) -> bool {
        self.chosen.is_some()
    }

    pub fn marks(&self) -> &[Mark] {
        &self.marks
    }

    fn text(&mut self) -> Option<&mut String> {
        match &mut self.act {
            Some(Act::Type { text, .. }) => Some(text),
            _ => None,
        }
    }

    pub fn type_text(&mut self, s: &str) {
        if let Some(text) = self.text() {
            text.extend(s.chars().filter(|c| !c.is_control()));
        }
    }

    pub fn erase_letter(&mut self) {
        self.text().map(String::pop);
    }

    /// Запоминает пометки перед изменением.
    fn remember(&mut self) {
        self.history.push(self.marks.clone());
        self.sizing = false;
    }

    pub fn finish_text(&mut self) {
        if !self.is_typing() {
            return;
        }
        let Some(Act::Type { at, unit, text, index }) = self.act.take() else { return };
        let empty = text.trim().is_empty();
        let mark = Mark { shape: Shape::Text(at, text), unit, size: self.pen.size, paint: self.pen.paint };
        match index {
            Some(i) if self.marks[i] == mark => {}
            Some(i) => {
                self.remember();
                if empty {
                    self.marks.remove(i);
                    self.chosen = None;
                } else {
                    self.marks[i] = mark;
                }
            }
            None if empty => {}
            None => self.add(mark),
        }
    }

    fn add(&mut self, mark: Mark) {
        self.remember();
        self.chosen = Some(self.marks.len());
        self.marks.push(mark);
    }

    /// За что взята пометка в этой точке.
    fn part(&self, i: usize, at: &At) -> Option<Part> {
        let (p, g) = (at.mouse, GRAB * at.unit.max(1.0));
        let m = &self.marks[i];
        match &m.shape {
            Shape::Arrow(a, b) if far(p, *a).min(far(p, *b)) <= g => {
                Some(if far(p, *b) <= far(p, *a) { Part::Tip } else { Part::Tail })
            }
            Shape::Arrow(..) | Shape::Text(..) => {
                (m.distance(p, self.widths.get(i).copied().unwrap_or(0.0)) <= g * 0.5).then_some(Part::Whole)
            }
            Shape::Frame(r) | Shape::Blur(r) => {
                edges_at(*r, p, at.unit).map(|e| if e == WHOLE { Part::Whole } else { Part::Edges(e) })
            }
        }
    }

    /// Пометка под курсором. Тонкое важнее: стрелку внутри рамки рамка не заслоняет.
    fn find(&self, at: &At) -> Option<(usize, Part)> {
        let all = || (0..self.marks.len()).rev().filter_map(|i| Some((i, self.part(i, at)?)));
        let roomy = |(i, part): &(usize, Part)| {
            *part == Part::Whole && matches!(self.marks[*i].shape, Shape::Frame(_) | Shape::Blur(_))
        };
        let ours = self.chosen.and_then(|i| Some((i, self.part(i, at)?)));
        ours.filter(|f| !roomy(f)).or_else(|| all().find(|f| !roomy(f))).or(ours).or_else(|| all().next())
    }

    /// Что возьмёт нажатие. Берёт только правка: иначе размытие, начатое вплотную
    /// к прошлому, тянуло бы его угол.
    pub fn grab(&self, at: &At) -> Option<(usize, Part)> {
        (self.tool == Some(Tool::Move) && self.act.is_none()).then(|| self.find(at))?
    }

    pub fn press(&mut self, at: &At) {
        self.finish_text();
        self.sizing = false;
        let Some(tool) = self.tool else { return };
        if let Some((index, part)) = self.grab(at) {
            self.choose(index);
            self.act = Some(Act::Edit { index, part, from: at.mouse });
            return;
        }
        self.chosen = None;
        match tool {
            Tool::Move => {}
            Tool::Text => {
                // Щелчок по готовой подписи открывает её снова.
                let old = self.find(at).filter(|(i, _)| matches!(self.marks[*i].shape, Shape::Text(..)));
                self.act = Some(match old.map(|(i, _)| (i, self.marks[i].clone())) {
                    Some((i, Mark { shape: Shape::Text(at, text), unit, size, paint })) => {
                        self.pen = Pen { paint, size };
                        Act::Type { at, unit, text, index: Some(i) }
                    }
                    _ => Act::Type { at: at.mouse, unit: at.unit, text: String::new(), index: None },
                });
            }
            _ => self.act = Some(Act::Draw(at.mouse)),
        }
    }

    fn choose(&mut self, i: usize) {
        self.chosen = Some(i);
        // Цвет и толщина на панели — от выбранной пометки.
        self.pen = Pen { paint: self.marks[i].paint, size: self.marks[i].size };
    }

    pub fn release(&mut self, at: &At) {
        if !self.is_dragging() {
            return;
        }
        let mark = self.live(at);
        match (self.act.take(), mark) {
            (Some(Act::Draw(_)), Some(mark)) => self.add(mark),
            (Some(Act::Edit { index, .. }), Some(mark)) if self.marks[index] != mark => {
                self.remember();
                self.marks[index] = mark;
            }
            _ => {}
        }
    }

    /// Пометка, которую сейчас рисуют, двигают или печатают.
    pub fn live(&self, at: &At) -> Option<Mark> {
        let Pen { paint, size } = self.pen;
        match self.act.as_ref()? {
            Act::Type { at, unit, text, .. } => {
                Some(Mark { shape: Shape::Text(*at, text.clone()), unit: *unit, size, paint })
            }
            Act::Draw(from) => {
                if far(at.mouse, *from) < SLOP {
                    return None;
                }
                let rect = between(*from, at.mouse, at.full);
                let shape = match self.tool? {
                    Tool::Arrow => Shape::Arrow(*from, aim(*from, at.mouse, at.straight)),
                    Tool::Frame => Shape::Frame(rect),
                    Tool::Blur => Shape::Blur(rect),
                    Tool::Text | Tool::Move => return None,
                };
                Some(Mark { shape, unit: at.unit, size, paint })
            }
            Act::Edit { index, part, from } => {
                let by = [at.mouse[0] - from[0], at.mouse[1] - from[1]].map(f32::round);
                if by == [0.0; 2] {
                    return None;
                }
                let mut mark = self.marks[*index].clone();
                let add = |p: [f32; 2]| [p[0] + by[0], p[1] + by[1]];
                mark.shape = match (mark.shape, part) {
                    (Shape::Arrow(a, b), Part::Tail) => Shape::Arrow(aim(b, add(a), at.straight), b),
                    (Shape::Arrow(a, b), Part::Tip) => Shape::Arrow(a, aim(a, add(b), at.straight)),
                    (Shape::Arrow(a, b), _) => Shape::Arrow(add(a), add(b)),
                    (Shape::Text(p, t), _) => Shape::Text(add(p), t),
                    (Shape::Frame(r), _) => Shape::Frame(part.pull(r, by, at.full)),
                    (Shape::Blur(r), _) => Shape::Blur(part.pull(r, by, at.full)),
                };
                Some(mark)
            }
        }
    }

    /// Откуда начали линию: масштаб пометки — по монитору, где её начали.
    pub fn origin(&self) -> Option<[f32; 2]> {
        match self.act {
            Some(Act::Draw(from)) => Some(from),
            _ => None,
        }
    }

    /// Пометки, которые должны быть в снимке: без той, что сейчас в руках.
    pub fn baked(&self, at: &At) -> Vec<Mark> {
        let held = match &self.act {
            Some(Act::Edit { index, .. }) if self.live(at).is_some() => Some(*index),
            Some(Act::Type { index, .. }) => *index,
            _ => None,
        };
        self.marks.iter().enumerate().filter(|(i, _)| Some(*i) != held).map(|(_, m)| m.clone()).collect()
    }

    /// Пометка, у которой показаны точки для правки.
    pub fn handles(&self) -> Option<(usize, &Mark)> {
        if self.tool != Some(Tool::Move) || self.act.is_some() {
            return None;
        }
        self.chosen.map(|i| (i, &self.marks[i]))
    }

    /// Меняет выбранную пометку в режиме правки; пока рисуют, перо — только для следующей.
    fn restyle(&mut self, change: impl Fn(&mut Mark)) {
        let Some(i) = self.chosen.filter(|_| self.tool == Some(Tool::Move) && self.act.is_none()) else { return };
        let mut mark = self.marks[i].clone();
        change(&mut mark);
        if mark != self.marks[i] {
            if !self.sizing {
                self.remember();
            }
            self.marks[i] = mark;
        }
    }

    pub fn paint(&mut self, paint: usize) {
        self.pen.paint = paint % PAINTS.len();
        self.sizing = false;
        let paint = self.pen.paint;
        self.restyle(|m| m.paint = paint);
    }

    pub fn resize(&mut self, steps: f32) {
        self.pen.size = (self.pen.size * 1.15f32.powf(steps)).clamp(SIZES.0, SIZES.1);
        let size = self.pen.size;
        let depth = self.history.len();
        self.restyle(|m| m.size = size);
        self.sizing |= self.history.len() > depth;
    }

    /// Убирает выбранную пометку.
    pub fn delete(&mut self) -> bool {
        if self.act.is_some() {
            return false;
        }
        let Some(i) = self.chosen.take() else { return false };
        self.remember();
        self.marks.remove(i);
        true
    }

    /// Отменяет последнее изменение. `false` — отменять нечего.
    pub fn undo(&mut self) -> bool {
        if self.act.take().is_some() {
            return true;
        }
        let Some(was) = self.history.pop() else { return false };
        self.marks = was;
        (self.chosen, self.sizing) = (None, false);
        true
    }

    /// Шаг назад: бросить начатое, затем инструмент. `false` — бросать нечего.
    pub fn back(&mut self) -> bool {
        self.act.take().is_some() || self.tool.take().is_some()
    }

    /// Конец правке: начатое мышью бросить, дописанное сохранить.
    pub fn close(&mut self) {
        self.finish_text();
        (self.act, self.tool) = (None, None);
    }
}

impl Part {
    fn pull(self, r: Rect, by: [f32; 2], all: Rect) -> Rect {
        let Part::Edges(e) = self else { return moved(r, WHOLE, by.map(|v| v as i64), all) };
        // Край, перетянутый за противоположный, переворачивает прямоугольник.
        let pull = |on: bool, v: u32, by: f32| v as f32 + if on { by } else { 0.0 };
        let (x1, y1) = (r.x + r.w - 1, r.y + r.h - 1);
        between([pull(e[0], r.x, by[0]), pull(e[1], r.y, by[1])], [pull(e[2], x1, by[0]), pull(e[3], y1, by[1])], all)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: Rect = Rect { x: 0, y: 0, w: 1920, h: 1080 };
    fn at(x: f32, y: f32) -> At {
        At { mouse: [x, y], unit: 1.0, full: ALL, straight: false }
    }
    fn pull(e: &mut Editor, a: [f32; 2], b: [f32; 2]) {
        e.press(&at(a[0], a[1]));
        e.release(&at(b[0], b[1]));
    }
    fn with(tool: Tool) -> Editor {
        Editor { tool: Some(tool), ..Default::default() }
    }

    #[test]
    fn mark_is_moved_and_stretched() {
        let mut e = with(Tool::Arrow);
        pull(&mut e, [100.0, 100.0], [400.0, 100.0]);
        e.pick(Some(Tool::Move));
        pull(&mut e, [400.0, 100.0], [400.0, 300.0]); // за остриё
        assert_eq!(e.marks().len(), 1);
        assert_eq!(e.marks()[0].shape, Shape::Arrow([100.0, 100.0], [400.0, 300.0]));
        pull(&mut e, [250.0, 200.0], [260.0, 230.0]);
        assert_eq!(e.marks()[0].shape, Shape::Arrow([110.0, 130.0], [410.0, 330.0]));
        for want in [Shape::Arrow([100.0, 100.0], [400.0, 300.0]), Shape::Arrow([100.0, 100.0], [400.0, 100.0])] {
            assert!(e.undo());
            assert_eq!(e.marks()[0].shape, want);
        }
        assert!(e.undo() && e.marks().is_empty() && !e.undo());
    }

    #[test]
    fn frame_does_not_hide_what_is_inside() {
        let mut e = with(Tool::Arrow);
        pull(&mut e, [300.0, 300.0], [500.0, 300.0]);
        e.pick(Some(Tool::Frame));
        pull(&mut e, [200.0, 200.0], [599.0, 399.0]);
        e.pick(Some(Tool::Move));
        assert_eq!(e.grab(&at(400.0, 300.0)), Some((0, Part::Whole)));
        assert_eq!(e.grab(&at(250.0, 250.0)), Some((1, Part::Whole)));
        assert_eq!(e.grab(&at(600.0, 300.0)), Some((1, Part::Edges([false, false, true, false]))));
        assert_eq!(e.grab(&at(900.0, 300.0)), None);
        // А рисовать внутри рамки ничто не мешает.
        e.pick(Some(Tool::Blur));
        pull(&mut e, [250.0, 250.0], [349.0, 349.0]);
        assert_eq!(e.marks().len(), 3);
    }

    #[test]
    fn next_blur_starts_right_at_the_corner_of_the_last() {
        let mut e = with(Tool::Blur);
        pull(&mut e, [110.0, 200.0], [380.0, 420.0]);
        pull(&mut e, [380.0, 200.0], [700.0, 420.0]);
        let rect = |e: &Editor, i: usize| match e.marks()[i].shape {
            Shape::Blur(r) => r,
            _ => unreachable!(),
        };
        assert_eq!((rect(&e, 0).w, rect(&e, 1).w), (271, 321));
        e.pick(Some(Tool::Move));
        pull(&mut e, [701.0, 300.0], [201.0, 300.0]);
        assert_eq!(rect(&e, 1), Rect { x: 200, y: 200, w: 181, h: 221 }, "край перешёл на другую сторону");
    }

    #[test]
    fn colour_and_size_change_the_chosen_only_while_editing() {
        let mut e = with(Tool::Frame);
        pull(&mut e, [200.0, 200.0], [599.0, 399.0]);
        e.paint(2);
        e.resize(1.0);
        assert_eq!((e.marks()[0].paint, e.marks()[0].size), (0, 1.0), "это для следующей");
        e.pick(Some(Tool::Move));
        e.press(&at(300.0, 300.0));
        e.release(&at(300.0, 300.0));
        assert_eq!(e.pen, Pen::default(), "панель показывает выбранную");
        e.paint(3);
        for _ in 0..30 {
            e.resize(1.0);
        }
        assert_eq!((e.marks()[0].paint, e.marks()[0].size), (3, 3.0));
        e.undo();
        assert_eq!((e.marks()[0].paint, e.marks()[0].size), (3, 1.0), "вся прокрутка — один шаг");
        e.undo();
        assert_eq!(e.marks()[0].paint, 0);
    }

    #[test]
    fn mark_in_hand_leaves_the_shot_until_dropped() {
        let mut e = with(Tool::Frame);
        pull(&mut e, [200.0, 200.0], [599.0, 399.0]);
        e.pick(Some(Tool::Move));
        e.press(&at(300.0, 300.0));
        assert_eq!(e.baked(&at(300.0, 300.0)).len(), 1, "щелчок ничего не трогает");
        assert!(e.baked(&at(330.0, 300.0)).is_empty() && e.live(&at(330.0, 300.0)).is_some());
        e.release(&at(330.0, 300.0));
        assert_eq!(e.baked(&at(330.0, 300.0)), e.marks());
        assert!(e.delete() && e.marks().is_empty());
        assert!(e.undo() && e.marks().len() == 1, "удалённое возвращается");
    }

    #[test]
    fn caption_is_opened_again() {
        let mut e = with(Tool::Text);
        e.press(&at(100.0, 100.0));
        e.type_text("Ёж");
        e.finish_text();
        e.widths = vec![60.0];
        e.press(&at(130.0, 100.0));
        e.type_text("ик");
        assert!(e.baked(&at(130.0, 100.0)).is_empty());
        e.finish_text();
        assert_eq!(e.marks().len(), 1);
        assert!(matches!(&e.marks()[0].shape, Shape::Text([100.0, 100.0], t) if t == "Ёжик"));
        e.press(&at(130.0, 100.0));
        (0..9).for_each(|_| e.erase_letter());
        e.finish_text();
        assert!(e.marks().is_empty(), "стёртая подпись исчезает");
    }

    #[test]
    fn shift_makes_the_arrow_straight() {
        let end = |x, y| aim([100.0, 100.0], [x, y], true).map(f32::round);
        assert_eq!(end(300.0, 110.0), [300.0, 100.0]);
        assert_eq!(end(95.0, 400.0), [100.0, 400.0]);
        assert_eq!(end(190.0, 210.0), [200.0, 200.0]);
    }
}
