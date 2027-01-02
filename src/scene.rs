//! Сценарий оверлея: выбор области и анимация снимка.
use crate::capture::Rect;
use crate::gfx::{fade, Color, Face, Fill, Gfx, Look, ScreenPass, Xf};
use crate::editor::{between, edges_at, moved, At, Editor, Part, Pen, WHOLE};
use crate::marks::{Mark, Tool};
use crate::toolbar::{self, Button};
use crate::settings::Style;
use chrono::{Datelike, Local, Utc};
use winit::window::CursorIcon;

pub const WHITE: Color = [1.0, 1.0, 1.0, 1.0];
pub const INK: Color = [0.008, 0.024, 0.11, 1.0];
pub const NAVY: Color = [0.01, 0.07, 0.36, 1.0];
pub const AZURE: Color = [0.05, 0.60, 1.0, 1.0];
pub const CYAN: Color = [0.55, 0.94, 1.0, 1.0];
pub const RED: Color = [0.93, 0.07, 0.25, 1.0];

const OPEN: f32 = 0.42; // шторка при открытии
/// Между частями подсказки.
const BAR: &str = "   /   ";
const GRIP: f32 = OPEN + 0.15; // когда рамка берётся за окно: шторка прошла, вода видна
const WAVE: (f32, f32) = (0.17, 0.5); // когда волна сходит с окна во весь экран и за сколько
const SPARE: f32 = 0.7; // окно не больше такой доли монитора вода обтекает с самого начала
const CANCEL: f32 = 0.22;
pub const BURST: f32 = 0.13; // трещины -> осколки
const HOLD: f32 = 2.0; // когда начинать возврат
const LEAVE: f32 = 0.5; // длительность возврата
const RESULT_LIMIT: f32 = 15.0; // дольше сохранение не ждём
const CLICK_SLOP: f32 = 5.0;
const DATE: f32 = 0.66; // размер плашки с датой
const ASIDE: f32 = 0.3; // за сколько она уходит из-под курсора
const LOUPE: (i32, i32) = (10, 6); // пикселей в лупе в каждую сторону от среднего
const UNLOCK: f32 = 12.0; // на сколько повести мышь, чтобы отпустить окно, выбранное клавишей

pub fn clamp01(x: f32) -> f32 {
    x.clamp(0.0, 1.0)
}
/// Доля пути от `from` длиной `len`.
fn span(t: f32, from: f32, len: f32) -> f32 {
    clamp01((t - from) / len)
}
fn out_cubic(x: f32) -> f32 {
    1.0 - (1.0 - x).powi(3)
}
fn out_expo(x: f32) -> f32 {
    if x >= 1.0 { 1.0 } else { 1.0 - 2f32.powf(-10.0 * x) }
}
fn out_back(x: f32) -> f32 {
    let c = 1.35;
    1.0 + (c + 1.0) * (x - 1.0).powi(3) + c * (x - 1.0).powi(2)
}
fn in_out(x: f32) -> f32 {
    x * x * (3.0 - 2.0 * x)
}
fn mix(a: f32, b: f32, k: f32) -> f32 {
    a + (b - a) * k
}

struct Rng(u32);
impl Rng {
    fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        (self.0 >> 8) as f32 / (1u32 << 24) as f32
    }
    fn range(&mut self, a: f32, b: f32) -> f32 {
        mix(a, b, self.next())
    }
}

struct Shard {
    pts: Vec<[f32; 2]>,
    center: [f32; 2],
    velocity: [f32; 3],
    axis: [f32; 3],
    spin: f32,
    delay: f32,
}

/// Чем закончилось сохранение — готовые строки для плашки.
pub struct Status {
    pub ok: bool,
    pub title: String,
    pub detail: String,
}

struct Taken {
    at: f32,
    rect: Rect,
    stage: Rect, // монитор, на котором играет анимация
    shards: Vec<Shard>,
    status: Option<(f32, Status)>,
    skipped: Option<f32>,
}

enum Phase {
    Select,
    Cancel(f32),
    Taken(Taken),
}

/// Окно программы, которое рамка может обхватить.
#[derive(Clone, Debug, PartialEq)]
pub struct Pane {
    pub rect: Rect,
    pub name: String,
    /// Номер окна в списке и закрывают ли его другие.
    pub id: usize,
    pub covered: bool,
}

/// Рамку держат мышью: какие края (лево, верх, право, низ), какой она была и откуда потянули.
#[derive(Clone, Copy)]
struct Hold {
    edges: [bool; 4],
    was: Rect,
    from: [f32; 2],
}

/// Координаты — пиксели общего снимка, на котором могут быть несколько мониторов.
pub struct Overlay {
    screens: Vec<Rect>,
    now: f32,
    pub mouse: [f32; 2],
    drag: Option<[f32; 2]>,
    panes: Vec<Pane>, // сверху вниз
    /// Окно, выбранное клавишей, и где тогда был курсор.
    locked: Option<(usize, [f32; 2])>,
    /// Окно под курсором при открытии. Небольшое вода обтекает, по большому прокатывается волной.
    spared: Option<usize>,
    large: bool,
    /// Рамка на пути к окну: x0 y0 x1 y1.
    grip: Option<[f32; 4]>,
    /// Снято окно целиком: имя его программы.
    pub picked: Option<String>,
    /// Снятое окно частью закрыто: его номер в списке окон.
    pub covered: Option<usize>,
    /// Область прошлого снимка.
    last: Option<Rect>,
    hud: f32,
    /// Насколько плашка с датой ушла за край, для каждого монитора: 0 — на месте, 1 — не видна.
    aside: Vec<f32>,
    phase: Phase,
    hint: String,
    /// Отправить снимок на сайт. `None` — отправлять некому, и клавиши нет.
    site: Option<bool>,
    /// Вместо снимка записать GIF такой длины, в секундах.
    gif: Option<u64>,
    /// Пометки и всё, что с ними делают.
    pub editor: Editor,
    /// Кнопка панели, на которой нажали мышь.
    armed: Option<Button>,
    /// Насколько панель выехала: от 0 до 1.
    bar: f32,
    /// Зажат Shift: видна лупа, а выбранное не снимается сразу, а остаётся на подгонку.
    pub precise: bool,
    /// Рамка, которую подгоняют.
    frame: Option<Rect>,
    hold: Option<Hold>,
    pub style: Style,
}

impl Overlay {
    pub fn new(screens: Vec<Rect>, mouse: [f32; 2], hint: String, style: Style) -> Self {
        assert!(!screens.is_empty());
        Overlay {
            aside: vec![0.0; screens.len()],
            screens,
            now: 0.0,
            mouse,
            drag: None,
            panes: Vec::new(),
            locked: None,
            spared: None,
            large: false,
            grip: None,
            picked: None,
            covered: None,
            last: None,
            hud: 1.0,
            phase: Phase::Select,
            hint,
            site: None,
            gif: None,
            editor: Editor::default(),
            armed: None,
            bar: 0.0,
            precise: false,
            frame: None,
            hold: None,
            style,
        }
    }

    pub fn set_hint(&mut self, hint: String) {
        self.hint = hint;
    }

    pub fn attach(&mut self, panes: Vec<Pane>) {
        self.panes = panes;
        self.spared = self.aim();
        self.large = self.spared.is_some_and(|i| {
            let r = self.panes[i].rect;
            let m = self.screens[self.home(r).0];
            r.w as f32 * r.h as f32 > SPARE * m.w as f32 * m.h as f32
        });
    }

    /// Перепрыгнуть на следующее (`1`) или предыдущее (`-1`) окно.
    pub fn jump(&mut self, step: isize) {
        let n = self.panes.len() as isize;
        if n == 0 || self.drag.is_some() || self.editor.tool.is_some() || self.frame.is_some() || !matches!(self.phase, Phase::Select) {
            return;
        }
        let from = self.aim().map_or(if step > 0 { -1 } else { n }, |i| i as isize);
        self.locked = Some(((from + step).rem_euclid(n) as usize, self.mouse));
    }

    /// Окно, выбранное клавишей. Стоит повести мышь — снова решает она.
    fn held(&self) -> Option<usize> {
        self.locked.filter(|(_, at)| near(self.mouse, *at, UNLOCK)).map(|(i, _)| i)
    }

    /// Окно, которое обхватит рамка: выбранное клавишей или верхнее под курсором.
    fn aim(&self) -> Option<usize> {
        self.held().or_else(|| self.panes.iter().position(|p| p.rect.has(self.mouse)))
    }

    /// Окно, которое рамка обхватывает сейчас. Пока экран открывается, это только
    /// то, с которого начали, даже если мышь уже ушла: иначе его залило бы рывком.
    fn gripped(&self) -> Option<usize> {
        if self.now > self.settled() { self.aim() } else { self.spared }
    }

    /// Когда открытие закончилось и рамка ходит за курсором.
    fn settled(&self) -> f32 {
        if self.large { WAVE.0 + WAVE.1 } else { GRIP }
    }

    /// Начало выделения, если мышь уже потянули, а не просто нажали.
    fn pulling(&self) -> Option<[f32; 2]> {
        self.drag.filter(|from| !near(self.mouse, *from, CLICK_SLOP))
    }

    /// Выбирает инструмент; та же клавиша ещё раз возвращает к выбору области.
    pub fn pick_tool(&mut self, tool: Tool) {
        if self.selecting() && self.drag.is_none() && self.hold.is_none() {
            self.gif = None; // пометки — для снимка
            self.editor.pick(Some(tool).filter(|_| self.editor.tool != Some(tool)));
        }
    }

    /// Клавиатура занята подписью.
    pub fn is_typing(&self) -> bool {
        self.editor.is_typing()
    }

    fn at(&self) -> At {
        // Масштаб пометки — по монитору, на котором её начали.
        let unit = self.unit(self.editor.origin().unwrap_or(self.mouse));
        At { mouse: self.mouse, unit, full: self.full(), straight: self.precise }
    }

    /// Пометки, которые сейчас должны быть в снимке.
    pub fn baked(&self) -> Vec<Mark> {
        self.editor.baked(&self.at())
    }

    /// Продолжить тем же цветом и толщиной, что и в прошлый раз.
    pub fn set_pen(&mut self, pen: Pen) {
        self.editor.pen = pen;
    }

    /// Панель пометок видна и нажимается. С Shift она уступает место точному выбору.
    fn has_bar(&self) -> bool {
        self.selecting() && self.now > OPEN && self.drag.is_none() && self.hold.is_none()
            && !self.editor.is_dragging() && !(self.precise && self.editor.tool.is_none())
    }

    /// Кнопка панели под курсором.
    fn button(&self) -> Option<Button> {
        let m = self.screen();
        let spots = toolbar::layout(m.w as f32, m.h as f32, self.editor.tool.is_some());
        toolbar::hit(&spots, [self.mouse[0] - m.x as f32, self.mouse[1] - m.y as f32]).filter(|_| self.has_bar())
    }

