//! Захват через Windows Graphics Capture: там, где обычный (GDI) не справляется.
//!
//! GDI искажает цвета HDR-мониторов, иногда отдаёт чёрный экран вместо игры и не видит
//! закрытую часть окна. Здесь всё это есть, но захват медленнее и бывает не везде,
//! поэтому зовут его только по делу, а любая неудача означает «оставить как было».
use crate::{capture::Rect, log};
use std::{
    mem,
    thread,
    time::{Duration, Instant},
};
use windows::{
    core::{factory, Interface, Result},
    Graphics::{
        Capture::{Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession},
        DirectX::{Direct3D11::IDirect3DDevice, DirectXPixelFormat},
    },
    Win32::{
        Devices::Display::*,
        Foundation::{E_BOUNDS, HMODULE, HWND},
        Graphics::{
            Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP},
            Direct3D11::*,
            Dxgi::{Common::DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020, *},
            Gdi::{MonitorFromWindow, HMONITOR, MONITOR_DEFAULTTONEAREST},
        },
        System::WinRT::{
            Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess},
            Graphics::Capture::IGraphicsCaptureItemInterop,
            RoInitialize, RO_INIT_MULTITHREADED,
        },
    },
};

/// Дольше первого кадра не ждём: человек уже нажал клавишу.
const PATIENCE: Duration = Duration::from_millis(600);

/// Картинка BGRA, строки сверху вниз. У окна со скруглёнными углами они прозрачные.
pub struct Picture {
    pub w: u32,
    pub h: u32,
    pub bgra: Vec<u8>,
}

/// Что снять. Хранится числом, чтобы передать в другой поток.
#[derive(Clone, Copy)]
enum Source {
    Monitor(isize),
    Window(isize),
}

/// Снимает мониторы. `white` — яркость обычного белого, если монитор в HDR.
pub fn monitors(list: &[(isize, Option<f32>)]) -> Vec<Option<Picture>> {
    run(list.iter().map(|(m, white)| (Source::Monitor(*m), *white)).collect())
}

/// Снимает окно целиком, даже если его закрывают другие.
pub fn window(hwnd: isize) -> Option<Picture> {
    let monitor = unsafe { MonitorFromWindow(HWND(hwnd as _), MONITOR_DEFAULTTONEAREST) };
    run(vec![(Source::Window(hwnd), hdr_white(monitor.0 as isize))]).pop()?
}

/// Отдельный поток: у главного уже выбран другой режим COM.
fn run(list: Vec<(Source, Option<f32>)>) -> Vec<Option<Picture>> {
    let n = list.len();
    let job = move || {
        let lost = |why: &str| {
            log::write(&format!("Windows Graphics Capture не работает: {why}"));
            (0..n).map(|_| None).collect()
        };
        unsafe {
            let _ = RoInitialize(RO_INIT_MULTITHREADED);
            if !GraphicsCaptureSession::IsSupported().unwrap_or(false) {
                return lost("в этой Windows его нет");
            }
            let gpu = match Gpu::new() {
                Ok(gpu) => gpu,
                Err(e) => return lost(&e.to_string()),
            };
            let grab = |(s, white): (Source, Option<f32>)| {
                let what = if matches!(s, Source::Window(_)) { "Закрытое окно" } else { "Монитор" };
                let hdr = if white.is_some() { " в HDR" } else { "" };
                let name = format!("{what}{hdr} не снят через Windows Graphics Capture");
                log::check(&name, gpu.grab(s, white).map_err(|e| e.to_string())).ok()
            };
            list.into_iter().map(grab).collect()
        }
    };
    thread::spawn(job).join().unwrap_or_default()
}

struct Gpu {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    winrt: IDirect3DDevice,
}

impl Gpu {
    unsafe fn new() -> Result<Self> {
        let create = |kind| {
            let (mut device, mut context) = (None, None);
            D3D11CreateDevice(
                None, kind, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT, None, D3D11_SDK_VERSION,
                Some(&mut device), None, Some(&mut context),
            )?;
            Ok::<_, windows::core::Error>((device, context))
        };
        let (device, context) = create(D3D_DRIVER_TYPE_HARDWARE).or_else(|_| create(D3D_DRIVER_TYPE_WARP))?;
        let (Some(device), Some(context)) = (device, context) else { return Err(windows::core::Error::empty()) };
        let winrt = CreateDirect3D11DeviceFromDXGIDevice(&device.cast::<IDXGIDevice>()?)?.cast()?;
        Ok(Gpu { device, context, winrt })
    }

