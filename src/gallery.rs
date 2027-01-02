//! Страница лаунчера со сделанными снимками: посмотреть, открыть, отправить на сайт.
use crate::{
    captions,
    gfx::{fade, Face, Fill, Gfx, Xf},
    launcher::fit,
    output::is_gif,
    scene::{AZURE, CYAN, INK, NAVY, WHITE},
};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};
use winit::keyboard::KeyCode;

const COLUMNS: usize = 4;
const ROWS: usize = 3;
const SHOWN: usize = COLUMNS * ROWS;
const PICTURE: [f32; 2] = [252.0, 132.0];
const LOADERS: usize = 3; // сколько картинок читать одновременно
const DOUBLE_CLICK: f32 = 0.4;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Target {
    Shot(usize),
    Back,
    Open,
    Trash,
    Label,
    Site,
    /// Кнопки, пока пишут подпись.
    Save,
    Cancel,
}
use Target::*;

#[derive(Clone, Debug, PartialEq)]
pub enum Choice {
    Back,
    Open(PathBuf),
    Folder,
    Share(Vec<PathBuf>),
    Unshare(Vec<PathBuf>),
    Copy(Vec<PathBuf>),
    Trash(Vec<PathBuf>),
    /// Подписать снимок; пустой текст убирает подпись.
    Label(PathBuf, String),
    /// Отправлять некому: нет ни CyberSite, ни Discord.
    NoSite,
}

/// Миниатюра на видеокарте: номер ячейки и размер в пикселях.
struct Thumb {
    cell: usize,
    size: [u32; 2],
}

pub struct Gallery {
    shots: Vec<PathBuf>, // от новых к старым
    on_site: HashSet<String>,
    linked: bool,
    /// Имя файла → подпись для сайта.
    pub captions: HashMap<String, String>,
    /// Какой снимок подписывают и что уже набрано.
    typing: Option<(PathBuf, String)>,
    picked: HashSet<PathBuf>,
    top: usize, // верхний видимый ряд
    focus: Target,
    mouse: [f32; 2],
    pressed: Option<Target>,
    last_click: Option<(usize, f32)>,
    wheel: f32,
    now: f32,
    thumbs: HashMap<PathBuf, Thumb>,
    loading: HashSet<PathBuf>,
    broken: HashSet<PathBuf>,
}

