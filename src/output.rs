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
}

pub fn folder() -> PathBuf {
    dirs::picture_dir()
        .or_else(dirs::home_dir)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Lunashot")
}

pub fn deliver(rgba: Vec<u8>, w: u32, h: u32) -> Outcome {
    let clipboard = arboard::Clipboard::new()
        .and_then(|mut c| {
            c.set_image(arboard::ImageData {
                width: w as usize,
                height: h as usize,
                bytes: Cow::Borrowed(&rgba),
            })
        })
        .map_err(|e| e.to_string());
    Outcome { file: save(&folder(), &rgba, w, h), clipboard }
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
