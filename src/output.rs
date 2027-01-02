//! Сохранение в PNG по папкам и копирование в буфер обмена.
use crate::{captions, discord, log, reel};
use chrono::{DateTime, Datelike, Local, NaiveDate, NaiveDateTime};
use std::{
    borrow::Cow,
    collections::HashSet,
    fs::{self, File},
    io::{BufReader, BufWriter, Write},
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
};
use windows_sys::Win32::{
    Foundation::HWND,
    UI::Shell::{
        SHFileOperationW, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FOF_WANTNUKEWARNING, FO_DELETE,
        SHFILEOPSTRUCTW,
    },
};

/// Имя снимка — время, когда он сделан.
const STAMP: &str = "%Y-%m-%d_%H-%M-%S";

pub struct Outcome {
    pub file: Result<PathBuf, String>,
    pub clipboard: Result<(), String>,
    /// Отправка на сайт; `None` — её не просили или файла нет.
    pub site: Option<Result<(), String>>,
}

/// Папка снимков, пока не выбрана другая.
pub fn default_folder() -> PathBuf {
    dirs::picture_dir()
        .or_else(dirs::home_dir)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Lunashot")
}

const SITE: &str = "На сайт";

/// Снимки для сайта. За этой папкой следит CyberSite: что в ней лежит, то и на сайте.
/// Поэтому она на своём месте, где бы ни хранились сами снимки.
pub fn site_folder() -> PathBuf {
    default_folder().join(SITE)
}

/// Отправлять на сайт есть кому: на компьютере стоит CyberSite или подключён Discord.
pub fn site_linked() -> bool {
    dirs::config_dir().is_some_and(|d| d.join("CyberSite").is_dir()) || discord::connected()
}

pub fn is_gif(file: &Path) -> bool {
    file.extension().is_some_and(|e| e == "gif")
}

/// Самый новый снимок. Записи не в счёт: сайт принимает только картинки.
pub fn latest(root: &Path) -> Option<PathBuf> {
    shots(root).into_iter().find(|p| !is_gif(p))
}

/// Все снимки и записи от новых к старым: в папках месяцев и в корне, где лежат снимки прежних версий.
/// Они уходят на сайт, поэтому чужие папки и файлы с другими именами не в счёт.
pub fn shots(root: &Path) -> Vec<PathBuf> {
    let list = |dir: &Path| fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path());
    let name = |p: &PathBuf| p.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let month = |p: &PathBuf| {
        let start = name(p).split(' ').next().unwrap_or_default().to_string();
        p.is_dir() && NaiveDate::parse_from_str(&format!("{start}-01"), "%Y-%m-%d").is_ok()
    };
    let shot = |p: &PathBuf| {
        let name = name(p);
        let stamp = name.get(..19).unwrap_or_default();
        p.is_file() && (name.ends_with(".png") || is_gif(p)) && NaiveDateTime::parse_from_str(stamp, STAMP).is_ok()
    };
    let programs = list(root).filter(month).flat_map(|m| list(&m)).filter(|p| p.is_dir());
    let filed = programs.flat_map(|d| list(&d));
    // Имена — это время, поэтому последнее по имени и есть самое новое.
    let mut all: Vec<PathBuf> = list(root).chain(filed).filter(shot).collect();
    all.sort_by_cached_key(|p| std::cmp::Reverse(name(p)));
    all
}

/// Имена снимков, которые сейчас на сайте.
pub fn shared(dir: &Path) -> HashSet<String> {
    let files = fs::read_dir(dir).into_iter().flatten().flatten();
    files.map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.ends_with(".png")).collect()
}

/// Убирает с сайта копию снимка; сам снимок остаётся.
pub fn unshare(file: &Path, dir: &Path) -> Result<(), String> {
    fs::remove_file(dir.join(file.file_name().ok_or("у снимка нет имени")?)).map_err(|e| e.to_string())
}

