//! Окно лаунчера: графика с живым показом, клавиша снимка, обновления.
//! Координаты условные (`SIZE`); окно растягивает их под свой размер.
use crate::{
    capture::Rect,
    discord::{self, Link},
    folder,
    gallery::{Choice, Gallery},
    gfx::{fade, Face, Gfx, Look, ScreenPass, Xf},
    preview::Demo,
    scene::{clamp01, AZURE, CYAN, INK, NAVY, RED, WHITE},
    settings::{hotkey_name, modifiers_name, Settings, Style},
    site,
    update,
};
use global_hotkey::hotkey::{HotKey, Modifiers};
use winit::keyboard::KeyCode;

pub const SIZE: [f32; 2] = [1120.0, 680.0];

/// Где в окне лежит разметка: масштаб и поля по бокам в условных единицах.
/// Пропорции сохраняются при любом размере окна, поля закрывает фон.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    pub scale: f32,
    pub margin: [f32; 2],
}

impl Frame {
    pub fn new(window: [i32; 2]) -> Self {
        let [w, h] = window.map(|v| v.max(1) as f32);
        let scale = (w / SIZE[0]).min(h / SIZE[1]);
        Frame { scale, margin: [(w / scale - SIZE[0]) * 0.5, (h / scale - SIZE[1]) * 0.5] }
    }

    /// Точка разметки под пикселем окна.
    pub fn point(&self, x: f64, y: f64) -> [f32; 2] {
        [x as f32 / self.scale - self.margin[0], y as f32 / self.scale - self.margin[1]]
    }
}

const STAGE: [f32; 4] = [592.0, 40.0, 488.0, 288.0]; // место под живой показ
const TRACK: (f32, f32) = (234.0, 384.0); // дорожка ползунка внутри строки

#[derive(Clone, Copy, Debug, PartialEq)]
enum Item {
    Hue,
    Saturation,
    Speed,
    Water,
    Spokes,
    Volume,
    Animation,
    Flash,
    Band,
    Bubbles,
    Hint,
    Elsewhere,
    Reset,
    Errors,
    Hotkey,
    Folder,
    Site,
    AutoStart,
    AutoUpdate,
    Update,
    Shoot,
    Shots,
}
use Item::*;

const ITEMS: [Item; 22] = [
    Hue, Saturation, Speed, Water, Spokes, Volume, Animation, Flash, Band, Bubbles, Hint, Elsewhere,
    Reset, Errors,
    Hotkey, Folder, Site, AutoStart, AutoUpdate, Update, Shoot, Shots,
];

/// Что должна сделать программа в ответ на действие в окне.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    Save,
    /// Освободить клавишу снимка, чтобы её можно было нажать в окне.
    StartCapture,
    StopCapture,
    Bind(HotKey),
    Update,
    /// Выбрать папку для снимков.
    PickFolder,
    OpenLog,
    Shoot,
    OpenGallery,
    Gallery(Choice),
    /// Подключить вебхук Discord из буфера обмена.
    PasteWebhook,
    Disconnect,
    Minimize,
    Maximize,
    /// Тащить окно за верхнюю часть.
    Drag,
    Close,
}

/// Кнопки окна в правом верхнем углу.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Caption {
    Minimize,
    Maximize,
    Close,
}
const CAPTIONS: [Caption; 3] = [Caption::Minimize, Caption::Maximize, Caption::Close];
const CAPTION: [f32; 2] = [46.0, 30.0];

struct Capture {
    /// Нажатое, но ещё не отпущенное сочетание.
    held: Option<HotKey>,
}

pub struct Launcher {
    demo: Demo,
    /// Какая часть снимка показана: монитор целиком.
    shot: Rect,
    now: f32,
    mouse: [f32; 2],
    focus: Item,
    dragging: bool,
    /// Кнопка мыши нажата на этой строке и ещё не отпущена.
    pressed: Option<Item>,
    pressed_caption: Option<Caption>,
    /// Когда последний раз нажали на верх окна: два раза подряд — развернуть.
    bar_click: f32,
    margin: [f32; 2],
    pub maximized: bool,
    mods: Modifiers,
    capture: Option<Capture>,
    /// Открыта страница снимков.
    pub gallery: Option<Gallery>,
    /// Открыта страница «Снимки на сайт».
    site: Option<site::Page>,
    /// Сообщение внизу окна, до следующего действия.
    pub note: Option<String>,
}

impl Item {
    fn area(self) -> [f32; 4] {
        let row = |n: f32| [40.0, 126.0 + n * 37.0, 480.0, 34.0];
        match self {
            Hue => row(0.0),
            Saturation => row(1.0),
            Speed => row(2.0),
            Water => row(3.0),
            Spokes => row(4.0),
            Volume => row(5.0),
            Animation => row(6.0),
            Flash => row(7.0),
            Band => row(8.0),
            Bubbles => row(9.0),
            Hint => row(10.0),
            Elsewhere => row(11.0),
            Reset => [40.0, 126.0 + 12.0 * 37.0, 258.0, 34.0],
            Errors => [304.0, 126.0 + 12.0 * 37.0, 216.0, 34.0],
            Hotkey => [592.0, 343.0, 488.0, 40.0],
            Folder => [592.0, 389.0, 488.0, 32.0],
            Site => [592.0, 426.0, 488.0, 32.0],
            AutoStart => [592.0, 463.0, 488.0, 32.0],
            AutoUpdate => [592.0, 500.0, 488.0, 32.0],
            Update => [872.0, 537.0, 208.0, 32.0],
            Shoot => [592.0, 576.0, 316.0, 48.0],
            Shots => [924.0, 576.0, 156.0, 48.0],
        }
    }

