//! Настройки: оформление, клавиша снимка, обновления. Хранятся строками «ключ = значение».
use crate::{gfx::Look, output};
use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use std::{fs, path::{Path, PathBuf}};

/// Всё, что меняет вид оверлея.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Style {
    pub hue: f32,        // поворот оттенка в градусах, 0 — исходный синий
    pub saturation: f32, // 0 — чёрно-белый
    pub speed: f32,
    pub water: f32, // яркость бликов
    pub spokes: f32, // лучей у трещины: чем больше, тем мельче осколки
    pub sound: f32, // громкость, 0 — тишина
    pub animation: bool,
    pub flash: bool,
    pub band: bool,
    pub bubbles: bool,
    pub hint: bool, // подсказка внизу при выборе области
    pub elsewhere: bool, // итог снимка — на соседнем мониторе
}

impl Style {
    pub const HUE: (f32, f32) = (0.0, 360.0);
    pub const SATURATION: (f32, f32) = (0.0, 1.5);
    pub const SPEED: (f32, f32) = (0.5, 2.5);
    pub const WATER: (f32, f32) = (0.0, 2.0);
    pub const SOUND: (f32, f32) = (0.0, 1.0);
    pub const SPOKES: (f32, f32) = (9.0, 27.0);

    pub fn look(&self) -> Look {
        Look::new(self.hue, self.saturation, self.water, self.bubbles)
    }
}

impl Default for Style {
    fn default() -> Self {
        Style {
            hue: 0.0,
            saturation: 1.0,
            speed: 1.0,
            water: 1.0,
            spokes: 15.0,
            sound: 0.5,
            animation: true,
            flash: true,
            band: true,
            bubbles: true,
            hint: true,
            elsewhere: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub style: Style,
    pub hotkey: HotKey,
    pub auto_update: bool,
    /// Запуск вместе с Windows. В файл не пишется: хранит его реестр.
    pub autostart: bool,
    /// Своя папка для снимков; `None` — «Изображения\Lunashot».
    pub folder: Option<PathBuf>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            style: Style::default(),
            hotkey: HotKey::new(None, Code::PrintScreen),
            auto_update: true,
            autostart: false,
            folder: None,
        }
    }
}

pub fn path() -> PathBuf {
    dirs::config_dir().unwrap_or_else(|| PathBuf::from(".")).join("Lunashot").join("settings.txt")
}

impl Settings {
    pub fn load(path: &Path) -> Self {
        fs::read_to_string(path).map_or_else(|_| Self::default(), |s| Self::parse(&s))
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        let dir = path.parent().ok_or("некуда сохранить настройки")?;
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        // Через временный файл: обрыв записи не испортит прежние настройки.
        let tmp = path.with_extension("tmp");
        fs::write(&tmp, self.format()).map_err(|e| e.to_string())?;
        fs::rename(&tmp, path).map_err(|e| e.to_string())
    }

    /// Куда сохранять снимки.
    pub fn folder(&self) -> PathBuf {
        self.folder.clone().unwrap_or_else(output::default_folder)
    }

    fn format(&self) -> String {
        let s = &self.style;
        let folder = self.folder.as_ref().map_or(String::new(), |f| format!("folder = {}\n", f.display()));
        folder + &format!(
            "hotkey = {}\nauto_update = {}\nhue = {}\nsaturation = {}\nspeed = {}\nwater = {}\n\
             spokes = {}\nsound = {}\nanimation = {}\nflash = {}\nband = {}\nbubbles = {}\nhint = {}\nelsewhere = {}\n",
            self.hotkey, self.auto_update, s.hue, s.saturation, s.speed, s.water, s.spokes, s.sound,
            s.animation, s.flash, s.band, s.bubbles, s.hint, s.elsewhere,
        )
    }

    /// Непонятные строки и значения пропускаются: вместо них остаются стандартные.
    fn parse(text: &str) -> Self {
        fn number(to: &mut f32, v: &str, (lo, hi): (f32, f32)) {
            if let Some(n) = v.parse::<f32>().ok().filter(|n| n.is_finite()) {
                *to = n.clamp(lo, hi);
            }
        }
        fn flag(to: &mut bool, v: &str) {
            *to = v.parse().unwrap_or(*to);
        }
        let mut out = Self::default();
        let s = &mut out.style;
        for (key, v) in text.lines().filter_map(|l| l.split_once('=')) {
            let v = v.trim();
            match key.trim() {
                "hotkey" => {
                    if let Some(k) = v.parse().ok() {
                        out.hotkey = k;
                    }
                }
                "folder" => out.folder = Some(PathBuf::from(v)).filter(|p| p.is_absolute()),
                "auto_update" => flag(&mut out.auto_update, v),
                "hue" => number(&mut s.hue, v, Style::HUE),
                "saturation" => number(&mut s.saturation, v, Style::SATURATION),
                "speed" => number(&mut s.speed, v, Style::SPEED),
                "water" => number(&mut s.water, v, Style::WATER),
                "spokes" => number(&mut s.spokes, v, Style::SPOKES),
                "sound" => number(&mut s.sound, v, Style::SOUND),
                "animation" => flag(&mut s.animation, v),
                "flash" => flag(&mut s.flash, v),
                "band" => flag(&mut s.band, v),
                "bubbles" => flag(&mut s.bubbles, v),
                "hint" => flag(&mut s.hint, v),
                "elsewhere" => flag(&mut s.elsewhere, v),
                _ => {}
            }
        }
        out
    }
}