/// Картинка в RGBA, строки сверху вниз.
pub fn read_png(path: &Path) -> Result<(Vec<u8>, u32, u32), String> {
    let file = File::open(path).map_err(|e| e.to_string())?;
    let mut dec = png::Decoder::new(BufReader::new(file));
    dec.set_transformations(png::Transformations::normalize_to_color8() | png::Transformations::ALPHA);
    let mut r = dec.read_info().map_err(|e| e.to_string())?;
    let mut buf = vec![0; r.output_buffer_size().ok_or("слишком большая картинка")?];
    let info = r.next_frame(&mut buf).map_err(|e| e.to_string())?;
    if info.color_type != png::ColorType::Rgba {
        return Err("нужен цветной PNG".into());
    }
    buf.truncate(info.buffer_size());
    Ok((buf, info.width, info.height))
}

/// Снимок или первый кадр записи.
pub fn read_picture(path: &Path) -> Result<(Vec<u8>, u32, u32), String> {
    if !is_gif(path) {
        return read_png(path);
    }
    File::open(path).map_err(|e| e.to_string()).and_then(|f| reel::first_frame(BufReader::new(f)))
}

/// Уменьшает картинку, чтобы она вошла в `max`; пиксели усредняются.
pub fn shrink(rgba: &[u8], w: u32, h: u32, max: (u32, u32)) -> (Vec<u8>, u32, u32) {
    let k = (max.0 as f32 / w as f32).min(max.1 as f32 / h as f32);
    if k >= 1.0 {
        return (rgba.to_vec(), w, h);
    }
    let side = |v: u32, max: u32| ((v as f32 * k).round() as u32).clamp(1, max);
    let (nw, nh) = (side(w, max.0), side(h, max.1));
    (squeeze(rgba, w, h, nw, nh), nw, nh)
}

/// Уменьшает картинку ровно до `nw` × `nh`.
pub fn squeeze(rgba: &[u8], w: u32, h: u32, nw: u32, nh: u32) -> Vec<u8> {
    let mut sum = vec![[0u32; 5]; (nw * nh) as usize];
    for (y, row) in rgba.chunks_exact(w as usize * 4).enumerate() {
        let to = (y as u64 * nh as u64 / h as u64) as usize * nw as usize;
        for (x, p) in row.chunks_exact(4).enumerate() {
            let s = &mut sum[to + (x as u64 * nw as u64 / w as u64) as usize];
            for i in 0..4 {
                s[i] += p[i] as u32;
            }
            s[4] += 1;
        }
    }
    sum.iter().flat_map(|s| [0, 1, 2, 3].map(|i| (s[i] / s[4].max(1)) as u8)).collect()
}

/// Программа снимка — папка, в которой он лежит: «2026-12 Декабрь\Chrome». У снимков прежних версий её нет.
fn app_of(file: &Path) -> Option<String> {
    let dir = file.parent()?;
    let month = dir.parent()?.file_name()?.to_string_lossy().into_owned();
    let start = month.split(' ').next()?;
    NaiveDate::parse_from_str(&format!("{start}-01"), "%Y-%m-%d").ok()?;
    Some(dir.file_name()?.to_string_lossy().into_owned())
}