    fn push(&mut self, b: Button) -> Option<Rect> {
        match b {
            Button::Area => {
                self.gif = None;
                self.editor.pick(None);
            }
            Button::Gif => self.toggle_gif(),
            Button::Tool(t) => self.pick_tool(t),
            Button::Paint(i) => self.editor.paint(i),
            Button::Thinner => self.editor.resize(-1.0),
            Button::Thicker => self.editor.resize(1.0),
            Button::Undo => _ = self.editor.undo(),
            Button::Delete => _ = self.editor.delete(),
            Button::Take => return self.take_screen(),
        }
        None
    }

    /// Область ещё выбирают: пометки можно ставить и убирать.
    pub fn selecting(&self) -> bool {
        matches!(self.phase, Phase::Select)
    }

    /// Звонкость стекла: чем мельче осколки, тем выше.
    pub fn pitch(&self) -> f32 {
        (self.style.spokes / 15.0).powf(0.4)
    }

    /// Оверлей закрывается без показа итога.
    pub fn leaving(&self) -> bool {
        matches!(self.phase, Phase::Cancel(_))
    }

    fn unit(&self, at: [f32; 2]) -> f32 {
        let m = self.screens.iter().find(|m| m.has(at)).copied().unwrap_or_else(|| self.screen());
        m.h as f32 / 1080.0
    }

    /// Рамка на подгонке, с учётом того, куда её уже утянули.
    fn framed(&self) -> Option<Rect> {
        Some(match self.hold {
            Some(h) => moved(h.was, h.edges, [0, 1].map(|i| (self.mouse[i] - h.from[i]).round() as i64), self.full()),
            None => self.frame?,
        })
    }

    /// Какие края рамки под курсором; внутри неё — все сразу.
    fn edges(&self) -> Option<[bool; 4]> {
        edges_at(self.frame?, self.mouse, self.unit(self.mouse))
    }

    /// Стрелки: двигают рамку, а с `size` — её правый нижний угол. `false` — рамки нет.
    pub fn nudge(&mut self, by: [i64; 2], size: bool) -> bool {
        let Some(r) = self.frame.filter(|_| self.editor.tool.is_none() && self.hold.is_none() && self.drag.is_none()) else {
            return false;
        };
        self.frame = Some(moved(r, if size { [false, false, true, true] } else { WHOLE }, by, self.full()));
        true
    }

    pub fn cursor(&self) -> CursorIcon {
        if self.button().is_some() {
            return CursorIcon::Pointer;
        }
        let edges = match self.editor.tool {
            None => self.hold.map(|h| h.edges).or_else(|| self.edges()),
            Some(tool) => match self.editor.grab(&self.at()).map(|(_, part)| part) {
                Some(Part::Edges(e)) => Some(e),
                Some(_) => Some(WHOLE),
                None if tool == Tool::Move => return CursorIcon::Default,
                None => None,
            },
        };
        match edges {
            None => CursorIcon::Crosshair,
            Some(WHOLE) => CursorIcon::Move,
            Some([true, true, ..] | [_, _, true, true]) => CursorIcon::NwseResize,
            Some([true, _, _, true] | [_, true, true, _]) => CursorIcon::NeswResize,
            Some([true, ..] | [_, _, true, _]) => CursorIcon::EwResize,
            Some(_) => CursorIcon::NsResize,
        }
    }

    fn take_pane(&mut self, i: usize) -> Rect {
        let pane = self.panes[i].clone();
        self.picked = Some(pane.name);
        self.covered = pane.covered.then_some(pane.id);
        self.take(pane.rect)
    }

    /// Разрешает отправку на сайт. Каждый раз выключена: случайно снимок не уйдёт.
    pub fn allow_site(&mut self) {
        self.site = Some(false);
    }

    /// Включает и выключает отправку, пока снимок не сделан.
    pub fn toggle_site(&mut self) {
        if let (Phase::Select, Some(on)) = (&self.phase, &mut self.site) {
            *on = !*on;
            self.gif = None; // сайт принимает только снимки
        }
    }

    /// По кругу: запись на 5 секунд, на 10, снова снимок.
    pub fn toggle_gif(&mut self) {
        if !self.selecting() || self.editor.is_dragging() {
            return;
        }
        self.gif = match self.gif {
            None => Some(5),
            Some(5) => Some(10),
            Some(_) => None,
        };
        if self.gif.is_some() {
            self.editor.pick(None);
            self.site = self.site.map(|_| false);
        }
    }

    pub fn gif(&self) -> Option<u64> {
        self.gif
    }

    pub fn to_site(&self) -> bool {
        self.site == Some(true)
    }

    pub fn press(&mut self) {
        self.armed = self.button();
        match self.phase {
            Phase::Select if self.armed.is_some() => {}
            Phase::Select if self.editor.tool.is_some() => self.editor.press(&self.at()),
            Phase::Select => match (self.frame, self.edges()) {
                (Some(was), Some(edges)) => {
                    self.hold = Some(Hold { edges, was, from: self.mouse });
                }
                _ => self.drag = Some(self.mouse),
            },
            _ => self.skip(),
        }
    }

    /// Возвращает область, если снимок сделан.
    pub fn release(&mut self) -> Option<Rect> {
        if let Some(b) = self.armed.take() {
            // Передумали — увели мышь с кнопки.
            return if self.button() == Some(b) { self.push(b) } else { None };
        }
        if self.editor.tool.is_some() {
            self.editor.release(&self.at());
            return None;
        }
        if let Some(h) = self.hold {
            self.frame = self.framed();
            self.hold = None;
            // Щелчок внутри рамки снимает, движение — только двигает.
            return if h.edges == WHOLE && near(self.mouse, h.from, 2.0) { self.take_screen() } else { None };
        }
        let pulled = self.pulling();
        self.drag.take()?;
        if self.frame.is_some() && pulled.is_none() {
            return None; // щелчок мимо рамки её не сбивает
        }
        self.frame = None;
        if self.precise {
            self.frame = Some(match (pulled, self.aim()) {
                (Some(from), _) => self.selection(from),
                (None, Some(i)) => self.panes[i].rect,
                (None, None) => self.screen(),
            });
            self.locked = None;
            return None;
        }
        Some(match (pulled, self.aim()) {
            (Some(from), _) => self.take(self.selection(from)),
            (None, Some(i)) => self.take_pane(i),
            (None, None) => self.take(self.screen()),
        })
    }

    /// Снять монитор под курсором, а если есть рамка или окно, выбранное клавишей, — их.
    pub fn take_screen(&mut self) -> Option<Rect> {
        if let (Phase::Select, Some(r)) = (&self.phase, self.framed()) {
            return Some(self.take(r));
        }
        if let (Phase::Select, Some(i)) = (&self.phase, self.held()) {
            self.drag = None;
            return Some(self.take_pane(i));
        }
        self.take_whole(self.screen())
    }

    /// Запоминает прошлую область. `false` — на нынешние мониторы она не помещается.
    pub fn remember(&mut self, r: Rect) -> bool {
        let all = self.full();
        let fits = r.x >= all.x && r.y >= all.y && r.x + r.w <= all.x + all.w && r.y + r.h <= all.y + all.h;
        self.last = Some(r).filter(|_| fits);
        fits
    }

    /// Снять прошлую область ещё раз, а с Shift — поставить там рамку.
    pub fn repeat(&mut self) -> Option<Rect> {
        let r = self.last.filter(|_| self.selecting() && self.editor.tool.is_none() && self.hold.is_none())?;
        self.drag = None;
        if self.precise {
            self.frame = Some(r);
            return None;
        }
        Some(self.take(r))
    }

    /// Весь монитор или все сразу: повторять такое незачем, для них есть свои клавиши.
    pub fn is_whole(&self, r: Rect) -> bool {
        r == self.full() || self.screens.contains(&r)
    }

    /// Снять все мониторы сразу.
    pub fn take_all(&mut self) -> Option<Rect> {
        self.take_whole(self.full())
    }

    fn take_whole(&mut self, rect: Rect) -> Option<Rect> {
        matches!(self.phase, Phase::Select).then(|| {
            self.drag = None;
            self.take(rect)
        })
    }

    /// Единственный монитор, который ещё занят анимацией; остальные уже свободны.
    pub fn only(&self) -> Option<Rect> {
        match &self.phase {
            Phase::Taken(t) if self.screens.len() > 1 && self.now - t.at >= CANCEL => Some(t.stage),
            _ => None,
        }
    }

    /// Esc или правая кнопка: шаг назад от пометки, отмена выбора либо пропуск анимации.
    /// `false` — оверлей остаётся: бросили только подпись, линию или выбранную пометку.
    pub fn dismiss(&mut self) -> bool {
        if !matches!(self.phase, Phase::Select) {
            self.skip();
            return true;
        }
        self.armed = None;
        if self.editor.back() {
            return false;
        }
        if self.hold.take().is_some() || self.frame.take().is_some() {
            self.drag = None;
            return false;
        }
        self.cancel();
        true
    }

    /// Закрывает выбор сразу, на каком бы шаге он ни был.
    pub fn cancel(&mut self) {
        if !matches!(self.phase, Phase::Select) {
            return self.skip();
        }
        while self.editor.back() {}
        self.drag = None;
        (self.frame, self.hold) = (None, None);
        self.phase = Phase::Cancel(self.now);
    }

    /// `false` — показать итог негде: анимация выключена или уже закончилась.
    pub fn set_status(&mut self, status: Status) -> bool {
        let Phase::Taken(t) = &mut self.phase else { return false };
        t.status = Some((self.now - t.at, status));
        true
    }

    fn skip(&mut self) {
        if let Phase::Taken(t) = &mut self.phase {
            t.skipped.get_or_insert(self.now - t.at);
        }
    }

    fn full(&self) -> Rect {
        let s = &self.screens;
        let low = |f: fn(&Rect) -> u32| s.iter().map(f).min().unwrap_or(0);
        let high = |f: fn(&Rect) -> u32| s.iter().map(f).max().unwrap_or(0);
        let (x, y) = (low(|r| r.x), low(|r| r.y));
        Rect { x, y, w: high(|r| r.x + r.w) - x, h: high(|r| r.y + r.h) - y }
    }

    /// Монитор под курсором, а если курсор мимо всех — ближайший.
    pub fn screen(&self) -> Rect {
        let far = |r: &Rect| {
            let gap = |v: f32, from: u32, len: u32| {
                (from as f32 - v).max(v - (from + len) as f32 + 1.0).max(0.0)
            };
            gap(self.mouse[0], r.x, r.w).hypot(gap(self.mouse[1], r.y, r.h))
        };
        *self.screens.iter().min_by(|a, b| far(a).total_cmp(&far(b))).expect("мониторы есть всегда")
    }

    /// Где показать итог: на соседнем мониторе, чтобы не закрывать снятый, или здесь же.
    fn stage(&self, rect: Rect) -> Rect {
        let (main, one) = self.home(rect);
        let s = &self.screens;
        s[if self.style.elsewhere && one { (main + 1) % s.len() } else { main }]
    }

