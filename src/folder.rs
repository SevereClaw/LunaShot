//! Выбор папки для снимков.
use crate::output;
use std::{
    fs,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
};
use windows::{
    core::{w, PCWSTR},
    Win32::{
        Foundation::HWND,
        System::Com::{
            CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
        },
        UI::Shell::{
            FileOpenDialog, IFileOpenDialog, IShellItem, SHCreateItemFromParsingName, FOS_FORCEFILESYSTEM,
            FOS_PICKFOLDERS, SIGDN_FILESYSPATH,
        },
    },
};

/// Показывает окно выбора папки. `None` — передумали. Ждёт ответа, поэтому зовут из отдельного потока.
pub fn ask(owner: isize, now: &Path) -> Option<Result<PathBuf, String>> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let dialog: IFileOpenDialog = match CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER) {
            Ok(d) => d,
            Err(e) => return Some(Err(e.message())),
        };
        let _ = dialog.SetOptions(FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM);
        let _ = dialog.SetTitle(w!("Папка для снимков"));
        // Нынешней папки может ещё не быть: тогда показываем ту, в которой она появится.
        if let Some(dir) = now.ancestors().find(|d| d.is_dir()) {
            let path: Vec<u16> = dir.as_os_str().encode_wide().chain([0]).collect();
            if let Ok(item) = SHCreateItemFromParsingName::<_, _, IShellItem>(PCWSTR(path.as_ptr()), None) {
                let _ = dialog.SetFolder(&item);
            }
        }
        dialog.Show(Some(HWND(owner as _))).ok()?; // закрытое окно — тоже «ошибка»
        let picked = dialog.GetResult().and_then(|i| i.GetDisplayName(SIGDN_FILESYSPATH)).map(|name| {
            let text = name.to_string();
            CoTaskMemFree(Some(name.0 as _));
            text
        });
        Some(match picked {
            Ok(Ok(path)) => check(Path::new(&path), &output::site_folder()),
            _ => Err("это не обычная папка".into()),
        })
    }
}

/// Годится ли папка: в неё можно писать, и сайт её не видит.
fn check(dir: &Path, site: &Path) -> Result<PathBuf, String> {
    if inside(dir, site) {
        return Err("всё из неё попадает на сайт".into());
    }
    let probe = dir.join(format!("lunashot-{}.tmp", std::process::id()));
    fs::File::options().write(true).create_new(true).open(&probe).map_err(|e| e.to_string())?;
    let _ = fs::remove_file(&probe);
    Ok(dir.into())
}

/// Лежит ли `dir` в `root` или это она сама. Регистр букв Windows не различает.
pub fn inside(dir: &Path, root: &Path) -> bool {
    let low = |p: &Path| PathBuf::from(p.to_string_lossy().to_lowercase());
    low(dir).starts_with(low(root))
}

/// Снимки из этой папки уходят в облако OneDrive.
pub fn in_cloud(dir: &Path) -> bool {
    let roots = ["OneDrive", "OneDriveConsumer", "OneDriveCommercial"].map(std::env::var_os);
    roots.into_iter().flatten().any(|r| !r.is_empty() && inside(dir, Path::new(&r)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folder_must_be_writable_and_hidden_from_the_site() {
        let root = std::env::temp_dir().join(format!("lunashot-folder-{}", std::process::id()));
        let site = root.join("На сайт");
        fs::create_dir_all(site.join("Ещё")).unwrap();
        assert_eq!(check(&root, &site), Ok(root.clone()));
        assert_eq!(fs::read_dir(&root).unwrap().count(), 1, "пробный файл убран");
        assert!(check(&site, &site).is_err());
        assert!(check(&site.join("Ещё"), &site).is_err());
        assert!(check(&root.join("нет такой"), &site).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn nested_folders_are_recognized() {
        let root = Path::new(r"C:\Users\Я\OneDrive");
        assert!(inside(Path::new(r"c:\users\я\onedrive\Изображения\Lunashot"), root));
        assert!(inside(root, root));
        assert!(!inside(Path::new(r"C:\Users\Я\OneDrive2"), root));
        assert!(!inside(Path::new(r"D:\Снимки"), root));
    }
}