/// Кладёт копию снимка в папку сайта. Через временное имя: CyberSite не увидит недописанный файл.
pub fn share(file: &Path, dir: &Path) -> Result<PathBuf, String> {
    let to = dir.join(file.file_name().ok_or("у снимка нет имени")?);
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    // Раньше самого снимка: он может уйти сразу. Без имени программы снимок тоже годится.
    if let (Some(name), Some(app)) = (to.file_name(), app_of(file)) {
        let _ = log::check("Не записалось, в какой программе снимок", captions::set_app(dir, &name.to_string_lossy(), &app));
    }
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

fn copy_image(rgba: &[u8], w: u32, h: u32) -> Result<(), String> {
    let image = arboard::ImageData { width: w as usize, height: h as usize, bytes: Cow::Borrowed(rgba) };
    arboard::Clipboard::new().and_then(|mut c| c.set_image(image)).map_err(|e| e.to_string())
}

/// Текст из буфера обмена; нет его — пустая строка.
pub fn clipboard_text() -> String {
    arboard::Clipboard::new().and_then(|mut c| c.get_text()).unwrap_or_default()
}

/// Один снимок копируется картинкой, несколько — файлами: картинка в буфере бывает только одна.
/// Запись — всегда файлом: картинкой она перестала бы двигаться.
pub fn copy_shots(list: &[PathBuf]) -> Result<(), String> {
    if let [one] = list.iter().filter(|_| !list.iter().any(|p| is_gif(p))).collect::<Vec<_>>()[..] {
        let (rgba, w, h) = read_png(one)?;
        return copy_image(&rgba, w, h);
    }
    arboard::Clipboard::new().and_then(|mut c| c.set().file_list(list)).map_err(|e| e.to_string())
}

/// Убирает снимки в корзину и возвращает, сколько убралось. Если корзины на диске нет,
/// Windows сама переспросит, прежде чем удалить насовсем.
pub fn trash(list: &[PathBuf], owner: HWND) -> usize {
    // Список путей: после каждого ноль, в конце ещё один.
    let from: Vec<u16> = list.iter().flat_map(|p| p.as_os_str().encode_wide().chain([0])).chain([0]).collect();
    let mut op = SHFILEOPSTRUCTW {
        hwnd: owner,
        wFunc: FO_DELETE,
        pFrom: from.as_ptr(),
        fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_WANTNUKEWARNING | FOF_NOERRORUI | FOF_SILENT) as u16,
        ..Default::default()
    };
    if !list.is_empty() {
        unsafe { SHFileOperationW(&mut op) };
    }
    list.iter().filter(|p| !p.exists()).count()
}

pub fn deliver(root: &Path, rgba: Vec<u8>, w: u32, h: u32, app: &str, to_site: bool) -> Outcome {
    let clipboard = copy_image(&rgba, w, h);
    let file = save(root, app, Local::now(), &rgba, w, h);
    let site = file.as_ref().ok().filter(|_| to_site).map(|f| share(f, &site_folder()).map(|_| ()));
    Outcome { file, clipboard, site }
}

/// Сохраняет запись и кладёт в буфер её файл.
pub fn deliver_gif(root: &Path, app: &str, gif: Result<Vec<u8>, String>) -> Outcome {
    let write = |gif: Vec<u8>| store(root, app, Local::now(), "gif", |mut f| f.write_all(&gif).map_err(|e| e.to_string()));
    let file = gif.and_then(write);
    let clipboard = match &file {
        Ok(f) => copy_shots(std::slice::from_ref(f)),
        Err(_) => Err("записи нет".into()),
    };
    Outcome { file, clipboard, site: None }
}

fn save(root: &Path, app: &str, at: DateTime<Local>, rgba: &[u8], w: u32, h: u32) -> Result<PathBuf, String> {
    store(root, app, at, "png", |f| write_png(f, rgba, w, h))
}

