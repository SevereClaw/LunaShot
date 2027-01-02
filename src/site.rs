//! Страница лаунчера «Снимки на сайт»: гайд по подключению Discord и место для ссылки.
use crate::{
    discord::{Link, Status},
    gfx::{fade, Face, Gfx, Xf},
    launcher::fit,
    scene::{AZURE, CYAN, INK, NAVY, WHITE},
};
use winit::keyboard::KeyCode;

/// Гайд: что сделать и где это найти.
const STEPS: [(&str, &str); 5] = [
    ("СОЗДАЙ ЗАКРЫТЫЙ КАНАЛ В DISCORD", "На своём сервере, например «снимки-для-сайта». Чужие его видеть не должны."),
    ("ПУСТИ ТУДА БОТА CYBERSITE", "Настройки канала / Права доступа: «Просматривать канал», «Читать историю сообщений»."),
    ("СКОПИРУЙ ССЫЛКУ ВЕБХУКА", "Настройки канала / Интеграции / Вебхуки / Новый вебхук / «Копировать URL вебхука»."),
    ("ВСТАВЬ ЕЁ СЮДА", "Кнопка «Вставить ссылку» ниже или Ctrl+V. По этой ссылке Lunashot отправляет снимки в канал."),
    ("УКАЖИ КАНАЛ В CYBERSITE", "Правой кнопкой по каналу / «Копировать ссылку». В CyberSite её место — «Канал со снимками»."),
];

#[derive(Clone, Copy, Debug, PartialEq)]
enum Target {
    Paste,
    Back,
    Off,
}
use Target::*;
const TARGETS: [Target; 3] = [Paste, Back, Off];

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Choice {
    Back,
    /// Взять ссылку из буфера обмена.
    Paste,
    Disconnect,
}

pub struct Page {
    focus: Target,
    mouse: [f32; 2],
    pressed: Option<Target>,
}

impl Target {
    fn area(self) -> [f32; 4] {
        match self {
            Paste => [40.0, 500.0, 1040.0, 50.0], // всё поле вместе с кнопкой
            Back => [38.0, 622.0, 160.0, 42.0],
            Off => [214.0, 622.0, 260.0, 42.0],
        }
    }
    fn choice(self) -> Choice {
        match self {
            Paste => Choice::Paste,
            Back => Choice::Back,
            Off => Choice::Disconnect,
        }
    }
}

impl Page {
    pub fn new() -> Self {
        Page { focus: Paste, mouse: [-1.0; 2], pressed: None }
    }

    fn under_mouse(&self) -> Option<Target> {
        let [mx, my] = self.mouse;
        TARGETS.into_iter().find(|t| {
            let [x, y, w, h] = t.area();
            mx >= x && mx < x + w && my >= y && my < y + h
        })
    }

    pub fn move_mouse(&mut self, to: [f32; 2]) {
        self.mouse = to;
        if self.pressed.is_none() {
            self.focus = self.under_mouse().unwrap_or(self.focus);
        }
    }

    pub fn press(&mut self) {
        self.pressed = self.under_mouse();
        self.focus = self.pressed.unwrap_or(self.focus);
    }

    pub fn release(&mut self) -> Option<Choice> {
        let t = self.pressed.take()?;
        (self.under_mouse() == Some(t)).then(|| t.choice())
    }

    pub fn blur(&mut self) {
        self.pressed = None;
    }

    pub fn key(&mut self, code: KeyCode, ctrl: bool) -> Option<Choice> {
        let at = TARGETS.iter().position(|t| *t == self.focus).unwrap_or(0);
        let step = match code {
            KeyCode::KeyV if ctrl => return Some(Choice::Paste),
            KeyCode::Escape | KeyCode::Backspace => return Some(Choice::Back),
            KeyCode::Enter | KeyCode::NumpadEnter | KeyCode::Space => return Some(self.focus.choice()),
            KeyCode::Tab | KeyCode::ArrowDown | KeyCode::ArrowRight => 1,
            KeyCode::ArrowUp | KeyCode::ArrowLeft => TARGETS.len() - 1,
            _ => return None,
        };
        self.focus = TARGETS[(at + step) % TARGETS.len()];
        None
    }

