//! Запись области экрана в GIF.
//!
//! Живёт в своём потоке: снимает кадры, рисует рамку и плашку, а сжимает их ещё один поток,
//! чтобы съёмка его не ждала. Рамка и плашка для захвата не видны.
use crate::{
    capture::{self, Rect},
    gfx::Look,
    log,
    menu::{paint, width, Canvas},
    output::{self, Outcome},
    reel::Reel,
    scene::{AZURE, CYAN, INK, RED, WHITE},
    wgc,
};
use std::{
    cell::Cell,
    path::PathBuf,
    ptr,
    sync::{
        atomic::{AtomicU8, Ordering::Relaxed},
        mpsc, Arc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
    Graphics::{Dwm::DwmFlush, Gdi::*},
    System::LibraryLoader::GetModuleHandleW,
    UI::WindowsAndMessaging::*,
};

const FPS: u32 = 15;
/// Кадр больше не бывает: GIF в полный экран весил бы десятки мегабайт.
const LARGEST: f32 = 1280.0;
/// Сколько кадров могут ждать сжатия. Не помещаются — пропускаются, а время остаётся верным.
const QUEUE: usize = 20;
/// Сколько висит плашка с итогом: об ошибке читать дольше.
const SHOWN: [Duration; 2] = [Duration::from_millis(2500), Duration::from_secs(6)];

/// Что записать: место на рабочем столе и куда положить.
pub struct Job {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
    pub seconds: u64,
    pub root: PathBuf,
    pub app: String,
    pub look: Look,
}

const RUN: u8 = 0;
const ENOUGH: u8 = 1; // дописать и сохранить
const QUIT: u8 = 2; // то же, но плашку с итогом не держать

pub struct Recording {
    order: Arc<AtomicU8>,
    thread: JoinHandle<()>,
}

impl Recording {
    /// `done` получает итог, как только файл записан.
    pub fn start(job: Job, done: impl FnOnce(Outcome) + Send + 'static) -> Self {
        let order = Arc::new(AtomicU8::new(RUN));
        let ours = order.clone();
        let thread = thread::spawn(move || unsafe { run(job, &ours, done) });
        Recording { order, thread }
    }

    /// Закончить раньше срока; снятое сохранится.
    pub fn stop(&self) {
        let _ = self.order.compare_exchange(RUN, ENOUGH, Relaxed, Relaxed);
    }

    /// Дождаться файла и сразу убрать плашку.
    pub fn close(self) {
        self.order.store(QUIT, Relaxed);
        let _ = self.thread.join();
    }
}

/// Размер GIF для области.
fn fit(w: u32, h: u32) -> (u32, u32) {
    let k = (LARGEST / w.max(h) as f32).min(1.0);
    let side = |v: u32| ((v as f32 * k).round() as u32).max(1);
    (side(w), side(h))
}

unsafe fn run(job: Job, order: &AtomicU8, done: impl FnOnce(Outcome)) {
    let screen = Signs::new(&job);
    // Последний кадр оверлея ещё может быть на экране.
    DwmFlush();
    DwmFlush();
    let result = film(&job, order, &screen);
    let outcome = output::deliver_gif(&job.root, &job.app, result);
    let (title, detail) = match (&outcome.file, &outcome.clipboard) {
        (Ok(_), Ok(())) => ("СОХРАНЕНО", "В буфере обмена   /   щелчок — показать в папке".to_string()),
        (Ok(_), Err(_)) => ("СОХРАНЕНО", "Буфер обмена занят   /   щелчок — показать в папке".to_string()),
        (Err(e), _) => ("НЕ СОХРАНЕНО", e.clone()),
    };
    let file = outcome.file.as_ref().ok().cloned();
    let ok = file.is_some();
    done(outcome);
    screen.plate(title, &detail, if ok { 1.0 } else { 0.0 }, if ok { AZURE } else { RED });
    CLICKED.set(false);
    let until = Instant::now() + SHOWN[!ok as usize];
    while Instant::now() < until && order.load(Relaxed) != QUIT {
        pump();
        if CLICKED.get() {
            if let Some(file) = file {
                crate::open_in_explorer(&file);
            }
            break;
        }
        thread::sleep(Duration::from_millis(15));
    }
}

/// Снимает кадры, пока не выйдет время, и возвращает готовый GIF.
unsafe fn film(job: &Job, order: &AtomicU8, signs: &Signs) -> Result<Vec<u8>, String> {
    let (w, h) = fit(job.w, job.h);
    let mut camera = Camera::new(job, (w, h))?;
    let mut reel = Reel::new(Vec::new(), w as u16, h as u16)?;
    let (tx, rx) = mpsc::sync_channel::<(Vec<u8>, u64)>(QUEUE);
    let (end, ended) = mpsc::channel();
    let packer = thread::spawn(move || {
        for (frame, at) in rx {
            reel.add(&frame, at)?;
        }
        reel.finish(ended.recv().unwrap_or(0))
    });
    let started = Instant::now();
    let total = Duration::from_secs(job.seconds);
    let (mut next, mut lost) = (0, 0);
    let result = loop {
        pump();
        let now = started.elapsed();
        if now >= total || order.load(Relaxed) != RUN || CLICKED.get() {
            break Ok(now.min(total));
        }
        let due = Duration::from_secs(next as u64) / FPS;
        if now < due {
            thread::sleep((due - now).min(Duration::from_millis(10)));
            continue;
        }
        // Не успели — пропущенные кадры не догоняем.
        next = (now.as_secs_f32() * FPS as f32) as u32 + 1;
        match camera.frame() {
            Ok(Some(frame)) => match tx.try_send((frame, now.as_millis() as u64)) {
                Ok(()) => {}
                Err(mpsc::TrySendError::Full(_)) => lost += 1,
                Err(mpsc::TrySendError::Disconnected(_)) => break Ok(now), // ошибку вернёт packer
            },
            Ok(None) => {} // на экране ничего не изменилось
            Err(e) => break Err(e),
        }
        let left = (total - now.min(total)).as_secs_f32();
        let text = format!("ЗАПИСЬ — {left:.1}").replace('.', ",");
        let pulse = now.as_millis() % 1000 < 600;
        signs.plate(&text, "Щелчок сюда или клавиша снимка — закончить", left / job.seconds as f32, if pulse { RED } else { INK });
    };
    drop(camera);
    drop(tx);
    signs.unframe();
    signs.plate("СОХРАНЯЮ", "Собираю GIF", 0.0, AZURE);
    let _ = end.send(result.as_ref().map_or(0, |t| t.as_millis() as u64));
    while !packer.is_finished() {
        pump();
        thread::sleep(Duration::from_millis(10));
    }
    let bytes = packer.join().map_err(|_| "сжатие прервалось".to_string())?;
    if lost > 0 {
        log::write(&format!("Запись GIF: пропущено кадров — {lost}, сжатие не успевало"));
    }
    result.and(bytes)
}

// --- съёмка ---

/// Обычно хватает GDI. Мониторы в HDR и те, что выходят чёрными, снимает Windows Graphics Capture.
enum Camera {
    Gdi(Gdi),
    Live(wgc::Live, (u32, u32)),
}

impl Camera {
    unsafe fn new(job: &Job, size: (u32, u32)) -> Result<Self, String> {
        let mut gdi = Gdi::new(job, size)?;
        // Graphics Capture снимает мониторы по одному: область на двух сразу остаётся за GDI.
        let inside = |r: &RECT| {
            job.x >= r.left && job.y >= r.top && job.x + job.w as i32 <= r.right && job.y + job.h as i32 <= r.bottom
        };
        let Some((monitor, r)) = capture::monitors().into_iter().find(|(_, r)| inside(r)) else {
            return Ok(Camera::Gdi(gdi));
        };
        let white = wgc::hdr_white(monitor as isize);
        let black = |f: Vec<u8>| f.chunks_exact(4).step_by(7).all(|p| p[..3].iter().all(|v| *v <= 2));
        if white.is_none() && !black(gdi.frame(false)?) {
            return Ok(Camera::Gdi(gdi));
        }
        let clip = Rect { x: (job.x - r.left) as u32, y: (job.y - r.top) as u32, w: job.w, h: job.h };
        let live = log::check("Запись через Windows Graphics Capture не началась", wgc::Live::new(monitor as isize, white, clip));
        Ok(live.map_or(Camera::Gdi(gdi), |live| Camera::Live(live, size)))
    }

    /// Кадр BGRA нужного размера. `None` — новее прошлого пока нет.
    unsafe fn frame(&mut self) -> Result<Option<Vec<u8>>, String> {
        match self {
            Camera::Gdi(gdi) => gdi.frame(true).map(Some),
            Camera::Live(live, size) => {
                Ok(live.next()?.map(|p| if (p.w, p.h) == *size { p.bgra } else { output::squeeze(&p.bgra, p.w, p.h, size.0, size.1) }))
            }
        }
    }
}

/// Захват области через GDI, сразу в размере GIF.
struct Gdi {
    from: [i32; 4],
    size: (u32, u32),
    screen: HDC,
    dc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    bits: *const u8,
}

impl Gdi {
    unsafe fn new(job: &Job, size: (u32, u32)) -> Result<Self, String> {
        let screen = GetDC(ptr::null_mut());
        if screen.is_null() {
            return Err("нет доступа к экрану".into());
        }
        let dc = CreateCompatibleDC(screen);
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: size.0 as i32,
                biHeight: -(size.1 as i32), // сверху вниз
                biPlanes: 1,
                biBitCount: 32,
                ..std::mem::zeroed()
            },
            ..std::mem::zeroed()
        };
        let mut bits = ptr::null_mut();
        let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, ptr::null_mut(), 0);
        if bitmap.is_null() {
            DeleteDC(dc);
            ReleaseDC(ptr::null_mut(), screen);
            return Err("не хватило памяти для кадра".into());
        }
        let old = SelectObject(dc, bitmap as _);
        SetStretchBltMode(dc, HALFTONE);
        SetBrushOrgEx(dc, 0, 0, ptr::null_mut()); // так велит документация к HALFTONE
        Ok(Gdi { from: [job.x, job.y, job.w as i32, job.h as i32], size, screen, dc, bitmap, old, bits: bits as _ })
    }

    unsafe fn frame(&mut self, pointer: bool) -> Result<Vec<u8>, String> {
        let [x, y, w, h] = self.from;
        let (tw, th) = (self.size.0 as i32, self.size.1 as i32);
        // Без CAPTUREBLT: от него при каждом кадре мигал бы курсор.
        let copied = if (w, h) == (tw, th) {
            BitBlt(self.dc, 0, 0, w, h, self.screen, x, y, SRCCOPY)
        } else {
            StretchBlt(self.dc, 0, 0, tw, th, self.screen, x, y, w, h, SRCCOPY)
        };
        if copied == 0 {
            return Err("Windows не отдала изображение экрана".into());
        }
        if pointer {
            self.draw_pointer();
        }
        GdiFlush();
        Ok(std::slice::from_raw_parts(self.bits, (tw * th * 4) as usize).to_vec())
    }

    /// GDI снимает экран без курсора, а в записи он нужен.
    unsafe fn draw_pointer(&self) {
        let mut info = CURSORINFO { cbSize: size_of::<CURSORINFO>() as u32, ..std::mem::zeroed() };
        let mut icon: ICONINFO = std::mem::zeroed();
        if GetCursorInfo(&mut info) == 0 || info.flags & CURSOR_SHOWING == 0 || GetIconInfo(info.hCursor as _, &mut icon) == 0 {
            return;
        }
        let mut shape: BITMAP = std::mem::zeroed();
        GetObjectW(icon.hbmMask as _, size_of::<BITMAP>() as i32, &mut shape as *mut _ as _);
        // У чёрно-белых курсоров обе маски лежат в одной картинке, друг под другом.
        let tall = if icon.hbmColor.is_null() { shape.bmHeight / 2 } else { shape.bmHeight };
        let [x, y, w, _] = self.from;
        let k = self.size.0 as f32 / w as f32;
        let at = |v: i32| (v as f32 * k).round() as i32;
        let (left, top) = (info.ptScreenPos.x - icon.xHotspot as i32 - x, info.ptScreenPos.y - icon.yHotspot as i32 - y);
        DrawIconEx(self.dc, at(left), at(top), info.hCursor as _, at(shape.bmWidth).max(1), at(tall).max(1), 0, ptr::null_mut(), DI_NORMAL);
        for bitmap in [icon.hbmMask, icon.hbmColor] {
            if !bitmap.is_null() {
                DeleteObject(bitmap as _);
            }
        }
    }
}