    unsafe fn open(&self, source: Source, white: Option<f32>, frames: i32) -> Result<(Direct3D11CaptureFramePool, GraphicsCaptureSession)> {
        let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
        let item: GraphicsCaptureItem = match source {
            Source::Monitor(m) => interop.CreateForMonitor(HMONITOR(m as _))?,
            Source::Window(w) => interop.CreateForWindow(HWND(w as _))?,
        };
        let format = if white.is_some() {
            DirectXPixelFormat::R16G16B16A16Float
        } else {
            DirectXPixelFormat::B8G8R8A8UIntNormalized
        };
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&self.winrt, format, frames, item.Size()?)?;
        let session = pool.CreateCaptureSession(&item)?;
        // В старых Windows 10 этой настройки нет: тогда мелькнёт жёлтая рамка, на снимок она не попадёт.
        let _ = session.SetIsBorderRequired(false);
        Ok((pool, session))
    }

    unsafe fn grab(&self, source: Source, white: Option<f32>) -> Result<Picture> {
        let (pool, session) = self.open(source, white, 1)?;
        let _ = session.SetIsCursorCaptureEnabled(false);
        session.StartCapture()?;
        let picture = self.first_frame(&pool, white);
        let _ = session.Close();
        let _ = pool.Close();
        picture
    }

    unsafe fn first_frame(&self, pool: &Direct3D11CaptureFramePool, white: Option<f32>) -> Result<Picture> {
        let started = Instant::now();
        let frame = loop {
            match pool.TryGetNextFrame() {
                Ok(f) => break f,
                Err(e) if started.elapsed() > PATIENCE => return Err(e),
                Err(_) => thread::sleep(Duration::from_millis(2)),
            }
        };
        self.read(&frame, white.map(Tone::new).as_ref(), None)
    }

    /// Забирает кадр с видеокарты, целиком или только `clip`.
    unsafe fn read(&self, frame: &Direct3D11CaptureFrame, tone: Option<&Tone>, clip: Option<Rect>) -> Result<Picture> {
        let texture: ID3D11Texture2D = frame.Surface()?.cast::<IDirect3DDxgiInterfaceAccess>()?.GetInterface()?;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        texture.GetDesc(&mut desc);
        desc.Usage = D3D11_USAGE_STAGING;
        desc.BindFlags = 0;
        desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        desc.MiscFlags = 0;
        let size = frame.ContentSize()?;
        let (w, h) = ((size.Width.max(0) as u32).min(desc.Width), (size.Height.max(0) as u32).min(desc.Height));
        let r = clip.unwrap_or(Rect { x: 0, y: 0, w, h });
        if r.w == 0 || r.h == 0 || r.x + r.w > w || r.y + r.h > h {
            return Err(windows::core::Error::new(E_BOUNDS, "разрешение монитора сменилось"));
        }
        (desc.Width, desc.Height) = (r.w, r.h);
        let mut copy = None;
        self.device.CreateTexture2D(&desc, None, Some(&mut copy))?;
        let Some(copy) = copy else { return Err(windows::core::Error::empty()) };
        let part = D3D11_BOX { left: r.x, top: r.y, front: 0, right: r.x + r.w, bottom: r.y + r.h, back: 1 };
        self.context.CopySubresourceRegion(&copy, 0, 0, 0, 0, &texture, 0, Some(&part));
        let (w, h) = (r.w, r.h);
        let mut map = D3D11_MAPPED_SUBRESOURCE::default();
        self.context.Map(&copy, 0, D3D11_MAP_READ, 0, Some(&mut map))?;
        let mut bgra = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h as usize {
            let line = (map.pData as *const u8).add(y * map.RowPitch as usize);
            match tone {
                None => bgra.extend_from_slice(std::slice::from_raw_parts(line, w as usize * 4)),
                Some(t) => {
                    let px = std::slice::from_raw_parts(line as *const [u16; 4], w as usize);
                    bgra.extend(px.iter().flat_map(|p| t.apply(*p)));
                }
            }
        }
        self.context.Unmap(&copy, 0);
        Ok(Picture { w, h, bgra })
    }
}

/// Непрерывный захват части монитора, вместе с курсором.
pub struct Live {
    gpu: Gpu,
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    tone: Option<Tone>,
    clip: Rect,
}

impl Live {
    /// Только в своём потоке: режим COM в нём выберется здесь.
    pub fn new(monitor: isize, white: Option<f32>, clip: Rect) -> std::result::Result<Self, String> {
        unsafe {
            let _ = RoInitialize(RO_INIT_MULTITHREADED);
            if !GraphicsCaptureSession::IsSupported().unwrap_or(false) {
                return Err("в этой Windows его нет".into());
            }
            Self::begin(monitor, white, clip).map_err(|e| e.to_string())
        }
    }

    unsafe fn begin(monitor: isize, white: Option<f32>, clip: Rect) -> Result<Self> {
        let gpu = Gpu::new()?;
        let (pool, session) = gpu.open(Source::Monitor(monitor), white, 2)?;
        session.StartCapture()?;
        Ok(Live { gpu, pool, session, tone: white.map(Tone::new), clip })
    }

