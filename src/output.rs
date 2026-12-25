//! Сохранение в PNG и копирование в буфер обмена.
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

/// Снимки для сайта. За этой папкой следит CyberSite: что в ней лежит, то и на сайте.
pub fn site_folder() -> PathBuf {
    folder().join("На сайт")
}

/// Отправлять на сайт есть кому: на компьютере стоит CyberSite.
pub fn site_linked() -> bool {
    dirs::config_dir().is_some_and(|d| d.join("CyberSite").is_dir())
}

/// Последний снимок в папке: имена — это время, поэтому последний по имени и есть самый новый.
pub fn latest(dir: &Path) -> Option<PathBuf> {
    let shots = fs::read_dir(dir).ok()?.flatten().map(|e| e.path());
    shots.filter(|p| p.is_file() && p.extension().is_some_and(|e| e == "png")).max()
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

pub fn deliver(rgba: Vec<u8>, w: u32, h: u32, to_site: bool) -> Outcome {
    let clipboard = arboard::Clipboard::new()
        .and_then(|mut c| {
            c.set_image(arboard::ImageData {
                width: w as usize,
                height: h as usize,
                bytes: Cow::Borrowed(&rgba),
            })
        })
        .map_err(|e| e.to_string());
    let file = save(&folder(), &rgba, w, h);
    let site = file.as_ref().ok().filter(|_| to_site).map(|f| share(f, &site_folder()).map(|_| ()));
    Outcome { file, clipboard, site }
}

fn save(dir: &Path, rgba: &[u8], w: u32, h: u32) -> Result<PathBuf, String> {
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let stamp = chrono::Local::now().format("%Y-%m-%d_%H-%M-%S").to_string();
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

    #[test]
    fn shared_shot_lands_in_the_site_folder() {
        let dir = std::env::temp_dir().join(format!("lunashot-share-{}", std::process::id()));
        let site = dir.join("На сайт");
        let first = save(&dir, &[1, 2, 3, 255], 1, 1).unwrap();
        fs::write(dir.join("2000-01-01_00-00-00.png"), "старый").unwrap();
        fs::write(dir.join("я не снимок.txt"), "").unwrap();
        assert_eq!(latest(&dir), Some(first.clone()));
        let to = share(&first, &site).unwrap();
        assert_eq!(to, site.join(first.file_name().unwrap()));
        assert_eq!(fs::read(&to).unwrap(), fs::read(&first).unwrap());
        share(&first, &site).unwrap(); // второй раз — тот же файл, а не копия
        assert_eq!(fs::read_dir(&site).unwrap().count(), 1, "временных файлов не осталось");
        assert_eq!(latest(&dir), Some(first), "папка сайта — не снимок");
        assert!(share(&dir.join("нет такого.png"), &site).is_err());
        assert_eq!(fs::read_dir(&site).unwrap().count(), 1);
        fs::remove_dir_all(&dir).unwrap();
        assert_eq!(latest(&dir), None);
    }
}