    fn slider(self, s: &mut Style) -> Option<(&mut f32, (f32, f32))> {
        Some(match self {
            Hue => (&mut s.hue, Style::HUE),
            Saturation => (&mut s.saturation, Style::SATURATION),
            Speed => (&mut s.speed, Style::SPEED),
            Water => (&mut s.water, Style::WATER),
            Spokes => (&mut s.spokes, Style::SPOKES),
            Volume => (&mut s.sound, Style::SOUND),
            _ => return None,
        })
    }

    fn toggle(self, s: &mut Settings) -> Option<&mut bool> {
        Some(match self {
            Animation => &mut s.style.animation,
            Flash => &mut s.style.flash,
            Band => &mut s.style.band,
            Bubbles => &mut s.style.bubbles,
            Hint => &mut s.style.hint,
            Elsewhere => &mut s.style.elsewhere,
            AutoStart => &mut s.autostart,
            AutoUpdate => &mut s.auto_update,
            _ => return None,
        })
    }

    fn label(self) -> &'static str {
        match self {
            Hue => "ОТТЕНОК",
            Saturation => "НАСЫЩЕННОСТЬ",
            Speed => "СКОРОСТЬ",
            Water => "БЛИКИ НА ВОДЕ",
            Spokes => "ОСКОЛКИ",
            Volume => "ГРОМКОСТЬ",
            Animation => "АНИМАЦИЯ СНИМКА",
            Flash => "ВСПЫШКА",
            Band => "ЛЕНТА «СНИМОК»",
            Bubbles => "ПУЗЫРЬКИ",
            Hint => "ПОДСКАЗКА СЛЕВА СНИЗУ",
            Elsewhere => "ИТОГ НА ДРУГОМ МОНИТОРЕ",
            Reset => "ВЕРНУТЬ КАК БЫЛО",
            Errors => "ОШИБКИ",
            Hotkey => "КЛАВИША СНИМКА",
            Folder => "ПАПКА",
            Site => "СНИМКИ НА САЙТ",
            AutoStart => "ЗАПУСК ВМЕСТЕ С ПК",
            AutoUpdate => "АВТООБНОВЛЕНИЕ",
            Update => "",
            Shoot => "СДЕЛАТЬ СНИМОК",
            Shots => "СНИМКИ",
        }
    }
}

/// Значение ползунка: шаг 1 для осколков и градусов, 0.05 для остального.
fn snap(item: Item, v: f32, (lo, hi): (f32, f32)) -> f32 {
    let step = if matches!(item, Hue | Spokes) { 1.0 } else { 0.05 };
    ((v / step).round() * step).clamp(lo, hi)
}

impl Launcher {
    pub fn new(shot: Rect, style: Style) -> Self {
        Launcher {
            demo: Demo::new(shot, style),
            shot,
            now: 0.0,
            mouse: [-1.0; 2],
            focus: Shoot,
            dragging: false,
            pressed: None,
            pressed_caption: None,
            bar_click: -1.0,
            margin: [0.0; 2],
            maximized: false,
            mods: Modifiers::empty(),
            capture: None,
            gallery: None,
            site: None,
            note: None,
        }
    }

    /// Показ начинается заново на другом снимке экрана.
    pub fn set_shot(&mut self, shot: Rect, style: Style) {
        self.shot = shot;
        self.demo = Demo::new(shot, style);
    }

    fn under_mouse(&self) -> Option<Item> {
        let [mx, my] = self.mouse;
        ITEMS.into_iter().find(|i| {
            let [x, y, w, h] = i.area();
            mx >= x && mx < x + w && my >= y && my < y + h
        })
    }

    fn caption_area(&self, c: Caption) -> [f32; 4] {
        let i = CAPTIONS.len() - CAPTIONS.iter().position(|k| *k == c).unwrap_or(0);
        let [mx, my] = self.margin;
        [SIZE[0] + mx - i as f32 * CAPTION[0], -my, CAPTION[0], CAPTION[1]]
    }

    fn caption_under_mouse(&self) -> Option<Caption> {
        let [x, y] = self.mouse;
        CAPTIONS.into_iter().find(|c| {
            let [cx, cy, w, h] = self.caption_area(*c);
            x >= cx && x < cx + w && y >= cy && y < cy + h
        })
    }

    /// Верх окна, за который его таскают: полоса у края и место вокруг заголовка.
    fn on_bar(&self) -> bool {
        let [x, y] = self.mouse;
        y < CAPTION[1] - self.margin[1] || (y < 104.0 && (x < 560.0 || self.gallery.is_some() || self.site.is_some()))
    }

    pub fn move_mouse(&mut self, to: [f32; 2], s: &mut Settings) {
        self.mouse = to;
        if let Some(gallery) = &mut self.gallery {
            return gallery.move_mouse(to);
        }
        if let Some(page) = &mut self.site {
            return page.move_mouse(to);
        }
        if self.dragging {
            self.drag(s);
        } else if self.capture.is_none() && self.pressed.is_none() {
            self.focus = self.under_mouse().unwrap_or(self.focus);
        }
    }