impl Drop for Gdi {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            DeleteObject(self.bitmap as _);
            DeleteDC(self.dc);
            ReleaseDC(ptr::null_mut(), self.screen);
        }
    }
}

// --- рамка и плашка ---

/// Размер плашки на мониторе высотой 1080.
const PLATE: [f32; 2] = [372.0, 66.0];

thread_local! {
    /// По плашке щёлкнули.
    static CLICKED: Cell<bool> = const { Cell::new(false) };
}

struct Signs {
    frame: HWND,
    plate: HWND,
    size: [i32; 2],
    unit: f32,
    look: Look,
}

/// `[x, y, ширина, высота]` на рабочем столе.
type Spot = [i32; 4];

fn meet(a: Spot, b: Spot) -> bool {
    a[0] < b[0] + b[2] && b[0] < a[0] + a[2] && a[1] < b[1] + b[3] && b[1] < a[1] + a[3]
}

fn within(a: Spot, b: Spot) -> bool {
    a[0] >= b[0] && a[1] >= b[1] && a[0] + a[2] <= b[0] + b[2] && a[1] + a[3] <= b[1] + b[3]
}

/// Место плашки: рядом с областью, иначе на другом мониторе, а если негде — в её углу.
fn beside(area: Spot, [w, h]: [i32; 2], gap: i32, monitors: &[Spot]) -> Spot {
    let [x, y, aw, ah] = area;
    let near = [
        [x + aw - w, y + ah + gap, w, h],
        [x + aw - w, y - gap - h, w, h],
        [x, y + ah + gap, w, h],
        [x, y - gap - h, w, h],
        [x + aw + gap, y + ah - h, w, h],
        [x - gap - w, y + ah - h, w, h],
    ];
    let corner = monitors.iter().map(|m| [m[0] + m[2] - w - gap, m[1] + gap, w, h]);
    near.into_iter()
        .chain(corner)
        .find(|s| !meet(*s, area) && monitors.iter().any(|m| within(*s, *m)))
        .unwrap_or([x + aw - w - gap, y + ah - h - gap, w, h])
}

