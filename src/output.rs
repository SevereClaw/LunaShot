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
    /// Отправка на сайт; `None` — её не просили или файла нет.
    pub site: Option<Result<(), String>>,
}

pub fn folder() -> PathBuf {
    dirs::picture_dir()
        .or_else(dirs::home_dir)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Lunashot")
}

const SITE: &str = "На сайт";

/// Снимки для сайта. За этой папкой следит CyberSite: что в ней лежит, то и на сайте.
pub fn site_folder() -> PathBuf {
    folder().join(SITE)
}

/// Отправлять на сайт есть кому: на компьютере стоит CyberSite.
pub fn site_linked() -> bool {
    dirs::config_dir().is_some_and(|d| d.join("CyberSite").is_dir())
}

/// Последний снимок: в самой папке и в её `месяц\программа`. Имена — это время,
/// поэтому последний по имени и есть самый новый. Копии для сайта не в счёт.
pub fn latest(root: &Path) -> Option<PathBuf> {
    fn collect(dir: &Path, depth: u8, out: &mut Vec<PathBuf>) {
        for p in fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()) {
            if p.is_dir() {
                if depth > 0 && p.file_name().is_some_and(|n| n != SITE) {
                    collect(&p, depth - 1, out);
                }
            } else if p.extension().is_some_and(|e| e == "png") {
                out.push(p);
            }
        }
    }
    let mut shots = Vec::new();
    collect(root, 2, &mut shots);
    shots.into_iter().max_by(|a, b| a.file_name().cmp(&b.file_name()))
}

/// Кладёт копию снимка в папку сайта. Через временное имя: CyberSite не увидит недописанный файл.
pub fn share(file: &Path, dir: &Path) -> Result<PathBuf, String> {
    let to = dir.join(file.file_name().ok_or("у снимка нет имени")?);
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let tmp = to.with_extension("tmp");
    fs::copy(file, &tmp).and_then(|_| fs::rename(&tmp, &to)).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        e.to_string()
    })?;
    Ok(to)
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

pub fn deliver(rgba: Vec<u8>, w: u32, h: u32, app: &str, to_site: bool) -> Outcome {
    let clipboard = arboard::Clipboard::new()
        .and_then(|mut c| {
            c.set_image(arboard::ImageData {
                width: w as usize,
                height: h as usize,
                bytes: Cow::Borrowed(&rgba),
            })
        })
        .map_err(|e| e.to_string());
    let file = save(&folder(), app, Local::now(), &rgba, w, h);
    let site = file.as_ref().ok().filter(|_| to_site).map(|f| share(f, &site_folder()).map(|_| ()));
    Outcome { file, clipboard, site }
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
    fn shared_shot_lands_in_the_site_folder() {
        let dir = std::env::temp_dir().join(format!("lunashot-share-{}", std::process::id()));
        let site = dir.join(SITE);
        let at = |h| Local.with_ymd_and_hms(2026, 3, 9, h, 2, 3).unwrap();
        save(&dir, "Chrome", at(1), &[9, 9, 9, 255], 1, 1).unwrap();
        let first = save(&dir, "Блокнот", at(2), &[1, 2, 3, 255], 1, 1).unwrap(); // папка раньше по алфавиту
        fs::write(dir.join("2026-02-01_00-00-00.png"), "до раскладки по папкам").unwrap();
        fs::write(dir.join("я не снимок.txt"), "").unwrap();
        assert_eq!(latest(&dir), Some(first.clone()));
        let to = share(&first, &site).unwrap();
        assert_eq!(to, site.join(first.file_name().unwrap()));
        assert_eq!(fs::read(&to).unwrap(), fs::read(&first).unwrap());
        share(&first, &site).unwrap(); // второй раз — тот же файл, а не копия
        assert_eq!(fs::read_dir(&site).unwrap().count(), 1, "временных файлов не осталось");
        fs::write(site.join("2030-01-01_00-00-00.png"), "").unwrap();
        assert_eq!(latest(&dir), Some(first), "папка сайта — не снимок");
        assert!(share(&dir.join("нет такого.png"), &site).is_err());
        assert_eq!(fs::read_dir(&site).unwrap().count(), 2);
        fs::remove_dir_all(&dir).unwrap();
        assert_eq!(latest(&dir), None);
    }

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
