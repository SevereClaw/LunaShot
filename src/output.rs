//! Сохранение в PNG по папкам и копирование в буфер обмена.
use chrono::{DateTime, Datelike, Local, NaiveDate, NaiveDateTime};
use std::{
    borrow::Cow,
    fs::{self, File},
    io::{BufWriter, Write},
    path::{Path, PathBuf},
};

/// Имя снимка — время, когда он сделан.
const STAMP: &str = "%Y-%m-%d_%H-%M-%S";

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

/// Папка снимка: `2026-12 Декабрь\Chrome`. Цифры впереди, чтобы месяцы шли по порядку.
fn shelf(at: DateTime<Local>, app: &str) -> PathBuf {
    const MONTHS: [&str; 12] = [
        "Январь", "Февраль", "Март", "Апрель", "Май", "Июнь", "Июль", "Август", "Сентябрь",
        "Октябрь", "Ноябрь", "Декабрь",
    ];
    let month = format!("{} {}", at.format("%Y-%m"), MONTHS[at.month0() as usize]);
    Path::new(&month).join(app)
}

/// Снимки для сайта. За этой папкой следит CyberSite: что в ней лежит, то и на сайте.
pub fn site_folder() -> PathBuf {
    folder().join("На сайт")
}

/// Отправлять на сайт есть кому: на компьютере стоит CyberSite.
pub fn site_linked() -> bool {
    dirs::config_dir().is_some_and(|d| d.join("CyberSite").is_dir())
}

/// Самый новый снимок: в папках месяцев и в корне, где лежат снимки прежних версий.
/// Он уходит на сайт, поэтому чужие папки и файлы с другими именами не в счёт.
pub fn latest(root: &Path) -> Option<PathBuf> {
    let list = |dir: &Path| fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path());
    let month = |p: &PathBuf| {
        let name = p.file_name().unwrap_or_default().to_string_lossy();
        let start = name.split(' ').next().unwrap_or_default();
        p.is_dir() && NaiveDate::parse_from_str(&format!("{start}-01"), "%Y-%m-%d").is_ok()
    };
    let shot = |p: &PathBuf| {
        let name = p.file_name().unwrap_or_default().to_string_lossy();
        let stamp = name.get(..19).unwrap_or_default();
        p.is_file() && name.ends_with(".png") && NaiveDateTime::parse_from_str(stamp, STAMP).is_ok()
    };
    let shelves = list(root).filter(month).flat_map(|m| list(&m)).filter(|p| p.is_dir());
    let filed = shelves.flat_map(|d| list(&d));
    // Имена — это время, поэтому последнее по имени и есть самое новое.
    list(root).chain(filed).filter(shot).max_by(|a, b| a.file_name().cmp(&b.file_name()))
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
    let stamp = at.format(STAMP).to_string();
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

    #[test]
    fn shared_shot_lands_in_the_site_folder() {
        let dir = std::env::temp_dir().join(format!("lunashot-share-{}", std::process::id()));
        let site = dir.join("На сайт");
        let first = save(&dir, "Chrome", Local::now(), &[1, 2, 3, 255], 1, 1).unwrap();
        fs::write(dir.join("2000-01-01_00-00-00.png"), "старый").unwrap();
        fs::write(dir.join("я не снимок.txt"), "").unwrap();
        fs::write(dir.join("ярлык.png"), "").unwrap();
        // Личная папка с картинкой «новее» снимка: на сайт она попасть не должна.
        fs::create_dir_all(dir.join("Личное").join("Chrome")).unwrap();
        fs::write(dir.join("Личное").join("9999-01-01_00-00-00.png"), "").unwrap();
        fs::write(dir.join("Личное").join("Chrome").join("9999-01-01_00-00-00.png"), "").unwrap();
        assert_eq!(latest(&dir), Some(first.clone()));
        let to = share(&first, &site).unwrap();
        assert_eq!(to, site.join(first.file_name().unwrap()));
        assert_eq!(fs::read(&to).unwrap(), fs::read(&first).unwrap());
        share(&first, &site).unwrap(); // второй раз — тот же файл, а не копия
        assert_eq!(fs::read_dir(&site).unwrap().count(), 1, "временных файлов не осталось");
        assert_eq!(latest(&dir), Some(first), "папка сайта — не снимок");
        assert!(share(&dir.join("нет такого.png"), &site).is_err());
        assert_eq!(fs::read_dir(&site).unwrap().count(), 1);
        let old = dir.join("9998-01-01_00-00-00.png");
        fs::write(&old, "").unwrap();
        assert_eq!(latest(&dir), Some(old), "снимки в корне остались от прежних версий");
        fs::remove_dir_all(&dir).unwrap();
        assert_eq!(latest(&dir), None);
    }
}