impl Signs {
    unsafe fn new(job: &Job) -> Self {
        CLICKED.set(false);
        let area = [job.x, job.y, job.w as i32, job.h as i32];
        let monitors: Vec<Spot> = capture::monitors()
            .iter()
            .map(|(_, r)| [r.left, r.top, r.right - r.left, r.bottom - r.top])
            .collect();
        let middle = [job.x + job.w as i32 / 2, job.y + job.h as i32 / 2, 1, 1];
        let home = monitors.iter().find(|m| within(middle, **m)).copied().unwrap_or(area);
        let unit = (home[3] as f32 / 1080.0).clamp(0.8, 4.0);
        let size = PLATE.map(|v| (v * unit) as i32);
        let line = (3.0 * unit).round() as i32;
        // Рамка — снаружи области; там, где монитор кончился, она заходит внутрь.
        let all = monitors.iter().fold([i32::MAX, i32::MAX, i32::MIN, i32::MIN], |a, m| {
            [a[0].min(m[0]), a[1].min(m[1]), a[2].max(m[0] + m[2]), a[3].max(m[1] + m[3])]
        });
        let (x0, y0) = ((area[0] - line).max(all[0]), (area[1] - line).max(all[1]));
        let (x1, y1) = ((area[0] + area[2] + line).min(all[2]), (area[1] + area[3] + line).min(all[3]));
        let border = [x0, y0, x1 - x0, y1 - y0];
        let outside = border == [area[0] - line, area[1] - line, area[2] + line * 2, area[3] + line * 2];
        let place = beside(area, size, line * 4, &monitors);
        Signs {
            // Старые Windows 10 прятать окна от захвата не умеют: тогда показываем лишь то, что не попадёт в кадр.
            frame: Self::window(border, WS_EX_TRANSPARENT, !outside)
                .inspect(|w| paint(*w, &ring([border[2], border[3]], line), [border[2], border[3]]))
                .unwrap_or(ptr::null_mut()),
            plate: Self::window(place, 0, meet(place, area)).unwrap_or(ptr::null_mut()),
            size,
            unit,
            look: job.look,
        }
    }

