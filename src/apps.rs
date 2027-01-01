//! Какая программа видна в снятом месте: по ней называется папка со снимками.
use crate::{log, capture::Rect, scene::Pane, wgc::{self, Picture}};
use std::{mem, path::Path};
use windows_sys::Win32::{
    Foundation::{CloseHandle, HWND, LPARAM, POINT, RECT},
    Graphics::{
        Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS},
        Gdi::PtInRect,
    },
    System::Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION},
    UI::WindowsAndMessaging::*,
};

const UNKNOWN: &str = "Другое";

/// Окна в момент снимка, сверху вниз. Запоминаются до того, как их закроет оверлей.
pub struct Windows {
    list: Vec<(HWND, RECT)>,
    front: HWND,
}

impl Windows {
    pub fn now() -> Self {
        unsafe extern "system" fn add(w: HWND, list: LPARAM) -> i32 {
            if let Some(r) = visible(w) {
                (*(list as *mut Vec<(HWND, RECT)>)).push((w, r));
            }
            1
        }
        let mut list: Vec<(HWND, RECT)> = Vec::new();
        unsafe {
            EnumWindows(Some(add), &mut list as *mut _ as LPARAM);
            Windows { list, front: GetForegroundWindow() }
        }
    }

    /// Окно, где человек был до снимка, по большей части лежит в этой части рабочего стола.
    pub fn front_is_in(&self, x: i32, y: i32, w: u32, h: u32) -> bool {
        let Some((_, r)) = self.list.iter().find(|(w, _)| *w == self.front) else { return false };
        let (cx, cy) = ((r.left + r.right) / 2, (r.top + r.bottom) / 2);
        cx >= x && cy >= y && cx < x + w as i32 && cy < y + h as i32
    }

    /// Возвращает человека туда, где он был до снимка. Вызывать, пока оверлей ещё активен:
    /// потом Windows не разрешит, а сама выберет случайное соседнее окно.
    pub fn give_back(&self) {
        if !self.list.iter().any(|(w, _)| *w == self.front) || is_desktop(self.front) {
            return;
        }
        unsafe {
            // Полноэкранные игры сворачиваются, когда их накрывает другое окно.
            if IsIconic(self.front) != 0 {
                ShowWindowAsync(self.front, SW_RESTORE);
            }
            SetForegroundWindow(self.front);
        }
    }

    /// Окна, которые можно обвести рамкой: видны хотя бы частью. Координаты — снимка
    /// с началом в `(x, y)` и размером `w × h`.
    pub fn panes(&self, x: i32, y: i32, w: u32, h: u32) -> Vec<Pane> {
        let all: Vec<Option<Rect>> = self.list.iter().map(|(_, r)| cut(r, x, y, w, h)).collect();
        (0..all.len())
            .filter(|i| !is_desktop(self.list[*i].0))
            .filter_map(|i| all[i].filter(|r| in_sight(*r, &all[..i])).map(|r| (i, r)))
            .map(|(i, rect)| Pane { rect, name: name(self.list[i].0), id: i, covered: self.is_covered(i) })
            .collect()
    }

    /// Лежит ли на окне хоть краем другое.
    fn is_covered(&self, i: usize) -> bool {
        let r = self.list[i].1;
        self.list[..i].iter().any(|(_, a)| a.left < r.right && a.right > r.left && a.top < r.bottom && a.bottom > r.top)
    }

    /// Снимает окно без тех, что на нём лежат, и говорит, где оно на рабочем столе.
    pub fn shoot(&self, id: usize) -> Option<(Picture, i32, i32)> {
        let (w, r) = self.list[id];
        let p = wgc::window(w as isize)?;
        // Размер не тот — окно успело измениться или снялось с полями: лучше оставить как видно.
        let same = |a: u32, b: i32| (a as i32 - b).abs() <= 2;
        if same(p.w, r.right - r.left) && same(p.h, r.bottom - r.top) {
            return Some((p, r.left, r.top));
        }
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        log::write(&format!("Закрытое окно {w}×{h} снялось размером {}×{}, оставлено как видно", p.w, p.h));
        None
    }