    fn drag(&mut self, s: &mut Settings) {
        if let Some((v, range)) = self.focus.slider(&mut s.style) {
            let k = clamp01((self.mouse[0] - self.focus.area()[0] - TRACK.0) / (TRACK.1 - TRACK.0));
            *v = snap(self.focus, range.0 + (range.1 - range.0) * k, range);
        }
    }

    pub fn scroll(&mut self, rows: f32) {
        if let Some(gallery) = &mut self.gallery {
            gallery.scroll(rows);
        }
    }

    /// Пишут подпись к снимку: клавиши — её.
    pub fn is_typing(&self) -> bool {
        self.gallery.as_ref().is_some_and(Gallery::is_typing)
    }

    pub fn type_text(&mut self, s: &str) {
        if let Some(gallery) = &mut self.gallery {
            gallery.type_text(s);
        }
    }

    /// Показывает страницу с гайдом и полем для ссылки Discord.
    pub fn open_site(&mut self) {
        self.gallery = None;
        self.focus = Site;
        self.site = Some(site::Page::new());
    }

    fn choose_site(&mut self, choice: Option<site::Choice>) -> Option<Action> {
        match choice? {
            site::Choice::Back => {
                self.site = None;
                None
            }
            site::Choice::Paste => Some(Action::PasteWebhook),
            site::Choice::Disconnect => Some(Action::Disconnect),
        }
    }

    /// Со страницы снимков возвращаемся сами, остальное делает программа.
    fn choose(&mut self, choice: Option<Choice>) -> Option<Action> {
        match choice? {
            Choice::Back => {
                self.gallery = None;
                self.focus = Shots;
                None
            }
            Choice::NoSite => {
                self.open_site();
                None
            }
            c => Some(Action::Gallery(c)),
        }
    }

    pub fn press(&mut self, s: &mut Settings) -> Option<Action> {
        self.note = None;
        let waiting = self.capture.is_some();
        if !waiting {
            self.pressed_caption = self.caption_under_mouse();
            if self.pressed_caption.is_some() {
                return None;
            }
            if self.on_bar() {
                let twice = self.now - self.bar_click < 0.4;
                self.bar_click = if twice { -1.0 } else { self.now };
                return Some(if twice { Action::Maximize } else { Action::Drag });
            }
        }
        if let Some(gallery) = &mut self.gallery {
            gallery.press();
            return None;
        }
        if let Some(page) = &mut self.site {
            page.press();
            return None;
        }
        if self.capture.take().is_some() {
            return Some(Action::StopCapture);
        }
        self.focus = self.under_mouse()?;
        if self.focus.slider(&mut s.style).is_some() {
            self.dragging = true;
            self.drag(s);
        } else {
            self.pressed = Some(self.focus);
        }
        None
    }

    /// Кнопки срабатывают на отпускании: спрятанное с зажатой кнопкой окно
    /// не отдало бы мышь оверлею.
    pub fn release(&mut self, s: &mut Settings) -> Option<Action> {
        if let Some(c) = self.pressed_caption.take() {
            return (self.caption_under_mouse() == Some(c)).then_some(match c {
                Caption::Minimize => Action::Minimize,
                Caption::Maximize => Action::Maximize,
                Caption::Close => Action::Close,
            });
        }
        if let Some(gallery) = &mut self.gallery {
            let choice = gallery.release();
            return self.choose(choice);
        }
        if let Some(page) = &mut self.site {
            let choice = page.release();
            return self.choose_site(choice);
        }
        if std::mem::take(&mut self.dragging) {
            return Some(Action::Save);
        }
        let item = self.pressed.take()?;
        if self.under_mouse() != Some(item) {
            return None; // палец увели в сторону
        }
        self.activate(s)
    }

    pub fn blur(&mut self) -> Option<Action> {
        self.mods = Modifiers::empty();
        if let Some(gallery) = &mut self.gallery {
            gallery.blur();
        }
        if let Some(page) = &mut self.site {
            page.blur();
        }
        if self.capture.take().is_some() {
            return Some(Action::StopCapture);
        }
        self.pressed = None;
        self.pressed_caption = None;
        std::mem::take(&mut self.dragging).then_some(Action::Save)
    }

    pub fn control(&self) -> bool {
        self.mods.contains(Modifiers::CONTROL)
    }

    pub fn set_modifiers(&mut self, mods: Modifiers) {
        self.mods = mods;
    }

    fn activate(&mut self, s: &mut Settings) -> Option<Action> {
        if let Some(v) = self.focus.toggle(s) {
            *v = !*v;
            return Some(Action::Save);
        }
        match self.focus {
            Reset => {
                s.style = Style::default();
                Some(Action::Save)
            }
            Hotkey => {
                self.capture = Some(Capture { held: None });
                Some(Action::StartCapture)
            }
            Folder => Some(Action::PickFolder),
            Site => {
                self.open_site();
                None
            }
            Errors => Some(Action::OpenLog),
            Update => Some(Action::Update),
            Shoot => Some(Action::Shoot),
            Shots => Some(Action::OpenGallery),
            _ => None,
        }
    }