    /// Окно, которое не отбирает клавиатуру. `over` — оно лежит на снимаемой области.
    unsafe fn window([x, y, w, h]: Spot, more: u32, over: bool) -> Option<HWND> {
        let name: Vec<u16> = "LunashotRecord\0".encode_utf16().collect();
        let class = WNDCLASSW {
            lpfnWndProc: Some(on_message),
            hInstance: GetModuleHandleW(ptr::null()),
            hCursor: LoadCursorW(ptr::null_mut(), IDC_HAND),
            lpszClassName: name.as_ptr(),
            ..std::mem::zeroed()
        };
        RegisterClassW(&class); // во второй раз откажет: класс уже есть
        let style = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | more;
        let none = ptr::null_mut();
        let window = CreateWindowExW(style, name.as_ptr(), name.as_ptr(), WS_POPUP, x, y, w, h, none, none, class.hInstance, ptr::null());
        if window.is_null() {
            return None;
        }
        if SetWindowDisplayAffinity(window, WDA_EXCLUDEFROMCAPTURE) == 0 && over {
            DestroyWindow(window);
            return None;
        }
        ShowWindow(window, SW_SHOWNOACTIVATE);
        Some(window)
    }

    /// `part` — сколько осталось, от 0 до 1.
    unsafe fn plate(&self, title: &str, detail: &str, part: f32, light: [f32; 4]) {
        if !self.plate.is_null() {
            paint(self.plate, &draw_plate(self.size, self.unit, &self.look, title, detail, part, light), self.size);
        }
    }