    /// Программа, чьё окно лежит сверху в этой точке рабочего стола.
    pub fn name_at(&self, x: i32, y: i32) -> String {
        let hit = self.list.iter().find(|(_, r)| unsafe { PtInRect(r, POINT { x, y }) } != 0);
        name(hit.map_or(self.front, |(w, _)| *w))
    }
}

/// Рамка окна, если его видит человек. Невидимые и пропускающие мышь накладки не в счёт.
unsafe fn visible(w: HWND) -> Option<RECT> {
    let mut cloaked = 0u32;
    DwmGetWindowAttribute(w, DWMWA_CLOAKED as u32, &mut cloaked as *mut u32 as _, 4);
    let skip = WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW;
    let mut r: RECT = mem::zeroed();
    // У рабочего стола тоже стоит WS_EX_TOOLWINDOW, но он нужен.
    let shown = IsWindowVisible(w) != 0
        && IsIconic(w) == 0
        && cloaked == 0
        && (GetWindowLongPtrW(w, GWL_EXSTYLE) as u32 & skip == 0 || is_desktop(w))
        && GetWindowRect(w, &mut r) != 0;
    // Настоящий край окна: без невидимых полей, за которые его тянут мышью.
    let mut edge: RECT = mem::zeroed();
    let size = mem::size_of::<RECT>() as u32;
    let known = DwmGetWindowAttribute(w, DWMWA_EXTENDED_FRAME_BOUNDS as u32, &mut edge as *mut RECT as _, size) == 0;
    if known && edge.right > edge.left && edge.bottom > edge.top {
        r = edge;
    }
    (shown && r.right > r.left && r.bottom > r.top).then_some(r)
}

/// Часть окна внутри снимка. Совсем мелкие окна рамке не нужны.
fn cut(r: &RECT, x: i32, y: i32, w: u32, h: u32) -> Option<Rect> {
    let (x0, y0) = ((r.left - x).max(0), (r.top - y).max(0));
    let (x1, y1) = ((r.right - x).min(w as i32), (r.bottom - y).min(h as i32));
    const LEAST: i32 = 40;
    (x1 - x0 >= LEAST && y1 - y0 >= LEAST).then(|| Rect {
        x: x0 as u32,
        y: y0 as u32,
        w: (x1 - x0) as u32,
        h: (y1 - y0) as u32,
    })
}

/// Видно ли окно из-под тех, что лежат выше. Проверяется по сетке точек.
fn in_sight(r: Rect, above: &[Option<Rect>]) -> bool {
    const N: u32 = 12;
    (0..N * N).any(|i| {
        let at = |from: u32, len: u32, k: u32| from as f32 + len as f32 * (k as f32 + 0.5) / N as f32;
        let p = [at(r.x, r.w, i % N), at(r.y, r.h, i / N)];
        !above.iter().flatten().any(|a| a.has(p))
    })
}

fn is_desktop(w: HWND) -> bool {
    let class = text(|buf, len| unsafe { GetClassNameW(w, buf, len) });
    class == "Progman" || class == "WorkerW"
}

fn text(read: impl Fn(*mut u16, i32) -> i32) -> String {
    let mut buf = [0u16; 512];
    let n = read(buf.as_mut_ptr(), buf.len() as i32).max(0) as usize;
    String::from_utf16_lossy(&buf[..n.min(buf.len())])
}

fn name(w: HWND) -> String {
    if w.is_null() {
        return UNKNOWN.into();
    }
    if is_desktop(w) {
        return "Рабочий стол".into();
    }
    let title = || text(|buf, len| unsafe { GetWindowTextW(w, buf, len) });
    folder_name(&program(w).unwrap_or_default(), title)
}

