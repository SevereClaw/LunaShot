//! Меню значка в трее: окно без рамки, нарисованное в духе лаунчера.
//!
//! Живёт в своём потоке, пока открыто, и закрывается, как обычное меню: щелчком мимо, `Esc`
//! или переходом в другую программу.
use crate::{
    gfx::{Color, Look},
    scene::{AZURE, INK, NAVY, WHITE},
};
use std::{cell::RefCell, sync::OnceLock, thread};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, SIZE, WPARAM},
    Graphics::{Dwm::DwmFlush, Gdi::*},
    System::LibraryLoader::GetModuleHandleW,
    UI::{HiDpi::GetDpiForWindow, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

/// Как часто проверяем, не щёлкнули ли мимо и не ушёл ли курсор, мс.
const WATCH: u32 = 50;

struct State {
    rows: Vec<&'static str>,
    layout: Layout,
    look: Look,
    lit: Option<usize>,
    /// Строку подсветили мышью: она погаснет, когда курсор уйдёт.
    by_mouse: bool,
    /// Где мышь была в прошлый раз: Windows сообщает о ней и без движения, а это сбивало бы стрелки.
    mouse: LPARAM,
    picked: Option<usize>,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

/// Открывает меню у курсора. Строка без значения — разделитель. Выбранное значение уходит в `pick`,
/// когда меню уже исчезло с экрана: в снимок оно не попадёт.
pub fn open<T: Send + 'static>(items: Vec<(&'static str, Option<T>)>, look: Look, pick: impl FnOnce(T) + Send + 'static) {
    thread::spawn(move || {
        let rows = items.iter().map(|(name, value)| if value.is_some() { *name } else { "" }).collect();
        let picked = unsafe { run(rows, look) };
        if let Some(value) = picked.and_then(|i| items.into_iter().nth(i)?.1) {
            pick(value);
        }
    });
}

unsafe fn run(rows: Vec<&'static str>, look: Look) -> Option<usize> {
    let name: Vec<u16> = "LunashotMenu\0".encode_utf16().collect();
    let class = WNDCLASSW {
        lpfnWndProc: Some(on_message),
        hInstance: GetModuleHandleW(std::ptr::null()),
        hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
        lpszClassName: name.as_ptr(),
        ..std::mem::zeroed()
    };
    RegisterClassW(&class); // во второй раз откажет: класс уже есть
    let mut at = POINT { x: 0, y: 0 };
    GetCursorPos(&mut at);
    let style = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW;
    let none = std::ptr::null_mut();
    // Сначала на месте: от монитора зависит масштаб.
    let window = CreateWindowExW(style, name.as_ptr(), name.as_ptr(), WS_POPUP, at.x, at.y, 1, 1, none, none, class.hInstance, std::ptr::null());
    if window.is_null() {
        return None;
    }
    let layout = Layout::new(&rows, GetDpiForWindow(window).max(96) as f32 / 96.0);
    let mut monitor = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..std::mem::zeroed() };
    GetMonitorInfoW(MonitorFromPoint(at, MONITOR_DEFAULTTONEAREST), &mut monitor);
    let area = monitor.rcWork;
    let [w, h] = layout.size;
    let (x, y) = (beside(at.x, w, area.left, area.right), beside(at.y, h, area.top, area.bottom));
    SetWindowPos(window, HWND_TOPMOST, x, y, w, h, SWP_NOACTIVATE);
    STATE.set(Some(State { rows, layout, look, lit: None, by_mouse: false, mouse: -1, picked: None }));
    repaint(window);
    clicked(); // щелчок, которым меню открыли, не в счёт
    ShowWindow(window, SW_SHOW);
    SetForegroundWindow(window);
    SetTimer(window, 1, WATCH, None);
    let mut msg = std::mem::zeroed();
    while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
        DispatchMessageW(&msg);
    }
    let picked = STATE.take().and_then(|s| s.picked);
    DestroyWindow(window);
    // Первый кадр мог начаться ещё с меню.
    DwmFlush();
    DwmFlush();
    picked
}

/// Меню растёт от курсора вперёд, а если места нет — назад.
fn beside(at: i32, len: i32, from: i32, to: i32) -> i32 {
    let start = if at + len <= to { at } else { at - len };
    start.min(to - len).max(from)
}