    unsafe fn unframe(&self) {
        if !self.frame.is_null() {
            ShowWindow(self.frame, SW_HIDE);
        }
    }
}

impl Drop for Signs {
    fn drop(&mut self) {
        for w in [self.frame, self.plate] {
            if !w.is_null() {
                unsafe { DestroyWindow(w) };
            }
        }
    }
}

unsafe extern "system" fn on_message(window: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_LBUTTONUP => CLICKED.set(true),
        WM_MOUSEACTIVATE => return MA_NOACTIVATE as LRESULT,
        _ => {}
    }
    DefWindowProcW(window, msg, wparam, lparam)
}

unsafe fn pump() {
    let mut msg = std::mem::zeroed();
    while PeekMessageW(&mut msg, ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
        DispatchMessageW(&msg);
    }
}

/// Красный контур, внутри прозрачный.
fn ring([w, h]: [i32; 2], line: i32) -> Vec<u8> {
    let color = [RED[2], RED[1], RED[0], 1.0].map(|v| (v * 255.0).round() as u8);
    let mut px = vec![0; (w * h * 4) as usize];
    for (y, row) in px.chunks_exact_mut((w * 4) as usize).enumerate() {
        let whole = (y as i32) < line || y as i32 >= h - line;
        for (x, p) in row.chunks_exact_mut(4).enumerate() {
            if whole || (x as i32) < line || x as i32 >= w - line {
                p.copy_from_slice(&color);
            }
        }
    }
    px
}