/// Клавиша, которой обычно печатают: занятая снимком, она перестаёт работать в других программах.
pub fn is_typing_key(k: &HotKey) -> bool {
    let name = k.key.to_string();
    let function = name.strip_prefix('F').is_some_and(|n| n.parse::<u8>().is_ok());
    let spare = function || matches!(k.key, Code::PrintScreen | Code::Pause | Code::ScrollLock | Code::Insert);
    !spare && !k.mods.intersects(Modifiers::CONTROL | Modifiers::ALT | Modifiers::META)
}

/// Название сочетания для человека: «Ctrl+Shift+F12».
pub fn hotkey_name(k: &HotKey) -> String {
    let code = k.key.to_string();
    let key = match code.as_str() {
        "PrintScreen" => "PrtScn",
        "ArrowUp" => "Вверх",
        "ArrowDown" => "Вниз",
        "ArrowLeft" => "Влево",
        "ArrowRight" => "Вправо",
        "Space" => "Пробел",
        "Backquote" => "`",
        "Minus" => "-",
        "Equal" => "=",
        "BracketLeft" => "[",
        "BracketRight" => "]",
        "Backslash" => "\\",
        "Semicolon" => ";",
        "Quote" => "'",
        "Comma" => ",",
        "Period" => ".",
        "Slash" => "/",
        c => c.strip_prefix("Key").or_else(|| c.strip_prefix("Digit")).unwrap_or(c),
    };
    modifiers_name(k.mods) + key
}

/// «Ctrl+Shift+» — с плюсом на конце.
pub fn modifiers_name(mods: Modifiers) -> String {
    [
        (Modifiers::CONTROL, "Ctrl+"),
        (Modifiers::ALT, "Alt+"),
        (Modifiers::SHIFT, "Shift+"),
        (Modifiers::META, "Win+"),
    ]
    .iter()
    .filter(|(m, _)| mods.contains(*m))
    .map(|(_, n)| *n)
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_survive_a_round_trip() {
        let s = Settings {
            style: Style {
                hue: 212.5,
                saturation: 0.25,
                speed: 2.0,
                water: 0.0,
                spokes: 27.0,
                sound: 0.0,
                animation: false,
                flash: false,
                band: false,
                bubbles: false,
                hint: false,
                elsewhere: false,
            },
            hotkey: HotKey::new(Some(Modifiers::CONTROL | Modifiers::ALT), Code::Digit4),
            auto_update: false,
            autostart: false,
            folder: Some(r"D:\Мои снимки = 2027".into()),
        };
        let dir = std::env::temp_dir().join(format!("lunashot-settings-{}", std::process::id()));
        let file = dir.join("settings.txt");
        s.save(&file).unwrap();
        s.save(&file).unwrap(); // поверх существующего файла
        assert_eq!(Settings::load(&file), s);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn broken_values_fall_back_to_defaults() {
        let s = Settings::parse("мусор\nhue = NaN\nspeed = 900\nflash = да\nfolder = куда-нибудь\nhotkey = что-то\nband = false");
        let want = Style { speed: Style::SPEED.1, band: false, ..Style::default() };
        assert_eq!(s, Settings { style: want, ..Settings::default() });
        assert_eq!(Settings::load(Path::new("нет такого файла")), Settings::default());
    }

    #[test]
    fn keys_without_modifiers_can_be_saved() {
        for key in [Code::F1, Code::F24, Code::PrintScreen, Code::Pause, Code::KeyA, Code::Digit4, Code::Space, Code::Backquote] {
            let k = HotKey::new(None, key);
            assert_eq!(Settings::parse(&format!("hotkey = {k}")).hotkey, k);
            assert_eq!(k.to_string().parse::<HotKey>().unwrap(), k);
        }
    }

    #[test]
    fn typing_keys_are_recognized() {
        assert!(is_typing_key(&HotKey::new(None, Code::KeyA)));
        assert!(is_typing_key(&HotKey::new(Some(Modifiers::SHIFT), Code::KeyA)));
        assert!(!is_typing_key(&HotKey::new(Some(Modifiers::META), Code::KeyA)));
        assert!(!is_typing_key(&HotKey::new(None, Code::F9)));
        assert!(!is_typing_key(&HotKey::new(None, Code::PrintScreen)));
        let k = HotKey::new(Some(Modifiers::SHIFT | Modifiers::CONTROL), Code::KeyS);
        assert_eq!(hotkey_name(&k), "Ctrl+Shift+S");
    }
}