    /// Номер монитора, где большая часть области, и вся ли она на нём.
    fn home(&self, rect: Rect) -> (usize, bool) {
        let shared = |r: &Rect| {
            let len = |a: u32, n: u32, b: u32, m: u32| (a + n).min(b + m).saturating_sub(a.max(b)) as u64;
            len(r.x, r.w, rect.x, rect.w) * len(r.y, r.h, rect.y, rect.h)
        };
        let s = &self.screens;
        let main = (0..s.len()).rev().max_by_key(|i| shared(&s[*i])).unwrap_or(0);
        (main, s.iter().filter(|r| shared(r) > 0).count() == 1)
    }

    /// Плашка с датой уступает место курсору и возвращается, когда он ушёл.
    fn dodge(&mut self, dt: f32) {
        for (m, k) in self.screens.iter().zip(&mut self.aside) {
            // Место считается неподвижным: иначе уехавшая плашка тут же возвращалась бы.
            let u = m.h as f32 / 1080.0 * DATE;
            let (w, h) = ((520.0 * u) as u32, (180.0 * u) as u32);
            let over = Rect { x: m.x + m.w.saturating_sub(w), y: m.y, w, h }.has(self.mouse);
            *k = clamp01(*k + if over { dt } else { -dt } / ASIDE);
        }
    }

    /// Рамка догоняет окно, а на первом раскрывается от курсора: внутри неё воды нет,
    /// и развёрнутое окно иначе смыло бы её со всего экрана разом.
    fn chase(&mut self, dt: f32) {
        self.locked = self.locked.filter(|_| self.held().is_some()); // вернувшаяся мышь выбор не вернёт
        let free = matches!(self.phase, Phase::Select) && self.pulling().is_none() && self.editor.tool.is_none()
            && self.frame.is_none();
        let goal = self.gripped().filter(|_| free).map(|i| {
            let r = self.panes[i].rect;
            [r.x as f32, r.y as f32, (r.x + r.w) as f32, (r.y + r.h) as f32]
        });
        self.grip = goal.map(|to| {
            let [x, y] = [0, 1].map(|i| self.mouse[i].clamp(to[i], to[i + 2]));
            let from = self.grip.unwrap_or(if self.now > GRIP { [x, y, x, y] } else { to });
            let k = 1.0 - (-dt * 16.0).exp();
            // Последний пиксель — сразу, чтобы рамка встала ровно по краю.
            std::array::from_fn(|i| if (to[i] - from[i]).abs() < 1.0 { to[i] } else { mix(from[i], to[i], k) })
        });
    }

    fn selection(&self, from: [f32; 2]) -> Rect {
        between(from, self.mouse, self.full())
    }

    fn take(&mut self, rect: Rect) -> Rect {
        self.editor.close();
        (self.frame, self.hold) = (None, None);
        // Записи нужен живой экран: осколки его закрыли бы.
        if !self.style.animation || self.gif.is_some() {
            self.phase = Phase::Cancel(self.now);
            return rect;
        }
        let stage = self.stage(rect);
        self.phase = Phase::Taken(Taken {
            at: self.now,
            rect,
            stage,
            shards: shatter(impact(rect, stage), stage.w as f32, stage.h as f32, self.style.spokes.round() as usize),
            status: None,
            skipped: None,
        });
        rect
    }

    /// Рисует кадр. `area` — место монитора в окне, в пикселях от нижнего левого угла.
    /// `false` — оверлей пора закрыть.
    pub fn frame(&mut self, g: &mut Gfx, dt: f32, area: impl Fn(Rect) -> [i32; 4]) -> bool {
        let dt = dt * self.style.speed;
        self.now += dt;
        g.look = self.style.look();
        self.chase(dt);
        let target = if self.pulling().is_some() || self.hold.is_some() || self.editor.is_dragging() || self.is_typing() { 0.0 } else { 1.0 };
        self.hud += (target - self.hud) * (1.0 - (-dt * 16.0).exp());
        self.bar = clamp01(self.bar + if self.has_bar() { dt } else { -dt } / 0.22);
        self.editor.widths = self.editor.marks().iter().map(|m| m.text_width(g)).collect();
        self.dodge(dt);
        let mut alive = true;
        for m in &self.screens {
            g.view(area(*m), [m.w as f32, m.h as f32], [m.x as f32, m.y as f32]);
            match &self.phase {
                Phase::Select => self.draw_select(g, m, out_cubic(clamp01(self.now / OPEN)), self.hud),
                Phase::Cancel(at) => {
                    let k = clamp01((self.now - at) / CANCEL);
                    self.draw_select(g, m, 1.0 - in_out(k), 0.0);
                    alive = k < 1.0;
                }
                Phase::Taken(t) if t.stage == *m => alive = self.draw_taken(g, t),
                // Остальные мониторы сразу возвращаются к работе.
                Phase::Taken(t) => {
                    self.draw_select(g, m, 1.0 - in_out(clamp01((self.now - t.at) / CANCEL)), 0.0)
                }
            }
            g.flush();
        }
        alive
    }

    fn draw_select(&self, g: &mut Gfx, m: &Rect, wipe: f32, hud: f32) {
        let (w, h) = (m.w as f32, m.h as f32);
        let mouse = [self.mouse[0] - m.x as f32, self.mouse[1] - m.y as f32];
        let u = h / 1080.0;
        let pulled = self.pulling().map(|from| self.selection(from));
        let framed = self.framed().filter(|_| self.editor.tool.is_none() && pulled.is_none());
        let rect = pulled.or(framed);
        let grip = self.grip.map(|[x0, y0, x1, y1]| {
            let (x, y) = (m.x as f32, m.y as f32);
            [x0 - x, y0 - y, x1 - x, y1 - y]
        });
        // Пометки рисуют на снимке, каким он и будет, без воды.
        let canvas = self.editor.tool.map(|_| [0.0, 0.0, w, h]);
        let sel = canvas.or(rect.map(|r| local(r, *m))).or(grip).unwrap_or([0.0; 4]);
        // Своё выделение и пометки волна не трогает: на них уже смотрят.
        let waved = self.large && rect.is_none() && canvas.is_none();
        let clear = if waved { in_out(span(self.now, WAVE.0, WAVE.1)) } else { 1.0 };
        g.screen_pass(ScreenPass { mode: 0, time: self.now, wipe, clear, sel, ripple: [0.0; 3] });
        // Надписи — под рамкой: подпись окна должна читаться всегда.
        if hud > 0.01 {
            let i = self.screens.iter().position(|s| s == m).unwrap_or(0);
            self.draw_hud(g, w, h, hud, self.aside[i]);
        }
        if self.editor.tool.is_some() {
            g.flush();
            let look = std::mem::replace(&mut g.look, Look::PLAIN);
            let from = [m.x as f32, m.y as f32];
            if let Some(mark) = self.editor.live(&self.at()) {
                mark.preview(g, from, self.is_typing() && (self.now * 2.0).fract() < 0.6);
            }
            if let Some((i, mark)) = self.editor.handles() {
                for [x, y] in mark.handles(self.editor.widths.get(i).copied().unwrap_or(0.0)) {
                    handle(g, [x - from[0], y - from[1]], u);
                }
            }
            g.flush();
            g.look = look;
        }

        if rect.is_some() {
            let [x0, y0, x1, y1] = sel;
            let b = (2.0 * u).round().max(1.0);
            // Рамка снаружи области, чтобы не закрывать пиксели снимка.
            g.rect(x0 - b, y0 - b, x1 + b, y0, WHITE);
            g.rect(x0 - b, y1, x1 + b, y1 + b, WHITE);
            g.rect(x0 - b, y0, x0, y1, WHITE);
            g.rect(x1, y0, x1 + b, y1, WHITE);
            // Лазурные уголки.
            let (o, l, t) = (9.0 * u, 34.0 * u, 6.0 * u);
            for (x, y, sx, sy) in [(x0 - o, y0 - o, 1.0, 1.0), (x1 + o, y1 + o, -1.0, -1.0)] {
                g.solid([[x, y], [x + l * sx * 1.5, y], [x + (l * 1.5 - t) * sx, y + t * sy], [x, y + t * sy]], AZURE);
                g.solid([[x, y], [x + t * sx, y], [x + t * sx, y + (l - t) * sy], [x, y + l * sy]], AZURE);
            }
        }
        if framed.is_some() {
            // За эти точки рамку тянут.
            let [x0, y0, x1, y1] = sel;
            let (cx, cy) = ((x0 + x1) * 0.5, (y0 + y1) * 0.5);
            for p in [[x0, y0], [cx, y0], [x1, y0], [x0, cy], [x1, cy], [x0, y1], [cx, y1], [x1, y1]] {
                handle(g, p, u);
            }
        }
        let pane = self.gripped().filter(|_| rect.is_none() && grip.is_some()).map(|i| &self.panes[i]);
        // Вокруг окна, которое обтекает вода, рамка слетается вслед за шторкой.
        // А изнутри большого — расходится к краям, когда волна уже сходит.
        let catch = match self.spared {
            None => 1.0,
            Some(_) if self.large => span(self.now, WAVE.0 + 0.2, 0.42),
            Some(_) => span(self.now, 0.16, 0.36),
        };
        if let Some(p) = pane {
            let whole = self.home(p.rect) == (self.screens.iter().position(|s| s == m).unwrap_or(0), true);
            draw_grip(g, sel, whole.then_some([w, h]), self.now, u, catch, self.large);
        }
        // Подпись — на одном мониторе: где курсор или где само окно.
        let label = match (rect, pane) {
            (Some(r), _) => Some((if framed.is_some() { self.screens[self.home(r).0] } else { self.screen() }, format!("{} × {}", r.w, r.h))),
            (_, Some(p)) => {
                let size = format!("{}   {} × {}", p.name.to_uppercase(), p.rect.w, p.rect.h);
                Some((self.screens[self.home(p.rect).0], size))
            }
            _ => None,
        };
        if let Some((_, label)) = label.filter(|(at, _)| at == m) {
            let [_, y0, x1, y1] = sel;
            let label = match self.gif {
                Some(seconds) => format!("{label}   GIF {seconds} С"),
                None => label + if self.to_site() { "   НА САЙТ" } else { "" },
            };
            let px = 34.0 * u;
            let (lw, lh) = (g.text_width(Face::Black, px, &label) + 44.0 * u, 46.0 * u);
            let lx = (x1 - lw).clamp(8.0 * u, w - lw - 20.0 * u);
            let mut ly = y1 + 18.0 * u;
            if ly + lh > h - 8.0 * u {
                ly = if y0 - lh - 18.0 * u > 0.0 { y0 - lh - 18.0 * u } else { y1 - lh - 18.0 * u };
            }
            let ly = ly.clamp(8.0 * u, h - lh - 14.0 * u);
            let id = Xf::new(0.0, 0.0, 0.0, 1.0);
            let a = if pane.is_some() { clamp01(catch * 2.0 - 1.0) } else { 1.0 };
            let lx = lx - (1.0 - out_cubic(a)) * 60.0 * u;
            g.slab(id, lx + 7.0 * u, ly + 7.0 * u, lw, lh, 12.0 * u, fade(INK, a));
            g.slab(id, lx, ly, lw, lh, 12.0 * u, fade(WHITE, a));
            g.text(id, lx + 26.0 * u, ly + 35.0 * u, Face::Black, px, &label, fade(NAVY, a));
        }
        if rect.is_none() && hud > 0.01 {
            let k = out_cubic(span(self.now, 0.12, 0.3)) * hud;
            let [x, y] = [mouse[0].floor() + 0.5, mouse[1].floor() + 0.5];
            g.line([0.0, y], [w, y], 1.0, fade(CYAN, 0.45 * k));
            g.line([x, 0.0], [x, h], 1.0, fade(CYAN, 0.45 * k));
        }
        if self.screen() == *m {
            if self.bar > 0.0 && self.selecting() {
                toolbar::draw(g, [w, h], &self.editor, self.gif.is_some(), mouse, out_cubic(self.bar));
            }
            self.draw_loupe(g, m);
        }
    }