    pub fn draw(&self, g: &mut Gfx, size: [f32; 2], [mx, my]: [f32; 2], status: &Status, note: Option<&str>) {
        let id = Xf::new(0.0, 0.0, 0.0, 1.0);
        g.rect(-mx, -my, size[0] + mx, size[1] + my, fade(INK, 0.86));
        let title = "СНИМКИ НА САЙТ";
        let tw = g.text_width(Face::Black, 66.0, title);
        g.slab(id, -20.0 - mx, 24.0, tw + 100.0 + mx, 84.0, 24.0, AZURE);
        g.slab(id, -20.0 - mx, 18.0, tw + 90.0 + mx, 84.0, 24.0, WHITE);
        g.text(id, 40.0, 84.0, Face::Black, 66.0, title, NAVY);
        let x = tw + 124.0;
        g.text(id, x, 60.0, Face::Semi, 24.0, "Нужно, если CyberSite на другом компьютере.", CYAN);
        g.text(id, x, 88.0, Face::Semi, 24.0, "Если на этом, снимки дойдут и без Discord.", WHITE);

        for (i, (head, text)) in STEPS.iter().enumerate() {
            let y = 128.0 + i as f32 * 72.0;
            g.slab(id, 40.0, y, 46.0, 58.0, 14.0, AZURE);
            let n = (i + 1).to_string();
            let nw = g.text_width(Face::Black, 42.0, &n);
            g.text(id, 70.0 - nw * 0.5, y + 43.0, Face::Black, 42.0, &n, WHITE);
            g.text(id, 120.0, y + 25.0, Face::Black, 30.0, head, WHITE);
            g.text(id, 120.0, y + 52.0, Face::Semi, 24.0, &fit(g, text, 24.0, 960.0), fade(WHITE, 0.8));
        }

        // Поле: слева что подключено, справа кнопка.
        let [x, y, w, h] = Paste.area();
        let lit = self.focus == Paste;
        if lit {
            g.slab(id, x + 6.0, y + 6.0, w - 13.0, h, 13.0, AZURE);
        }
        g.slab(id, x, y, w - 13.0, h, 13.0, if lit { WHITE } else { fade(AZURE, 0.3) });
        let on = status.link == Link::On;
        let (field, button) = match status.link {
            Link::Off => ("Здесь будет ссылка вебхука".to_string(), "ВСТАВИТЬ ССЫЛКУ"),
            Link::Checking => ("Проверяю ссылку...".into(), "ЖДИ"),
            Link::On if status.name.is_empty() => ("Discord подключён".into(), "ЗАМЕНИТЬ ССЫЛКУ"),
            Link::On => (format!("Discord подключён, вебхук «{}»", status.name), "ЗАМЕНИТЬ ССЫЛКУ"),
        };
        let bw = g.text_width(Face::Black, 29.0, button) + 56.0;
        g.slab(id, x + w - bw - 20.0, y + 6.0, bw, h - 12.0, 10.0, AZURE);
        g.text(id, x + w - bw + 13.0, y + 35.0, Face::Black, 29.0, button, WHITE);
        let ink = if lit { NAVY } else { WHITE };
        let field = fit(g, &field, 27.0, w - bw - 80.0);
        g.text(id, x + 28.0, y + 34.0, Face::Semi, 27.0, &field, fade(ink, if on { 1.0 } else { 0.7 }));

        // Что получилось: сначала ответ на действие, потом ошибка, потом обычное состояние.
        let problem = status.problem.as_ref().map(|e| format!("Не получилось: {e}"));
        let loud = note.is_some() || problem.is_some();
        let line = note.map(str::to_string).or(problem).unwrap_or_else(|| match (status.link, status.sent) {
            (Link::On, 0) => "Отметь снимок для сайта: клавиша S при выборе области или страница «Снимки».".into(),
            (Link::On, n) => format!("Снимков в канале: {n}. Убранные с сайта исчезают и оттуда."),
            _ => "Никому не показывай ссылку вебхука: по ней в канал может писать кто угодно.".into(),
        });
        let line = fit(g, &line, 24.0, size[0] - 80.0);
        if loud {
            g.slab(id, -40.0 - mx, 564.0, g.text_width(Face::Semi, 24.0, &line) + 110.0 + mx, 38.0, 10.0, AZURE);
        }
        g.text(id, 40.0, 591.0, Face::Semi, 24.0, &line, if loud { WHITE } else { CYAN });

        self.button(g, Back, "НАЗАД", true);
        self.button(g, Off, "ОТКЛЮЧИТЬ DISCORD", on);
    }

    fn button(&self, g: &mut Gfx, t: Target, text: &str, enabled: bool) {
        let id = Xf::new(0.0, 0.0, 0.0, 1.0);
        let [x, y, w, h] = t.area();
        let lit = self.focus == t && enabled;
        if lit {
            g.slab(id, x + 6.0, y + 6.0, w - 11.0, h, 11.0, AZURE);
        }
        let back = if lit { WHITE } else { fade(AZURE, if enabled { 0.75 } else { 0.22 }) };
        g.slab(id, x, y, w - 11.0, h, 11.0, back);
        let tw = g.text_width(Face::Black, 28.0, text);
        let ink = if lit { NAVY } else { fade(WHITE, if enabled { 1.0 } else { 0.55 }) };
        g.text(id, x + (w - tw) * 0.5, y + 31.0, Face::Black, 28.0, text, ink);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guide_is_not_cut() {
        let bytes: &[u8] = include_bytes!("../assets/FiraSansExtraCondensed-SemiBoldItalic.ttf");
        let font = fontdue::Font::from_bytes(bytes, Default::default()).unwrap();
        for (_, text) in STEPS {
            let w: f32 = text.chars().map(|c| font.metrics(c, 24.0).advance_width).sum();
            assert!(w <= 960.0, "{text}: {w}");
        }
    }

    #[test]
    fn link_is_pasted_by_click_and_by_keys() {
        let mut p = Page::new();
        for t in TARGETS {
            let [x, y, w, h] = t.area();
            p.move_mouse([x + w * 0.5, y + h * 0.5]);
            p.press();
            assert_eq!(p.release(), Some(t.choice()));
            p.press();
            p.move_mouse([5.0, 5.0]); // передумали
            assert_eq!(p.release(), None);
        }
        assert_eq!(p.key(KeyCode::KeyV, false), None);
        assert_eq!(p.key(KeyCode::KeyV, true), Some(Choice::Paste));
        assert_eq!(p.key(KeyCode::Escape, false), Some(Choice::Back));
        p.focus = Off;
        assert_eq!(p.key(KeyCode::Tab, false), None);
        assert_eq!(p.key(KeyCode::Enter, false), Some(Choice::Paste));
    }
}
