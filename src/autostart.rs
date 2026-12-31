//! Запуск вместе с Windows: запись в реестре текущего пользователя.
//! Настройка живёт только там, чтобы не спорить с «Диспетчером задач».
use std::{path::Path, ptr::null_mut};
use windows_sys::Win32::{
    Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS},
    System::Registry::{
        RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_BINARY, RRF_RT_REG_SZ,
    },
};

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
/// Здесь «Диспетчер задач» отмечает то, что в нём отключили.
const APPROVED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
const NAME: &str = "Lunashot";

pub fn enabled() -> bool {
    is_on(NAME)
}

/// Включённая запись всегда указывает на `exe`, даже если прежде программа лежала в другом месте.
pub fn set(on: bool, exe: &Path) -> Result<(), String> {
    write(NAME, on.then(|| format!("\"{}\" --tray", exe.display())))
}

fn is_on(name: &str) -> bool {
    let (run, name) = (crate::wide(RUN), crate::wide(name));
    let there = unsafe {
        RegGetValueW(HKEY_CURRENT_USER, run.as_ptr(), name.as_ptr(), RRF_RT_REG_SZ, null_mut(), null_mut(), null_mut())
    };
    let mut mark = [0u8; 12];
    let mut size = mark.len() as u32;
    let marked = unsafe {
        let approved = crate::wide(APPROVED);
        let to = mark.as_mut_ptr().cast();
        RegGetValueW(HKEY_CURRENT_USER, approved.as_ptr(), name.as_ptr(), RRF_RT_REG_BINARY, null_mut(), to, &mut size)
    };
    // Нечётный первый байт — отключено.
    there == ERROR_SUCCESS && !(marked == ERROR_SUCCESS && mark[0] & 1 == 1)
}

fn write(name: &str, command: Option<String>) -> Result<(), String> {
    let check = |code: u32| match code {
        ERROR_SUCCESS | ERROR_FILE_NOT_FOUND => Ok(()),
        e => Err(std::io::Error::from_raw_os_error(e as i32).to_string()),
    };
    let name = crate::wide(name);
    let delete = |key: &str| unsafe {
        check(RegDeleteKeyValueW(HKEY_CURRENT_USER, crate::wide(key).as_ptr(), name.as_ptr()))
    };
    delete(APPROVED)?;
    let Some(command) = command else { return delete(RUN) };
    let text = crate::wide(&command);
    let size = (text.len() * 2) as u32;
    let run = crate::wide(RUN);
    check(unsafe {
        RegSetKeyValueW(HKEY_CURRENT_USER, run.as_ptr(), name.as_ptr(), REG_SZ, text.as_ptr().cast(), size)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::System::Registry::REG_BINARY;

    #[test]
    fn turns_on_and_off() {
        let name = format!("Lunashot-test-{}", std::process::id());
        assert!(!is_on(&name));
        write(&name, None).unwrap(); // выключать нечего — не ошибка
        write(&name, Some("x".into())).unwrap();
        assert!(is_on(&name));

        // Отключили в «Диспетчере задач», потом включили у нас.
        let mut mark = [0u8; 12];
        mark[0] = 3;
        let (key, value) = (crate::wide(APPROVED), crate::wide(&name));
        unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), value.as_ptr(), REG_BINARY, mark.as_ptr().cast(), 12) };
        assert!(!is_on(&name));
        write(&name, Some("x".into())).unwrap();
        assert!(is_on(&name));

        write(&name, None).unwrap();
        assert!(!is_on(&name));
    }
}