/// Кнопку мыши нажимали с прошлой проверки.
fn clicked() -> bool {
    // Без короткого замыкания: отметку о нажатии надо снять с каждой кнопки.
    [VK_LBUTTON, VK_RBUTTON, VK_MBUTTON].iter().fold(false, |on, k| on | (unsafe { GetAsyncKeyState(*k as i32) } != 0))
}

unsafe extern "system" fn on_message(window: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let y = (lparam >> 16) as i16 as i32;
    let mut paint = false;
    let mut close = false;
    STATE.with_borrow_mut(|s| {
        let Some(s) = s else { return };
        let before = s.lit;
        match msg {
            WM_MOUSEMOVE if lparam != s.mouse => {
                s.mouse = lparam;
                s.lit = s.layout.row_at(y);
                s.by_mouse = true;
            }
            WM_LBUTTONUP | WM_RBUTTONUP => {
                s.picked = s.layout.row_at(y);
                close = s.picked.is_some();
            }
            WM_KEYDOWN => {
                let key = wparam as u16;
                s.by_mouse = false;
                match key {
                    VK_DOWN | VK_TAB => s.lit = step(&s.rows, s.lit, true),
                    VK_UP => s.lit = step(&s.rows, s.lit, false),
                    VK_HOME => s.lit = step(&s.rows, None, true),
                    VK_END => s.lit = step(&s.rows, None, false),
                    VK_RETURN | VK_SPACE => {
                        s.picked = s.lit;
                        close = s.picked.is_some();
                    }
                    VK_ESCAPE => close = true,
                    _ => {}
                }
            }
            WM_TIMER => {
                let (mut at, mut r) = (POINT { x: 0, y: 0 }, std::mem::zeroed());
                GetCursorPos(&mut at);
                GetWindowRect(window, &mut r);
                let outside = at.x < r.left || at.x >= r.right || at.y < r.top || at.y >= r.bottom;
                // Если Windows не сделала меню активным, об уходе из него она не сообщит.
                close = clicked() && outside;
                if outside && s.by_mouse {
                    s.lit = None;
                }
            }
            WM_ACTIVATE => close = wparam as u32 & 0xFFFF == WA_INACTIVE,
            WM_CLOSE => close = true,
            _ => {}
        }
        paint = s.lit != before;
    });
    if paint {
        repaint(window);
    }
    if close {
        PostQuitMessage(0);
    }
    if msg == WM_CLOSE {
        return 0; // окно уберёт run
    }
    DefWindowProcW(window, msg, wparam, lparam)
}

unsafe fn repaint(window: HWND) {
    let picture = STATE.with_borrow(|s| s.as_ref().map(|s| (draw(&s.rows, &s.layout, &s.look, s.lit), s.layout.size)));
    if let Some((pixels, size)) = picture {
        paint(window, &pixels, size);
    }
}

/// Показывает в окне `WS_EX_LAYERED` картинку BGRA, где цвет уже умножен на прозрачность.
pub unsafe fn paint(window: HWND, pixels: &[u8], [w, h]: [i32; 2]) {
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h, // строки сверху вниз
            biPlanes: 1,
            biBitCount: 32,
            ..std::mem::zeroed()
        },
        ..std::mem::zeroed()
    };
    let dc = CreateCompatibleDC(std::ptr::null_mut());
    let mut bits = std::ptr::null_mut();
    let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
    if !bitmap.is_null() {
        std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits as *mut u8, pixels.len());
        let old = SelectObject(dc, bitmap);
        let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 };
        let (size, zero) = (SIZE { cx: w, cy: h }, POINT { x: 0, y: 0 });
        UpdateLayeredWindow(window, std::ptr::null_mut(), std::ptr::null(), &size, dc, &zero, 0, &blend, ULW_ALPHA);
        SelectObject(dc, old);
        DeleteObject(bitmap);
    }
    DeleteDC(dc);
}

// --- вид: от Windows не зависит ---

/// Размеры при масштабе 100%.
const ROW: f32 = 30.0;
const GAP: f32 = 13.0; // высота разделителя
const PAD: f32 = 10.0; // над первой строкой и под последней
const SIDE: f32 = 26.0; // от наклонного края до текста
const TEXT: f32 = 20.0;
const SLANT: f32 = 0.085; // наклон боков, как у шторки лаунчера
const EDGE: f32 = 2.0;

