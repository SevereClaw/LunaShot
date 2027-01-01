//! Журнал ошибок: обычный текстовый файл рядом с настройками. Никуда не отправляется.
use crate::{settings, update};
use chrono::Local;
use std::{
    fs::{self, File},
    io::{self, Write},
    mem,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};
use windows_sys::Wdk::System::SystemServices::RtlGetVersion;

/// Больше файл не растёт: старая половина выбрасывается.
const LIMIT: usize = 256 * 1024;
/// По этой метке старый «Блокнот» узнаёт UTF-8.
const BOM: &str = "\u{feff}";

pub fn path() -> PathBuf {
    settings::path().with_file_name("errors.txt")
}

/// Записывает ошибку. Если не вышло и это, молчим: сообщать больше некуда.
pub fn write(text: &str) {
    static STARTED: AtomicBool = AtomicBool::new(false);
    if cfg!(test) {
        return; // проверки не пишут в настоящий журнал
    }
    let mut entry = String::new();
    if !STARTED.swap(true, Ordering::Relaxed) {
        entry = format!("\r\n=== Lunashot {}, Windows {} ===\r\n", update::VERSION, windows());
    }
    entry += &line(&Local::now().format("%Y-%m-%d %H:%M:%S").to_string(), text);
    let _ = append(&path(), &entry, LIMIT);
}

/// Записывает ошибку, если она есть, и отдаёт результат дальше.
pub fn check<T>(what: &str, r: Result<T, String>) -> Result<T, String> {
    r.inspect_err(|e| write(&format!("{what}: {e}")))
}

/// Строки после первой — с отступом, чтобы записи не сливались.
fn line(time: &str, text: &str) -> String {
    let text: Vec<&str> = text.lines().map(str::trim_end).filter(|l| !l.is_empty()).collect();
    format!("{time}  {}\r\n", text.join("\r\n                     "))
}

fn append(path: &Path, entry: &str, limit: usize) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let size = fs::metadata(path).map_or(0, |m| m.len() as usize);
    if size + entry.len() > limit {
        let old = fs::read(path)?;
        let tail = &old[old.len().saturating_sub(limit / 2)..];
        // С начала строки: так не разрежем ни запись, ни букву.
        let from = tail.iter().position(|b| *b == b'\n').map_or(tail.len(), |i| i + 1);
        fs::write(path, [BOM.as_bytes(), &tail[from..]].concat())?;
    }
    let mut file = File::options().append(true).create(true).open(path)?;
    let start = if file.metadata()?.len() == 0 { BOM } else { "" };
    file.write_all([start, entry].concat().as_bytes()) // одним куском: пишут из разных потоков
}

fn windows() -> String {
    unsafe {
        let mut v: windows_sys::Win32::System::SystemInformation::OSVERSIONINFOW = mem::zeroed();
        v.dwOSVersionInfoSize = mem::size_of_val(&v) as u32;
        RtlGetVersion(&mut v);
        format!("{}.{}.{}", v.dwMajorVersion, v.dwMinorVersion, v.dwBuildNumber)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_are_added_and_old_ones_make_room() {
        let dir = std::env::temp_dir().join(format!("lunashot-log-{}", std::process::id()));
        let file = dir.join("errors.txt");
        append(&file, &line("12:00", "Первая\n\nподробности"), 1000).unwrap();
        append(&file, &line("12:01", "Вторая"), 1000).unwrap();
        let text = fs::read_to_string(&file).unwrap();
        assert_eq!(text, "\u{feff}12:00  Первая\r\n                     подробности\r\n12:01  Вторая\r\n");

        for i in 0..100 {
            append(&file, &line("12:02", &format!("Ошибка {i}")), 1000).unwrap();
        }
        let text = fs::read_to_string(&file).unwrap();
        assert!(text.len() <= 1000 && text.ends_with("Ошибка 99\r\n"));
        assert!(text.starts_with("\u{feff}12:02  Ошибка "), "первая запись целая");
        assert_eq!(text.matches('\u{feff}').count(), 1);
        fs::remove_dir_all(dir).unwrap();
    }
}
