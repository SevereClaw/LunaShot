//! Захват экрана через GDI: один монитор или весь рабочий стол.
use std::{mem, ptr};
use windows_sys::Win32::{
    Foundation::{LPARAM, POINT, RECT},
    Graphics::Gdi::*,
    UI::WindowsAndMessaging::GetCursorPos,
};

/// Снимок в формате BGRA, строки сверху вниз.
pub struct Shot {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
    pub bgra: Vec<u8>,
    /// Мониторы, попавшие в снимок, в его координатах.
    pub screens: Vec<Rect>,
}

/// Прямоугольник в пикселях снимка.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

impl Rect {
    pub fn has(&self, [x, y]: [f32; 2]) -> bool {
        let (left, top) = (self.x as f32, self.y as f32);
        x >= left && y >= top && x < left + self.w as f32 && y < top + self.h as f32
    }
    pub fn center(&self) -> [f32; 2] {
        [self.x as f32 + self.w as f32 * 0.5, self.y as f32 + self.h as f32 * 0.5]
    }
}

impl Shot {
    pub fn crop_rgba(&self, r: Rect) -> Vec<u8> {
        let mut out = Vec::with_capacity((r.w * r.h * 4) as usize);
        for y in r.y..r.y + r.h {
            let start = ((y * self.w + r.x) * 4) as usize;
            for p in self.bgra[start..start + (r.w * 4) as usize].chunks_exact(4) {
                out.extend_from_slice(&[p[2], p[1], p[0], 255]);
            }
        }
        out
    }
}

/// Позиция курсора на рабочем столе.
pub fn cursor() -> (i32, i32) {
    let mut p = POINT { x: 0, y: 0 };
    unsafe { GetCursorPos(&mut p) };
    (p.x, p.y)
}

pub fn grab_monitor_under_cursor() -> Result<Shot, String> {
    let (cx, cy) = cursor();
    unsafe {
        let mon = MonitorFromPoint(POINT { x: cx, y: cy }, MONITOR_DEFAULTTONEAREST);
        let mut mi: MONITORINFO = mem::zeroed();
        mi.cbSize = mem::size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(mon, &mut mi) == 0 {
            return Err("не удалось определить монитор".into());
        }
        grab(mi.rcMonitor, &[mi.rcMonitor])
    }
}

/// Все мониторы одним снимком. `limit` — наибольшая сторона, которую потянет видеокарта;
/// если рабочий стол больше, снимается только монитор под курсором.
pub fn grab_desktop(limit: u32) -> Result<Shot, String> {
    unsafe extern "system" fn add(_: HMONITOR, _: HDC, r: *mut RECT, list: LPARAM) -> i32 {
        (*(list as *mut Vec<RECT>)).push(*r);
        1
    }
    let mut all: Vec<RECT> = Vec::new();
    unsafe { EnumDisplayMonitors(ptr::null_mut(), ptr::null(), Some(add), &mut all as *mut _ as LPARAM) };
    let edge = |f: fn(&RECT) -> i32| all.iter().map(f);
    let (Some(left), Some(top), Some(right), Some(bottom)) = (
        edge(|r| r.left).min(),
        edge(|r| r.top).min(),
        edge(|r| r.right).max(),
        edge(|r| r.bottom).max(),
    ) else {
        return grab_monitor_under_cursor();
    };
    if (right - left).max(bottom - top) as u32 > limit {
        return grab_monitor_under_cursor();
    }
    unsafe { grab(RECT { left, top, right, bottom }, &all) }
}

unsafe fn grab(r: RECT, monitors: &[RECT]) -> Result<Shot, String> {
    let (w, h) = (r.right - r.left, r.bottom - r.top);

    let screen = GetDC(ptr::null_mut());
    if screen.is_null() {
        return Err("нет доступа к экрану".into());
    }
    let dc = CreateCompatibleDC(screen);
    let bmp = CreateCompatibleBitmap(screen, w, h);
    let old = SelectObject(dc, bmp as _);
    let copied = BitBlt(dc, 0, 0, w, h, screen, r.left, r.top, SRCCOPY | CAPTUREBLT);
    SelectObject(dc, old);

    let mut info: BITMAPINFO = mem::zeroed();
    info.bmiHeader = BITMAPINFOHEADER {
        biSize: mem::size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: w,
        biHeight: -h, // сверху вниз
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB,
        ..mem::zeroed()
    };
    let mut bgra = vec![0u8; (w * h * 4) as usize];
    let lines = GetDIBits(
        dc, bmp, 0, h as u32, bgra.as_mut_ptr() as _, &mut info, DIB_RGB_COLORS,
    );
    DeleteObject(bmp as _);
    DeleteDC(dc);
    ReleaseDC(ptr::null_mut(), screen);

    if copied == 0 || lines != h {
        return Err("Windows не отдала изображение экрана".into());
    }
    let screens = monitors
        .iter()
        .map(|m| Rect {
            x: (m.left - r.left) as u32,
            y: (m.top - r.top) as u32,
            w: (m.right - m.left) as u32,
            h: (m.bottom - m.top) as u32,
        })
        .collect();
    Ok(Shot { x: r.left, y: r.top, w: w as u32, h: h as u32, bgra, screens })
}