struct Layout {
    scale: f32,
    size: [i32; 2],
    /// Верх и высота каждой строки; у разделителей строка не выбирается.
    rows: Vec<(f32, f32, bool)>,
}

impl Layout {
    fn new(names: &[&str], scale: f32) -> Self {
        let mut y = PAD * scale;
        let mut rows = Vec::new();
        for name in names {
            let h = if name.is_empty() { GAP } else { ROW } * scale;
            rows.push((y, h, !name.is_empty()));
            y += h;
        }
        let h = y + PAD * scale;
        let text = names.iter().map(|n| width(&n.to_uppercase(), TEXT * scale)).fold(0.0, f32::max);
        let w = text + (SIDE * 2.0) * scale + h * SLANT;
        Layout { scale, size: [w.ceil() as i32, h.ceil() as i32], rows }
    }

    fn row_at(&self, y: i32) -> Option<usize> {
        let y = y as f32;
        self.rows.iter().position(|(top, h, real)| *real && (*top..top + h).contains(&y))
    }
}

/// Следующая строка по кругу мимо разделителей.
fn step(rows: &[&str], from: Option<usize>, down: bool) -> Option<usize> {
    let n = rows.len();
    let start = from.unwrap_or(if down { n.wrapping_sub(1) } else { 0 });
    (1..=n).map(|i| if down { start + i } else { start + n - i } % n).find(|i| !rows[*i].is_empty())
}

fn font() -> &'static fontdue::Font {
    static FONT: OnceLock<fontdue::Font> = OnceLock::new();
    FONT.get_or_init(|| {
        let bytes: &[u8] = include_bytes!("../assets/FiraSansExtraCondensed-BlackItalic.ttf");
        fontdue::Font::from_bytes(bytes, fontdue::FontSettings::default()).expect("шрифт вшит в программу")
    })
}

pub fn width(s: &str, px: f32) -> f32 {
    s.chars().map(|c| font().metrics(c, px).advance_width).sum()
}

/// Готовая картинка: BGRA, цвет уже умножен на прозрачность.
fn draw(rows: &[&str], layout: &Layout, look: &Look, lit: Option<usize>) -> Vec<u8> {
    let u = layout.scale;
    let [w, h] = layout.size.map(|v| v as f32);
    let skew = h * SLANT;
    let mut c = Canvas::new(layout.size);
    let [ink, azure, navy, white] = [INK, AZURE, NAVY, WHITE].map(|v| look.apply(v));
    let edge = (EDGE * u).round();
    c.slab([0.0, 0.0, w - skew, h], skew, azure);
    c.slab([edge + SLANT * edge, edge, w - skew - edge * 2.0, h - edge * 2.0], skew - edge * 2.0 * SLANT, ink);
    for (i, (name, (top, rh, real))) in rows.iter().zip(&layout.rows).enumerate() {
        // Левый край меню на высоте низа и середины строки.
        let left = |y: f32| (h - y) * SLANT;
        let bottom = left(top + rh);
        if !real {
            let y = (top + rh * 0.5).round();
            let line = [azure[0], azure[1], azure[2], 0.45];
            c.slab([left(y) + SIDE * u, y, w - skew - SIDE * 2.0 * u, u.round().max(1.0)], 0.0, line);
            continue;
        }
        let on = lit == Some(i);
        if on {
            let (x, len, lean) = (bottom + 9.0 * u, w - skew - 22.0 * u, rh * 0.22);
            c.slab([x + 4.0 * u, top + 3.0 * u, len, rh - 2.0 * u], lean, azure);
            c.slab([x, *top, len, rh - 2.0 * u], lean, white);
        }
        let base = top + rh * 0.5 + TEXT * u * 0.34 - if on { u } else { 0.0 };
        c.text(left(top + rh * 0.5) + SIDE * u, base, TEXT * u, &name.to_uppercase(), if on { navy } else { white });
    }
    c.bytes()
}

/// Простая картинка: ею же рисуется курсор.
pub struct Canvas {
    size: [i32; 2],
    /// Цвет уже умножен на прозрачность.
    pub px: Vec<[f32; 4]>,
}