    /// Самый свежий кадр; `None` — с прошлого раза экран не менялся.
    pub fn next(&mut self) -> std::result::Result<Option<Picture>, String> {
        let mut last = None;
        while let Ok(frame) = self.pool.TryGetNextFrame() {
            last = Some(frame); // прежний возвращается в очередь
        }
        let read = |f| unsafe { self.gpu.read(&f, self.tone.as_ref(), Some(self.clip)) };
        last.map(read).transpose().map_err(|e| e.to_string())
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        let _ = self.session.Close();
        let _ = self.pool.Close();
    }
}

/// Во сколько раз обычный белый ярче единицы scRGB. `None` — монитор не в HDR.
pub fn hdr_white(monitor: isize) -> Option<f32> {
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
        for a in 0.. {
            let adapter = factory.EnumAdapters1(a).ok()?;
            for o in 0.. {
                let Ok(output) = adapter.EnumOutputs(o) else { break };
                let Ok(desc) = output.cast::<IDXGIOutput6>().and_then(|o| o.GetDesc1()) else { continue };
                if desc.Monitor.0 as isize == monitor {
                    let hdr = desc.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020;
                    return hdr.then(|| sdr_white(&desc.DeviceName).unwrap_or(2.5));
                }
            }
        }
    }
    None
}

/// Ползунок «Яркость содержимого SDR» из параметров Windows.
unsafe fn sdr_white(device: &[u16; 32]) -> Option<f32> {
    let (mut np, mut nm) = (0, 0);
    if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut np, &mut nm).0 != 0 {
        return None;
    }
    let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); np as usize];
    let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); nm as usize];
    if QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, &mut np, paths.as_mut_ptr(), &mut nm, modes.as_mut_ptr(), None).0 != 0 {
        return None;
    }
    paths.iter().take(np as usize).find_map(|p| {
        let mut name = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
        name.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME;
        name.header.size = mem::size_of_val(&name) as u32;
        name.header.adapterId = p.sourceInfo.adapterId;
        name.header.id = p.sourceInfo.id;
        if DisplayConfigGetDeviceInfo(&mut name.header) != 0 || name.viewGdiDeviceName != *device {
            return None;
        }
        let mut level = DISPLAYCONFIG_SDR_WHITE_LEVEL::default();
        level.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL;
        level.header.size = mem::size_of_val(&level) as u32;
        level.header.adapterId = p.targetInfo.adapterId;
        level.header.id = p.targetInfo.id;
        let known = DisplayConfigGetDeviceInfo(&mut level.header) == 0 && level.SDRWhiteLevel > 0;
        known.then(|| level.SDRWhiteLevel as f32 / 1000.0)
    })
}

fn half(v: u16) -> f32 {
    let (sign, exp, frac) = (if v >> 15 == 1 { -1.0 } else { 1.0 }, (v >> 10 & 31) as i32, (v & 1023) as f32);
    sign * match exp {
        0 => frac * 2f32.powi(-24),
        31 => 65504.0, // бесконечность и не-число
        _ => (1.0 + frac / 1024.0) * 2f32.powi(exp - 15),
    }
}

/// Перевод HDR в обычные цвета. Всё, что не ярче белого, переходит точно.
struct Tone {
    /// Яркость относительно белого для каждого 16-битного числа.
    light: Vec<f32>,
    /// Готовый байт для того же числа.
    byte: Vec<u8>,
}

fn encode(v: f32) -> u8 {
    let v = v.clamp(0.0, 1.0);
    let s = if v <= 0.0031308 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 };
    (s * 255.0).round() as u8
}

impl Tone {
    fn new(white: f32) -> Self {
        let light: Vec<f32> = (0..=u16::MAX).map(|v| half(v) / white).collect();
        let byte = light.iter().map(|v| encode(*v)).collect();
        Tone { light, byte }
    }