    /// Точка, которую увеличивает лупа, и с какой стороны от курсора лупе место.
    fn focus(&self) -> Option<([f32; 2], [bool; 2])> {
        if !self.selecting() || self.editor.tool.is_some() {
            return None;
        }
        if let (Some(h), Some(r)) = (self.hold, self.framed()) {
            let [left, top, right, bottom] = h.edges;
            let pick = |near: bool, far: bool, at: u32, len: u32, mouse: f32| match (near, far) {
                (true, _) => at as f32,
                (_, true) => (at + len) as f32 - 1.0,
                _ => mouse,
            };
            let at = [pick(left, right, r.x, r.w, self.mouse[0]), pick(top, bottom, r.y, r.h, self.mouse[1])];
            return (h.edges != WHOLE).then_some((at, [!left, !top]));
        }
        match self.pulling() {
            Some(from) => Some((self.mouse, [self.mouse[0] >= from[0], self.mouse[1] >= from[1]])),
            None => (self.precise && self.frame.is_none()).then_some((self.mouse, [true, true])),
        }
    }

    /// Лупа рядом с курсором: пиксели снимка крупно, средний обведён.
    fn draw_loupe(&self, g: &mut Gfx, m: &Rect) {
        let Some((at, side)) = self.focus() else { return };
        let u = m.h as f32 / 1080.0;
        let cell = (9.0 * u).round().max(4.0);
        let half = [LOUPE.0 as f32 + 0.5, LOUPE.1 as f32 + 0.5].map(|n| n * cell);
        let gap = 30.0 * u;
        // Снаружи области, а если там край монитора — с другой стороны.
        let place = |mouse: f32, half: f32, room: f32, after: bool| {
            let (low, high) = (mouse - gap - half * 2.0, mouse + gap);
            let fits = [low >= 0.0, high + half * 2.0 <= room];
            if (after && fits[1]) || !fits[0] { high } else { low }.round()
        };
        let x0 = place(self.mouse[0] - m.x as f32, half[0], m.w as f32, side[0]);
        let y0 = place(self.mouse[1] - m.y as f32, half[1], m.h as f32, side[1]);
        let (x1, y1) = (x0 + half[0] * 2.0, y0 + half[1] * 2.0);
        let (b, s) = ((3.0 * u).round().max(2.0), 7.0 * u);
        g.rect(x0 - b + s, y0 - b + s, x1 + b + s, y1 + b + s, AZURE);
        g.rect(x0 - b, y0 - b, x1 + b, y1 + b, WHITE);
        g.rect(x0, y0, x1, y1, INK);
        for j in -LOUPE.1..=LOUPE.1 {
            for i in -LOUPE.0..=LOUPE.0 {
                let p = [at[0].floor() + i as f32 + 0.5, at[1].floor() + j as f32 + 0.5];
                if !self.screens.iter().any(|r| r.has(p)) {
                    continue;
                }
                // Все углы берут цвет из середины пикселя: клетка выходит ровной.
                let uv = g.shot_uv([p[0] - m.x as f32, p[1] - m.y as f32]);
                let (x, y) = (x0 + (i + LOUPE.0) as f32 * cell, y0 + (j + LOUPE.1) as f32 * cell);
                g.quad([[x, y], [x + cell, y], [x + cell, y + cell], [x, y + cell]], [uv; 4], WHITE, Fill::Shot);
            }
        }
        let (cx, cy, t) = (x0 + LOUPE.0 as f32 * cell, y0 + LOUPE.1 as f32 * cell, (2.0 * u).round().max(1.0));
        for (t, c) in [(t * 2.0, WHITE), (t, NAVY)] {
            let (x0, y0, x1, y1) = (cx - t, cy - t, cx + cell + t, cy + cell + t);
            g.rect(x0, y0, x1, cy, c);
            g.rect(x0, cy + cell, x1, y1, c);
            g.rect(x0, cy, cx, cy + cell, c);
            g.rect(cx + cell, cy, x1, cy + cell, c);
        }
    }

    /// Подсказку можно убрать, но об отправке на сайт человек должен знать всегда.
    fn shows_hint(&self) -> bool {
        self.style.hint || self.to_site() || self.gif.is_some()
    }

    /// Подсказка слева снизу.
    fn draw_hint(&self, g: &mut Gfx, w: f32, h: f32, hud: f32) {
        let u = h / 1080.0;
        let k = out_back(span(self.now, 0.16, 0.38)) * hud;
        let a = clamp01(k * 1.2);
        let title = match self.editor.tool {
            Some(tool) => tool.title(),
            None if self.frame.is_some() => "ПОДГОНКА",
            None if self.gif.is_some() => "ЗАПИСЬ GIF",
            None if self.to_site() => "СНИМОК НА САЙТ",
            None => "ВЫДЕЛИ ОБЛАСТЬ",
        };
        let site = if self.to_site() { "   /   СНИМОК УЙДЕТ НА САЙТ" } else { "" };
        let hint = match self.site {
            _ if self.editor.tool.is_some() => {
                let how = match self.editor.tool {
                    Some(Tool::Text) => "ЩЕЛКНИ И ПИШИ   /   ENTER — ГОТОВО",
                    Some(Tool::Move) => "ТЯНИ ПОМЕТКУ ИЛИ ЕЁ КРАЙ   /   DELETE — УДАЛИТЬ",
                    _ => "ТЯНИ МЫШЬЮ",
                };
                format!("{how}   /   КОЛЕСО — ТОЛЩИНА   /   CTRL + Z — ОТМЕНИТЬ   /   ESC — К ВЫБОРУ ОБЛАСТИ{site}")
            }
            _ if self.frame.is_some() => {
                format!("ТЯНИ ЗА КРАЙ   /   СТРЕЛКИ — СДВИНУТЬ   /   SHIFT + СТРЕЛКИ — РАЗМЕР   /   ENTER — СНЯТЬ   /   ESC — ЗАНОВО{site}")
            }
            _ if self.gif.is_some() => {
                let seconds = self.gif.unwrap_or_default();
                let marks = if self.editor.marks().is_empty() { "" } else { "   /   ПОМЕТКИ В ЗАПИСЬ НЕ ПОПАДУТ" };
                let next = if seconds == 5 { "10 СЕКУНД" } else { "СНИМОК" };
                format!("ВЫДЕЛИ, ЧТО ЗАПИСАТЬ: {seconds} СЕКУНД   /   G — {next}   /   ESC — ОТМЕНА{marks}")
            }
            None => self.hint.clone(),
            Some(on) => format!("{}   /   S — {}", self.hint, if on { "НЕ НА САЙТ" } else { "НА САЙТ" }),
        };
        // Длинная подсказка — в две строки, иначе её не прочесть.
        let parts: Vec<&str> = hint.split(BAR).collect();
        let lines = if g.text_width(Face::Semi, 27.0, &hint) > 1000.0 {
            let (a, b) = parts.split_at(parts.len().div_ceil(2));
            vec![a.join(BAR), b.join(BAR)]
        } else {
            vec![hint]
        };
        let lift = (lines.len() - 1) as f32 * 46.0;
        let low = Xf::new(mix(-900.0, 0.0, k) * u, h - 40.0 * u, -7.0, u);
        let xf = Xf::new(mix(-900.0, 0.0, k) * u, h - (40.0 + lift) * u, -7.0, u);
        let long = g.text_width(Face::Black, 100.0, title) + 190.0;
        g.slab(xf, -80.0, -150.0, long + 22.0, 116.0, 34.0, fade(AZURE, a));
        g.slab(xf, -80.0, -162.0, long, 116.0, 34.0, fade(INK, a));
        g.text(xf, 64.0, -69.0, Face::Black, 100.0, title, fade(WHITE, a));
        for (line, xf) in lines.iter().rev().zip([low, xf]) {
            // На узком мониторе подсказка мельче, но целиком.
            let px = 27.0 * ((w / u - 130.0) / g.text_width(Face::Semi, 27.0, line)).min(1.0);
            let tw = g.text_width(Face::Semi, px, line);
            g.slab(xf, -80.0, -38.0, tw + 180.0, 42.0, 12.0, fade(WHITE, a));
            g.text(xf, 66.0, -17.0 + px / 3.0, Face::Semi, px, line, fade(NAVY, a));
        }
    }

    fn draw_hud(&self, g: &mut Gfx, w: f32, h: f32, hud: f32, aside: f32) {
        let u = h / 1080.0;
        if self.shows_hint() {
            self.draw_hint(g, w, h, hud);
        }

        // Дата и настоящая фаза луны справа сверху.
        let k = out_back(span(self.now, 0.22, 0.38)) * hud * (1.0 - in_out(aside));
        let u = u * DATE;
        let a = clamp01(k * 1.2);
        let today = Local::now();
        let day = today.day().to_string();
        const MONTHS: [&str; 12] = [
            "ЯНВАРЯ", "ФЕВРАЛЯ", "МАРТА", "АПРЕЛЯ", "МАЯ", "ИЮНЯ", "ИЮЛЯ", "АВГУСТА", "СЕНТЯБРЯ",
            "ОКТЯБРЯ", "НОЯБРЯ", "ДЕКАБРЯ",
        ];
        const DAYS: [&str; 7] =
            ["ПОНЕДЕЛЬНИК", "ВТОРНИК", "СРЕДА", "ЧЕТВЕРГ", "ПЯТНИЦА", "СУББОТА", "ВОСКРЕСЕНЬЕ"];
        let month = MONTHS[today.month0() as usize];
        let weekday = DAYS[today.weekday().num_days_from_monday() as usize];
        let phase = moon_phase(Utc::now().timestamp());
        let days = ((0.5 - phase).rem_euclid(1.0) * SYNODIC).round() as i32;
        let moon_line = match days {
            0 | 29 | 30 => "ПОЛНОЛУНИЕ".to_string(),
            n => format!("ДО ПОЛНОЛУНИЯ: {n}"),
        };

        let xf = Xf::new(w + mix(520.0, 0.0, k) * u, 0.0, 0.0, u);
        g.slab(xf, -500.0, 0.0, 600.0, 168.0, 70.0, fade(INK, a * 0.94));
        g.slab(xf, -512.0, 0.0, 9.0, 168.0, 70.0, fade(CYAN, a));
        let dw = g.text_width(Face::Black, 132.0, &day);
        g.text(xf, -322.0 - dw, 128.0, Face::Black, 132.0, &day, fade(WHITE, a));
        g.text(xf, -304.0, 68.0, Face::Black, 44.0, month, fade(WHITE, a));
        g.text(xf, -309.0, 100.0, Face::Semi, 28.0, weekday, fade(CYAN, a));
        g.text(xf, -313.0, 131.0, Face::Semi, 22.0, &moon_line, fade(WHITE, a * 0.75));
        draw_moon(g, xf, -76.0, 82.0, 46.0, phase as f32, a);
    }