    pub fn key(&mut self, code: KeyCode, down: bool, s: &mut Settings) -> Option<Action> {
        if self.capture.is_some() {
            return self.capture_key(code, down);
        }
        if !down {
            return None;
        }
        self.note = None;
        if let Some(gallery) = &mut self.gallery {
            let choice = gallery.key(code, self.mods.contains(Modifiers::CONTROL));
            return self.choose(choice);
        }
        if let Some(page) = &mut self.site {
            let choice = page.key(code, self.mods.contains(Modifiers::CONTROL));
            return self.choose_site(choice);
        }
        let at = ITEMS.iter().position(|i| *i == self.focus).unwrap_or(0);
        let step = match code {
            KeyCode::ArrowDown => 1,
            KeyCode::ArrowUp => ITEMS.len() - 1,
            KeyCode::Tab if self.mods.contains(Modifiers::SHIFT) => ITEMS.len() - 1,
            KeyCode::Tab => 1,
            KeyCode::ArrowLeft | KeyCode::ArrowRight => {
                let side = if code == KeyCode::ArrowLeft { -1.0 } else { 1.0 };
                let Some((v, range)) = self.focus.slider(&mut s.style) else {
                    // На переключателе стрелки работают как Enter, на кнопках — никак.
                    return if self.focus.toggle(s).is_some() { self.activate(s) } else { None };
                };
                let step = match self.focus {
                    Hue => 10.0,
                    Spokes => 1.0,
                    _ => 0.05,
                };
                *v = snap(self.focus, *v + side * step, range);
                return Some(Action::Save);
            }
            KeyCode::Enter | KeyCode::NumpadEnter | KeyCode::Space => return self.activate(s),
            KeyCode::Escape => return Some(Action::Close),
            _ => return None,
        };
        self.focus = ITEMS[(at + step) % ITEMS.len()];
        None
    }

    fn capture_key(&mut self, code: KeyCode, down: bool) -> Option<Action> {
        use KeyCode::*;
        if matches!(code, ControlLeft | ControlRight | ShiftLeft | ShiftRight | AltLeft | AltRight | SuperLeft | SuperRight) {
            return None;
        }
        // О нажатии PrtScn Windows окну не сообщает, приходит только отпускание.
        if down || code == PrintScreen {
            self.note = None;
            if code == Escape && self.mods.is_empty() {
                self.capture = None;
                return Some(Action::StopCapture);
            }
            let key = format!("{code:?}").parse::<HotKey>().ok();
            match key {
                Some(k) => {
                    self.capture = Some(Capture { held: Some(HotKey::new(Some(self.mods), k.key)) })
                }
                None => self.note = Some("Эта клавиша не подходит".into()),
            }
        }
        if down {
            return None;
        }
        // Занимаем клавишу на отпускании: иначе удержание тут же сделает снимок.
        let k = self.capture.as_ref()?.held?;
        self.capture = None;
        Some(Action::Bind(k))
    }

    /// Рисует окно размером `window` пикселей.
    pub fn frame(
        &mut self, g: &mut Gfx, dt: f32, window: [i32; 2], s: &Settings, active: Option<HotKey>,
        state: &update::State, link: &discord::Status,
    ) {
        self.now += dt;
        g.begin();
        let f = Frame::new(window);
        let [mx, my] = f.margin;
        self.margin = f.margin;
        g.view([0, 0, window[0], window[1]], [SIZE[0] + mx * 2.0, SIZE[1] + my * 2.0], [0.0; 2]);
        g.shift = f.margin;
        g.look = s.style.look();
        g.screen_pass(ScreenPass { mode: 1, time: self.now, wipe: 0.0, clear: 1.0, sel: [0.0; 4], ripple: [0.0, 0.0, 100.0] });

        if let Some(gallery) = &mut self.gallery {
            gallery.draw(g, dt, SIZE, f.margin, self.note.as_deref());
            self.draw_chrome(g);
            return g.flush();
        }
        if let Some(page) = &self.site {
            page.draw(g, SIZE, f.margin, link, self.note.as_deref());
            self.draw_chrome(g);
            return g.flush();
        }

        let id = Xf::new(0.0, 0.0, 0.0, 1.0);
        // Левая панель тянется до краёв окна, наклон кромки прежний.
        let tall = SIZE[1] + my * 2.0;
        let slope = 60.0 / SIZE[1];
        for (edge, color) in [(560.0, fade(CYAN, 0.9)), (550.0, fade(INK, 0.93))] {
            let left = -150.0 - mx - slope * tall;
            g.slab(id, left, -my, edge - slope * my - left, tall, slope * tall, color);
        }
        g.slab(id, -20.0 - mx, 24.0, 420.0 + mx, 84.0, 24.0, AZURE);
        g.slab(id, -20.0 - mx, 18.0, 410.0 + mx, 84.0, 24.0, WHITE);
        g.text(id, 40.0, 86.0, Face::Black, 78.0, "LUNASHOT", NAVY);
        g.text(id, 426.0, 86.0, Face::Semi, 28.0, update::VERSION, CYAN);

        for item in ITEMS {
            self.draw_item(g, item, s, active, state, link);
        }
        let hint = self.note.as_deref().unwrap_or(if self.capture.is_some() {
            "Нажми клавишу или сочетание. Esc — оставить прежнее"
        } else if self.focus == Folder && folder::in_cloud(&s.folder()) {
            "Снимки уходят в OneDrive. Enter — другая папка"
        } else {
            "Стрелки и Enter — управление   /   Esc — закрыть"
        });
        let (x, y) = (40.0, 648.0);
        let hint = &fit(g, hint, 24.0, SIZE[0] - 2.0 * x);
        if self.note.is_some() {
            g.slab(id, x - 80.0, y - 27.0, g.text_width(Face::Semi, 24.0, hint) + 110.0, 38.0, 10.0, AZURE);
        }
        g.text(id, x, y, Face::Semi, 24.0, hint, WHITE);

        self.draw_chrome(g);

        // Живой показ: вписан в отведённое место с пропорциями монитора.
        let (sw, sh) = (self.shot.w as f32, self.shot.h as f32);
        let k = (STAGE[2] / sw).min(STAGE[3] / sh);
        let (w, h) = (sw * k, sh * k);
        let (x, y) = (STAGE[0] + (STAGE[2] - w) * 0.5, STAGE[1] + (STAGE[3] - h) * 0.5);
        g.rect(x + 8.0, y + 8.0, x + w + 14.0, y + h + 14.0, AZURE);
        g.rect(x - 4.0, y - 4.0, x + w + 4.0, y + h + 4.0, WHITE);
        let snap = |v: f32| (v * f.scale).round() as i32;
        let area = [snap(x + mx), window[1] - snap(y + h + my), snap(w), snap(h)];
        self.demo.overlay.style = s.style;
        if !self.demo.frame(g, dt, area) {
            self.demo = Demo::new(self.shot, s.style);
        }
    }