/// Имя exe без расширения.
fn program(w: HWND) -> Option<String> {
    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(w, &mut pid);
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return None;
        }
        let ok = QueryFullProcessImageNameW(process, 0, buf.as_mut_ptr(), &mut len);
        CloseHandle(process);
        if ok == 0 {
            return None;
        }
    }
    let path = String::from_utf16_lossy(&buf[..len as usize]);
    Some(Path::new(&path).file_stem()?.to_string_lossy().into_owned())
}

/// Имя папки. Приложения из магазина живут в общем процессе, а защищённые игры
/// своё имя скрывают: для них берётся конец заголовка — «Документ - Программа».
fn folder_name(program: &str, title: impl Fn() -> String) -> String {
    let raw = match program.to_lowercase().as_str() {
        "explorer" => "Проводник".into(),
        "" | "applicationframehost" => {
            title().rsplit(['-', '–', '—']).next().unwrap_or_default().to_string()
        }
        _ => program.to_string(),
    };
    clean(&raw)
}

/// Убирает то, что Windows не разрешает в именах папок.
fn clean(raw: &str) -> String {
    let kept: String = raw
        .chars()
        .map(|c| if c.is_control() || r#"<>:"/\|?*"#.contains(c) { ' ' } else { c })
        .take(60)
        .collect();
    let kept = kept.trim_matches(|c: char| c == '.' || c.is_whitespace());
    let mut rest = kept.chars();
    let Some(first) = rest.next() else { return UNKNOWN.into() };
    let out: String = first.to_uppercase().chain(rest).collect();
    // CON, NUL, COM1 и подобные заняты самой Windows, даже с расширением.
    let base = out.split('.').next().unwrap_or_default().trim_end().to_uppercase();
    let numbered = |p: &str| base.strip_prefix(p).is_some_and(|n| n.chars().count() == 1);
    let reserved = matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL") || numbered("COM") || numbered("LPT");
    if reserved { format!("_{out}") } else { out }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folder_is_named_after_the_program() {
        let title = || "Отчёт.txt – Блокнот".to_string();
        assert_eq!(folder_name("chrome", title), "Chrome");
        assert_eq!(folder_name("explorer", title), "Проводник");
        assert_eq!(folder_name("ApplicationFrameHost", title), "Блокнот");
        assert_eq!(folder_name("", || "Калькулятор".into()), "Калькулятор");
        assert_eq!(folder_name("", String::new), UNKNOWN);
    }

    #[test]
    fn covered_windows_are_skipped() {
        let r = |x, y, w, h| Rect { x, y, w, h };
        let below = r(100, 100, 400, 300);
        assert!(in_sight(below, &[]));
        assert!(in_sight(below, &[Some(r(0, 0, 300, 1000)), None]));
        assert!(!in_sight(below, &[Some(r(0, 0, 300, 1000)), Some(r(300, 0, 300, 1000))]));
        assert!(!in_sight(below, &[Some(below)]));
    }

    #[test]
    fn windows_are_cut_by_the_screen() {
        let r = |left, top, right, bottom| RECT { left, top, right, bottom };
        // Снимок начинается левее нуля: второй монитор стоит слева.
        let got = cut(&r(-2000, 50, -1000, 5000), -1920, 0, 3840, 1080);
        assert_eq!(got, Some(Rect { x: 0, y: 50, w: 920, h: 1030 }));
        assert_eq!(cut(&r(0, 0, 30, 500), 0, 0, 1920, 1080), None);
        assert_eq!(cut(&r(5000, 0, 6000, 500), 0, 0, 1920, 1080), None);
    }

    #[test]
    fn folder_name_is_always_allowed() {
        assert_eq!(clean(r"..\..\a:b?. "), "A b");
        assert_eq!(clean("nul"), "_Nul");
        assert_eq!(clean("com1.x"), "_Com1.x");
        assert_eq!(clean("Company"), "Company");
        assert_eq!(clean("..."), UNKNOWN);
        assert_eq!(clean(&"ы".repeat(300)).chars().count(), 60);
    }
}