    fn draw_taken(&self, g: &mut Gfx, s: &Taken) -> bool {
        let t = self.now - s.at;
        let (w, h) = (s.stage.w as f32, s.stage.h as f32);
        let u = h / 1080.0;

        // Анимация не уходит, пока файл не записан и плашку не успели прочесть.
        // Время на чтение ошибки и ожидание файла от скорости анимации не зависит.
        let real = self.style.speed;
        let leave_at = match (&s.status, s.skipped) {
            (Some((at, st)), None) => HOLD.max(at + if st.ok { 1.0 } else { 3.5 * real }),
            (Some((at, st)), Some(skip)) if st.ok => skip.max(*at),
            (Some((at, _)), Some(skip)) => skip.max(at + 1.5 * real),
            (None, _) => RESULT_LIMIT * real,
        };
        let leave = span(t, leave_at, LEAVE);
        let exit = in_out(leave);

        let c = impact(s.rect, s.stage);
        g.screen_pass(ScreenPass {
            mode: 1,
            time: self.now,
            wipe: 0.0,
            clear: 1.0,
            sel: [0.0; 4],
            ripple: [c[0], c[1], (t - BURST).max(0.0)],
        });

        if self.style.band {
            draw_band(g, t, w, h);
        }
        for shard in &s.shards {
            draw_shard(g, shard, t, w, h, u);
        }
        // Возврат к рабочему столу: шторка поверх сцены, карточка — поверх шторки.
        if leave > 0.0 {
            g.screen_pass(ScreenPass {
                mode: 2,
                time: self.now,
                wipe: exit,
                clear: 1.0,
                sel: [0.0; 4],
                ripple: [0.0; 3],
            });
        }
        draw_card(g, s, t, leave);
        if let Some((at, status)) = &s.status {
            draw_caption(g, t - at.max(0.62), leave, status, h, u);
        }

        // Вспышка.
        let flash = 0.9 * (1.0 - span(t, 0.0, 0.09)) + 0.75 * bump(t, BURST, 0.2);
        if self.style.flash && flash > 0.0 {
            g.rect(0.0, 0.0, w, h, fade(WHITE, flash));
        }
        leave < 1.0
    }
}

/// Точка, за которую тянут.
fn handle(g: &mut Gfx, [x, y]: [f32; 2], u: f32) {
    for (s, c) in [(7.0 * u, NAVY), (5.0 * u, WHITE)] {
        g.rect(x - s, y - s, x + s, y + s, c);
    }
}

/// Рамка вокруг окна: белая линия и четыре уголка, которые слегка дышат.
/// `catch` — насколько рамка уже слетелась: от 0 до 1; `inside` — слетается она изнутри.
/// `screen` — размер монитора, если окно целиком на нём: тогда рамка не уходит за его край.
fn draw_grip(g: &mut Gfx, sel: [f32; 4], screen: Option<[f32; 2]>, now: f32, u: f32, catch: f32, inside: bool) {
    let far = (1.0 - out_back(catch)) * if inside { -190.0 } else { 110.0 } * u;
    let (white, azure) = (fade(WHITE, catch * 2.0), fade(AZURE, catch * 2.0));
    let b = (3.0 * u).round().max(2.0);
    let o = (9.0 + 3.0 * (now * 5.0).sin()) * u;
    let [mut x0, mut y0, mut x1, mut y1] = [sel[0] - far, sel[1] - far, sel[2] + far, sel[3] + far];
    if let Some([w, h]) = screen {
        let gap = 13.0 * u;
        (x0, y0, x1, y1) = (x0.max(gap), y0.max(gap), x1.min(w - gap), y1.min(h - gap));
    }
    g.rect(x0 - b, y0 - b, x1 + b, y0, white);
    g.rect(x0 - b, y1, x1 + b, y1 + b, white);
    g.rect(x0 - b, y0, x0, y1, white);
    g.rect(x1, y0, x1 + b, y1, white);
    let (l, t) = (44.0 * u, 8.0 * u);
    for (x, y, sx, sy) in [(x0 - o, y0 - o, 1.0, 1.0), (x1 + o, y0 - o, -1.0, 1.0), (x1 + o, y1 + o, -1.0, -1.0), (x0 - o, y1 + o, 1.0, -1.0)] {
        g.solid([[x, y], [x + l * sx * 1.5, y], [x + (l * 1.5 - t) * sx, y + t * sy], [x, y + t * sy]], azure);
        g.solid([[x, y], [x + t * sx, y], [x + t * sx, y + (l - t) * sy], [x, y + l * sy]], azure);
    }
}

fn near(a: [f32; 2], b: [f32; 2], than: f32) -> bool {
    (a[0] - b[0]).abs().max((a[1] - b[1]).abs()) < than
}

/// Прямоугольник снимка в координатах монитора: x0 y0 x1 y1.
fn local(r: Rect, m: Rect) -> [f32; 4] {
    let (x, y) = (r.x as f32 - m.x as f32, r.y as f32 - m.y as f32);
    [x, y, x + r.w as f32, y + r.h as f32]
}

/// Точка удара: середина снятого, а если оно на другом мониторе — ближайший к нему край.
fn impact(r: Rect, stage: Rect) -> [f32; 2] {
    let [x0, y0, x1, y1] = local(r, stage);
    [((x0 + x1) * 0.5).clamp(0.0, stage.w as f32), ((y0 + y1) * 0.5).clamp(0.0, stage.h as f32)]
}

/// Чёрная диагональная лента с бегущей надписью.
fn draw_band(g: &mut Gfx, t: f32, w: f32, h: f32) {
    let u = h / 1080.0;
    let k = out_expo(span(t, 0.2, 0.5));
    if k <= 0.0 {
        return;
    }
    let len = w / u + 900.0;
    let xf = Xf::new(w * 0.5, h * 0.50, -9.0, u);
    let x0 = -len * 0.5;
    g.slab(xf, x0, -205.0, len * out_expo(span(t, 0.27, 0.5)), 26.0, 60.0, WHITE);
    g.slab(xf, x0, -170.0, len * k, 340.0, 90.0, INK);
    g.slab(xf, x0, 178.0, len * out_expo(span(t, 0.32, 0.5)), 12.0, 60.0, CYAN);

    let word = "СНИМОК   ";
    let px = 400.0;
    let ww = g.text_width(Face::Black, px, word);
    let drift = -(t * 260.0) % ww;
    let alpha = span(t, 0.3, 0.2);
    let mut x = x0 + drift;
    while x < len * 0.5 {
        g.text(xf, x, 142.0, Face::Black, px, word, fade([0.03, 0.20, 0.78, 1.0], alpha));
        x += ww;
    }
}

/// Сам снимок: вылетает из экрана, зависает наклонённым и улетает в угол.
fn draw_card(g: &mut Gfx, s: &Taken, t: f32, leave: f32) {
    let (w, h) = (s.stage.w as f32, s.stage.h as f32);
    let u = h / 1080.0;
    let [left, top, right, bottom] = local(s.rect, s.stage);
    let (rw, rh) = (s.rect.w as f32, s.rect.h as f32);
    let fit = (w * 0.54 / rw).min(h * 0.56 / rh).min(3.0 * u.max(1.0));
    let pop = out_back(span(t, BURST * 0.6, 0.5));
    let rest = (t - 0.5).max(0.0);
    let sway = (rest * 1.7).sin();
    let gone = leave * leave * leave;

    let cx = mix(left + rw * 0.5, w * 0.5, pop);
    let cy = mix(top + rh * 0.5, h * 0.46 + sway * 7.0 * u, pop);
    let cx = mix(cx, w * 1.02, gone);
    let cy = mix(cy, h * 1.02, gone);
    let scale = mix(1.0, fit, pop) * mix(1.0, 0.03, gone);
    let xf = Xf::new(cx, cy, mix(0.0, -5.0 + sway * 0.5, pop) + gone * 28.0, scale);

    let (x, y) = (rw * 0.5, rh * 0.5);
    let q = |dx: f32, dy: f32, m: f32| {
        let (dx, dy, m) = (dx * u / scale, dy * u / scale, m * u / scale);
        [
            xf.at(-x - m + dx, -y - m + dy),
            xf.at(x + m + dx, -y - m + dy),
            xf.at(x + m + dx, y + m + dy),
            xf.at(-x - m + dx, y + m + dy),
        ]
    };
    let lift = pop * (1.0 - gone);
    g.solid(q(34.0 * lift, 34.0 * lift, 10.0 * lift), fade(INK, 0.55));
    g.solid(q(-20.0 * lift, 18.0 * lift, 10.0 * lift), AZURE);
    g.solid(q(0.0, 0.0, 10.0 * lift), WHITE);
    let ([u0, v0], [u1, v1]) = (g.shot_uv([left, top]), g.shot_uv([right, bottom]));
    g.quad(q(0.0, 0.0, 0.0), [[u0, v0], [u1, v0], [u1, v1], [u0, v1]], WHITE, Fill::Shot);

    // Блик пробегает по карточке.
    let gl = span(t, 0.62, 0.55);
    if gl > 0.0 && gl < 1.0 {
        let slant = rh * 0.35;
        let gw = rw * 0.16;
        let gx = mix(-x - gw - slant, x + slant, in_out(gl));
        let cut = |v: f32| v.clamp(-x, x);
        g.solid(
            [
                xf.at(cut(gx + slant), -y),
                xf.at(cut(gx + gw + slant), -y),
                xf.at(cut(gx + gw), y),
                xf.at(cut(gx), y),
            ],
            fade(WHITE, 0.42),
        );
    }
}

/// Всплеск: 0 до `from`, скачок до 1 и плавный спад за `len`.
/// Плашка отсчёта: размер на мониторе высотой 1080 и наклон боков.
pub const TIMER: [f32; 3] = [430.0, 96.0, 26.0];

/// Отсчёт до снимка на всё окно `w × h`. `left` — сколько секунд осталось из `total`.
pub fn draw_countdown(g: &mut Gfx, w: f32, h: f32, left: f32, total: f32) {
    let u = h / TIMER[1];
    let skew = TIMER[2] * u;
    let id = Xf::new(0.0, 0.0, 0.0, 1.0);
    let beat = left.fract(); // 1 — цифра только что сменилась
    g.rect(0.0, 0.0, w, h, INK);
    g.slab(id, w - 150.0 * u, 0.0, 200.0 * u, h, skew, AZURE);
    g.slab(id, w - 150.0 * u, 0.0, 200.0 * u, h, skew, fade(WHITE, bump(beat, 0.85, 0.15)));
    g.slab(id, w - 160.0 * u, 0.0, 10.0 * u, h, skew, WHITE);
    g.text(id, 40.0 * u, 58.0 * u, Face::Black, 38.0 * u, "СНИМОК ЧЕРЕЗ", WHITE);
    let n = left.ceil().max(1.0).to_string();
    let px = (76.0 + 16.0 * bump(beat, 0.7, 0.3)) * u;
    let tw = g.text_width(Face::Black, px, &n);
    g.text(id, w - 68.0 * u - tw * 0.5, h * 0.5 + px * 0.34, Face::Black, px, &n, WHITE);
    let long = w - 200.0 * u;
    g.rect(40.0 * u, 74.0 * u, 40.0 * u + (long - 40.0 * u) * clamp01(left / total), 80.0 * u, CYAN);
}