fn draw_plate(size: [i32; 2], u: f32, look: &Look, title: &str, detail: &str, part: f32, light: [f32; 4]) -> Vec<u8> {
    let [w, h] = size.map(|v| v as f32);
    let skew = 14.0 * u;
    let edge = (2.0 * u).round();
    let [ink, azure, cyan, white] = [INK, AZURE, CYAN, WHITE].map(|c| look.apply(c));
    // Красный — это «запись» при любом оттенке.
    let light = if light == RED { RED } else { look.apply(light) };
    let mut c = Canvas::new(size);
    c.slab([0.0, 0.0, w - skew, h], skew, azure);
    let lean = skew * (h - edge * 2.0) / h;
    c.slab([edge * 1.3, edge, w - skew - edge * 2.6, h - edge * 2.0], lean, ink);
    c.slab([24.0 * u, 15.0 * u, 13.0 * u, 16.0 * u], 4.0 * u, light);
    let cut = |s: &str, x: f32, px: f32| {
        let room = w - x - skew - 8.0 * u;
        let mut s = s.to_string();
        if width(&s, px) > room {
            while !s.is_empty() && width(&format!("{s}…"), px) > room {
                s.pop();
            }
            s.push('…');
        }
        s
    };
    c.text(50.0 * u, 31.0 * u, 24.0 * u, &cut(title, 50.0 * u, 24.0 * u), white);
    c.text(20.0 * u, 50.0 * u, 15.0 * u, &cut(detail, 20.0 * u, 15.0 * u), cyan);
    let long = w - skew - 30.0 * u;
    c.slab([13.0 * u, h - 8.0 * u, long * part.clamp(0.0, 1.0), 3.0 * u], 0.0, azure);
    c.bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gif_keeps_the_shape_and_is_not_too_large() {
        assert_eq!(fit(640, 480), (640, 480));
        assert_eq!(fit(3840, 2160), (1280, 720));
        assert_eq!(fit(1000, 2560), (500, 1280));
        assert_eq!(fit(5000, 1), (1280, 1));
    }

    #[test]
    fn plate_does_not_cover_the_area_while_there_is_room() {
        let one = [[0, 0, 1920, 1080]];
        let two = [[0, 0, 1920, 1080], [-1280, 100, 1280, 720]];
        let size = [372, 66];
        let free = |area: Spot, all: &[Spot]| {
            let s = beside(area, size, 12, all);
            assert!(all.iter().any(|m| within(s, *m)), "{s:?} за экраном");
            !meet(s, area)
        };
        assert!(free([600, 300, 500, 400], &one), "под областью");
        assert!(free([600, 300, 500, 780], &one), "над областью");
        assert!(free([0, 0, 1400, 1080], &one), "сбоку");
        assert!(!free([0, 0, 1920, 1080], &one), "больше негде");
        assert!(free([0, 0, 1920, 1080], &two), "на другом мониторе");
    }

    #[test]
    fn ring_is_empty_inside() {
        let px = ring([20, 10], 3);
        let clear = px.chunks_exact(4).filter(|p| p[3] == 0).count();
        assert_eq!(clear, 14 * 4);
    }

    /// Плашка поверх области в кадр не попадает, а полупрозрачные окна других программ — попадают.
    #[test]
    fn our_signs_are_hidden_but_other_layered_windows_are_not() {
        let job = Job { x: 500, y: 100, w: 120, h: 80, seconds: 1, root: PathBuf::new(), app: String::new(), look: Look::PLAIN };
        let size = [120, 80];
        let color = |bgr: [u8; 3]| [bgr[0], bgr[1], bgr[2], 255].repeat(120 * 80);
        let settle = || {
            for _ in 0..25 {
                unsafe { pump() };
                thread::sleep(Duration::from_millis(10));
            }
        };
        unsafe {
            let Ok(mut gdi) = Gdi::new(&job, (120, 80)) else { return println!("экрана нет, проверять нечего") };
            let share = |f: Vec<u8>, bgr: [u8; 3]| f.chunks_exact(4).filter(|p| p[..3] == bgr).count() * 100 / (120 * 80);
            let (green, red) = ([10, 200, 30], [20, 30, 210]);
            let Some(other) = Signs::window([500, 100, 120, 80], 0, false) else { return println!("окна не создаются") };
            SetWindowDisplayAffinity(other, WDA_NONE);
            paint(other, &color(green), size);
            settle();
            let seen = share(gdi.frame(false).unwrap(), green);
            println!("чужое окно видно на {seen}%");
            assert!(seen > 90);
            match Signs::window([500, 100, 120, 80], 0, true) {
                None => println!("эта Windows прятать окна от захвата не умеет"),
                Some(ours) => {
                    paint(ours, &color(red), size);
                    settle();
                    let f = gdi.frame(false).unwrap();
                    println!("сквозь нашу плашку видно {}%", share(f.clone(), green));
                    assert!(share(f.clone(), red) == 0 && share(f, green) > 90);
                    DestroyWindow(ours);
                }
            }
            DestroyWindow(other);
        }
    }

    /// Настоящая запись: квадрат ползёт по экрану, рамка и плашка в кадр не попадают.
    /// Место выбрано в стороне от окон из других проверок: они идут одновременно.
    #[test]
    fn screen_is_recorded() {
        let root = std::env::temp_dir().join(format!("lunashot-record-{}", std::process::id()));
        let job = || Job { x: 100, y: 400, w: 300, h: 200, seconds: 1, root: root.clone(), app: "Проба".into(), look: Look::PLAIN };
        if let Err(e) = unsafe { Gdi::new(&job(), (300, 200)).and_then(|mut g| g.frame(true)) } {
            return println!("экрана нет, проверять нечего: {e}");
        }
        let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
        unsafe {
            const SS_WHITERECT: u32 = 6;
            const SS_BLACKRECT: u32 = 4;
            let make = |x, w, look| {
                CreateWindowExW(
                    WS_EX_TOPMOST, class.as_ptr(), ptr::null(), WS_POPUP | WS_VISIBLE | look, x, 400, w, 200,
                    ptr::null_mut(), ptr::null_mut(), ptr::null_mut(), ptr::null(),
                )
            };
            let (back, block) = (make(100, 300, SS_WHITERECT), make(100, 40, SS_BLACKRECT));
            for _ in 0..30 {
                pump();
                thread::sleep(Duration::from_millis(10));
            }
            let (tx, rx) = mpsc::channel();
            let recording = Recording::start(job(), move |o| { let _ = tx.send(o); });
            let started = Instant::now();
            let outcome = loop {
                let at = 100 + (started.elapsed().as_millis() as i32 / 5).min(250);
                SetWindowPos(block, HWND_TOPMOST, at, 400, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE);
                pump();
                if let Ok(o) = rx.try_recv() {
                    break o;
                }
                assert!(started.elapsed() < Duration::from_secs(20), "запись не закончилась");
                thread::sleep(Duration::from_millis(10));
            };
            recording.close();
            DestroyWindow(block);
            DestroyWindow(back);
            let file = outcome.file.expect("файл записан");
            let bytes = std::fs::read(&file).unwrap();
            let mut dec = gif::DecodeOptions::new().read_info(&bytes[..]).unwrap();
            assert_eq!((dec.width(), dec.height()), (300, 200));
            let (mut frames, mut time) = (0, 0);
            while let Some(f) = dec.read_next_frame().unwrap() {
                frames += 1;
                time += f.delay as u32;
            }
            println!("кадров {frames}, длится {time} сотых, {} байт, буфер: {:?}", bytes.len(), outcome.clipboard);
            assert!(frames >= 4, "квадрат двигался");
            assert!((95..=106).contains(&time), "секунда остаётся секундой");
            let (rgba, w, _) = crate::reel::first_frame(&bytes[..]).unwrap();
            let red = rgba.chunks_exact(4).filter(|p| p[0] > 200 && p[1] < 60).count();
            assert_eq!(red, 0, "рамка не попала в запись");
            let white = rgba.chunks_exact(4).filter(|p| p[..3] == [255; 3]).count();
            assert!(white > (w * 200) as usize / 2, "белых точек {white}");
        }
        std::fs::remove_dir_all(root).unwrap();
    }
}
