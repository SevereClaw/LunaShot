//! Сохранение в PNG по папкам и копирование в буфер обмена.
use chrono::{DateTime, Datelike, Local};
use std::{
    borrow::Cow,
    fs::{self, File},
    io::{BufWriter, Write},
    path::{Path, PathBuf},
};

pub struct Outcome {
    pub file: Result<PathBuf, String>,
    pub clipboard: Result<(), String>,
}

pub fn folder() -> PathBuf {
    dirs::picture_dir()
        .or_else(dirs::home_dir)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Lunashot")
}

/// Папка снимка: `2026-12 Декабрь\Chrome`. Цифры впереди, чтобы месяцы шли по порядку.
fn shelf(at: DateTime<Local>, app: &str) -> PathBuf {
    const MONTHS: [&str; 12] = [
        "Январь", "Февраль", "Март", "Апрель", "Май", "Июнь", "Июль", "Август", "Сентябрь",
        "Октябрь", "Ноябрь", "Декабрь",
    ];
    let month = format!("{} {}", at.format("%Y-%m"), MONTHS[at.month0() as usize]);
    Path::new(&month).join(app)
}

pub fn deliver(rgba: Vec<u8>, w: u32, h: u32, app: &str) -> Outcome {
    let clipboard = arboard::Clipboard::new()
        .and_then(|mut c| {
            c.set_image(arboard::ImageData {
                width: w as usize,
                height: h as usize,
                bytes: Cow::Borrowed(&rgba),
            })
        })
        .map_err(|e| e.to_string());
    Outcome { file: save(&folder(), app, Local::now(), &rgba, w, h), clipboard }
}

fn save(root: &Path, app: &str, at: DateTime<Local>, rgba: &[u8], w: u32, h: u32) -> Result<PathBuf, String> {
    let dir = root.join(shelf(at, app));
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let stamp = at.format("%Y-%m-%d_%H-%M-%S").to_string();
    // create_new: существующий файл никогда не перезаписывается.
    for n in 0..1000 {
        let name = if n == 0 { format!("{stamp}.png") } else { format!("{stamp}_{n}.png") };
        let path = dir.join(name);
        match File::options().write(true).create_new(true).open(&path) {
            Ok(f) => {
                return match write_png(f, rgba, w, h) {
                    Ok(()) => Ok(path),
                    Err(e) => {
                        let _ = fs::remove_file(&path); // недописанный файл
                        Err(e)
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.to_string()),
        }
    }
    Err("не удалось подобрать имя файла".into())
}

pub fn write_png(f: File, rgba: &[u8], w: u32, h: u32) -> Result<(), String> {
    let mut out = BufWriter::new(f);
    let mut enc = png::Encoder::new(&mut out, w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.set_compression(png::Compression::Fast);
    let mut wr = enc.write_header().map_err(|e| e.to_string())?;
    wr.write_image_data(rgba).map_err(|e| e.to_string())?;
    wr.finish().map_err(|e| e.to_string())?;
    out.flush().map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn shots_are_sorted_by_month_and_program_and_never_overwritten() {
        let root = std::env::temp_dir().join(format!("lunashot-output-{}", std::process::id()));
        let at = Local.with_ymd_and_hms(2026, 3, 9, 1, 2, 3).unwrap();
        let shot = |app: &str| save(&root, app, at, &[255; 4], 1, 1).unwrap();
        let month = root.join("2026-03 Март");
        assert_eq!(shot("Chrome"), month.join("Chrome").join("2026-03-09_01-02-03.png"));
        assert_eq!(shot("Chrome"), month.join("Chrome").join("2026-03-09_01-02-03_1.png"));
        assert_eq!(shot("Рабочий стол"), month.join("Рабочий стол").join("2026-03-09_01-02-03.png"));
        fs::remove_dir_all(root).unwrap();
    }
}