fn name(p: &Path) -> String {
    p.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

/// «Chrome» и «25.12.2026  18:30»; у снимков прежних версий программа неизвестна.
fn caption(p: &Path) -> (String, String) {
    let file = name(p);
    let part = |a: usize, b: usize| file.get(a..b).unwrap_or_default();
    let when = format!("{}.{}.{}  {}:{}", part(8, 10), part(5, 7), part(0, 4), part(11, 13), part(14, 16));
    // Программа известна, если снимок лежит в `месяц\программа`, а не прямо в корне.
    let filed = p.ancestors().nth(2).is_some_and(|m| name(m).starts_with(part(0, 7)));
    let app = p.parent().filter(|_| filed).map(name).unwrap_or_default();
    (app, when)
}

impl Gallery {
    pub fn new(shots: Vec<PathBuf>, on_site: HashSet<String>, linked: bool) -> Self {
        Gallery {
            shots,
            on_site,
            linked,
            captions: HashMap::new(),
            typing: None,
            picked: HashSet::new(),
            top: 0,
            focus: Shot(0),
            mouse: [-1.0; 2],
            pressed: None,
            last_click: None,
            wheel: 0.0,
            now: 0.0,
            thumbs: HashMap::new(),
            loading: HashSet::new(),
            broken: HashSet::new(),
        }
    }

    /// Папка могла измениться: появились новые снимки, старые удалили.
    pub fn refresh(&mut self, shots: Vec<PathBuf>, on_site: HashSet<String>) {
        let alive: HashSet<&PathBuf> = shots.iter().collect();
        self.picked.retain(|p| alive.contains(p));
        self.typing = self.typing.take().filter(|(p, _)| alive.contains(p));
        self.shots = shots;
        self.on_site = on_site;
        self.pressed = None;
        self.scroll_to(self.top);
        if let Shot(i) = self.focus {
            self.focus = Shot(i.min(self.shots.len().saturating_sub(1)));
        }
    }

    pub fn unpick(&mut self) {
        self.picked.clear();
    }

    fn last_top(&self) -> usize {
        self.shots.len().div_ceil(COLUMNS).saturating_sub(ROWS)
    }

    fn scroll_to(&mut self, row: usize) {
        self.top = row.min(self.last_top());
    }

    fn visible(&self) -> std::ops::Range<usize> {
        let from = self.top * COLUMNS;
        from..(from + SHOWN).min(self.shots.len())
    }

    fn area(&self, t: Target) -> [f32; 4] {
        match t {
            Shot(i) => {
                let i = i.wrapping_sub(self.top * COLUMNS);
                let (x, y) = ((i % COLUMNS) as f32, (i / COLUMNS) as f32);
                [38.0 + x * (PICTURE[0] + 11.0), 122.0 + y * 163.0, PICTURE[0], PICTURE[1] + 24.0]
            }
            Back => [38.0, 622.0, 120.0, 42.0],
            Open => [170.0, 622.0, 200.0, 42.0],
            Trash => [382.0, 622.0, 150.0, 42.0],
            Label => [544.0, 622.0, 176.0, 42.0],
            Site => [732.0, 622.0, 347.0, 42.0],
            Save => [764.0, 622.0, 176.0, 42.0],
            Cancel => [952.0, 622.0, 127.0, 42.0],
        }
    }

    fn under_mouse(&self) -> Option<Target> {
        let [mx, my] = self.mouse;
        let all: Vec<Target> = match self.typing {
            Some(_) => vec![Save, Cancel],
            None => self.visible().map(Shot).chain([Back, Open, Trash, Label, Site]).collect(),
        };
        all.into_iter().find(|t| {
            let [x, y, w, h] = self.area(*t);
            mx >= x && mx < x + w && my >= y && my < y + h
        })
    }

    pub fn move_mouse(&mut self, to: [f32; 2]) {
        self.mouse = to;
        if self.pressed.is_none() {
            self.focus = self.under_mouse().unwrap_or(self.focus);
        }
    }

    /// Колесо: дробные шаги тачпада копятся до целого ряда.
    pub fn scroll(&mut self, rows: f32) {
        self.wheel += rows;
        let whole = self.wheel.trunc();
        self.wheel -= whole;
        self.scroll_to(self.top.saturating_add_signed(whole as isize));
        self.pressed = None;
        self.focus = self.under_mouse().unwrap_or(self.focus);
    }

    pub fn press(&mut self) {
        self.pressed = self.under_mouse();
        self.focus = self.pressed.unwrap_or(self.focus);
    }

    pub fn release(&mut self) -> Option<Choice> {
        let t = self.pressed.take()?;
        if self.under_mouse() != Some(t) {
            return None;
        }
        if let Shot(i) = t {
            let twice = self.last_click.take().is_some_and(|(j, at)| j == i && self.now - at < DOUBLE_CLICK);
            self.toggle(i); // второй щелчок возвращает выбор как был
            if twice {
                return Some(Choice::Open(self.shots.get(i)?.clone()));
            }
            self.last_click = Some((i, self.now));
            return None;
        }
        self.activate(t)
    }

    pub fn blur(&mut self) {
        self.pressed = None;
    }

    fn toggle(&mut self, i: usize) {
        if let Some(p) = self.shots.get(i) {
            if !self.picked.remove(p) {
                self.picked.insert(p.clone());
            }
        }
    }

    /// Выбранные снимки по порядку, без записей: сайт их не принимает. И нужно ли их убирать с сайта (все уже там).
    fn chosen(&self) -> (Vec<PathBuf>, bool) {
        let all: Vec<_> = self.shots.iter().filter(|p| self.picked.contains(*p) && !is_gif(p)).cloned().collect();
        let new: Vec<_> = all.iter().filter(|p| !self.on_site.contains(&name(p))).cloned().collect();
        if new.is_empty() { (all, true) } else { (new, false) }
    }

    /// С чем работают клавиши: выбранные снимки, а без выбора — тот, что под рамкой.
    fn subject(&self) -> Option<Vec<PathBuf>> {
        let picked: Vec<_> = self.shots.iter().filter(|p| self.picked.contains(*p)).cloned().collect();
        match self.focus {
            Shot(i) if picked.is_empty() => Some(vec![self.shots.get(i)?.clone()]),
            _ => Some(picked).filter(|p| !p.is_empty()),
        }
    }

    fn activate(&mut self, t: Target) -> Option<Choice> {
        match t {
            Back => Some(Choice::Back),
            Open => {
                let mut one = self.picked.iter();
                Some(match (one.next(), one.next()) {
                    (Some(p), None) => Choice::Open(p.clone()),
                    _ => Choice::Folder,
                })
            }
            Trash => self.subject().map(Choice::Trash),
            Label => {
                self.start_typing();
                None
            }
            Save => {
                let (path, text) = self.typing.take()?;
                self.focus = self.shots.iter().position(|p| *p == path).map_or(Back, Shot);
                Some(Choice::Label(path, captions::clean(&text)))
            }
            Cancel => {
                let (path, _) = self.typing.take()?;
                self.focus = self.shots.iter().position(|p| *p == path).map_or(Back, Shot);
                None
            }
            Site if !self.linked => Some(Choice::NoSite),
            Site => match self.chosen() {
                (list, _) if list.is_empty() => None,
                (list, true) => Some(Choice::Unshare(list)),
                (list, false) => Some(Choice::Share(list)),
            },
            Shot(i) => {
                self.toggle(i);
                None
            }
        }
    }

    /// Подпись бывает у одного снимка: выбранного или того, что под рамкой. Она для сайта, записям ни к чему.
    fn start_typing(&mut self) {
        if let Some([one]) = self.subject().as_deref().filter(|l| !l.iter().any(|p| is_gif(p))) {
            let text = self.captions.get(&name(one)).cloned().unwrap_or_default();
            self.typing = Some((one.clone(), text));
            self.focus = Save;
        }
    }

    pub fn is_typing(&self) -> bool {
        self.typing.is_some()
    }

    pub fn type_text(&mut self, s: &str) {
        if let Some((_, text)) = &mut self.typing {
            let room = captions::LONGEST.saturating_sub(text.chars().count());
            let s = s.replace(['\r', '\n', '\t'], " ");
            text.extend(s.chars().filter(|c| !c.is_control()).take(room));
        }
    }

    pub fn key(&mut self, code: KeyCode, ctrl: bool) -> Option<Choice> {
        if let Some((_, text)) = &mut self.typing {
            return match code {
                KeyCode::Enter | KeyCode::NumpadEnter => self.activate(Save),
                KeyCode::Escape => self.activate(Cancel),
                KeyCode::Backspace => {
                    text.pop();
                    None
                }
                _ => None,
            };
        }
        let count = self.shots.len();
        let step = |by: isize, i: usize| i.saturating_add_signed(by).min(count.saturating_sub(1));
        let next = match (code, self.focus) {
            (KeyCode::Escape | KeyCode::Backspace, _) => return Some(Choice::Back),
            (KeyCode::Delete, _) => return self.subject().map(Choice::Trash),
            (KeyCode::F2, _) => {
                self.start_typing();
                return None;
            }
            (KeyCode::KeyC, _) if ctrl => return self.subject().map(Choice::Copy),
            (KeyCode::PageDown, _) => {
                self.scroll_to(self.top + ROWS);
                Shot(self.top * COLUMNS)
            }
            (KeyCode::PageUp, _) => {
                self.scroll_to(self.top.saturating_sub(ROWS));
                Shot(self.top * COLUMNS)
            }
            (KeyCode::Tab, Shot(_)) => Back,
            (KeyCode::Tab | KeyCode::ArrowRight, Back) => Open,
            (KeyCode::Tab | KeyCode::ArrowRight, Open) => Trash,
            (KeyCode::Tab | KeyCode::ArrowRight, Trash) => Label,
            (KeyCode::Tab | KeyCode::ArrowRight, Label) => Site,
            (KeyCode::ArrowLeft, Site) => Label,
            (KeyCode::ArrowLeft, Label) => Trash,
            (KeyCode::ArrowLeft, Trash) => Open,
            (KeyCode::ArrowLeft, Open) => Back,
            (KeyCode::Tab, Site) | (KeyCode::ArrowUp, Back | Open | Trash | Label | Site) => Shot(self.top * COLUMNS),
            (KeyCode::ArrowLeft, Shot(i)) => Shot(step(-1, i)),
            (KeyCode::ArrowRight, Shot(i)) => Shot(step(1, i)),
            (KeyCode::ArrowUp, Shot(i)) if i >= COLUMNS => Shot(i - COLUMNS),
            (KeyCode::ArrowDown, Shot(i)) => Shot(step(COLUMNS as isize, i)),
            (KeyCode::Enter | KeyCode::NumpadEnter, Shot(i)) => {
                return Some(Choice::Open(self.shots.get(i)?.clone()))
            }
            (KeyCode::Enter | KeyCode::NumpadEnter | KeyCode::Space, t) => return self.activate(t),
            _ => return None,
        };
        self.focus = next;
        if let Shot(i) = next {
            let row = i / COLUMNS;
            self.scroll_to(self.top.clamp((row + 1).saturating_sub(ROWS), row));
        }
        None
    }

    /// Следующая картинка, которую пора прочитать с диска.
    pub fn wanted(&mut self) -> Option<PathBuf> {
        if self.loading.len() >= LOADERS {
            return None;
        }
        let ready = |p: &&PathBuf| {
            !self.thumbs.contains_key(*p) && !self.loading.contains(*p) && !self.broken.contains(*p)
        };
        let next = self.shots[self.visible()].iter().find(ready)?.clone();
        self.loading.insert(next.clone());
        Some(next)
    }

    /// Свободная ячейка или ячейка картинки, которой нет на экране.
    fn cell(&mut self) -> Option<usize> {
        let used: HashSet<usize> = self.thumbs.values().map(|t| t.cell).collect();
        if let Some(free) = (0..Gfx::THUMBS).find(|c| !used.contains(c)) {
            return Some(free);
        }
        let seen: HashSet<PathBuf> = self.shots[self.visible()].iter().cloned().collect();
        let old = self.thumbs.keys().find(|p| !seen.contains(*p))?.clone();
        self.thumbs.remove(&old).map(|t| t.cell)
    }

    pub fn loaded(&mut self, g: &mut Gfx, path: PathBuf, picture: Result<(Vec<u8>, u32, u32), String>) {
        self.loading.remove(&path);
        match picture {
            Ok((rgba, w, h)) => {
                if let Some(cell) = self.cell() {
                    g.set_thumb(cell, &rgba, w, h);
                    self.thumbs.insert(path, Thumb { cell, size: [w, h] });
                }
            }
            Err(_) => {
                self.broken.insert(path);
            }
        }
    }

    pub fn draw(&mut self, g: &mut Gfx, dt: f32, size: [f32; 2], [mx, my]: [f32; 2], note: Option<&str>) {
        self.now += dt;
        let id = Xf::new(0.0, 0.0, 0.0, 1.0);
        g.rect(-mx, -my, size[0] + mx, size[1] + my, fade(INK, 0.86));
        g.slab(id, -20.0 - mx, 24.0, 330.0 + mx, 84.0, 24.0, AZURE);
        g.slab(id, -20.0 - mx, 18.0, 320.0 + mx, 84.0, 24.0, WHITE);
        g.text(id, 40.0, 86.0, Face::Black, 78.0, "СНИМКИ", NAVY);
        let count = match (self.shots.len(), self.picked.len()) {
            (0, _) => String::new(),
            (n, 0) => format!("Всего: {n}"),
            (n, k) => format!("Всего: {n}   /   выбрано: {k}"),
        };
        g.text(id, 346.0, 56.0, Face::Semi, 28.0, &count, CYAN);
        let hint = note.unwrap_or("Щелчок — выбрать   /   два — открыть   /   Ctrl+C — копия   /   F2 — подпись");
        g.text(id, 340.0, 88.0, Face::Semi, 24.0, &fit(g, hint, 24.0, size[0] - 380.0), WHITE);

        if self.shots.is_empty() {
            g.text(id, 40.0, 340.0, Face::Black, 44.0, "СНИМКОВ ПОКА НЕТ", fade(WHITE, 0.6));
        }
        for i in self.visible() {
            self.draw_shot(g, i);
        }
        // Полоса прокрутки.
        let rows = self.shots.len().div_ceil(COLUMNS);
        if rows > ROWS {
            let (y0, len) = (122.0, 482.0);
            let part = (len * ROWS as f32 / rows as f32).max(24.0);
            let at = y0 + (len - part) * self.top as f32 / self.last_top().max(1) as f32;
            g.rect(1094.0, y0, 1099.0, y0 + len, fade(AZURE, 0.35));
            g.rect(1094.0, at, 1099.0, at + part, CYAN);
        }

        if let Some((_, text)) = &self.typing {
            self.draw_field(g, text);
            self.draw_button(g, Save, "СОХРАНИТЬ", true);
            self.draw_button(g, Cancel, "ОТМЕНА", true);
            return;
        }
        self.draw_button(g, Back, "НАЗАД", true);
        self.draw_button(g, Open, if self.picked.len() == 1 { "ОТКРЫТЬ" } else { "ОТКРЫТЬ ПАПКУ" }, true);
        self.draw_button(g, Trash, "УДАЛИТЬ", !self.picked.is_empty());
        self.draw_button(g, Label, "ПОДПИСАТЬ", self.picked.len() == 1 && !self.picked.iter().any(|p| is_gif(p)));
        let (list, remove) = self.chosen();
        let text = match list.len() {
            _ if !self.linked => "НАСТРОИТЬ ОТПРАВКУ".to_string(),
            0 => "ВЫБЕРИ ДЛЯ САЙТА".to_string(),
            n if remove => format!("УБРАТЬ С САЙТА: {n}"),
            n => format!("ОТПРАВИТЬ НА САЙТ: {n}"),
        };
        self.draw_button(g, Site, &text, !list.is_empty() || !self.linked);
    }

    /// Поле подписи: длинный текст показан концом, где сейчас печатают.
    fn draw_field(&self, g: &mut Gfx, text: &str) {
        let id = Xf::new(0.0, 0.0, 0.0, 1.0);
        let (x, y, w, h) = (38.0, 622.0, 714.0, 42.0);
        g.slab(id, x + 6.0, y + 6.0, w - 11.0, h, 11.0, AZURE);
        g.slab(id, x, y, w - 11.0, h, 11.0, WHITE);
        let count = format!("{}/{}", text.chars().count(), captions::LONGEST);
        let cw = g.text_width(Face::Semi, 20.0, &count);
        g.text(id, x + w - 24.0 - cw, y + 28.0, Face::Semi, 20.0, &count, fade(NAVY, 0.55));
        let (px, base, left) = (26.0, y + 30.0, x + 22.0);
        if text.is_empty() {
            g.text(id, left + 8.0, base, Face::Semi, px, "Подпись к снимку. Enter — сохранить, Esc — отмена", fade(NAVY, 0.5));
        }
        let room = w - cw - 70.0;
        let mut shown = text;
        while g.text_width(Face::Semi, px, shown) > room {
            shown = &shown[shown.chars().next().map_or(0, char::len_utf8)..];
        }
        g.text(id, left, base, Face::Semi, px, shown, NAVY);
        if (self.now * 2.0) as i32 % 2 == 0 {
            let at = left + g.text_width(Face::Semi, px, shown) + 2.0;
            g.rect(at, y + 9.0, at + 2.5, y + h - 9.0, NAVY);
        }
    }

    fn draw_button(&self, g: &mut Gfx, t: Target, text: &str, enabled: bool) {
        let id = Xf::new(0.0, 0.0, 0.0, 1.0);
        let [x, y, w, h] = self.area(t);
        let lit = self.focus == t && enabled;
        if lit {
            g.slab(id, x + 6.0, y + 6.0, w - 11.0, h, 11.0, AZURE);
        }
        let back = match (lit, enabled) {
            (true, _) => WHITE,
            (_, true) => fade(AZURE, 0.75),
            _ => fade(AZURE, 0.22),
        };
        g.slab(id, x, y, w - 11.0, h, 11.0, back);
        let tw = g.text_width(Face::Black, 28.0, text);
        let ink = if lit { NAVY } else { fade(WHITE, if enabled { 1.0 } else { 0.55 }) };
        g.text(id, x + (w - tw) * 0.5, y + 31.0, Face::Black, 28.0, text, ink);
    }

    fn draw_shot(&self, g: &mut Gfx, i: usize) {
        let id = Xf::new(0.0, 0.0, 0.0, 1.0);
        let [x, y, ..] = self.area(Shot(i));
        let [w, h] = PICTURE;
        let path = &self.shots[i];
        let picked = self.picked.contains(path);
        let edge = if picked { 5.0 } else { 3.0 };
        let labelled = self.typing.as_ref().is_some_and(|(p, _)| p == path);
        if picked || labelled || self.focus == Shot(i) {
            g.rect(x - edge, y - edge, x + w + edge, y + h + edge, if picked { AZURE } else { WHITE });
        }
        g.rect(x, y, x + w, y + h, [0.0, 0.03, 0.12, 1.0]);
        if let Some(t) = self.thumbs.get(path) {
            let [tw, th] = t.size.map(|v| v as f32);
            let k = (w / tw).min(h / th).min(1.0);
            let (iw, ih) = (tw * k, th * k);
            let (x0, y0) = (x + (w - iw) * 0.5, y + (h - ih) * 0.5);
            let corners = [[x0, y0], [x0 + iw, y0], [x0 + iw, y0 + ih], [x0, y0 + ih]];
            g.quad(corners, Gfx::thumb_uv(t.cell, t.size), WHITE, Fill::Thumb);
        } else {
            let text = if self.broken.contains(path) { "не открывается" } else { "..." };
            let tw = g.text_width(Face::Semi, 24.0, text);
            g.text(id, x + (w - tw) * 0.5, y + h * 0.5 + 8.0, Face::Semi, 24.0, text, fade(WHITE, 0.6));
        }
        if is_gif(path) {
            g.slab(id, x + 8.0, y + h - 32.0, 50.0, 24.0, 6.0, AZURE);
            g.text(id, x + 18.0, y + h - 13.0, Face::Black, 21.0, "GIF", WHITE);
        }
        if let Some(text) = self.captions.get(&name(path)) {
            g.rect(x, y, x + w, y + 28.0, fade(INK, 0.82));
            let room = w - if picked { 58.0 } else { 20.0 };
            g.text(id, x + 10.0, y + 20.5, Face::Semi, 21.0, &fit(g, text, 21.0, room), WHITE);
        }
        if picked {
            g.slab(id, x + w - 40.0, y, 36.0, 30.0, 4.0, AZURE);
            g.line([x + w - 30.0, y + 15.0], [x + w - 23.0, y + 22.0], 4.0, WHITE);
            g.line([x + w - 24.0, y + 22.0], [x + w - 11.0, y + 8.0], 4.0, WHITE);
        }
        if self.on_site.contains(&name(path)) {
            let tw = g.text_width(Face::Black, 20.0, "НА САЙТЕ");
            g.slab(id, x, y + h - 26.0, tw + 20.0, 26.0, 7.0, WHITE);
            g.text(id, x + 11.0, y + h - 6.0, Face::Black, 20.0, "НА САЙТЕ", NAVY);
        }
        let (app, when) = caption(path);
        let ww = g.text_width(Face::Semi, 20.0, &when);
        g.text(id, x + w - ww, y + h + 20.0, Face::Semi, 20.0, &when, fade(WHITE, 0.75));
        g.text(id, x, y + h + 20.0, Face::Semi, 20.0, &fit(g, &app, 20.0, w - ww - 12.0), CYAN);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shot(n: usize) -> PathBuf {
        Path::new("Lunashot").join("2026-12 Декабрь").join("Chrome").join(format!("2026-12-25_18-30-{n:02}.png"))
    }
    fn gallery(n: usize) -> Gallery {
        Gallery::new((0..n).map(shot).collect(), HashSet::new(), true)
    }
    #[test]
    fn recordings_stay_off_the_site() {
        let gif = shot(0).with_extension("gif");
        let mut g = Gallery::new(vec![gif.clone(), shot(1)], HashSet::new(), true);
        click(&mut g, Shot(0));
        assert_eq!(click(&mut g, Site), None);
        click(&mut g, Label);
        assert!(!g.is_typing());
        click(&mut g, Shot(1));
        assert_eq!(click(&mut g, Site), Some(Choice::Share(vec![shot(1)])));
        assert_eq!(click(&mut g, Trash), Some(Choice::Trash(vec![gif, shot(1)])));
    }
    fn click(g: &mut Gallery, t: Target) -> Option<Choice> {
        let [x, y, w, h] = g.area(t);
        g.move_mouse([x + w * 0.5, y + h * 0.5]);
        g.now += 1.0;
        g.press();
        g.release()
    }

    #[test]
    fn several_shots_are_sent_and_then_taken_back() {
        let mut g = gallery(5);
        assert_eq!(click(&mut g, Site), None, "ничего не выбрано");
        click(&mut g, Shot(3));
        click(&mut g, Shot(1));
        click(&mut g, Shot(2));
        click(&mut g, Shot(2)); // передумали
        assert_eq!(click(&mut g, Site), Some(Choice::Share(vec![shot(1), shot(3)])));
        g.on_site.insert(name(&shot(1)));
        assert_eq!(click(&mut g, Site), Some(Choice::Share(vec![shot(3)])), "первый уже там");
        g.on_site.insert(name(&shot(3)));
        assert_eq!(click(&mut g, Site), Some(Choice::Unshare(vec![shot(1), shot(3)])));
        g.linked = false;
        assert_eq!(click(&mut g, Site), Some(Choice::NoSite));
    }

    #[test]
    fn keys_copy_and_delete_the_choice_or_the_framed_shot() {
        let mut g = gallery(5);
        assert_eq!(g.key(KeyCode::Delete, false), Some(Choice::Trash(vec![shot(0)])));
        assert_eq!(click(&mut g, Trash), None, "кнопке нужен выбор");
        assert_eq!(g.key(KeyCode::Delete, false), None);
        click(&mut g, Shot(3));
        click(&mut g, Shot(1));
        g.on_site.insert(name(&shot(1)));
        assert_eq!(g.key(KeyCode::KeyC, false), None);
        assert_eq!(g.key(KeyCode::KeyC, true), Some(Choice::Copy(vec![shot(1), shot(3)])));
        assert_eq!(click(&mut g, Trash), Some(Choice::Trash(vec![shot(1), shot(3)])));
        assert_eq!(gallery(0).key(KeyCode::Delete, false), None);
    }

    #[test]
    fn double_click_opens_and_keeps_the_choice() {
        let mut g = gallery(2);
        click(&mut g, Shot(1));
        g.press();
        assert_eq!(g.release(), Some(Choice::Open(shot(1))));
        assert!(g.picked.is_empty());
    }

    #[test]
    fn scrolling_stops_at_the_ends() {
        let mut g = gallery(18); // пять рядов, видно три
        g.scroll(0.5);
        assert_eq!(g.top, 0);
        g.scroll(0.5);
        assert_eq!(g.top, 1);
        g.scroll(50.0);
        assert_eq!((g.top, g.visible()), (2, 8..18));
        g.scroll(-50.0);
        assert_eq!(g.top, 0);
        for _ in 0..30 {
            g.key(KeyCode::ArrowDown, false);
        }
        assert_eq!((g.focus, g.top), (Shot(17), 2));
    }

    #[test]
    fn deleted_shots_leave_the_choice() {
        let mut g = gallery(18);
        g.scroll(50.0);
        click(&mut g, Shot(17));
        click(&mut g, Shot(8));
        g.refresh((0..9).map(shot).collect(), HashSet::new());
        assert_eq!(g.picked, HashSet::from([shot(8)]));
        assert_eq!(g.top, 0);
        g.refresh(Vec::new(), HashSet::new());
        assert!(g.picked.is_empty() && g.wanted().is_none());
        assert_eq!(g.key(KeyCode::Enter, false), None);
    }

    #[test]
    fn only_visible_pictures_are_read_few_at_a_time() {
        let mut g = gallery(40);
        let first: Vec<_> = std::iter::from_fn(|| g.wanted()).collect();
        assert_eq!(first, [shot(0), shot(1), shot(2)]);
    }

    #[test]
    fn one_shot_gets_a_caption() {
        let mut g = gallery(5);
        g.captions.insert(name(&shot(2)), "Улика".into());
        assert_eq!(click(&mut g, Label), None);
        assert!(!g.is_typing(), "ничего не выбрано");
        click(&mut g, Shot(2));
        click(&mut g, Label);
        g.key(KeyCode::Backspace, false);
        g.type_text("и\r\n ");
        g.key(KeyCode::Delete, false); // клавиши галереи молчат
        assert_eq!(g.key(KeyCode::Enter, false), Some(Choice::Label(shot(2), "Улики".into())));
        assert!(!g.is_typing());

        g.key(KeyCode::F2, false);
        g.type_text(&"я".repeat(500));
        assert_eq!(g.typing.as_ref().unwrap().1.chars().count(), captions::LONGEST);
        click(&mut g, Shot(0)); // под полем снимки не выбираются
        assert_eq!(g.key(KeyCode::Escape, false), None);
        assert!(!g.is_typing() && g.picked.len() == 1);
        click(&mut g, Shot(1));
        g.key(KeyCode::F2, false);
        assert!(!g.is_typing(), "двум снимкам сразу подпись не дать");
    }

    #[test]
    fn captions() {
        let want = ("Chrome".to_string(), "25.12.2026  18:30".to_string());
        assert_eq!(caption(&shot(7)), want);
        assert_eq!(caption(Path::new("Pictures/Lunashot/2026-12-25_18-30-00.png")).0, "");
        let own = "Lunashot/2026-12 Декабрь/Lunashot/2026-12-25_18-30-00.png";
        assert_eq!(caption(Path::new(own)).0, "Lunashot", "снимок самого лаунчера");
    }
}