fn bump(t: f32, from: f32, len: f32) -> f32 {
    if t < from { 0.0 } else { (1.0 - span(t, from, len)).powi(2) }
}

fn draw_caption(g: &mut Gfx, t: f32, leave: f32, s: &Status, h: f32, u: f32) {
    // Плашка въезжает слева и туда же уезжает.
    let away = |from: f32| 1.0 - span(leave, from, 0.45).powi(2);
    let k = out_expo(span(t, 0.0, 0.45)) * away(0.1);
    if k <= 0.0 {
        return;
    }
    let k2 = out_expo(span(t, 0.09, 0.45)) * away(0.0);
    let xf = Xf::new(0.0, h * 0.895, -7.0, u);
    let tw = g.text_width(Face::Black, 124.0, &s.title);
    let dw = g.text_width(Face::Semi, 34.0, &s.detail);
    let accent = if s.ok { AZURE } else { RED };
    let slide = mix(-(tw + 500.0), 0.0, k);
    let look = g.look;
    if !s.ok {
        g.look = Look::PLAIN; // красный остаётся красным при любом оттенке
    }
    g.slab(xf, -120.0 + slide * 1.25, -118.0, tw + 360.0, 140.0, 42.0, accent);
    g.slab(xf, -120.0 + slide, -134.0, tw + 320.0, 140.0, 42.0, WHITE);
    g.text(xf, 110.0 + slide, -22.0, Face::Black, 124.0, &s.title, if s.ok { NAVY } else { RED });
    g.look = look;
    let slide2 = mix(-(dw + 500.0), 0.0, k2);
    g.slab(xf, -120.0 + slide2, 14.0, dw + 290.0, 54.0, 16.0, INK);
    g.text(xf, 114.0 + slide2, 53.0, Face::Semi, 34.0, &s.detail, CYAN);
}

/// Колет экран на осколки: радиальные трещины плюс неровные кольца.
fn shatter(c: [f32; 2], w: f32, h: f32, spokes: usize) -> Vec<Shard> {
    const RINGS: [f32; 7] = [0.0, 0.055, 0.14, 0.26, 0.42, 0.64, 1.0];
    let mut rng = Rng(0x9E37_79B9 ^ ((c[0] as u32) << 12) ^ c[1] as u32);
    let reach = [[0.0, 0.0], [w, 0.0], [w, h], [0.0, h]]
        .iter()
        .map(|p: &[f32; 2]| (p[0] - c[0]).hypot(p[1] - c[1]))
        .fold(0.0, f32::max);

    let mut grid = Vec::new();
    for (i, r) in RINGS.iter().enumerate() {
        let last = i == RINGS.len() - 1;
        let row: Vec<[f32; 2]> = (0..spokes)
            .map(|k| {
                let a = (k as f32 + rng.range(-0.32, 0.32)) / spokes as f32 * std::f32::consts::TAU;
                // Внешнее кольцо заведомо за экраном даже посередине между лучами.
                let rr = if last { reach * 1.3 } else { reach * r * rng.range(0.8, 1.2) };
                [c[0] + a.cos() * rr, c[1] + a.sin() * rr]
            })
            .collect();
        grid.push(row);
    }

    let mut shards = Vec::new();
    for i in 0..RINGS.len() - 1 {
        for k in 0..spokes {
            let n = (k + 1) % spokes;
            let (a, b, d, e) = (grid[i][k], grid[i][n], grid[i + 1][n], grid[i + 1][k]);
            let tris: Vec<[[f32; 2]; 3]> = if i == 0 {
                vec![[a, d, e]]
            } else {
                // Диагональ случайная, но у вогнутого куска годится только одна:
                // с другой треугольники вывернутся и лягут друг на друга.
                let halves = [[[a, b, d], [a, d, e]], [[a, b, e], [b, d, e]]];
                let pick = (rng.next() >= 0.5) as usize;
                let good = |h: [[[f32; 2]; 3]; 2]| turn(h[0]) * turn(h[1]) > 0.0;
                halves[if good(halves[pick]) { pick } else { 1 - pick }].to_vec()
            };
            for tri in tris {
                let pts = clip(tri.to_vec(), w, h);
                if pts.len() < 3 {
                    continue;
                }
                let m = pts.len() as f32;
                let center =
                    [pts.iter().map(|p| p[0]).sum::<f32>() / m, pts.iter().map(|p| p[1]).sum::<f32>() / m];
                let (dx, dy) = (center[0] - c[0], center[1] - c[1]);
                let dist = dx.hypot(dy).max(1.0);
                let speed = h * rng.range(0.35, 1.0);
                shards.push(Shard {
                    pts,
                    center,
                    velocity: [
                        dx / dist * speed,
                        dy / dist * speed - h * rng.range(0.0, 0.3),
                        rng.range(0.15, 1.0),
                    ],
                    axis: {
                        let v = [rng.range(-1.0, 1.0), rng.range(-1.0, 1.0), rng.range(-0.4, 0.4)];
                        let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt().max(0.05);
                        [v[0] / l, v[1] / l, v[2] / l]
                    },
                    spin: rng.range(2.0, 6.5),
                    delay: BURST + dist / reach * 0.16,
                });
            }
        }
    }
    shards
}