/// Новый файл в папке месяца и программы.
fn store(root: &Path, app: &str, at: DateTime<Local>, kind: &str, write: impl FnOnce(File) -> Result<(), String>) -> Result<PathBuf, String> {
    let dir = root.join(shelf(at, app));
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let stamp = at.format(STAMP).to_string();
    // create_new: существующий файл никогда не перезаписывается.
    for n in 0..1000 {
        let name = if n == 0 { format!("{stamp}.{kind}") } else { format!("{stamp}_{n}.{kind}") };
        let path = dir.join(name);
        match File::options().write(true).create_new(true).open(&path) {
            Ok(f) => {
                return match write(f) {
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
        // Чужие картинки, которые по имени «новее» снимка: на сайт они попасть не должны.
        fs::write(dir.join("ярлык.png"), "").unwrap();
        fs::create_dir_all(dir.join("Личное")).unwrap();
        fs::write(dir.join("Личное").join("9999-01-01_00-00-00.png"), "").unwrap();
        assert_eq!(latest(&dir), Some(first.clone()));
        let to = share(&first, &site).unwrap();
        assert_eq!(to, site.join(first.file_name().unwrap()));
        assert_eq!(fs::read(&to).unwrap(), fs::read(&first).unwrap());
        share(&first, &site).unwrap(); // второй раз — тот же файл, а не копия
        assert_eq!(fs::read_dir(&site).unwrap().count(), 2, "снимок и apps.json, временных файлов не осталось");
        let name = first.file_name().unwrap().to_string_lossy().into_owned();
        assert_eq!(captions::apps(&site).unwrap()[&name], "Блокнот");
        assert_eq!(app_of(&dir.join(&name)), None, "снимок прежней версии");
        fs::write(site.join("2030-01-01_00-00-00.png"), "").unwrap();
        assert_eq!(latest(&dir), Some(first.clone()), "папка сайта — не снимок");
        assert_eq!(shots(&dir).len(), 3);
        let copy = first.file_name().unwrap().to_string_lossy().into_owned();
        assert!(shared(&site).contains(&copy));
        unshare(&first, &site).unwrap();
        assert!(!shared(&site).contains(&copy) && first.exists(), "убрана только копия");
        share(&first, &site).unwrap();
        assert!(share(&dir.join("нет такого.png"), &site).is_err());
        assert_eq!(fs::read_dir(&site).unwrap().count(), 3);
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

    #[test]
    fn recordings_are_listed_but_never_go_to_the_site() {
        let root = std::env::temp_dir().join(format!("lunashot-gif-{}", std::process::id()));
        let at = |h| Local.with_ymd_and_hms(2026, 3, 9, h, 2, 3).unwrap();
        let shot = save(&root, "Chrome", at(1), &[9, 9, 9, 255], 1, 1).unwrap();
        let gif = store(&root, "Chrome", at(2), "gif", |_| Ok(())).unwrap();
        assert!(gif.ends_with("2026-03 Март/Chrome/2026-03-09_02-02-03.gif"));
        assert_eq!(shots(&root), [gif.clone(), shot.clone()]);
        assert_eq!(latest(&root), Some(shot));
        assert!(store(&root, "Chrome", at(3), "gif", |_| Err("диск полон".into())).is_err());
        assert_eq!(shots(&root).len(), 2, "недописанного файла нет");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn only_listed_shots_go_to_the_trash() {
        let root = std::env::temp_dir().join(format!("lunashot-trash-{}", std::process::id()));
        let at = Local.with_ymd_and_hms(2026, 3, 9, 1, 2, 3).unwrap();
        let all: Vec<_> = (0..3).map(|_| save(&root, "Ёж", at, &[255; 4], 1, 1).unwrap()).collect();
        assert_eq!(trash(&all[..2], std::ptr::null_mut()), 2);
        assert_eq!(shots(&root), [all[2].clone()]);
        assert_eq!(trash(&[], std::ptr::null_mut()), 0);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn thumbnail_keeps_shape_and_colors() {
        let red: Vec<u8> = [200, 0, 0, 255].repeat(1000 * 200);
        let (px, w, h) = shrink(&red, 1000, 200, (480, 270));
        assert_eq!((w, h, px.len()), (480, 96, 480 * 96 * 4));
        assert!(px.chunks_exact(4).all(|p| p == [200, 0, 0, 255]));
        assert_eq!(shrink(&[1, 2, 3, 4], 1, 1, (480, 270)), (vec![1, 2, 3, 4], 1, 1));
        let (_, w, h) = shrink(&vec![0; 4 * 5000], 5000, 1, (480, 270)); // полоска в один пиксель
        assert_eq!((w, h), (480, 1));
    }
}
