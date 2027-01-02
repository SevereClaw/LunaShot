//! Подписи к снимкам для сайта: имя файла → текст. Лежат рядом с копиями снимков,
//! оттуда их читают и CyberSite на этом компьютере, и отправка через Discord.
use serde_json::{Map, Value};
use std::{collections::HashMap, fs, io::ErrorKind, path::Path};

/// Сколько букв помещается на карточке сайта.
pub const LONGEST: usize = 80;
const FILE: &str = "captions.json";

/// Одна строка без лишних пробелов.
pub fn clean(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    line.chars().filter(|c| !c.is_control()).take(LONGEST).collect::<String>().trim_end().into()
}

/// Нет файла — нет и подписей. Нечитаемый файл — ошибка: иначе новая подпись стёрла бы остальные.
pub fn load(dir: &Path) -> Result<HashMap<String, String>, String> {
    let text = match fs::read_to_string(dir.join(FILE)) {
        Ok(t) => t,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(HashMap::new()),
        Err(e) => return Err(e.to_string()),
    };
    let all: Map<String, Value> = serde_json::from_str(&text).map_err(|e| format!("{FILE}: {e}"))?;
    Ok(all.into_iter().filter_map(|(name, v)| Some((name, v.as_str()?.to_string()))).collect())
}

/// Пустой текст убирает подпись.
pub fn set(dir: &Path, name: &str, text: &str) -> Result<(), String> {
    let mut all = load(dir)?;
    match clean(text) {
        t if t.is_empty() => all.remove(name),
        t => all.insert(name.into(), t),
    };
    let all: Map<String, Value> = all.into_iter().map(|(name, text)| (name, text.into())).collect();
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let (file, tmp) = (dir.join(FILE), dir.join("captions.tmp"));
    fs::write(&tmp, Value::from(all).to_string()).and_then(|()| fs::rename(&tmp, &file)).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn captions_are_kept_and_taken_back() {
        let dir = std::env::temp_dir().join(format!("lunashot-captions-{}", std::process::id()));
        assert!(load(&dir).unwrap().is_empty());
        set(&dir, "a.png", "  Последняя \n улика ").unwrap();
        set(&dir, "b.png", &"я".repeat(200)).unwrap();
        let all = load(&dir).unwrap();
        assert_eq!(all["a.png"], "Последняя улика");
        assert_eq!(all["b.png"].chars().count(), LONGEST);
        set(&dir, "a.png", " ").unwrap();
        assert_eq!(load(&dir).unwrap().len(), 1);
        fs::write(dir.join(FILE), "{").unwrap();
        assert!(set(&dir, "a.png", "х").is_err(), "остальные подписи не стираются");
        fs::remove_dir_all(dir).unwrap();
    }
}