impl Canvas {
    pub fn new(size: [i32; 2]) -> Self {
        Canvas { size, px: vec![[0.0; 4]; (size[0] * size[1]) as usize] }
    }

    fn blend(&mut self, x: i32, y: i32, c: Color, cover: f32) {
        if x < 0 || y < 0 || x >= self.size[0] || y >= self.size[1] {
            return;
        }
        let p = &mut self.px[(y * self.size[0] + x) as usize];
        let a = c[3] * cover.clamp(0.0, 1.0);
        for (v, c) in p.iter_mut().zip([c[0], c[1], c[2], 1.0]) {
            *v = c * a + *v * (1.0 - a);
        }
    }

    /// Плашка со скошенными боками: верх сдвинут вправо на `skew`. Края сглажены.
    pub fn slab(&mut self, [x, y, w, h]: [f32; 4], skew: f32, c: Color) {
        const SUB: i32 = 4;
        for py in y.floor() as i32..(y + h).ceil() as i32 {
            for px in x.floor() as i32..(x + w + skew).ceil() as i32 {
                let cover: f32 = (0..SUB).map(|i| {
                    let sy = py as f32 + (i as f32 + 0.5) / SUB as f32;
                    if sy < y || sy >= y + h {
                        return 0.0;
                    }
                    let from = x + skew * (1.0 - (sy - y) / h);
                    ((px as f32 + 1.0).min(from + w) - (px as f32).max(from)).clamp(0.0, 1.0)
                }).sum();
                if cover > 0.0 {
                    self.blend(px, py, c, cover / SUB as f32);
                }
            }
        }
    }

    /// BGRA для окна.
    pub fn bytes(&self) -> Vec<u8> {
        self.px.iter().flat_map(|[r, g, b, a]| [*b, *g, *r, *a].map(|v| (v * 255.0).round() as u8)).collect()
    }

    pub fn text(&mut self, x: f32, base: f32, px: f32, s: &str, c: Color) {
        let mut pen = x;
        for ch in s.chars() {
            let (m, bits) = font().rasterize(ch, px);
            let left = pen.round() as i32 + m.xmin;
            let top = base.round() as i32 - m.ymin - m.height as i32;
            for (i, a) in bits.iter().enumerate().filter(|(_, a)| **a > 0) {
                self.blend(left + (i % m.width) as i32, top + (i / m.width) as i32, c, *a as f32 / 255.0);
            }
            pen += m.advance_width;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROWS: [&str; 4] = ["Снимок", "Папка", "", "Выход"];

    #[test]
    fn arrows_go_round_and_skip_separators() {
        assert_eq!(step(&ROWS, None, true), Some(0));
        assert_eq!(step(&ROWS, None, false), Some(3));
        assert_eq!(step(&ROWS, Some(1), true), Some(3));
        assert_eq!(step(&ROWS, Some(3), true), Some(0));
        assert_eq!(step(&ROWS, Some(3), false), Some(1));
        assert_eq!(step(&[], None, true), None);
    }

    #[test]
    fn rows_are_found_by_height() {
        let l = Layout::new(&ROWS, 1.5);
        for (i, (top, h, real)) in l.rows.iter().enumerate() {
            assert_eq!(l.row_at((top + h * 0.5) as i32), real.then_some(i));
        }
        assert_eq!(l.row_at(0), None);
        assert_eq!(l.row_at(l.size[1] - 1), None);
    }

    #[test]
    fn picture_fits_the_window() {
        for scale in [1.0, 1.25, 2.0] {
            let l = Layout::new(&ROWS, scale);
            let picture = draw(&ROWS, &l, &Look::PLAIN, Some(1));
            assert_eq!(picture.len(), (l.size[0] * l.size[1] * 4) as usize);
            assert_eq!(picture[3], 0, "угол срезан");
        }
    }

    #[test]
    fn menu_stays_on_the_monitor() {
        assert_eq!(beside(100, 50, 0, 1000), 100);
        assert_eq!(beside(980, 50, 0, 1000), 930);
        assert_eq!(beside(1030, 50, 0, 1000), 950, "щелчок по панели задач");
        assert_eq!(beside(-1900, 50, -1920, 0), -1900);
        assert_eq!(beside(10, 2000, 0, 1000), 0);
    }
}