    /// Своя рамка окна вместо системной: кромка и три кнопки.
    fn draw_chrome(&self, g: &mut Gfx) {
        let [mx, my] = self.margin;
        let (x0, y0, x1, y1) = (-mx, -my, SIZE[0] + mx, SIZE[1] + my);
        if !self.maximized {
            let b = 2.0;
            g.rect(x0, y0, x1, y0 + b, AZURE);
            g.rect(x0, y1 - b, x1, y1, AZURE);
            g.rect(x0, y0, x0 + b, y1, AZURE);
            g.rect(x1 - b, y0, x1, y1, AZURE);
        }
        let id = Xf::new(0.0, 0.0, 0.0, 1.0);
        let hover = self.caption_under_mouse();
        // Подложка со скосом слева, справа уходит за край окна.
        let left = self.caption_area(Caption::Minimize)[0];
        g.slab(id, left - 16.0, y0, x1 - left + 30.0, CAPTION[1], 9.0, fade(INK, 0.93));
        for c in CAPTIONS {
            let [x, y, w, h] = self.caption_area(c);
            let lit = hover == Some(c);
            let look = g.look;
            if lit {
                if c == Caption::Close {
                    g.look = Look::PLAIN; // закрытие красное при любом оттенке
                }
                let back = if c == Caption::Close { RED } else { WHITE };
                g.slab(id, x - 7.0, y, w, h, 9.0, back);
                g.look = look;
            }
            let ink = if lit && c != Caption::Close { NAVY } else { WHITE };
            let (cx, cy, r) = (x + w * 0.5 - 2.0, y + h * 0.5, 5.5);
            let t = 2.2;
            let frame = |g: &mut Gfx, x: f32, y: f32, r: f32| {
                let p = [[x - r, y - r], [x + r, y - r], [x + r, y + r], [x - r, y + r]];
                for i in 0..4 {
                    g.line(p[i], p[(i + 1) % 4], t, ink);
                }
            };
            match c {
                Caption::Minimize => g.line([cx - r, cy + r - 1.0], [cx + r, cy + r - 1.0], t, ink),
                Caption::Maximize if self.maximized => {
                    frame(g, cx - 1.5, cy + 1.5, r - 1.5);
                    g.line([cx - 2.0, cy - r], [cx + r, cy - r], t, ink);
                    g.line([cx + r, cy - r], [cx + r, cy + 2.0], t, ink);
                }
                Caption::Maximize => frame(g, cx, cy, r),
                Caption::Close => {
                    g.line([cx - r, cy - r], [cx + r, cy + r], t, ink);
                    g.line([cx - r, cy + r], [cx + r, cy - r], t, ink);
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_item(
        &self, g: &mut Gfx, item: Item, s: &Settings, active: Option<HotKey>, state: &update::State,
        link: &discord::Status,
    ) {
        let id = Xf::new(0.0, 0.0, 0.0, 1.0);
        let [x, y, w, h] = item.area();
        let lit = self.focus == item;
        let (back, ink) = if lit { (WHITE, NAVY) } else { (fade(INK, if x > 500.0 { 0.9 } else { 0.0 }), WHITE) };
        let base = y + h * 0.5 + 10.0;
        let skew = h * 0.26;
        let right = |g: &mut Gfx, px: f32, base: f32, t: &str| {
            let at = x + w - 20.0 - g.text_width(Face::Black, px, t);
            g.text(id, at, base, Face::Black, px, t, ink);
        };
        // Подложка: у выбранной строки — белая с лазурной тенью.
        if lit {
            g.slab(id, x + 6.0, y + 6.0, w - skew, h, skew, AZURE);
        }
        g.slab(id, x, y, w - skew, h, skew, back);

        let mut copy = s.clone();
        if let Some((v, (lo, hi))) = item.slider(&mut copy.style) {
            g.text(id, x + 24.0, base, Face::Black, 29.0, item.label(), ink);
            let (v, k) = (*v, (*v - lo) / (hi - lo));
            let (x0, x1, m) = (x + TRACK.0, x + TRACK.1, y + h * 0.5);
            if item == Hue {
                const N: usize = 36;
                let look = g.look;
                for i in 0..N {
                    let at = |i: usize| x0 + (x1 - x0) * i as f32 / N as f32;
                    g.look = Look::new(i as f32 / N as f32 * 360.0, 1.0, 0.0, false);
                    g.rect(at(i), m - 5.0, at(i + 1), m + 5.0, AZURE);
                }
                g.look = look;
            } else {
                g.rect(x0, m - 3.0, x1, m + 3.0, fade(AZURE, 0.45));
                g.rect(x0, m - 3.0, x0 + (x1 - x0) * k, m + 3.0, AZURE);
            }
            g.slab(id, x0 + (x1 - x0) * k - 7.0, m - 13.0, 10.0, 26.0, 6.0, ink);
            let text = match item {
                Hue => format!("{v:.0}°"),
                Speed => format!("{v:.2}×"),
                Spokes => format!("{v:.0}"),
                _ => format!("{:.0}%", v * 100.0),
            };
            return right(g, 27.0, base, &text);
        }
        if let Some(on) = item.toggle(&mut copy).map(|v| *v) {
            g.text(id, x + 24.0, base, Face::Black, 29.0, item.label(), ink);
            right(g, 27.0, base, if on { "ВКЛ" } else { "ВЫКЛ" });
            g.slab(id, x + w - 112.0, y + 11.0, 18.0, h - 22.0, 6.0, ink);
            if !on {
                g.slab(id, x + w - 109.0, y + 13.5, 13.0, h - 27.0, 4.5, if lit { WHITE } else { INK });
            }
            return;
        }
        match item {
            Hotkey => {
                g.text(id, x + 24.0, base, Face::Black, 29.0, item.label(), ink);
                let (text, k) = match &self.capture {
                    // Мигает, пока ждёт нажатия.
                    Some(c) => (
                        c.held.map_or_else(|| modifiers_name(self.mods) + "...", |k| hotkey_name(&k)),
                        0.6 + 0.4 * (self.now * 6.0).sin(),
                    ),
                    None => (active.map_or("нет".into(), |k| hotkey_name(&k)), 1.0),
                };
                let text = text.to_uppercase();
                let px = 31.0;
                let tw = g.text_width(Face::Black, px, &text);
                g.slab(id, x + w - tw - 64.0, y + 7.0, tw + 36.0, h - 14.0, 11.0, fade(AZURE, k));
                g.text(id, x + w - tw - 40.0, base + 2.0, Face::Black, px, &text, WHITE);
            }
            Folder => {
                g.text(id, x + 24.0, base, Face::Black, 29.0, item.label(), ink);
                let dir = s.folder();
                let mut end = x + w - 20.0;
                if folder::in_cloud(&dir) {
                    let tw = g.text_width(Face::Black, 22.0, "ONEDRIVE");
                    g.slab(id, end - tw - 24.0, y + 5.0, tw + 18.0, h - 10.0, 7.0, AZURE);
                    g.text(id, end - tw - 10.0, base - 2.5, Face::Black, 22.0, "ONEDRIVE", WHITE);
                    end -= tw + 40.0;
                }
                let from = x + 48.0 + g.text_width(Face::Black, 29.0, item.label());
                let path = fit_end(g, &dir.to_string_lossy(), 24.0, end - from);
                let at = end - g.text_width(Face::Semi, 24.0, &path);
                g.text(id, at, base - 2.0, Face::Semi, 24.0, &path, if lit { NAVY } else { CYAN });
            }
            Site => {
                g.text(id, x + 24.0, base, Face::Black, 29.0, item.label(), ink);
                let text = match (link.link, &link.problem) {
                    (_, Some(_)) => "ОШИБКА",
                    (Link::Off, _) => "НАСТРОИТЬ",
                    (Link::Checking, _) => "ПРОВЕРЯЮ...",
                    (Link::On, _) => "DISCORD ПОДКЛЮЧЁН",
                };
                right(g, 27.0, base, text);
            }
            Update => {
                use update::State::*;
                let (text, button) = match state {
                    Idle => ("Новые версии с GitHub".into(), "ПРОВЕРИТЬ"),
                    Checking => ("Проверяю...".into(), "ЖДИ"),
                    Latest => ("Новых версий нет".into(), "ПРОВЕРИТЬ"),
                    Available(v) => (format!("Вышла версия {v}"), "ОБНОВИТЬ"),
                    Loading(p) => (format!("Загрузка: {p}%"), "ЖДИ"),
                    Ready(v) => (format!("Готова версия {v}"), "ПЕРЕЗАПУСТИТЬ"),
                    Failed(_) => ("Не получилось".into(), "ПОВТОРИТЬ"),
                };
                let tw = g.text_width(Face::Black, 27.0, button);
                g.text(id, x + (w - tw) * 0.5, base, Face::Black, 27.0, button, ink);
                let left = AutoUpdate.area()[0];
                g.slab(id, left, y, x - left - 22.0, h, skew, fade(INK, 0.9));
                g.text(id, left + 24.0, base - 2.0, Face::Semi, 24.0, &text, CYAN);
            }
            Shoot | Shots => {
                let tw = g.text_width(Face::Black, 38.0, item.label());
                g.text(id, x + (w - tw) * 0.5, y + h * 0.5 + 13.5, Face::Black, 38.0, item.label(), ink);
            }
            Errors => {
                let at = x + w - 20.0 - g.text_width(Face::Black, 29.0, item.label());
                g.text(id, at, base, Face::Black, 29.0, item.label(), if lit { NAVY } else { CYAN });
            }
            _ => g.text(id, x + 24.0, base, Face::Black, 29.0, item.label(), if lit { NAVY } else { CYAN }),
        }
    }
}

/// Обрезает строку с многоточием, чтобы она уместилась по ширине.
pub fn fit(g: &Gfx, s: &str, px: f32, width: f32) -> String {
    if g.text_width(Face::Semi, px, s) <= width {
        return s.into();
    }
    let mut out: String = s.into();
    while !out.is_empty() && g.text_width(Face::Semi, px, &out) + g.text_width(Face::Semi, px, "...") > width {
        out.pop();
    }
    out + "..."
}

/// То же, но обрезает начало: у пути важнее конец.
fn fit_end(g: &Gfx, s: &str, px: f32, width: f32) -> String {
    let wide = |s: &str| g.text_width(Face::Semi, px, s) > width;
    if !wide(s) {
        return s.into();
    }
    let cut = |whole: bool| {
        let starts = s.char_indices().filter(|(_, c)| !whole || *c == '\\');
        starts.map(|(i, _)| format!("...{}", &s[i..])).find(|t| !wide(t))
    };
    // По границе папки, а если и последняя не влезла — как получится.
    cut(true).or_else(|| cut(false)).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use global_hotkey::hotkey::Code;

    fn launcher() -> (Launcher, Settings) {
        (Launcher::new(Rect { x: 0, y: 0, w: 1920, h: 1080 }, Style::default()), Settings::default())
    }
    fn click(l: &mut Launcher, s: &mut Settings, item: Item) -> Option<Action> {
        let [x, y, w, h] = item.area();
        l.move_mouse([x + w * 0.5, y + h * 0.5], s);
        assert_eq!(l.press(s), None, "до отпускания ничего не происходит");
        l.release(s)
    }

    #[test]
    fn items_fit_the_window_and_do_not_overlap() {
        for (n, a) in ITEMS.iter().enumerate() {
            let [x, y, w, h] = a.area();
            assert!(x >= 0.0 && y >= 0.0 && x + w <= SIZE[0] && y + h <= SIZE[1], "{a:?}");
            for b in &ITEMS[n + 1..] {
                let [p, q, r, t] = b.area();
                assert!(x + w <= p || p + r <= x || y + h <= q || q + t <= y, "{a:?} и {b:?}");
            }
        }
    }

    #[test]
    fn toggles_sliders_and_reset() {
        let (mut l, mut s) = launcher();
        assert_eq!(click(&mut l, &mut s, Flash), Some(Action::Save));
        assert!(!s.style.flash);

        click(&mut l, &mut s, Speed);
        l.press(&mut s);
        l.move_mouse([5000.0, 0.0], &mut s); // за край окна
        assert_eq!(s.style.speed, Style::SPEED.1);
        assert_eq!(l.release(&mut s), Some(Action::Save));
        l.move_mouse([0.0, 0.0], &mut s);
        assert_eq!(s.style.speed, Style::SPEED.1, "кнопка уже отпущена");
        assert_eq!(l.key(KeyCode::ArrowLeft, true, &mut s), Some(Action::Save));
        assert!((s.style.speed - 2.45).abs() < 1e-4);

        assert_eq!(click(&mut l, &mut s, Folder), Some(Action::PickFolder));
        assert_eq!(click(&mut l, &mut s, Errors), Some(Action::OpenLog));
        assert_eq!(click(&mut l, &mut s, AutoStart), Some(Action::Save));
        assert!(s.autostart);
        s.auto_update = false;
        click(&mut l, &mut s, Reset);
        assert_eq!(s, Settings { auto_update: false, autostart: true, ..Settings::default() });
    }

    #[test]
    fn hotkey_is_bound_on_release() {
        let (mut l, mut s) = launcher();
        assert_eq!(click(&mut l, &mut s, Hotkey), Some(Action::StartCapture));
        l.set_modifiers(Modifiers::CONTROL);
        assert_eq!(l.key(KeyCode::ControlLeft, true, &mut s), None);
        assert_eq!(l.key(KeyCode::KeyS, true, &mut s), None);
        l.set_modifiers(Modifiers::empty()); // Ctrl отпустили раньше буквы
        let want = HotKey::new(Some(Modifiers::CONTROL), Code::KeyS);
        assert_eq!(l.key(KeyCode::KeyS, false, &mut s), Some(Action::Bind(want)));
    }

    #[test]
    fn window_buttons_and_dragging() {
        for margin in [[0.0, 0.0], [75.0, 0.0], [0.0, 300.0]] {
            for page in [false, true] {
                let (mut l, mut s) = launcher();
                l.margin = margin;
                l.now = 5.0;
                if page {
                    l.gallery = Some(Gallery::new(Vec::new(), Default::default(), true));
                }
                for (c, want) in CAPTIONS.into_iter().zip([Action::Minimize, Action::Maximize, Action::Close]) {
                    let [x, y, w, h] = l.caption_area(c);
                    l.move_mouse([x + w * 0.5, y + h * 0.5], &mut s);
                    assert_eq!(l.press(&mut s), None);
                    assert_eq!(l.release(&mut s), Some(want));
                }
                l.move_mouse([300.0, 10.0], &mut s);
                assert_eq!(l.press(&mut s), Some(Action::Drag));
                assert_eq!(l.release(&mut s), None);
                assert_eq!(l.press(&mut s), Some(Action::Maximize), "два раза подряд");
                assert_eq!(l.press(&mut s), Some(Action::Drag), "третий — снова тащим");
            }
        }
    }

    #[test]
    fn title_area_does_not_cover_items() {
        let (mut l, _) = launcher();
        for item in ITEMS {
            let [x, y, w, h] = item.area();
            for p in [[x, y], [x + w - 1.0, y], [x, y + h - 1.0], [x + w - 1.0, y + h - 1.0]] {
                l.mouse = p;
                assert!(!l.on_bar() && l.caption_under_mouse().is_none(), "{item:?}");
            }
        }
    }

    #[test]
    fn any_window_keeps_proportions() {
        assert_eq!(Frame::new([1120, 680]), Frame { scale: 1.0, margin: [0.0; 2] });
        // Развёрнуто на экране 1920×1080 с панелью задач, и на вертикальном мониторе.
        for window in [[1920, 1027], [1080, 1850]] {
            let f = Frame::new(window);
            let [x, y] = f.margin;
            assert!(x >= 0.0 && y >= 0.0 && x.min(y) < 0.01, "поля только с двух сторон");
            let [cx, cy] = f.point(window[0] as f64 / 2.0, window[1] as f64 / 2.0);
            assert!((cx - SIZE[0] / 2.0).abs() < 0.01 && (cy - SIZE[1] / 2.0).abs() < 0.01);
        }
    }

    #[test]
    fn gallery_opens_and_escape_returns_instead_of_closing() {
        let (mut l, mut s) = launcher();
        assert_eq!(click(&mut l, &mut s, Shots), Some(Action::OpenGallery));
        l.gallery = Some(Gallery::new(Vec::new(), Default::default(), true));
        assert_eq!(l.key(KeyCode::Escape, true, &mut s), None);
        assert!(l.gallery.is_none());
        assert_eq!(l.key(KeyCode::Escape, true, &mut s), Some(Action::Close));
    }

    #[test]
    fn site_page_opens_from_the_row_and_from_the_gallery() {
        let (mut l, mut s) = launcher();
        assert_eq!(click(&mut l, &mut s, Site), None);
        assert!(l.site.is_some());
        l.set_modifiers(Modifiers::CONTROL);
        assert_eq!(l.key(KeyCode::KeyV, true, &mut s), Some(Action::PasteWebhook));
        l.set_modifiers(Modifiers::empty());
        assert_eq!(l.key(KeyCode::Escape, true, &mut s), None);
        assert!(l.site.is_none());
        l.gallery = Some(Gallery::new(Vec::new(), Default::default(), false));
        assert_eq!(l.choose(Some(Choice::NoSite)), None);
        assert!(l.site.is_some() && l.gallery.is_none());
    }

    #[test]
    fn leaving_a_button_cancels_the_click() {
        let (mut l, mut s) = launcher();
        let [x, y, ..] = Shoot.area();
        l.move_mouse([x + 5.0, y + 5.0], &mut s);
        l.press(&mut s);
        l.move_mouse([x + 5.0, y - 20.0], &mut s);
        assert_eq!(l.release(&mut s), None);
    }

    #[test]
    fn single_key_needs_no_modifier() {
        for (code, key) in [(KeyCode::KeyS, Code::KeyS), (KeyCode::Space, Code::Space), (KeyCode::Backquote, Code::Backquote)] {
            let (mut l, mut s) = launcher();
            click(&mut l, &mut s, Hotkey);
            assert_eq!(l.key(code, true, &mut s), None);
            assert_eq!(l.key(code, false, &mut s), Some(Action::Bind(HotKey::new(None, key))));
        }
    }

    #[test]
    fn print_screen_comes_without_a_press() {
        let (mut l, mut s) = launcher();
        click(&mut l, &mut s, Hotkey);
        let want = HotKey::new(None, Code::PrintScreen);
        assert_eq!(l.key(KeyCode::PrintScreen, false, &mut s), Some(Action::Bind(want)));
    }

    #[test]
    fn capture_can_be_cancelled() {
        for how in 0..3 {
            let (mut l, mut s) = launcher();
            click(&mut l, &mut s, Hotkey);
            let got = match how {
                0 => l.key(KeyCode::Escape, true, &mut s),
                1 => l.press(&mut s),
                _ => l.blur(),
            };
            assert_eq!(got, Some(Action::StopCapture));
            assert_eq!(l.key(KeyCode::F9, true, &mut s), None);
            assert_eq!(l.key(KeyCode::F9, false, &mut s), None);
        }
    }
}
