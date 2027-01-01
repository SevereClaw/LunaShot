//! Захват экрана: один монитор или весь рабочий стол.
//! Обычно хватает GDI, остальное доснимает `wgc`.
use crate::{log, wgc};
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
    /// Кладёт картинку углом в `(x, y)`, не выходя за `clip`. Сквозь прозрачное видно прежнее.
    pub fn paste(&mut self, p: &wgc::Picture, x: i64, y: i64, clip: Rect) {
        for py in 0..p.h as i64 {
            for px in 0..p.w as i64 {
                let (to_x, to_y) = (x + px, y + py);
                let inside = |v: i64, from: u32, len: u32| v >= from as i64 && v < (from + len) as i64;
                if !inside(to_x, clip.x, clip.w) || !inside(to_y, clip.y, clip.h) {
                    continue;
                }
                let from = ((py * p.w as i64 + px) * 4) as usize;
                let to = ((to_y * self.w as i64 + to_x) * 4) as usize;
                // Цвет в картинке уже умножен на прозрачность.
                let rest = 255 - p.bgra[from + 3] as u32;
                for i in 0..3 {
                    self.bgra[to + i] = (p.bgra[from + i] as u32 + self.bgra[to + i] as u32 * rest / 255).min(255) as u8;
                }
            }
        }
    }

    fn is_black(&self, r: Rect) -> bool {
        (r.y..r.y + r.h).step_by(7).all(|y| {
            (r.x..r.x + r.w).step_by(7).all(|x| {
                let i = ((y * self.w + x) * 4) as usize;
                self.bgra[i..i + 3].iter().all(|v| *v <= 2)
            })
        })
    }

    /// Переснимает мониторы, с которыми GDI не справился: HDR и те, что вышли чёрными.
    fn mend(mut self, monitors: &[HMONITOR]) -> Self {
        let bad: Vec<(Rect, (isize, Option<f32>))> = monitors
            .iter()
            .zip(self.screens.clone())
            .map(|(m, r)| (r, (*m as isize, wgc::hdr_white(*m as isize))))
            .filter(|(r, (_, white))| white.is_some() || self.is_black(*r))
            .collect();
        if bad.is_empty() {
            return self;
        }
        let list: Vec<_> = bad.iter().map(|(_, job)| *job).collect();
        for ((r, _), picture) in bad.iter().zip(wgc::monitors(&list)) {
            let Some(mut p) = picture else { continue };
            if (p.w, p.h) != (r.w, r.h) {
                log::write(&format!("Монитор {}×{} снялся размером {}×{}", r.w, r.h, p.w, p.h));
            } else {
                p.bgra.iter_mut().skip(3).step_by(4).for_each(|a| *a = 255);
                self.paste(&p, r.x as i64, r.y as i64, *r);
            }
        }
        self
    }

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
    let (mon, r) = monitor_under_cursor().ok_or("не удалось определить монитор")?;
    Ok(unsafe { grab(r, &[r]) }?.mend(&[mon]))
}

pub fn monitor_under_cursor() -> Option<(HMONITOR, RECT)> {
    let (x, y) = cursor();
    unsafe {
        let mon = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
        let mut mi: MONITORINFO = mem::zeroed();
        mi.cbSize = mem::size_of::<MONITORINFO>() as u32;
        (GetMonitorInfoW(mon, &mut mi) != 0).then_some((mon, mi.rcMonitor))
    }
}

pub fn monitors() -> Vec<(HMONITOR, RECT)> {
    unsafe extern "system" fn add(m: HMONITOR, _: HDC, r: *mut RECT, list: LPARAM) -> i32 {
        (*(list as *mut Vec<(HMONITOR, RECT)>)).push((m, *r));
        1
    }
    let mut all: Vec<(HMONITOR, RECT)> = Vec::new();
    unsafe { EnumDisplayMonitors(ptr::null_mut(), ptr::null(), Some(add), &mut all as *mut _ as LPARAM) };
    all
}

/// Все мониторы одним снимком. `limit` — наибольшая сторона, которую потянет видеокарта;
/// если рабочий стол больше, снимается только монитор под курсором.
pub fn grab_desktop(limit: u32) -> Result<Shot, String> {
    let (ids, all): (Vec<HMONITOR>, Vec<RECT>) = monitors().into_iter().unzip();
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
    Ok(unsafe { grab(RECT { left, top, right, bottom }, &all) }?.mend(&ids))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picture_is_pasted_inside_the_clip_and_keeps_what_is_behind_its_corners() {
        let mut s = Shot { x: 0, y: 0, w: 6, h: 4, bgra: vec![100; 96], screens: Vec::new() };
        let mut p = wgc::Picture { w: 4, h: 4, bgra: vec![255; 64] };
        p.bgra[4 * 5..4 * 6].fill(0); // прозрачная точка (1, 1)
        s.paste(&p, -1, 1, Rect { x: 0, y: 0, w: 2, h: 4 });
        let at = |x: usize, y: usize| s.bgra[(y * 6 + x) * 4];
        assert_eq!((at(0, 0), at(0, 1), at(0, 2), at(1, 2), at(2, 2)), (100, 255, 100, 255, 100));
        assert!(!s.is_black(Rect { x: 0, y: 0, w: 6, h: 4 }));
        s.bgra.fill(1);
        assert!(s.is_black(Rect { x: 0, y: 0, w: 6, h: 4 }));
    }
}