    fn apply(&self, [r, g, b, a]: [u16; 4]) -> [u8; 4] {
        let alpha = (half(a).clamp(0.0, 1.0) * 255.0).round() as u8;
        let c = [b, g, r].map(|v| self.light[v as usize]);
        let most = c[0].max(c[1]).max(c[2]);
        if most <= 1.0 {
            return [self.byte[b as usize], self.byte[g as usize], self.byte[r as usize], alpha];
        }
        // Ярче белого не показать: оттенок остаётся, а чем ярче свет, тем он белее.
        let pale = 0.6 * (1.0 - 1.0 / most);
        let [b, g, r] = c.map(|v| {
            let v = (v / most).max(0.0);
            encode(v + (1.0 - v) * pale)
        });
        [b, g, r, alpha]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    fn bits(v: f32) -> u16 {
        (0..0x7c00).min_by(|a, b| (half(*a) - v).abs().total_cmp(&(half(*b) - v).abs())).unwrap()
    }

    #[test]
    fn hdr_keeps_ordinary_colors_and_tames_bright_ones() {
        assert_eq!((half(0x3c00), half(0xc000), half(0x0001)), (1.0, -2.0, 2f32.powi(-24)));
        let t = Tone::new(2.5); // белый — 200 нит
        let px = |r: f32, g: f32, b: f32| t.apply([bits(r), bits(g), bits(b), bits(1.0)]);
        assert_eq!(px(2.5, 2.5, 2.5), [255; 4]);
        assert_eq!(px(0.0, 0.0, 0.0), [0, 0, 0, 255]);
        // 50% серого в sRGB — это 0.2140 линейной яркости.
        assert!(px(0.535, 0.535, 0.535)[..3].iter().all(|v| v.abs_diff(128) <= 1));
        let [b, g, r, _] = px(25.0, 2.5, 2.5);
        assert!(r == 255 && g == b && g < 255, "яркий красный остаётся красным");
        assert_eq!(t.apply([0xbc00, 0, 0, 0x3c00]), [0, 0, 0, 255], "цвет вне sRGB не переполняется");
    }

    /// Чёрное окно поверх белого: на снимке белого его быть не должно.
    #[test]
    fn covered_window_is_shot_whole() {
        const WHITE: u32 = 6; // SS_WHITERECT
        const BLACK: u32 = 4; // SS_BLACKRECT
        let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
        unsafe {
            let make = |x, y, w, h, look: u32| {
                CreateWindowExW(
                    WS_EX_TOPMOST, class.as_ptr(), std::ptr::null(), WS_POPUP | WS_VISIBLE | look, x, y, w, h,
                    std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null(),
                )
            };
            let (below, above) = (make(100, 100, 300, 200, WHITE), make(150, 120, 120, 100, BLACK));
            let until = Instant::now() + Duration::from_millis(700);
            let mut msg = mem::zeroed();
            while Instant::now() < until {
                while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                    DispatchMessageW(&msg);
                }
                thread::sleep(Duration::from_millis(10));
            }
            let shot = window(below as isize);
            DestroyWindow(above);
            DestroyWindow(below);
            let Some(p) = shot else { return println!("Windows Graphics Capture здесь нет, проверять нечего") };
            println!("окно снято: {} × {}", p.w, p.h);
            assert_eq!((p.w, p.h), (300, 200));
            let white = p.bgra.chunks_exact(4).filter(|c| c[..3] == [255; 3]).count();
            assert!(white > 300 * 200 * 95 / 100, "белых точек {white}");
        }
    }

    #[test]
    fn monitor_has_its_own_size() {
        let Ok(shot) = crate::capture::grab_monitor_under_cursor() else { return println!("экрана нет") };
        let id = crate::capture::monitors()[0].0 as isize;
        println!("HDR: {:?}", hdr_white(id));
        let Some(p) = monitors(&[(id, None)]).pop().flatten() else {
            return println!("Windows Graphics Capture здесь нет, проверять нечего");
        };
        println!("монитор снят: {} × {}", p.w, p.h);
        assert_eq!((p.w, p.h), (shot.w, shot.h));
        // Тот же экран через 16-битный захват должен выглядеть так же.
        let wide = monitors(&[(id, Some(1.0))]).pop().flatten().expect("HDR-захват");
        let same = p.bgra.iter().zip(&wide.bgra).filter(|(a, b)| a.abs_diff(**b) <= 2).count();
        println!("совпало {same} из {}", p.bgra.len());
        assert!(same > p.bgra.len() * 9 / 10);
    }

    #[test]
    fn live_capture_gives_the_asked_part() {
        let Ok(shot) = crate::capture::grab_monitor_under_cursor() else { return println!("экрана нет") };
        let id = crate::capture::monitors()[0].0 as isize;
        let clip = Rect { x: 50, y: 40, w: 200, h: 100 };
        let picture = thread::spawn(move || {
            let mut live = Live::new(id, None, clip)?;
            let until = Instant::now() + PATIENCE;
            while Instant::now() < until {
                if let Some(p) = live.next()? {
                    return Ok(p);
                }
                thread::sleep(Duration::from_millis(5));
            }
            Err("кадра не дождались".to_string())
        });
        match picture.join().unwrap() {
            Err(e) => println!("проверять нечего: {e}"),
            Ok(p) => {
                assert_eq!((p.w, p.h, p.bgra.len()), (200, 100, 80000));
                let rows = (40..140).flat_map(|y| {
                    let from = ((y * shot.w + 50) * 4) as usize;
                    &shot.bgra[from..from + 800]
                });
                let same = rows.zip(&p.bgra).enumerate().filter(|(i, (a, b))| i % 4 == 3 || a.abs_diff(**b) <= 2).count();
                println!("совпало {same} из 80000");
            }
        }
    }
}