/// Удвоенная площадь треугольника; знак — направление обхода.
fn turn([a, b, c]: [[f32; 2]; 3]) -> f32 {
    (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
}

/// Обрезка многоугольника по границам экрана (Сазерленд — Ходжман).
fn clip(mut poly: Vec<[f32; 2]>, w: f32, h: f32) -> Vec<[f32; 2]> {
    for (axis, limit, sign) in [(0, 0.0, 1.0), (0, w, -1.0), (1, 0.0, 1.0), (1, h, -1.0)] {
        let side = |p: &[f32; 2]| (p[axis] - limit) * sign;
        let mut out = Vec::with_capacity(poly.len() + 1);
        for i in 0..poly.len() {
            let (a, b) = (poly[i], poly[(i + 1) % poly.len()]);
            let (da, db) = (side(&a), side(&b));
            if da >= 0.0 {
                out.push(a);
            }
            if (da >= 0.0) != (db >= 0.0) {
                let k = da / (da - db);
                out.push([mix(a[0], b[0], k), mix(a[1], b[1], k)]);
            }
        }
        poly = out;
    }
    poly
}

fn draw_shard(g: &mut Gfx, s: &Shard, t: f32, w: f32, h: f32, u: f32) {
    let f = (t - s.delay).max(0.0);
    let alpha = 1.0 - span(f, 0.65, 0.3);
    if alpha <= 0.0 {
        return;
    }
    let (sin, cos) = (s.spin * f).sin_cos();
    let [ax, ay, az] = s.axis;
    let origin = [
        s.center[0] + s.velocity[0] * f,
        s.center[1] + s.velocity[1] * f + h * 1.1 * f * f,
        s.velocity[2] * f * 0.55,
    ];
    let place = |p: &[f32; 2]| -> [f32; 3] {
        // Формула Родрига для точки в плоскости экрана.
        let (x, y) = (p[0] - s.center[0], p[1] - s.center[1]);
        let dot = (ax * x + ay * y) * (1.0 - cos);
        let rx = x * cos - az * y * sin + ax * dot;
        let ry = y * cos + az * x * sin + ay * dot;
        let rz = (ax * y - ay * x) * sin + az * dot;
        // Осколок летит на зрителя: глубина w < 1 приближает.
        let depth = (1.0 - origin[2] - rz / (h * 1.6)).max(0.12);
        let sx = w * 0.5 + (origin[0] + rx - w * 0.5) / depth;
        let sy = h * 0.5 + (origin[1] + ry - h * 0.5) / depth;
        [sx, sy, depth]
    };
    let pts: Vec<[f32; 3]> = s.pts.iter().map(place).collect();

    // Поворот к свету даёт короткий отблеск.
    let glint = (s.spin * f * 1.3 + s.center[0]).sin().max(0.0).powi(6) * span(f, 0.0, 0.1);
    let tint = [glint * 0.55, glint * 0.62, glint * 0.6, alpha];
    for i in 1..pts.len() - 1 {
        for j in [0, i, i + 1] {
            let p = s.pts[j];
            g.vertex(pts[j], g.shot_uv(p), tint, Fill::Shard);
        }
    }
    let crack = span(t, s.delay - BURST, 0.06);
    if crack > 0.0 {
        for i in 0..pts.len() {
            let (a, b) = (pts[i], pts[(i + 1) % pts.len()]);
            g.line([a[0], a[1]], [b[0], b[1]], 2.2 * u, fade([0.85, 0.98, 1.0, 1.0], crack * alpha * 0.9));
        }
    }
}

const SYNODIC: f64 = 29.530588853;

/// Доля лунного цикла: 0 — новолуние, 0.5 — полнолуние.
fn moon_phase(unix: i64) -> f64 {
    const NEW_MOON: i64 = 947_182_440; // 2000-01-06 18:14 UTC
    ((unix - NEW_MOON) as f64 / 86_400.0 / SYNODIC).rem_euclid(1.0)
}

fn draw_moon(g: &mut Gfx, xf: Xf, cx: f32, cy: f32, r: f32, phase: f32, a: f32) {
    const N: usize = 40;
    let limb = |i: usize| {
        let ang = i as f32 / N as f32 * std::f32::consts::PI;
        (ang.sin() * r, -ang.cos() * r)
    };
    let c = (phase * std::f32::consts::TAU).cos();
    for i in 0..N {
        let ((x0, y0), (x1, y1)) = (limb(i), limb(i + 1));
        let strip = |g: &mut Gfx, l: f32, rr: f32, col: Color| {
            g.solid(
                [xf.at(cx + x0 * l, cy + y0), xf.at(cx + x0 * rr, cy + y0), xf.at(cx + x1 * rr, cy + y1), xf.at(cx + x1 * l, cy + y1)],
                col,
            );
        };
        strip(g, -1.0, 1.0, fade([0.05, 0.16, 0.42, 1.0], a));
        let (l, rr) = if phase < 0.5 { (c, 1.0) } else { (-1.0, -c) };
        strip(g, l, rr, fade([0.93, 0.99, 1.0, 1.0], a));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::marks::Shape;

    fn overlay() -> Overlay {
        Overlay::new(vec![ONE], [0.0, 0.0], String::new(), Style::default())
    }

    const ONE: Rect = Rect { x: 0, y: 0, w: 1920, h: 1080 };
    const TWO: Rect = Rect { x: 1920, y: 100, w: 1280, h: 1024 };
    fn pair() -> Overlay {
        Overlay::new(vec![ONE, TWO], [0.0, 0.0], String::new(), Style::default())
    }
    #[test]
    fn hidden_hint_still_warns_about_the_site() {
        let mut o = overlay();
        assert!(o.shows_hint());
        o.style.hint = false;
        o.allow_site();
        assert!(!o.shows_hint());
        o.toggle_site();
        assert!(o.shows_hint());
    }

    #[test]
    fn site_is_off_until_asked() {
        let mut o = overlay();
        o.toggle_site();
        assert!(!o.to_site(), "отправлять некому — клавиша не работает");
        o.allow_site();
        assert!(!o.to_site());
        o.toggle_site();
        assert!(o.to_site());
        o.take_screen().unwrap();
        o.toggle_site();
        assert!(o.to_site(), "снимок уже сделан, передумать поздно");
    }

    #[test]
    fn gif_goes_round_and_gives_way_to_the_site_and_marks() {
        let mut o = overlay();
        o.style.hint = false;
        o.allow_site();
        o.toggle_site();
        o.toggle_gif();
        assert!(o.gif() == Some(5) && !o.to_site() && o.shows_hint());
        o.toggle_gif();
        assert_eq!(o.gif(), Some(10));
        o.toggle_gif();
        assert_eq!(o.gif(), None);
        o.toggle_gif();
        o.toggle_site();
        assert!(o.gif().is_none() && o.to_site());
        o.toggle_gif();
        o.pick_tool(Tool::Arrow);
        assert_eq!(o.gif(), None);
        o.toggle_gif();
        assert!(o.editor.tool.is_none());
        // Осколков нет: экран сразу освобождается для записи.
        assert_eq!(o.take_screen(), Some(ONE));
        assert!(o.leaving());
        o.toggle_gif();
        assert_eq!(o.gif(), Some(5), "область уже выбрана, передумать поздно");
    }

    fn drag(o: &mut Overlay, a: [f32; 2], b: [f32; 2]) -> Rect {
        o.mouse = a;
        o.press();
        o.mouse = b;
        o.release().unwrap()
    }
    fn stage(o: &Overlay) -> Rect {
        let Phase::Taken(t) = &o.phase else { panic!("снимка нет") };
        t.stage
    }

    #[test]
    fn selection_crosses_monitors() {
        let mut o = pair();
        let got = drag(&mut o, [1800.0, 200.0], [2099.0, 399.0]);
        assert_eq!(got, Rect { x: 1800, y: 200, w: 300, h: 200 });
        assert_eq!(stage(&o), TWO, "область на двух мониторах — итог там, где её больше");
        let got = drag(&mut pair(), [1000.0, 1000.0], [9000.0, 9000.0]);
        assert_eq!(got, Rect { x: 1000, y: 1000, w: 2200, h: 124 });
    }

    #[test]
    fn click_takes_one_monitor_and_space_takes_all() {
        let mut o = pair();
        o.mouse = [2000.0, 500.0];
        o.press();
        assert_eq!(o.release(), Some(TWO));
        let mut o = pair();
        o.mouse = [2000.0, 20.0]; // пустой угол: до второго монитора 80 пикселей, до первого 81
        assert_eq!(o.screen(), TWO);
        assert_eq!(o.take_all(), Some(Rect { x: 0, y: 0, w: 3200, h: 1124 }));
        assert_eq!(o.take_all(), None);
    }

    fn with_windows() -> Overlay {
        let pane = |name: &str, x, y, w, h| Pane { rect: Rect { x, y, w, h }, name: name.into(), id: 7, covered: name == "Игра" };
        let mut o = pair();
        o.attach(vec![pane("Chrome", 100, 100, 800, 600), pane("Игра", 0, 0, 1920, 1080), pane("Чат", 2000, 200, 500, 500)]);
        o
    }

    #[test]
    fn click_takes_the_top_window_under_the_cursor() {
        for (at, name, w) in [([200.0, 200.0], Some("Chrome"), 800), ([1500.0, 900.0], Some("Игра"), 1920), ([2900.0, 900.0], None, 1280)] {
            let mut o = with_windows();
            o.mouse = at;
            o.press();
            assert_eq!(o.release().unwrap().w, w);
            assert_eq!(o.picked.as_deref(), name);
            assert_eq!(o.covered, (name == Some("Игра")).then_some(7));
        }
        let mut o = with_windows();
        drag(&mut o, [200.0, 200.0], [300.0, 300.0]);
        assert_eq!(o.picked, None, "обвели область, а не окно");
    }

    #[test]
    fn keys_jump_between_windows_until_the_mouse_moves() {
        let mut o = with_windows();
        o.mouse = [200.0, 200.0];
        assert_eq!(o.take_screen(), Some(ONE), "без выбора клавишей Enter снимает монитор");
        let mut o = with_windows();
        o.mouse = [200.0, 200.0];
        o.jump(1);
        o.jump(1);
        assert_eq!(o.aim(), Some(2));
        o.jump(1);
        assert_eq!(o.aim(), Some(0), "по кругу");
        o.jump(-1);
        assert_eq!(o.take_screen().unwrap().w, 500);
        assert_eq!(o.picked.as_deref(), Some("Чат"));
        let mut o = with_windows();
        o.mouse = [2900.0, 900.0]; // окна под курсором нет
        o.jump(-1);
        assert_eq!(o.aim(), Some(2));
        o.mouse = [200.0, 200.0];
        assert_eq!(o.aim(), Some(0));
        overlay().jump(1); // окон нет совсем
    }

    #[test]
    fn wave_rolls_over_a_large_window() {
        let panes = with_windows().panes;
        let mut o = pair();
        o.mouse = [1500.0, 900.0];
        o.attach(panes);
        o.chase(0.016);
        let whole = Some([0.0, 0.0, 1920.0, 1080.0]);
        assert!(o.large);
        assert_eq!(o.grip, whole, "волна идёт по всему окну с первого кадра");
        o.mouse = [200.0, 200.0];
        o.now = GRIP + 0.01;
        o.chase(0.016);
        assert_eq!(o.grip, whole, "пока волна не сошла, рамка не уходит");
        o.now = o.settled() + 0.01;
        for _ in 0..120 {
            o.chase(0.016);
        }
        assert_eq!(o.grip, Some([100.0, 100.0, 900.0, 700.0]));
    }

    #[test]
    fn water_flows_around_a_small_window_from_the_start() {
        let panes = with_windows().panes;
        let open = |at| {
            let mut o = pair();
            o.mouse = at;
            o.attach(panes.clone());
            o.chase(0.016);
            o
        };
        let mut o = open([200.0, 200.0]);
        assert_eq!(o.grip, Some([100.0, 100.0, 900.0, 700.0]), "ровно по окну с первого кадра");
        o.mouse = [2100.0, 300.0];
        o.chase(0.016);
        assert_eq!(o.grip, Some([100.0, 100.0, 900.0, 700.0]), "мышь ушла, а окно не заливает");
        assert_eq!(o.aim(), Some(2), "но щелчок уже берёт новое");
        o.now = 1.0;
        for _ in 0..120 {
            o.chase(0.016);
        }
        assert_eq!(o.grip, Some([2000.0, 200.0, 2500.0, 700.0]));
        assert_eq!(open([2900.0, 900.0]).grip, None);
    }

    #[test]
    fn frame_reaches_the_window_exactly() {
        let mut o = pair();
        o.mouse = [2900.0, 900.0]; // открыли над пустым местом
        o.attach(with_windows().panes);
        o.mouse = [200.0, 200.0];
        o.chase(0.016);
        assert_eq!(o.grip, None, "экран ещё открывается");
        o.now = OPEN;
        o.chase(0.016);
        assert_eq!(o.grip, None, "шторка проходит до конца");
        o.now = 1.0;
        o.chase(0.016);
        let [x0, y0, x1, y1] = o.grip.unwrap();
        assert!(x0 > 150.0 && y0 > 150.0 && x1 < 500.0 && y1 < 500.0, "раскрывается от курсора");
        for _ in 0..120 {
            o.chase(0.016);
        }
        assert_eq!(o.grip, Some([100.0, 100.0, 900.0, 700.0]));
        o.mouse = [2900.0, 900.0];
        o.chase(0.016);
        assert_eq!(o.grip, None);
    }

    #[test]
    fn result_is_shown_on_the_other_monitor() {
        for (at, here, other) in [([50.0, 50.0], ONE, TWO), ([2500.0, 500.0], TWO, ONE)] {
            for elsewhere in [true, false] {
                let mut o = pair();
                o.style.elsewhere = elsewhere;
                o.mouse = at;
                assert_eq!(o.take_screen(), Some(here));
                assert_eq!(stage(&o), if elsewhere { other } else { here });
                assert_eq!(o.only(), None, "соседний монитор ещё закрывается");
                o.now += CANCEL;
                assert_eq!(o.only(), Some(stage(&o)));
            }
        }
        let mut o = overlay();
        o.take_screen();
        o.now += CANCEL;
        assert_eq!((stage(&o), o.only()), (ONE, None));
    }

    #[test]
    fn date_hides_only_under_the_cursor() {
        let mut o = pair();
        let m = o.screens[0];
        o.mouse = [(m.x + m.w) as f32 - 20.0, m.y as f32 + 20.0];
        for _ in 0..60 {
            o.dodge(0.016);
        }
        assert_eq!(o.aside, [1.0, 0.0], "на соседнем мониторе остаётся");
        o.mouse = [m.x as f32 + 20.0, m.y as f32 + 300.0];
        o.dodge(0.016);
        assert!(o.aside[0] > 0.9 && o.aside[0] < 1.0, "возвращается плавно");
        for _ in 0..60 {
            o.dodge(0.016);
        }
        assert_eq!(o.aside, [0.0, 0.0]);
    }

    #[test]
    fn drag_in_any_direction_gives_same_inclusive_rect() {
        let want = Rect { x: 100, y: 50, w: 201, h: 101 };
        for (a, b) in [([100.0, 50.0], [300.0, 150.0]), ([300.0, 150.0], [100.0, 50.0])] {
            let mut o = overlay();
            o.mouse = a;
            o.press();
            o.mouse = b;
            assert_eq!(o.release(), Some(want));
        }
    }

    #[test]
    fn drag_outside_screen_is_clamped() {
        let mut o = overlay();
        o.mouse = [-40.0, 1000.0];
        o.press();
        o.mouse = [5000.0, 5000.0];
        assert_eq!(o.release(), Some(Rect { x: 0, y: 1000, w: 1920, h: 80 }));
    }

    #[test]
    fn click_takes_whole_screen_once() {
        let mut o = overlay();
        o.mouse = [500.0, 500.0];
        o.press();
        assert_eq!(o.release(), Some(Rect { x: 0, y: 0, w: 1920, h: 1080 }));
        o.press();
        assert_eq!(o.release(), None);
        assert_eq!(o.take_screen(), None);
    }

    #[test]
    fn without_animation_the_shot_is_still_taken() {
        let mut o = overlay();
        o.style.animation = false;
        assert_eq!(o.take_screen(), Some(Rect { x: 0, y: 0, w: 1920, h: 1080 }));
        assert!(matches!(o.phase, Phase::Cancel(_)));
        let status = Status { ok: false, title: String::new(), detail: String::new() };
        assert!(!o.set_status(status), "ошибку должен показать кто-то другой");
    }

    #[test]
    fn last_area_is_taken_again() {
        let area = Rect { x: 10, y: 20, w: 300, h: 200 };
        assert_eq!(overlay().repeat(), None);
        let mut o = overlay();
        assert!(o.remember(area));
        assert_eq!(o.repeat(), Some(area));
        assert_eq!(o.repeat(), None, "снимок уже сделан");
        let mut o = overlay();
        o.remember(area);
        o.precise = true;
        assert_eq!(o.repeat(), None);
        assert_eq!(o.frame, Some(area), "с Shift её можно подогнать");
        assert!(!overlay().remember(Rect { x: 1900, ..area }), "монитор отключили");
        assert!(pair().is_whole(TWO) && !pair().is_whole(area));
    }

    fn tune(o: &mut Overlay, a: [f32; 2], b: [f32; 2]) {
        o.precise = true;
        o.mouse = a;
        o.press();
        o.mouse = b;
        assert_eq!(o.release(), None, "с Shift снимок ждёт");
        o.precise = false;
    }

    #[test]
    fn frame_is_tuned_by_edges_and_keys() {
        let mut o = overlay();
        tune(&mut o, [100.0, 100.0], [299.0, 199.0]);
        let frame = |x, y, w, h| Some(Rect { x, y, w, h });
        assert_eq!(o.frame, frame(100, 100, 200, 100));
        let pull = |o: &mut Overlay, a: [f32; 2], b: [f32; 2]| {
            o.mouse = a;
            o.press();
            o.mouse = b;
            assert_eq!(o.release(), None);
            o.frame
        };
        assert_eq!(pull(&mut o, [303.0, 150.0], [304.0, 170.0]), frame(100, 100, 201, 100), "край — хоть на пиксель");
        assert_eq!(pull(&mut o, [98.0, 101.0], [88.0, 91.0]), frame(90, 90, 211, 110));
        assert_eq!(pull(&mut o, [90.0, 150.0], [900.0, 150.0]), frame(300, 90, 1, 110), "не выворачивается");
        assert!(o.nudge([-1, 0], false));
        assert!(o.nudge([5, -10], true));
        assert_eq!(o.frame, frame(299, 90, 6, 100));
        assert!(o.nudge([-9999, 9999], false));
        assert_eq!(o.frame, frame(0, 980, 6, 100), "за край снимка не уходит");
        o.jump(1);
        assert_eq!(pull(&mut o, [800.0, 300.0], [800.0, 300.0]), frame(0, 980, 6, 100), "щелчок мимо не снимает");
        assert_eq!(o.take_screen(), frame(0, 980, 6, 100));
        assert!(!o.nudge([1, 0], false));
    }

    #[test]
    fn frame_survives_marks_and_is_taken_by_a_click() {
        let mut o = with_windows();
        tune(&mut o, [200.0, 200.0], [200.0, 200.0]);
        let chrome = Rect { x: 100, y: 100, w: 800, h: 600 };
        assert_eq!(o.frame, Some(chrome), "Shift и щелчок берут окно");
        assert_eq!(o.cursor(), CursorIcon::Move);
        o.pick_tool(Tool::Frame);
        assert_eq!(o.cursor(), CursorIcon::Crosshair);
        o.press();
        o.mouse = [300.0, 300.0];
        assert_eq!(o.release(), None);
        assert_eq!(o.baked().len(), 1);
        o.pick_tool(Tool::Frame);
        assert_eq!(o.frame, Some(chrome));
        o.press();
        assert_eq!(o.release(), Some(chrome));
        assert!(!o.selecting());
    }

    #[test]
    fn escape_drops_the_frame_first_and_a_new_drag_replaces_it() {
        let mut o = overlay();
        tune(&mut o, [100.0, 100.0], [299.0, 199.0]);
        assert!(!o.dismiss());
        assert!(o.frame.is_none() && o.selecting());
        tune(&mut o, [100.0, 100.0], [299.0, 199.0]);
        assert_eq!(drag(&mut o, [500.0, 500.0], [599.0, 599.0]), Rect { x: 500, y: 500, w: 100, h: 100 });
    }

    #[test]
    fn loupe_follows_the_edge() {
        let mut o = overlay();
        o.mouse = [50.0, 50.0];
        assert!(o.focus().is_none(), "без Shift экран не загорожен");
        o.precise = true;
        assert_eq!(o.focus(), Some(([50.0, 50.0], [true, true])));
        tune(&mut o, [300.0, 300.0], [100.0, 100.0]);
        assert!(o.focus().is_none());
        o.mouse = [304.0, 200.0];
        o.press();
        assert_eq!(o.focus(), Some(([300.0, 200.0], [true, true])), "крайний пиксель, а не курсор");
    }

    #[test]
    fn marks_are_drawn_before_the_shot() {
        let mark = |shape, unit| Mark { shape, unit, size: 1.0, paint: 0 };
        let mut o = with_windows();
        o.pick_tool(Tool::Arrow);
        o.mouse = [200.0, 200.0];
        o.press();
        assert_eq!(o.release(), None, "щелчок не рисует и не снимает");
        assert_eq!(o.baked(), []);
        o.press();
        o.mouse = [300.0, 260.0];
        o.pick_tool(Tool::Blur); // посреди линии инструмент не меняется
        assert_eq!(o.release(), None);
        let arrow = mark(Shape::Arrow([200.0, 200.0], [300.0, 260.0]), 1.0);
        assert_eq!(o.baked(), [arrow.clone()]);
        o.pick_tool(Tool::Blur);
        o.mouse = [2000.0, 200.0];
        o.press();
        o.mouse = [2099.0, 299.0];
        o.release();
        let blur = mark(Shape::Blur(Rect { x: 2000, y: 200, w: 100, h: 100 }), 1024.0 / 1080.0);
        assert_eq!(o.baked(), [arrow, blur], "масштаб — по монитору, где рисуют");
        o.pick_tool(Tool::Blur);
        assert_eq!(drag(&mut o, [10.0, 10.0], [109.0, 59.0]), Rect { x: 10, y: 10, w: 100, h: 50 });
        assert_eq!(o.baked().len(), 2, "в снимке они остаются");
    }

    #[test]
    fn caption_is_typed_and_never_lost() {
        let last = |o: &Overlay| match o.baked().pop().map(|m| m.shape) {
            Some(Shape::Text(_, t)) => t,
            other => panic!("подписи нет: {other:?}"),
        };
        let mut o = overlay();
        o.pick_tool(Tool::Text);
        o.press();
        assert!(o.is_typing());
        o.editor.type_text("Ёжж\r\u{1b}");
        o.editor.erase_letter();
        o.editor.finish_text();
        assert!(!o.is_typing());
        assert_eq!(last(&o), "Ёж");
        o.mouse = [500.0, 500.0];
        o.press();
        o.editor.type_text("раз");
        o.mouse = [900.0, 800.0];
        o.press(); // щелчок в другом месте
        assert_eq!(last(&o), "раз");
        o.editor.type_text("  ");
        o.editor.finish_text();
        assert_eq!(o.baked().len(), 2, "пустая подпись не нужна");
        o.press();
        o.editor.type_text("два");
        o.take_screen().unwrap();
        assert_eq!(last(&o), "два", "снимок забирает и недописанное");
    }

    #[test]
    fn panel_works_with_the_mouse_alone() {
        let mut o = with_windows();
        let click = |o: &mut Overlay, b: Button| {
            let spots = toolbar::layout(1920.0, 1080.0, o.editor.tool.is_some());
            let r = spots.iter().find(|s| s.0 == b).unwrap().1;
            o.mouse = [(r[0] + r[2]) * 0.5, (r[1] + r[3]) * 0.5];
            o.press();
            o.release()
        };
        o.now = 1.0;
        assert_eq!(click(&mut o, Button::Tool(Tool::Arrow)), None);
        assert_eq!(o.cursor(), CursorIcon::Pointer);
        click(&mut o, Button::Paint(2));
        o.mouse = [200.0, 300.0];
        o.press();
        o.mouse = [500.0, 300.0];
        assert!(o.button().is_none());
        o.release();
        assert_eq!(o.baked()[0].paint, 2);
        click(&mut o, Button::Undo);
        assert!(o.baked().is_empty());
        click(&mut o, Button::Tool(Tool::Frame));
        o.press(); // нажали на кнопку, но увели мышь
        o.mouse = [500.0, 500.0];
        o.release();
        assert!(o.baked().is_empty() && o.editor.tool == Some(Tool::Frame));
        assert_eq!(click(&mut o, Button::Take), Some(ONE));
        // С Shift на месте панели — обычный экран.
        let mut o = with_windows();
        o.now = 1.0;
        o.mouse = [960.0, 40.0];
        assert!(o.button().is_some());
        o.precise = true;
        assert!(o.button().is_none());
    }

    #[test]
    fn escape_goes_back_one_step_at_a_time() {
        let mut o = overlay();
        o.pick_tool(Tool::Text);
        o.press();
        o.editor.type_text("нет");
        assert!(!o.dismiss());
        assert!(!o.is_typing() && o.editor.tool.is_some());
        assert!(!o.dismiss());
        assert!(o.editor.tool.is_none() && o.selecting());
        assert!(o.dismiss() && o.leaving());
        assert_eq!(o.baked(), []);
        o.pick_tool(Tool::Arrow);
        assert!(o.editor.tool.is_none());
        let mut o = overlay();
        o.pick_tool(Tool::Arrow);
        o.cancel();
        assert!(o.leaving(), "Alt+F4 закрывает сразу");
    }

    #[test]
    fn cancel_during_drag_takes_nothing() {
        let mut o = overlay();
        o.press();
        o.mouse = [500.0, 500.0];
        o.dismiss();
        assert_eq!(o.release(), None);
    }

    #[test]
    fn shards_cover_the_whole_screen() {
        let centers = [[960.0, 540.0], [0.0, 0.0], [1900.0, 30.0], [5.0, 1079.0]];
        for (c, spokes) in centers.iter().flat_map(|c| (9..=27).map(|n| (*c, n))) {
            let area: f32 = shatter(c, 1920.0, 1080.0, spokes)
                .iter()
                .map(|s| {
                    let p = &s.pts;
                    (0..p.len())
                        .map(|i| {
                            let (a, b) = (p[i], p[(i + 1) % p.len()]);
                            a[0] * b[1] - b[0] * a[1]
                        })
                        .sum::<f32>()
                        .abs()
                        * 0.5
                })
                .sum();
            let full = 1920.0 * 1080.0;
            assert!((area / full - 1.0).abs() < 0.01, "центр {c:?}, лучей {spokes}: покрыто {}", area / full);
        }
    }

    #[test]
    fn moon_matches_known_dates() {
        // Полнолуние 2024-01-25 17:54 UTC, новолуние 2024-04-08 18:21 UTC (затмение).
        assert!((moon_phase(1_706_205_240) - 0.5).abs() < 0.03);
        let new = moon_phase(1_712_600_460);
        assert!(new < 0.03 || new > 0.97);
    }
}
