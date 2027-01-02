#![windows_subsystem = "windows"]
//! Lunashot: скриншотер, живущий в трее.

mod apps;
mod autostart;
mod captions;
mod capture;
mod cursor;
mod discord;
mod editor;
mod folder;
mod gallery;
mod gfx;
mod hook;
mod launcher;
mod log;
mod marks;
mod menu;
mod output;
mod preview;
mod record;
mod reel;
mod scene;
mod settings;
mod site;
mod sound;
mod toolbar;
mod update;
mod wgc;

use capture::Shot;
use gfx::{Gfx, Look};
use gallery::{Choice, Gallery};
use launcher::{Action, Launcher};
use global_hotkey::{
    hotkey::{Code, HotKey, Modifiers},
    GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState,
};
use glutin::{
    config::{Config, ConfigTemplateBuilder, GlConfig},
    context::{ContextApi, ContextAttributesBuilder, PossiblyCurrentContext, Version},
    display::{GetGlDisplay, GlDisplay},
    prelude::*,
    surface::{Surface, SwapInterval, WindowSurface},
};
use glutin_winit::{DisplayBuilder, GlWindow};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use scene::{Overlay, Pane, Status};
use settings::{hotkey_name, is_typing_key, Settings};
use sound::Sound;
use std::{
    ffi::CString,
    num::NonZeroU32,
    path::{Path, PathBuf},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use tray_icon::{
    MouseButton as TrayButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent,
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE, HWND, POINT, WAIT_OBJECT_0},
    Graphics::Gdi::{CreatePolygonRgn, CreateRectRgn, SetWindowRgn, WINDING},
    Graphics::Dwm::{DwmFlush, DwmSetWindowAttribute, DWMWA_CLOAK, DWMWA_TRANSITIONS_FORCEDISABLED},
    System::Threading::{CreateEventW, CreateMutexW, SetEvent, WaitForSingleObject, INFINITE},
    UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_CONTROL, VK_ESCAPE, VK_LBUTTON, VK_R, VK_RBUTTON, VK_RETURN, VK_SPACE, VK_SHIFT},
    UI::WindowsAndMessaging::{
        AllowSetForegroundWindow, GetForegroundWindow, GetWindowLongPtrW, SetForegroundWindow, SetWindowLongPtrW, GWL_EXSTYLE, WS_EX_NOACTIVATE, WS_EX_TOPMOST, MessageBoxW, SetCursorPos, SetWindowPos, ASFW_ANY, HWND_TOPMOST, MB_ICONERROR,
        MB_ICONINFORMATION, MB_SETFOREGROUND, MB_TOPMOST, SWP_HIDEWINDOW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
        SWP_SHOWWINDOW,
    },
};
use winit::{
    application::ApplicationHandler,
    dpi::{PhysicalPosition, PhysicalSize},
    event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent},
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy},
    keyboard::{Key, KeyCode, ModifiersState, NamedKey, PhysicalKey},
    platform::windows::WindowAttributesExtWindows,
    window::{Cursor, CursorIcon, CustomCursor, Icon, Window, WindowId, WindowLevel},
};

/// Окно на строку выше экрана: иначе драйвер включает эксклюзивный
/// полноэкранный режим и монитор моргает чёрным.
const EXTRA_ROWS: i32 = 1;
/// Первая проверка обновлений после запуска и следующие.
const FIRST_CHECK: Duration = Duration::from_secs(10);
const NEXT_CHECK: Duration = Duration::from_secs(6 * 3600);
/// Сколько ждать между исчезновением лаунчера и снимком.
const CLOSE_PAUSE: Duration = Duration::from_millis(150);

enum Event {
    Shoot,
    /// Снимок через столько секунд.
    Countdown(u64),
    OpenLauncher,
    /// Меню значка в трее.
    OpenMenu,
    OpenFolder,
    OpenLog,
    OpenSiteFolder,
    /// Отправить на сайт последний снимок.
    ShareLatest,
    /// Открыть в лаунчере страницу «Снимки на сайт».
    OpenSitePage,
    /// Изменилось состояние отправки через Discord.
    Discord,
    Quit,
    /// Пора проверить обновления.
    Tick,
    Update(update::State),
    /// Снимок закончен, экран свободен.
    Idle,
    /// Миниатюра для страницы снимков прочитана.
    Thumb(PathBuf, Result<(Vec<u8>, u32, u32), String>),
    /// Закрылось окно выбора папки; `None` — передумали.
    Folder(Option<Result<PathBuf, String>>),
    Done(output::Outcome),
    /// Запись GIF сохранена или не удалась.
    Recorded(output::Outcome),
}

struct Gl {
    window: Window,
    context: PossiblyCurrentContext,
    surface: Surface<WindowSurface>,
    config: Config,
    gfx: Gfx,
}

/// Окно лаунчера. Рисует тем же контекстом, что и оверлей.
struct Panel {
    surface: Surface<WindowSurface>, // до окна: освобождается раньше него
    window: Window,
    ui: Launcher,
    last: Option<Instant>,
    focused: bool,
    /// Спрятано на время снимка и вернётся после него.
    hidden: bool,
}

struct Session {
    shot: Shot,
    windows: apps::Windows,
    overlay: Overlay,
    last: Option<Instant>,
    /// Какую часть снимка закрывает окно: сначала все мониторы, потом один.
    cover: capture::Rect,
    /// Окно уже ушло на один монитор, остальные свободны.
    clipped: bool,
    /// После этого клавиатуру уже вернули прежней программе.
    returned: bool,
    /// Окно, в котором с тех пор работают.
    user: Option<HWND>,
    /// Закрыт клавишей Esc или правой кнопкой.
    dismissed: bool,
    ctrl: bool,
    /// После закрытия начать отсчёт на столько секунд.
    timer: Option<u64>,
    /// После закрытия записать GIF.
    record: Option<record::Job>,
    /// Впечатанные пометки и что было под каждой, от первой к последней.
    stamped: Vec<(marks::Mark, Option<marks::Patch>)>,
    /// Что было на месте закрытого окна, пока его не пересняли.
    under: Option<marks::Patch>,
}

/// Отсчёт до снимка. Плашка — окно оверлея, уменьшенное и без фокуса: открытые меню не закрываются.
struct Countdown {
    started: Instant,
    total: f32,
    /// Последняя прозвучавшая секунда.
    ticked: u64,
    size: [i32; 2],
}

struct App {
    proxy: EventLoopProxy<Event>,
    settings: Settings,
    exe: PathBuf,
    update: update::State,
    /// Проверку попросил человек: о неудаче надо сказать подробно.
    update_asked: bool,
    gl: Option<Gl>,
    panel: Option<Panel>,
    session: Option<Session>,
    countdown: Option<Countdown>,
    recording: Option<record::Recording>,
    /// Открыто окно выбора папки.
    choosing: bool,
    /// Пока играл итог, человек ушёл в другую программу: лаунчер вернётся, не отбирая у неё клавиатуру.
    away: bool,
    /// Прошлая область на рабочем столе: x, y, ширина, высота.
    last: Option<(i32, i32, u32, u32)>,
    /// Цвет и толщина пометок, выбранные в прошлый раз.
    pen: editor::Pen,
    /// Прицел и то, для каких цветов и масштаба он нарисован.
    cross: Option<(Look, f32, CustomCursor)>,
    /// Громкость, которую человек уже слышал: новую надо показать.
    heard: f32,
    worker: Option<JoinHandle<()>>,
    hotkeys: Option<GlobalHotKeyManager>,
    /// Клавиша, которая работает сейчас: из настроек или запасная.
    active: Option<HotKey>,
    tray: Option<TrayIcon>,
    show_on_start: bool,
    preview: Option<preview::Args>,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

pub fn error(text: &str) {
    log::write(text);
    message(text, MB_ICONERROR);
}

fn message(text: &str, icon: u32) {
    let flags = icon | MB_TOPMOST | MB_SETFOREGROUND;
    unsafe { MessageBoxW(std::ptr::null_mut(), wide(text).as_ptr(), wide("Lunashot").as_ptr(), flags) };
}

fn hwnd(window: &Window) -> HWND {
    match window.window_handle().map(|h| h.as_raw()) {
        Ok(RawWindowHandle::Win32(h)) => h.hwnd.get() as HWND,
        _ => std::ptr::null_mut(),
    }
}

/// Прячет окно от глаз, не скрывая его: первый кадр успевает нарисоваться.
fn cloak(window: &Window, on: bool) {
    let v: i32 = on as i32;
    unsafe { DwmSetWindowAttribute(hwnd(window), DWMWA_CLOAK as u32, &v as *const i32 as _, 4) };
}

/// Окна появляются и исчезают мгновенно, без анимации Windows: скрытие оверлея
/// не должно выглядеть так, будто перед человеком закрыли программу.
fn no_transitions(window: &Window) {
    let v: i32 = 1;
    let key = DWMWA_TRANSITIONS_FORCEDISABLED as u32;
    unsafe { DwmSetWindowAttribute(hwnd(window), key, &v as *const i32 as _, 4) };
}

/// Щелчок по такому окну не отбирает клавиатуру у программы, где сейчас работают.
fn set_shy(window: &Window, on: bool) {
    let window = hwnd(window);
    unsafe {
        let style = GetWindowLongPtrW(window, GWL_EXSTYLE);
        let shy = WS_EX_NOACTIVATE as isize;
        SetWindowLongPtrW(window, GWL_EXSTYLE, if on { style | shy } else { style & !shy });
    }
}

/// Показывает и прячет лаунчер на время снимка. Мимо winit: он при показе всегда забирает клавиатуру.
fn show(window: &Window, on: bool) {
    let flags = SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER;
    let flags = flags | if on { SWP_SHOWWINDOW } else { SWP_HIDEWINDOW };
    unsafe { SetWindowPos(hwnd(window), std::ptr::null_mut(), 0, 0, 0, 0, flags) };
}

/// Ставит окно сразу под другим. Под окном «поверх всех» оно само стало бы таким, поэтому туда не ставим.
fn put_behind(window: &Window, front: HWND) {
    unsafe {
        if !front.is_null() && GetWindowLongPtrW(front, GWL_EXSTYLE) & WS_EX_TOPMOST as isize == 0 {
            SetWindowPos(hwnd(window), front, 0, 0, 0, 0, SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE);
        }
    }
}

/// Esc или кнопка мыши ещё зажаты.
fn still_held() -> bool {
    [VK_ESCAPE, VK_LBUTTON, VK_RBUTTON].into_iter().any(pressed)
}

fn pressed(key: u16) -> bool {
    unsafe { GetAsyncKeyState(key as i32) < 0 }
}

fn create_gl(el: &ActiveEventLoop) -> Result<Gl, String> {
    // Сразу в размер монитора, чтобы буфер кадра не пересоздавался при первом показе.
    let mut size = el
        .primary_monitor()
        .or_else(|| el.available_monitors().next())
        .map_or(PhysicalSize::new(1920, 1080), |m| m.size());
    size.height += EXTRA_ROWS as u32;
    let attrs = Window::default_attributes()
        .with_title("Lunashot")
        .with_visible(false)
        .with_decorations(false)
        .with_resizable(false)
        .with_window_level(WindowLevel::AlwaysOnTop)
        .with_skip_taskbar(true)
        .with_inner_size(size);
    let (window, config) = DisplayBuilder::new()
        .with_window_attributes(Some(attrs))
        .build(el, ConfigTemplateBuilder::new(), |configs| {
            // Сглаживание 4x, а если его нет — ближайшее доступное.
            configs
                .min_by_key(|c| (c.num_samples() as i32 - 4).abs())
                .expect("glutin передаёт непустой список")
        })
        .map_err(|e| e.to_string())?;
    let window = window.ok_or("окно не создано")?;
    no_transitions(&window);
    let raw = window.window_handle().map_err(|e| e.to_string())?.as_raw();
    let display = config.display();
    let ctx = ContextAttributesBuilder::new()
        .with_context_api(ContextApi::OpenGl(Some(Version::new(3, 3))))
        .build(Some(raw));
    let context = unsafe { display.create_context(&config, &ctx) }.map_err(|e| e.to_string())?;
    let sa = window.build_surface_attributes(Default::default()).map_err(|e| e.to_string())?;
    let surface = unsafe { display.create_window_surface(&config, &sa) }.map_err(|e| e.to_string())?;
    let context = context.make_current(&surface).map_err(|e| e.to_string())?;
    let _ = surface.set_swap_interval(&context, SwapInterval::Wait(NonZeroU32::MIN));
    let gl = unsafe {
        glow::Context::from_loader_function(|s| {
            display.get_proc_address(&CString::new(s).unwrap_or_default())
        })
    };
    Ok(Gl { window, context, surface, config, gfx: Gfx::new(gl)? })
}

impl Gl {
    /// Направляет рисование в нужное окно. Вызывать перед каждым кадром, даже если окно
    /// то же: скрытое и показанное снова, оно иначе может остаться чёрным.
    fn target(context: &PossiblyCurrentContext, surface: &Surface<WindowSurface>) {
        let _ = context.make_current(surface);
    }

    fn create_panel(&self, el: &ActiveEventLoop, shot: &Shot, settings: &Settings) -> Result<Panel, String> {
        let [w, h] = launcher::SIZE;
        let monitor = el
            .available_monitors()
            .find(|m| m.position() == PhysicalPosition::new(shot.x, shot.y))
            .or_else(|| el.primary_monitor());
        let dpi = monitor.map_or(1.0, |m| m.scale_factor() as f32);
        // На маленьком экране окно уменьшается целиком вместе с содержимым.
        let scale = dpi.min(shot.w as f32 * 0.94 / w).min(shot.h as f32 * 0.86 / h);
        let size = PhysicalSize::new((w * scale) as u32, (h * scale) as u32);
        let at = PhysicalPosition::new(
            shot.x + (shot.w as i32 - size.width as i32) / 2,
            shot.y + (shot.h as i32 - size.height as i32) / 3,
        );
        let icon = Icon::from_rgba(include_bytes!("../assets/tray.rgba").to_vec(), 32, 32).ok();
        let attrs = Window::default_attributes()
            .with_title("Lunashot")
            .with_visible(false)
            .with_decorations(false) // рамку и кнопки лаунчер рисует сам
            .with_resizable(false)
            .with_window_icon(icon)
            .with_position(at)
            .with_inner_size(size);
        let window = glutin_winit::finalize_window(el, attrs, &self.config).map_err(|e| e.to_string())?;
        let sa = window.build_surface_attributes(Default::default()).map_err(|e| e.to_string())?;
        let surface = unsafe { self.config.display().create_window_surface(&self.config, &sa) }
            .map_err(|e| e.to_string())?;
        self.context.make_current(&surface).map_err(|e| e.to_string())?;
        let _ = surface.set_swap_interval(&self.context, SwapInterval::Wait(NonZeroU32::MIN));
        let ui = Launcher::new(shot.screens[0], settings.style);
        Ok(Panel { surface, window, ui, last: None, focused: true, hidden: false })
    }
}

impl App {
    fn start(&mut self, el: &ActiveEventLoop) -> Result<(), String> {
        let gl = create_gl(el)
            .map_err(|e| format!("Не удалось запустить графику (нужен OpenGL 3.3).\n\n{e}"))?;
        gl.window.set_cursor(CursorIcon::Crosshair);
        self.gl = Some(gl);
        if self.preview.is_some() {
            return Ok(());
        }

        self.hotkeys = Some(GlobalHotKeyManager::new().map_err(|e| e.to_string())?);
        let p = self.proxy.clone();
        GlobalHotKeyEvent::set_event_handler(Some(move |e: GlobalHotKeyEvent| {
            if e.state == HotKeyState::Pressed {
                let _ = p.send_event(Event::Shoot);
            }
        }));
        let p = self.proxy.clone();
        hook::start(move || {
            let _ = p.send_event(Event::Shoot);
        });
        self.heard = self.settings.style.sound;
        self.settings.autostart = autostart::enabled();
        if self.settings.autostart {
            let _ = autostart::set(true, &self.exe); // программу могли перенести в другую папку
        }

        let p = self.proxy.clone();
        TrayIconEvent::set_event_handler(Some(move |e: TrayIconEvent| {
            if let TrayIconEvent::Click { button, button_state: MouseButtonState::Up, .. } = e {
                let _ = match button {
                    TrayButton::Left => p.send_event(Event::Shoot),
                    TrayButton::Right => p.send_event(Event::OpenMenu),
                    _ => Ok(()),
                };
            }
        }));
        let icon = tray_icon::Icon::from_rgba(include_bytes!("../assets/tray.rgba").to_vec(), 32, 32)
            .map_err(|e| e.to_string())?;
        self.tray = Some(
            TrayIconBuilder::new()
                .with_icon(icon)
                .build()
                .map_err(|e| e.to_string())?,
        );
        self.register_hotkey();

        let p = self.proxy.clone();
        discord::start(move || {
            let _ = p.send_event(Event::Discord);
        });
        let p = self.proxy.clone();
        thread::spawn(move || {
            thread::sleep(FIRST_CHECK);
            while p.send_event(Event::Tick).is_ok() {
                thread::sleep(NEXT_CHECK);
            }
        });
        // Повторный запуск программы открывает лаунчер уже работающей.
        let p = self.proxy.clone();
        thread::spawn(move || {
            let event = show_event();
            while unsafe { WaitForSingleObject(event, INFINITE) } == WAIT_OBJECT_0 {
                if p.send_event(Event::OpenLauncher).is_err() {
                    break;
                }
            }
        });
        if self.show_on_start {
            self.open_panel(el)?;
        }
        Ok(())
    }

    /// Готовит прицел под нынешние цвета и монитор.
    fn draw_cross(&mut self, el: &ActiveEventLoop) {
        let look = self.settings.style.look();
        let unit = capture::monitor_under_cursor().map_or(1.0, |(_, m)| (m.bottom - m.top) as f32 / 1080.0);
        if self.cross.as_ref().is_some_and(|(l, u, _)| (*l, *u) == (look, unit)) {
            return;
        }
        let (rgba, side) = cursor::picture(&look, unit);
        // Не вышло — останется системный крестик.
        self.cross = CustomCursor::from_rgba(rgba, side, side, side / 2, side / 2)
            .ok()
            .map(|source| (look, unit, el.create_custom_cursor(source)));
    }

    fn open_menu(&self) {
        let mut items = vec![
            ("Сделать снимок", Some(Event::Shoot)),
            ("Снимок через 3 секунды", Some(Event::Countdown(3))),
            ("Снимок через 5 секунд", Some(Event::Countdown(5))),
            ("Открыть лаунчер", Some(Event::OpenLauncher)),
            ("Открыть папку со снимками", Some(Event::OpenFolder)),
            ("", None),
        ];
        if output::site_linked() {
            items.push(("Последний снимок — на сайт", Some(Event::ShareLatest)));
            items.push(("Снимки на сайте", Some(Event::OpenSiteFolder)));
        }
        items.push(("Настроить снимки на сайт", Some(Event::OpenSitePage)));
        items.push(("", None));
        items.push(("Журнал ошибок", Some(Event::OpenLog)));
        items.push(("Выход", Some(Event::Quit)));
        let p = self.proxy.clone();
        menu::open(items, self.settings.style.look(), move |event| {
            let _ = p.send_event(event);
        });
    }

    /// Занимает клавишу из настроек, а если она занята — запасную.
    fn register_hotkey(&mut self) {
        self.free_hotkey();
        let Some(manager) = &self.hotkeys else { return };
        let spare = HotKey::new(Some(Modifiers::CONTROL | Modifiers::SHIFT), Code::F12);
        let wanted = self.settings.hotkey;
        // Занимаем обоими способами: каждый работает там, где не справляется другой.
        let registered = manager.register(wanted).is_ok();
        self.active = if hook::arm(&wanted) || registered {
            Some(wanted)
        } else {
            manager.register(spare).is_ok().then_some(spare)
        };
        let name = self.active.map_or("клик по значку".into(), |k| hotkey_name(&k));
        if let Some(tray) = &self.tray {
            let _ = tray.set_tooltip(Some(format!("Lunashot — {name}")));
        }
        if self.active != Some(wanted) {
            self.fail(format!("{} занята другой программой. Сейчас работает: {name}", hotkey_name(&wanted)));
        }
    }

    fn free_hotkey(&mut self) {
        hook::disarm();
        if let (Some(manager), Some(key)) = (&self.hotkeys, self.active.take()) {
            let _ = manager.unregister(key);
        }
    }

    /// Меняет клавишу снимка. Занятая другой программой не сохраняется.
    fn bind(&mut self, key: HotKey) {
        let before = std::mem::replace(&mut self.settings.hotkey, key);
        self.register_hotkey();
        if self.active == Some(key) {
            if let Some(panel) = self.panel.as_mut().filter(|_| is_typing_key(&key)) {
                let name = hotkey_name(&key);
                panel.ui.note = Some(format!("{name} делает снимок в любой программе, печатать ею больше нельзя"));
            }
            return self.save();
        }
        self.settings.hotkey = before;
        self.register_hotkey();
        if let Some(panel) = &mut self.panel {
            panel.ui.note = Some(format!("{} занята другой программой", hotkey_name(&key)));
        }
    }

    fn save(&mut self) {
        if let Err(e) = self.settings.save(&settings::path()) {
            self.fail(format!("Настройки не сохранились: {e}"));
        }
    }

    /// Строка внизу лаунчера, если он открыт.
    fn note(&mut self, text: String) {
        if let Some(panel) = &mut self.panel {
            panel.ui.note = Some(text);
            panel.window.request_redraw();
        }
    }

    /// То же, но об ошибке: она попадает и в журнал.
    fn fail(&mut self, text: String) {
        log::write(&text);
        self.note(text);
    }

    /// Окно выбора живёт в своём потоке: лаунчер и клавиша снимка при нём работают.
    fn pick_folder(&mut self) {
        let Some(panel) = self.panel.as_ref().filter(|_| !self.choosing) else { return };
        self.choosing = true;
        let (owner, now, p) = (hwnd(&panel.window) as isize, self.settings.folder(), self.proxy.clone());
        thread::spawn(move || {
            let _ = p.send_event(Event::Folder(folder::ask(owner, &now)));
        });
    }

    fn set_folder(&mut self, picked: Option<Result<PathBuf, String>>) {
        self.choosing = false;
        let note = match picked {
            None => return,
            Some(Err(e)) => return self.fail(format!("Папка не подходит: {e}")),
            Some(Ok(dir)) if dir == self.settings.folder() => return,
            Some(Ok(dir)) => {
                let cloud = folder::in_cloud(&dir);
                self.settings.folder = Some(dir).filter(|d| *d != output::default_folder());
                if cloud {
                    "Эта папка в OneDrive: снимки будут уходить в облако".into()
                } else {
                    "Новые снимки пойдут сюда, прежние остались на месте".into()
                }
            }
        };
        self.note(note);
        self.save(); // после заметки: о неудаче сказать важнее
        self.refresh_gallery();
    }

    /// Приводит автозапуск к тому, что выбрано в лаунчере.
    fn apply_autostart(&mut self) {
        let on = self.settings.autostart;
        if autostart::enabled() == on {
            return;
        }
        if let Err(e) = autostart::set(on, &self.exe) {
            self.settings.autostart = autostart::enabled();
            self.fail(format!("Автозапуск не изменился: {e}"));
        }
    }

    fn open_panel(&mut self, el: &ActiveEventLoop) -> Result<(), String> {
        if self.cut_short() {
            self.restore_panel();
            unsafe { DwmFlush() }; // лаунчер показывает снимок экрана: итога на нём быть не должно
        }
        if self.session.is_some() {
            return Ok(()); // идёт снимок
        }
        if let Some(panel) = &self.panel {
            if panel.hidden {
                return Ok(()); // вот-вот начнётся снимок, после него окно вернётся само
            }
            panel.window.set_minimized(false);
            panel.window.focus_window();
            return Ok(());
        }
        let Some(gl) = &mut self.gl else { return Ok(()) };
        self.settings.autostart = autostart::enabled();
        let shot = capture::grab_monitor_under_cursor()?;
        gl.gfx.set_shot(&shot.bgra, shot.w, shot.h);
        self.panel = Some(gl.create_panel(el, &shot, &self.settings)?);
        self.draw_panel();
        if let Some(panel) = &self.panel {
            panel.window.set_visible(true);
            panel.window.focus_window();
        }
        if self.active != Some(self.settings.hotkey) {
            self.register_hotkey(); // вдруг клавишу освободили; если нет — окно скажет об этом
        }
        Ok(())
    }

    fn close_panel(&mut self) {
        let (Some(gl), Some(panel)) = (&mut self.gl, self.panel.take()) else { return };
        Gl::target(&gl.context, &gl.surface);
        drop(panel);
        gl.gfx.drop_thumbs();
        if self.session.is_none() {
            gl.gfx.drop_shot();
        }
        if self.active.is_none() {
            self.register_hotkey(); // окно закрыли посреди выбора клавиши
        }
    }

    /// Возвращает лаунчер, спрятанный на время снимка.
    fn restore_panel(&mut self) {
        if self.countdown.is_some() || self.recording.is_some() {
            return; // снимок ещё впереди или идёт запись
        }
        let Some(panel) = self.panel.as_mut().filter(|p| p.hidden) else { return };
        panel.hidden = false;
        let away = std::mem::take(&mut self.away);
        if away {
            put_behind(&panel.window, unsafe { GetForegroundWindow() });
        }
        show(&panel.window, true);
        self.draw_panel();
        if let Some(panel) = &self.panel {
            cloak(&panel.window, false);
            if !away {
                panel.window.focus_window();
            }
        }
    }

    fn draw_panel(&mut self) {
        let (Some(gl), Some(panel), None) = (&mut self.gl, &mut self.panel, &self.session) else { return };
        if panel.hidden {
            return;
        }
        let size = panel.window.inner_size();
        if size.width == 0 || size.height == 0 {
            return; // свёрнуто
        }
        let now = Instant::now();
        let dt = panel.last.map_or(0.0, |l| (now - l).as_secs_f32().min(0.05));
        panel.last = Some(now);
        Gl::target(&gl.context, &panel.surface);
        let window = [size.width as i32, size.height as i32];
        panel.ui.maximized = panel.window.is_maximized();
        panel.ui.frame(&mut gl.gfx, dt, window, &self.settings, self.active, &self.update, &discord::status());
        let _ = panel.surface.swap_buffers(&gl.context);
        // Без фокуса картинка замирает и не занимает видеокарту.
        if panel.focused {
            panel.window.request_redraw();
        }
        self.load_thumbs();
    }

    fn panel_event(&mut self, el: &ActiveEventLoop, event: WindowEvent) {
        if let WindowEvent::RedrawRequested = event {
            return self.draw_panel();
        }
        let Some(panel) = &mut self.panel else { return };
        let back = matches!(event, WindowEvent::Focused(true));
        let (ui, s) = (&mut panel.ui, &mut self.settings);
        let action = match event {
            WindowEvent::CursorMoved { position, .. } => {
                let size = panel.window.inner_size();
                let frame = launcher::Frame::new([size.width as i32, size.height as i32]);
                ui.move_mouse(frame.point(position.x, position.y), s);
                None
            }
            WindowEvent::MouseInput { state, button: MouseButton::Left, .. } => match state {
                ElementState::Pressed => ui.press(s),
                ElementState::Released => ui.release(s),
            },
            WindowEvent::MouseWheel { delta, .. } => {
                ui.scroll(match delta {
                    MouseScrollDelta::LineDelta(_, y) => -y,
                    MouseScrollDelta::PixelDelta(p) => -p.y as f32 / 100.0,
                });
                None
            }
            WindowEvent::ModifiersChanged(m) => {
                ui.set_modifiers(modifiers(m.state()));
                None
            }
            WindowEvent::KeyboardInput { event, is_synthetic: false, .. } => match event.physical_key {
                PhysicalKey::Code(code) if ui.is_typing() && event.state == ElementState::Pressed => match code {
                    KeyCode::Enter | KeyCode::NumpadEnter | KeyCode::Escape if event.repeat => None,
                    KeyCode::Enter | KeyCode::NumpadEnter | KeyCode::Escape | KeyCode::Backspace => ui.key(code, true, s),
                    KeyCode::KeyV if ui.control() => {
                        ui.type_text(&output::clipboard_text());
                        None
                    }
                    _ => {
                        ui.type_text(event.text.as_deref().unwrap_or_default());
                        None
                    }
                },
                PhysicalKey::Code(code) if !event.repeat || code_repeats(code) => {
                    ui.key(code, event.state == ElementState::Pressed, s)
                }
                _ => None,
            },
            WindowEvent::Focused(on) => {
                panel.focused = on;
                panel.last = None;
                if on { None } else { ui.blur() }
            }
            WindowEvent::CloseRequested => Some(Action::Close),
            _ => return,
        };
        panel.window.request_redraw();
        if back {
            // Пока нас не было, папку и автозапуск могли поменять.
            self.refresh_gallery();
            self.settings.autostart = autostart::enabled();
        }
        match action {
            None => {}
            Some(Action::Save) => {
                self.save();
                self.apply_autostart();
                if self.heard != self.settings.style.sound {
                    self.heard = self.settings.style.sound;
                    self.play(Sound::Saved(0.0));
                }
                if self.settings.auto_update && self.update == update::State::Idle {
                    self.check_update(true);
                }
            }
            Some(Action::StartCapture) => self.free_hotkey(),
            Some(Action::StopCapture) => self.register_hotkey(),
            Some(Action::Bind(key)) => self.bind(key),
            Some(Action::Update) => {
                self.update_asked = true;
                match self.update {
                    update::State::Ready(_) => self.restart(el),
                    update::State::Available(_) => self.check_update(true),
                    _ => self.check_update(self.settings.auto_update),
                }
            }
            Some(Action::PickFolder) => self.pick_folder(),
            Some(Action::OpenLog) => {
                if !open_log() {
                    self.note("Ошибок ещё не было".into());
                }
            }
            Some(Action::Shoot) => {
                // Окно должно исчезнуть с экрана до захвата, а место под ним — перерисоваться.
                if let Some(panel) = &mut self.panel {
                    cloak(&panel.window, true);
                    show(&panel.window, false);
                    panel.hidden = true;
                }
                self.shoot_soon();
            }
            Some(Action::OpenGallery) => {
                self.join_worker(); // последний снимок может ещё записываться
                let (shots, shared) = (output::shots(&self.settings.folder()), output::shared(&output::site_folder()));
                if let Some(panel) = &mut self.panel {
                    panel.ui.gallery = Some(Gallery::new(shots, shared, output::site_linked()));
                }
                self.refresh_gallery(); // подписи
            }
            Some(Action::Gallery(choice)) => self.gallery_choice(choice),
            Some(Action::PasteWebhook) => {
                let text = output::clipboard_text();
                match discord::webhook(&text) {
                    Some(webhook) => discord::connect(webhook),
                    None => self.note(discord::wrong(&text).into()),
                }
            }
            Some(Action::Disconnect) => {
                if discord::connected() {
                    discord::disconnect();
                }
            }
            Some(a @ (Action::Minimize | Action::Maximize | Action::Drag)) => {
                let Some(window) = self.panel.as_ref().map(|p| &p.window) else { return };
                match a {
                    Action::Minimize => window.set_minimized(true),
                    Action::Maximize => window.set_maximized(!window.is_maximized()),
                    _ => {
                        let _ = window.drag_window();
                    }
                }
            }
            Some(Action::Close) => {
                self.close_panel();
                self.restart_if_idle(el);
            }
        }
    }

    fn gallery_choice(&mut self, choice: Choice) {
        let site = output::site_folder();
        // Всё, что получилось, засчитывается; из ошибок показывается первая.
        let each = |list: &[PathBuf], act: &dyn Fn(&Path) -> Result<(), String>, done: &str| {
            let (good, bad): (Vec<_>, Vec<_>) = list.iter().map(|p| act(p)).partition(|r| r.is_ok());
            match bad.into_iter().find_map(|r| r.err()) {
                Some(e) => {
                    let text = format!("{done}: {}, не получилось: {}. {e}", good.len(), list.len() - good.len());
                    log::write(&text);
                    text
                }
                None => format!("{done}: {}", good.len()),
            }
        };
        let note = match &choice {
            Choice::Back | Choice::NoSite => return, // это лаунчер делает сам
            Choice::Open(file) => return open_in_explorer(file),
            Choice::Folder => return open_folder(&self.settings.folder()),
            Choice::Share(list) => each(list, &|p| output::share(p, &site).map(|_| ()), "Отправлено на сайт"),
            Choice::Copy(list) => match (log::check("Снимки не скопировались", output::copy_shots(list)), list.len()) {
                (Ok(()), 1) if list.iter().any(|p| output::is_gif(p)) => "Запись в буфере обмена, файлом".into(),
                (Ok(()), 1) => "Снимок в буфере обмена".into(),
                (Ok(()), n) => format!("В буфере обмена файлы: {n}"),
                (Err(e), _) => format!("Не скопировалось: {e}"),
            },
            Choice::Trash(list) => {
                let shared = output::shared(&site);
                let owner = self.panel.as_ref().map_or(std::ptr::null_mut(), |p| hwnd(&p.window));
                let good = output::trash(list, owner);
                let on_site = |p: &&PathBuf| !p.exists() && p.file_name().is_some_and(|n| shared.contains(&*n.to_string_lossy()));
                let mut note = format!("В корзине: {good}");
                if good < list.len() {
                    note += &format!(", не получилось: {}", list.len() - good);
                    log::write(&note);
                }
                match list.iter().filter(on_site).count() {
                    0 => note,
                    n => note + &format!(". На сайте остались: {n}"),
                }
            }
            Choice::Label(file, text) => {
                let name = file.file_name().unwrap_or_default().to_string_lossy();
                match log::check("Подпись не сохранилась", captions::set(&site, &name, text)) {
                    Ok(()) if text.is_empty() => "Без подписи".into(),
                    Ok(()) if site.join(&*name).exists() => "Подпись сохранена и скоро появится на сайте".into(),
                    Ok(()) => "Подпись сохранена. Она уйдёт на сайт вместе со снимком".into(),
                    Err(e) => format!("Подпись не сохранилась: {e}"),
                }
            }
            Choice::Unshare(list) => each(list, &|p| output::unshare(p, &site), "Убрано с сайта"),
        };
        discord::look();
        self.refresh_gallery();
        if let Some(panel) = &mut self.panel {
            panel.ui.note = Some(note);
            if let (Some(gallery), false) = (&mut panel.ui.gallery, matches!(choice, Choice::Copy(_) | Choice::Label(..))) {
                gallery.unpick();
            }
        }
    }

    /// Перечитывает папку, если открыта страница снимков.
    fn refresh_gallery(&mut self) {
        if let Some(gallery) = self.panel.as_mut().and_then(|p| p.ui.gallery.as_mut()) {
            let site = output::site_folder();
            gallery.refresh(output::shots(&self.settings.folder()), output::shared(&site));
            gallery.captions = captions::load(&site).unwrap_or_default();
        }
    }

    /// Читает видимые миниатюры в фоне.
    fn load_thumbs(&mut self) {
        let Some(gallery) = self.panel.as_mut().and_then(|p| p.ui.gallery.as_mut()) else { return };
        while let Some(path) = gallery.wanted() {
            let p = self.proxy.clone();
            thread::spawn(move || {
                let picture = output::read_picture(&path)
                    .map(|(rgba, w, h)| output::shrink(&rgba, w, h, Gfx::THUMB));
                let _ = p.send_event(Event::Thumb(path, picture));
            });
        }
    }

    fn check_update(&mut self, install: bool) {
        if self.update.busy() || matches!(self.update, update::State::Ready(_)) {
            return;
        }
        self.update = update::State::Checking;
        let (exe, p) = (self.exe.clone(), self.proxy.clone());
        thread::spawn(move || {
            update::run(&exe, install, |s| {
                let _ = p.send_event(Event::Update(s));
            })
        });
    }

    /// Новая версия уже на месте старой: переходим на неё, когда никому не помешаем.
    fn restart_if_idle(&mut self, el: &ActiveEventLoop) {
        let ready = matches!(self.update, update::State::Ready(_));
        if ready && self.session.is_none() && self.countdown.is_none() && self.recording.is_none() && self.panel.is_none() && !self.choosing {
            self.restart(el);
        }
    }

    fn restart(&mut self, el: &ActiveEventLoop) {
        self.join_worker();
        let mut cmd = std::process::Command::new(&self.exe);
        cmd.arg("--restart");
        if self.panel.is_none() {
            cmd.arg("--tray");
        }
        match cmd.spawn() {
            Ok(_) => el.exit(),
            Err(e) => {
                let text = format!("Не удалось перезапуститься: {e}");
                log::write(&text);
                self.update = update::State::Failed(text);
            }
        }
    }

    /// Снимает, когда только что спрятанное окно точно исчезнет с экрана.
    fn shoot_soon(&self) {
        hook::lock(true);
        let p = self.proxy.clone();
        thread::spawn(move || {
            unsafe { DwmFlush() };
            thread::sleep(CLOSE_PAUSE);
            let _ = p.send_event(Event::Shoot);
        });
    }

    fn play(&self, sound: Sound) {
        sound::play(sound, self.settings.style.sound);
    }

    fn start_countdown(&mut self, seconds: u64) {
        if self.recording.is_some() {
            return; // плашка отсчёта попала бы в запись
        }
        self.cut_short();
        let (Some(gl), None, None) = (&self.gl, &self.session, &self.countdown) else { return };
        let Some((_, m)) = capture::monitor_under_cursor() else { return };
        let u = (m.bottom - m.top) as f32 / 1080.0;
        let [w, h, skew] = scene::TIMER.map(|v| (v * u).round() as i32);
        let gap = (28.0 * u) as i32;
        let window = hwnd(&gl.window);
        cloak(&gl.window, true);
        let corner = |x, y| POINT { x, y };
        let shape = [corner(skew, 0), corner(w, 0), corner(w - skew, h), corner(0, h)];
        unsafe { SetWindowRgn(window, CreatePolygonRgn(shape.as_ptr(), 4, WINDING), 0) };
        // Дважды: при переходе на монитор с другим DPI Windows меняет размер сама.
        for _ in 0..2 {
            let flags = SWP_NOACTIVATE | SWP_SHOWWINDOW;
            unsafe { SetWindowPos(window, HWND_TOPMOST, m.right - w - gap, m.top + gap, w, h + EXTRA_ROWS, flags) };
        }
        self.countdown = Some(Countdown { started: Instant::now(), total: seconds as f32, ticked: 0, size: [w, h] });
        self.draw_countdown();
        if let Some(gl) = &self.gl {
            gl.gfx.finish();
            cloak(&gl.window, false);
        }
    }

    fn draw_countdown(&mut self) {
        let (Some(gl), Some(c)) = (&mut self.gl, &mut self.countdown) else { return };
        let left = c.total - c.started.elapsed().as_secs_f32();
        let second = left.ceil().max(0.0) as u64;
        if second != c.ticked && second > 0 {
            c.ticked = second;
            sound::play(Sound::Tick { last: second == 1 }, self.settings.style.sound);
        }
        if left <= 0.0 {
            self.stop_countdown();
            return self.shoot_soon();
        }
        Gl::target(&gl.context, &gl.surface);
        gl.gfx.begin();
        gl.gfx.look = self.settings.style.look();
        let [w, h] = c.size;
        gl.gfx.view([0, EXTRA_ROWS, w, h], [w as f32, h as f32], [0.0; 2]);
        scene::draw_countdown(&mut gl.gfx, w as f32, h as f32, left, c.total);
        gl.gfx.flush();
        let _ = gl.surface.swap_buffers(&gl.context);
        gl.window.request_redraw();
    }

    fn stop_countdown(&mut self) {
        let (Some(gl), Some(_)) = (&self.gl, self.countdown.take()) else { return };
        cloak(&gl.window, true);
        let flags = SWP_NOACTIVATE | SWP_HIDEWINDOW | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER;
        unsafe { SetWindowPos(hwnd(&gl.window), HWND_TOPMOST, 0, 0, 0, 0, flags) };
    }

    fn shoot(&mut self) -> Result<(), String> {
        if let Some(recording) = &self.recording {
            recording.stop(); // та же клавиша заканчивает запись
            hook::lock(false);
            return Ok(());
        }
        hook::lock(true); // до захвата экрана: он занимает время
        if self.cut_short() {
            self.shoot_soon();
            return Ok(());
        }
        if self.session.is_some() {
            return Ok(());
        }
        if self.countdown.is_some() {
            self.stop_countdown(); // ждать передумали
            self.shoot_soon();
            return Ok(());
        }
        let Some(gl) = &self.gl else { return Ok(()) };
        let windows = apps::Windows::now();
        let shot = capture::grab_desktop(gl.gfx.max_shot())?;
        let panes = windows.panes(shot.x, shot.y, shot.w, shot.h);
        let many = shot.screens.len() > 1;
        let screen = if many { "МОНИТОР" } else { "ВЕСЬ ЭКРАН" };
        let mut hint = if panes.is_empty() {
            format!("КЛИК — {screen}")
        } else {
            format!("КЛИК — ОКНО   /   TAB — ДРУГОЕ ОКНО   /   ENTER — {screen}")
        };
        if many {
            hint += "   /   ПРОБЕЛ — ВСЕ МОНИТОРЫ";
        }
        hint += "   /   SHIFT — ТОЧНО   /   1–5 — ПОМЕТКИ";
        self.open(shot, windows, panes, hint);
        Ok(())
    }

    fn open(&mut self, shot: Shot, windows: apps::Windows, panes: Vec<Pane>, mut hint: String) {
        self.play(Sound::Open);
        let Some(gl) = &mut self.gl else { return };
        let (cx, cy) = capture::cursor();
        let mouse = [(cx - shot.x) as f32, (cy - shot.y) as f32];
        // Прошлая область — на том же месте рабочего стола.
        let last = self.last.and_then(|(x, y, w, h)| {
            let at = |v: i32, from: i32| u32::try_from(v - from).ok();
            Some(capture::Rect { x: at(x, shot.x)?, y: at(y, shot.y)?, w, h })
        });
        let free = |key| self.active != Some(HotKey::new(None, key));
        let mut overlay = Overlay::new(shot.screens.clone(), mouse, String::new(), self.settings.style);
        if last.is_some_and(|r| overlay.remember(r)) && free(Code::KeyR) {
            hint += "   /   R — ПРОШЛАЯ ОБЛАСТЬ";
        }
        if free(Code::KeyT) {
            hint += "   /   T — ТАЙМЕР";
        }
        if free(Code::KeyG) {
            hint += "   /   G — GIF";
        }
        overlay.set_pen(self.pen);
        overlay.set_hint(hint + "   /   ESC — ОТМЕНА");
        overlay.attach(panes);
        overlay.precise = pressed(VK_SHIFT); // могли зажать до открытия
        // Клавишу S саму по себе могли назначить для снимка: тогда до оверлея она не дойдёт.
        if output::site_linked() && free(Code::KeyS) {
            overlay.allow_site();
        }
        gl.gfx.set_shot(&shot.bgra, shot.w, shot.h);
        gl.window.set_cursor(styled(CursorIcon::Crosshair, &self.cross));
        cloak(&gl.window, true);
        unsafe { SetWindowRgn(hwnd(&gl.window), std::ptr::null_mut(), 0) };
        gl.window.set_visible(true);
        set_shy(&gl.window, false);
        let cover = capture::Rect { x: 0, y: 0, w: shot.w, h: shot.h };
        place(&gl.window, &shot, cover);
        self.session = Some(Session { shot, windows, overlay, last: None, cover, clipped: false, returned: false, user: None, dismissed: false, ctrl: pressed(VK_CONTROL), timer: None, record: None, stamped: Vec::new(), under: None });
        self.draw();
        if let Some(gl) = &self.gl {
            gl.gfx.finish();
            cloak(&gl.window, false);
            gl.window.focus_window();
            // Ещё раз: пока окно было скрыто, вид курсора выбирала другая программа.
            gl.window.set_cursor(styled(CursorIcon::Crosshair, &self.cross));
        }
    }

    fn draw(&mut self) {
        if self.countdown.is_some() {
            return self.draw_countdown();
        }
        let (Some(gl), Some(s)) = (&mut self.gl, &mut self.session) else { return };
        let now = Instant::now();
        // Подвисший кадр не должен «съедать» анимацию.
        let dt = s.last.map_or(0.0, |l| (now - l).as_secs_f32().min(0.05));
        s.last = Some(now);
        Gl::target(&gl.context, &gl.surface);
        gl.gfx.begin();
        let cover = s.cover;
        let alive = s.overlay.frame(&mut gl.gfx, dt, |m| area_in(cover, m));
        let _ = gl.surface.swap_buffers(&gl.context);
        if let Some(m) = s.overlay.only().filter(|_| !s.clipped) {
            // Анимация осталась на одном мониторе: остальными уже можно пользоваться.
            s.clipped = true;
            hook::lock(false);
            // Окно переезжает целиком. Обрезать его мало: мышь обрезка пропускает, а на экране
            // поверх программ остаётся застывший снимок.
            s.cover = m;
            cloak(&gl.window, true); // старый кадр не должен мелькнуть на новом месте
            unsafe {
                let region = CreateRectRgn(0, 0, m.w as i32, m.h as i32); // без лишней строки снизу
                SetWindowRgn(hwnd(&gl.window), region, 0);
            }
            place(&gl.window, &s.shot, m);
            Gl::target(&gl.context, &gl.surface);
            gl.gfx.begin();
            s.overlay.frame(&mut gl.gfx, 0.0, |o| area_in(m, o));
            let _ = gl.surface.swap_buffers(&gl.context);
            gl.gfx.finish();
            cloak(&gl.window, false);
            set_shy(&gl.window, true);
        }
        // И клавиатурой тоже. Но не раньше, чем отпустят клавишу, которой снимали: её повторы достались бы
        // программе. Если же её окно под анимацией, вслепую печатать незачем.
        if s.clipped && !still_held() && ![VK_RETURN, VK_SPACE, VK_R].into_iter().any(pressed) {
            let front = unsafe { GetForegroundWindow() };
            if front != hwnd(&gl.window) {
                s.user = Some(front).filter(|w| !w.is_null()).or(s.user);
            } else if let Some(user) = s.user {
                unsafe { SetForegroundWindow(user) }; // щёлкнули по итогу, чтобы убрать его
            } else if !s.returned {
                let hidden = s.overlay.only().is_some_and(|m| {
                    s.windows.front_is_in(s.shot.x + m.x as i32, s.shot.y + m.y as i32, m.w, m.h)
                });
                if !hidden && !self.panel.as_ref().is_some_and(|p| p.hidden) {
                    s.windows.give_back();
                }
            }
            s.returned = true;
        }
        // Пока Esc или кнопка зажаты, оверлей держится прозрачной копией экрана:
        // иначе отпускание и повторы достались бы программе под ним.
        if alive || (s.dismissed && still_held()) {
            gl.window.request_redraw();
        } else {
            let (timer, record) = (s.timer, s.record.take());
            self.finish();
            if let Some(job) = record {
                let (proxy, root) = (self.proxy.clone(), job.root.clone());
                self.recording = Some(record::Recording::start(job, move |o| {
                    let _ = proxy.send_event(Event::Recorded(note_failures(&root, o)));
                }));
            }
            let _ = self.proxy.send_event(Event::Idle);
            if let Some(seconds) = timer {
                self.start_countdown(seconds);
            }
        }
    }

    /// Убирает оверлей.
    fn finish(&mut self) {
        let (Some(gl), Some(s)) = (&mut self.gl, self.session.take()) else { return };
        cloak(&gl.window, true);
        let ours = unsafe { GetForegroundWindow() } == hwnd(&gl.window);
        self.away = s.clipped && (!ours || s.user.is_some());
        if let Some(user) = s.user.filter(|_| ours) {
            unsafe { SetForegroundWindow(user) };
        } else if ours && !self.panel.as_ref().is_some_and(|p| p.hidden) {
            s.windows.give_back();
        }
        gl.window.set_visible(false);
        hook::lock(false);
        if let Some(panel) = &mut self.panel {
            // Снимок остаётся на видеокарте: лаунчер показывает теперь его.
            panel.ui.set_shot(s.overlay.screen(), self.settings.style);
            panel.last = None;
            panel.window.request_redraw();
        } else {
            gl.gfx.drop_shot();
        }
    }

    /// Итог ещё играет на соседнем мониторе, а человек уже просит другое: итог уступает.
    fn cut_short(&mut self) -> bool {
        let playing = self.session.as_ref().is_some_and(|s| s.clipped);
        if playing {
            self.join_worker(); // чтобы сообщение о прошлом снимке не досталось новому
            self.finish();
        }
        playing
    }

    /// Приводит пиксели снимка к списку пометок: лишние и изменённые снимает, недостающие впечатывает.
    /// `true` — что-то впечатано.
    fn stamp(&mut self, want: &[marks::Mark]) -> bool {
        let (Some(gl), Some(s)) = (&mut self.gl, &mut self.session) else { return false };
        let same = s.stamped.iter().zip(want).take_while(|((m, _), w)| m == *w).count();
        for (_, patch) in s.stamped.drain(same..).rev() {
            if let Some(patch) = patch {
                restore(&patch, &mut s.shot, &mut gl.gfx);
            }
        }
        for mark in &want[same..] {
            let patch = mark.stamp(&mut s.shot, gl.gfx.font(gfx::Face::Semi));
            if let Some(r) = patch.as_ref().map(|p| p.rect) {
                gl.gfx.patch_shot(&marks::copy(&s.shot, r), r.x, r.y, r.w, r.h);
            }
            s.stamped.push((mark.clone(), patch));
        }
        want.len() > same
    }

    fn deliver(&mut self, rect: capture::Rect) {
        let (Some(gl), Some(s)) = (&mut self.gl, &mut self.session) else { return };
        let (left, top) = (s.shot.x + rect.x as i32, s.shot.y + rect.y as i32);
        if !s.overlay.is_whole(rect) {
            self.last = Some((left, top, rect.w, rect.h));
        }
        let [x, y] = rect.center();
        let app = s.overlay.picked.clone();
        let app = app.unwrap_or_else(|| s.windows.name_at(s.shot.x + x as i32, s.shot.y + y as i32));
        if let Some(seconds) = s.overlay.gif() {
            let (root, look) = (self.settings.folder(), self.settings.style.look());
            s.record = Some(record::Job { x: left, y: top, w: rect.w, h: rect.h, seconds, root, app, look });
            return;
        }
        // Закрытое окно переснимается без того, что на нём лежит. С пометками — нет: пока их ставили,
        // в окне могло всё сдвинуться, и размытие оказалось бы не на том месте.
        if let Some(id) = s.overlay.covered.filter(|_| s.stamped.is_empty()) {
            if let Some((picture, x, y)) = s.windows.shoot(id) {
                s.under = Some(marks::Patch { rect, bgra: marks::copy(&s.shot, rect) });
                s.shot.paste(&picture, (x - s.shot.x) as i64, (y - s.shot.y) as i64, rect);
                gl.gfx.patch_shot(&marks::copy(&s.shot, rect), rect.x, rect.y, rect.w, rect.h);
            }
        }
        let rgba = s.shot.crop_rgba(rect);
        let to_site = s.overlay.to_site();
        let proxy = self.proxy.clone();
        let root = self.settings.folder();
        self.join_worker();
        self.worker = Some(thread::spawn(move || {
            let _ = proxy.send_event(Event::Done(note_failures(&root, output::deliver(&root, rgba, rect.w, rect.h, &app, to_site))));
        }));
    }

    fn join_worker(&mut self) {
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
    }
}

fn modifiers(m: ModifiersState) -> Modifiers {
    let mut out = Modifiers::empty();
    out.set(Modifiers::CONTROL, m.control_key());
    out.set(Modifiers::SHIFT, m.shift_key());
    out.set(Modifiers::ALT, m.alt_key());
    out.set(Modifiers::META, m.super_key());
    out
}

/// Удержание имеет смысл только для стрелок: крутить ползунок и ходить по списку.
fn code_repeats(code: KeyCode) -> bool {
    matches!(code, KeyCode::ArrowUp | KeyCode::ArrowDown | KeyCode::ArrowLeft | KeyCode::ArrowRight)
}

/// Возвращает прежние пиксели и снимку, и видеокарте.
fn restore(patch: &marks::Patch, shot: &mut Shot, gfx: &mut gfx::Gfx) {
    patch.restore(shot);
    let r = patch.rect;
    gfx.patch_shot(&patch.bgra, r.x, r.y, r.w, r.h);
}

fn arrow(key: PhysicalKey) -> Option<[i32; 2]> {
    Some(match key {
        PhysicalKey::Code(KeyCode::ArrowLeft) => [-1, 0],
        PhysicalKey::Code(KeyCode::ArrowRight) => [1, 0],
        PhysicalKey::Code(KeyCode::ArrowUp) => [0, -1],
        PhysicalKey::Code(KeyCode::ArrowDown) => [0, 1],
        _ => return None,
    })
}

/// Вместо системного крестика — свой прицел; остальные курсоры подсказывают, что можно сделать.
fn styled(icon: CursorIcon, cross: &Option<(Look, f32, CustomCursor)>) -> Cursor {
    match cross {
        Some((_, _, c)) if icon == CursorIcon::Crosshair => c.clone().into(),
        _ => icon.into(),
    }
}

/// Ставит окно на часть снимка.
fn place(window: &Window, shot: &Shot, r: capture::Rect) {
    let (x, y) = (shot.x + r.x as i32, shot.y + r.y as i32);
    // Дважды: при переходе на монитор с другим DPI Windows меняет размер сама.
    for _ in 0..2 {
        unsafe { SetWindowPos(hwnd(window), HWND_TOPMOST, x, y, r.w as i32, r.h as i32 + EXTRA_ROWS, SWP_NOACTIVATE) };
    }
}

/// Место монитора `m` в окне, которое закрывает `cover`: от нижнего левого угла, как принято в OpenGL.
fn area_in(cover: capture::Rect, m: capture::Rect) -> [i32; 4] {
    let [x, y] = [m.x as i32 - cover.x as i32, m.y as i32 - cover.y as i32];
    [x, EXTRA_ROWS + cover.h as i32 - (y + m.h as i32), m.w as i32, m.h as i32]
}

fn open_folder(dir: &Path) {
    match std::fs::create_dir_all(dir) {
        Ok(()) => open_in_explorer(dir),
        Err(e) => error(&format!("Папка {} недоступна: {e}", dir.display())), // например, диск отключён
    }
}

/// Папку показывает «Проводник», картинку — программа для просмотра.
fn open_in_explorer(path: &Path) {
    let _ = std::process::Command::new("explorer").arg(path).spawn();
}

/// Показывает журнал. `false` — файла нет, а значит, и ошибок не было.
fn open_log() -> bool {
    let file = log::path();
    let found = file.is_file();
    if found {
        open_in_explorer(&file);
    }
    found
}

fn note_failures(root: &Path, o: output::Outcome) -> output::Outcome {
    let site = o.site.as_ref().and_then(|r| r.as_ref().err());
    let file = format!("Файл не записан в {}", root.display());
    let all = [(file.as_str(), o.file.as_ref().err()), ("Буфер обмена", o.clipboard.as_ref().err()), ("Сайт", site)];
    for (what, e) in all {
        if let Some(e) = e {
            log::write(&format!("Снимок. {what}: {e}"));
        }
    }
    o
}

pub fn describe(o: &output::Outcome) -> Status {
    let name = |p: &Path| {
        let file = p.file_name().unwrap_or_default().to_string_lossy();
        let app = p.parent().and_then(|d| d.file_name()).unwrap_or_default().to_string_lossy();
        format!("{app}\\{file}")
    };
    let mut status = match (&o.file, &o.clipboard) {
        (Ok(p), Ok(())) => Status {
            ok: true,
            title: "СОХРАНЕНО".into(),
            detail: format!("{}   +   в буфере обмена", name(p)),
        },
        (Ok(p), Err(_)) => Status {
            ok: true,
            title: "СОХРАНЕНО".into(),
            detail: format!("{}   /   буфер обмена занят", name(p)),
        },
        (Err(e), Ok(())) => Status {
            ok: false,
            title: "ТОЛЬКО В БУФЕРЕ".into(),
            detail: format!("Файл не записан: {e}"),
        },
        (Err(e), Err(_)) => {
            Status { ok: false, title: "НЕ СОХРАНЕНО".into(), detail: e.clone() }
        }
    };
    match &o.site {
        Some(Ok(())) => status.detail += "   +   на сайт",
        Some(Err(e)) => status.detail += &format!("   /   на сайт не отправлен: {e}"),
        None => {}
    }
    status
}

impl ApplicationHandler<Event> for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.gl.is_some() {
            return;
        }
        if let Err(e) = self.start(el) {
            error(&e);
            return el.exit();
        }
        if let (Some(args), Some(gl)) = (self.preview.take(), &mut self.gl) {
            gl.window.set_visible(true);
            if let Err(e) = preview::run(args, &gl.window, &mut gl.gfx) {
                eprintln!("{e}");
            }
            el.exit();
        }
    }

    fn user_event(&mut self, el: &ActiveEventLoop, event: Event) {
        match event {
            Event::Shoot => {
                self.draw_cross(el);
                if let Err(e) = self.shoot() {
                    hook::lock(false);
                    self.restore_panel();
                    error(&format!("Снимок не получился: {e}"));
                }
            }
            Event::Countdown(seconds) => self.start_countdown(seconds),
            Event::OpenLauncher => {
                if let Err(e) = self.open_panel(el) {
                    error(&format!("Лаунчер не открылся: {e}"));
                }
            }
            Event::OpenMenu => self.open_menu(),
            Event::Tick => {
                if self.settings.auto_update {
                    self.update_asked = false;
                    self.check_update(true);
                }
            }
            Event::Update(state) => {
                if let update::State::Failed(e) = &state {
                    log::write(&format!("Обновление: {e}"));
                }
                self.update = state;
                if let Some(panel) = &mut self.panel {
                    if let (update::State::Failed(e), true) = (&self.update, self.update_asked) {
                        panel.ui.note = Some(e.clone());
                    }
                    panel.window.request_redraw();
                }
                self.restart_if_idle(el);
            }
            Event::Idle => {
                self.restore_panel();
                self.restart_if_idle(el);
            }
            Event::Thumb(path, picture) => {
                let picture = log::check(&format!("Снимок {} не читается", path.display()), picture);
                if let (Some(gl), Some(panel)) = (&mut self.gl, &mut self.panel) {
                    if let Some(gallery) = &mut panel.ui.gallery {
                        gallery.loaded(&mut gl.gfx, path, picture);
                    }
                    panel.window.request_redraw();
                }
            }
            Event::OpenFolder => open_folder(&self.settings.folder()),
            Event::OpenLog => {
                if !open_log() {
                    message("Ошибок ещё не было", MB_ICONINFORMATION);
                }
            }
            Event::OpenSiteFolder => open_folder(&output::site_folder()),
            Event::ShareLatest => {
                self.join_worker(); // последний снимок может ещё записываться
                let site = output::site_folder();
                let sent = output::latest(&self.settings.folder())
                    .ok_or("снимков ещё нет".to_string())
                    .and_then(|f| output::share(&f, &site));
                discord::look();
                match sent {
                    // Папка показывает, что именно ушло; лишнее можно тут же удалить.
                    Ok(_) => open_folder(&site),
                    Err(e) => error(&format!("Снимок на сайт не отправлен: {e}")),
                }
            }
            Event::OpenSitePage => {
                if let Err(e) = self.open_panel(el) {
                    error(&format!("Лаунчер не открылся: {e}"));
                }
                if let Some(panel) = &mut self.panel {
                    panel.ui.open_site();
                    panel.window.request_redraw();
                }
            }
            Event::Discord => {
                if let Some(panel) = &self.panel {
                    panel.window.request_redraw();
                }
            }
            Event::Folder(picked) => self.set_folder(picked),
            Event::Done(outcome) => {
                if matches!(outcome.site, Some(Ok(()))) {
                    discord::look();
                }
                let style = self.settings.style;
                let good = outcome.file.is_ok() && outcome.clipboard.is_ok() && !matches!(outcome.site, Some(Err(_)));
                // Колокольчики — вместе с плашкой «Сохранено», когда стекло уже осыпалось.
                let wait = if style.animation { 0.5 / style.speed } else { 0.1 };
                self.play(if good { Sound::Saved(wait) } else { Sound::Failed });
                self.refresh_gallery();
                let shown = self.session.as_mut().is_some_and(|s| s.overlay.set_status(describe(&outcome)));
                // Без анимации об удаче молчим, а о неудаче сообщаем обычным окном.
                let lost = matches!(outcome.site, Some(Err(_)));
                if !shown && (outcome.file.is_err() || outcome.clipboard.is_err() || lost) {
                    let s = describe(&outcome);
                    message(&format!("{}\n{}", s.title, s.detail), MB_ICONERROR); // в журнале это уже есть
                }
            }
            Event::Recorded(outcome) => {
                // Плашку с итогом показывает сам поток записи.
                self.recording = None;
                let good = outcome.file.is_ok() && outcome.clipboard.is_ok();
                self.play(if good { Sound::Saved(0.0) } else { Sound::Failed });
                self.refresh_gallery();
                let _ = self.proxy.send_event(Event::Idle);
            }
            Event::Quit => el.exit(),
        }
    }

    fn window_event(&mut self, el: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        if self.panel.as_ref().is_some_and(|p| p.window.id() == id) {
            return self.panel_event(el, event);
        }
        if let WindowEvent::RedrawRequested = event {
            return self.draw();
        }
        // Щелчок по плашке отсчёта отменяет его.
        if let (Some(_), WindowEvent::MouseInput { state: ElementState::Pressed, .. }) = (&self.countdown, &event) {
            self.stop_countdown();
            let _ = self.proxy.send_event(Event::Idle);
        }
        let Some(s) = &mut self.session else { return };
        let mut taken = None;
        let mut undo = false;
        let selecting = s.overlay.selecting();
        match event {
            // Из очереди событий, а не с клавиатуры: к разбору быстрого нажатия Shift уже отпущен.
            WindowEvent::ModifiersChanged(m) => {
                s.ctrl = m.state().control_key();
                s.overlay.precise = m.state().shift_key();
            }
            WindowEvent::ScaleFactorChanged { mut inner_size_writer, .. } => {
                let size = PhysicalSize::new(s.cover.w, s.cover.h + EXTRA_ROWS as u32);
                let _ = inner_size_writer.request_inner_size(size);
            }
            WindowEvent::CursorMoved { position, .. } => {
                s.overlay.mouse = [position.x as f32 + s.cover.x as f32, position.y as f32 + s.cover.y as f32];
            }
            WindowEvent::MouseInput { state, button, .. } => match (button, state) {
                (MouseButton::Left, ElementState::Pressed) => s.overlay.press(),
                (MouseButton::Left, ElementState::Released) => taken = s.overlay.release(),
                (MouseButton::Right, ElementState::Pressed) => {
                    s.dismissed |= s.overlay.dismiss();
                }
                _ => {}
            },
            WindowEvent::MouseWheel { delta: MouseScrollDelta::LineDelta(_, y), .. } if y != 0.0 => {
                if s.overlay.editor.tool.is_some() {
                    s.overlay.editor.resize(y.clamp(-3.0, 3.0));
                } else {
                    s.overlay.jump(if y < 0.0 { 1 } else { -1 });
                }
            }
            // Клавиши, зажатые ещё до открытия: ими запускали снимок, а не командовали оверлеем.
            // Иначе End сразу включала бы стрелку: winit принимает её здесь за «1» цифрового блока.
            // А Enter, нажатый в лаунчере, снимал бы весь экран.
            WindowEvent::KeyboardInput { is_synthetic: true, .. } => {}
            // Пока печатают подпись, все клавиши — её, вместе с повторами при удержании.
            WindowEvent::KeyboardInput { event, .. }
                if event.state == ElementState::Pressed && s.overlay.is_typing() =>
            {
                match event.logical_key {
                    Key::Named(NamedKey::Escape) if !event.repeat => s.dismissed |= s.overlay.dismiss(),
                    Key::Named(NamedKey::Enter) if !event.repeat => s.overlay.editor.finish_text(),
                    Key::Named(NamedKey::Backspace) => s.overlay.editor.erase_letter(),
                    _ => s.overlay.editor.type_text(event.text.as_deref().unwrap_or_default()),
                }
            }
            // Стрелки двигают рамку, а пока её нет — сам курсор, по одному пикселю.
            WindowEvent::KeyboardInput { event, .. }
                if event.state == ElementState::Pressed && arrow(event.physical_key).is_some() =>
            {
                let [x, y] = arrow(event.physical_key).unwrap_or_default();
                if s.overlay.selecting() && !s.overlay.nudge([x as i64, y as i64], s.overlay.precise) {
                    let (cx, cy) = capture::cursor();
                    unsafe { SetCursorPos(cx + x, cy + y) };
                }
            }
            WindowEvent::KeyboardInput { event, .. }
                if event.state == ElementState::Pressed && !event.repeat =>
            {
                let tool = match event.physical_key {
                    PhysicalKey::Code(KeyCode::Digit1 | KeyCode::Numpad1) => Some(marks::Tool::Arrow),
                    PhysicalKey::Code(KeyCode::Digit2 | KeyCode::Numpad2) => Some(marks::Tool::Frame),
                    PhysicalKey::Code(KeyCode::Digit3 | KeyCode::Numpad3) => Some(marks::Tool::Text),
                    PhysicalKey::Code(KeyCode::Digit4 | KeyCode::Numpad4) => Some(marks::Tool::Blur),
                    PhysicalKey::Code(KeyCode::Digit5 | KeyCode::Numpad5) => Some(marks::Tool::Move),
                    _ => None,
                };
                // «1» цифрового блока без NumLock — это End: пометок она не выбирает.
                let tool = tool.filter(|_| !matches!(event.logical_key, Key::Named(_)));
                match event.logical_key {
                    _ if tool.is_some() => tool.into_iter().for_each(|t| s.overlay.pick_tool(t)),
                    Key::Named(NamedKey::Escape) => s.dismissed |= s.overlay.dismiss(),
                    Key::Named(NamedKey::Backspace) => undo = selecting && s.overlay.editor.undo(),
                    Key::Named(NamedKey::Delete) => undo = selecting && s.overlay.editor.delete(),
                    _ if s.ctrl && event.physical_key == PhysicalKey::Code(KeyCode::KeyZ) => undo = selecting && s.overlay.editor.undo(),
                    Key::Named(NamedKey::Enter) => taken = s.overlay.take_screen(),
                    Key::Named(NamedKey::Space) => taken = s.overlay.take_all(),
                    Key::Named(NamedKey::Tab) => s.overlay.jump(1),
                    _ if event.physical_key == PhysicalKey::Code(KeyCode::KeyC) && s.overlay.editor.tool.is_some() => {
                        s.overlay.editor.paint(s.overlay.editor.pen.paint + 1);
                    }
                    _ if event.physical_key == PhysicalKey::Code(KeyCode::KeyR) => taken = s.overlay.repeat(),
                    _ if event.physical_key == PhysicalKey::Code(KeyCode::KeyT) && s.overlay.selecting() => {
                        s.timer = Some(if s.overlay.precise { 5 } else { 3 });
                        s.overlay.cancel();
                    }
                    _ if event.physical_key == PhysicalKey::Code(KeyCode::KeyG) => s.overlay.toggle_gif(),
                    // По месту на клавиатуре: в русской раскладке это «Ы».
                    _ if event.physical_key == PhysicalKey::Code(KeyCode::KeyS) => s.overlay.toggle_site(),
                    _ => {}
                }
            }
            // Alt+F4 закрывает оверлей, а не программу.
            WindowEvent::CloseRequested => s.overlay.cancel(),
            _ => {}
        }
        if let Some(gl) = &self.gl {
            gl.window.set_cursor(styled(s.overlay.cursor(), &self.cross));
        }
        if selecting {
            self.pen = s.overlay.editor.pen;
            // До сохранения: недописанная подпись тоже должна попасть в снимок.
            let want = s.overlay.baked();
            let fewer = want.len() < s.stamped.len();
            if self.stamp(&want) && !undo {
                self.play(Sound::Mark);
            } else if undo && fewer {
                self.play(Sound::Undo);
            }
        }
        if let Some(rect) = taken {
            let style = self.settings.style;
            let pitch = self.session.as_ref().map_or(1.0, |s| s.overlay.pitch());
            let breaks = style.animation && self.session.as_ref().is_some_and(|s| s.overlay.gif().is_none());
            self.play(Sound::Take { glass: breaks.then_some((scene::BURST / style.speed, pitch)) });
            self.deliver(rect);
        } else if selecting && self.session.as_ref().is_some_and(|s| s.overlay.leaving()) {
            self.play(Sound::Cancel);
        }
        // Закрываясь, оверлей открывает настоящий экран, а на нём пометок нет.
        if self.session.as_ref().is_some_and(|s| s.overlay.leaving()) {
            self.stamp(&[]);
            if let (Some(gl), Some(s)) = (&mut self.gl, &mut self.session) {
                if let Some(patch) = s.under.take() {
                    restore(&patch, &mut s.shot, &mut gl.gfx);
                }
            }
        }
    }

    fn exiting(&mut self, _: &ActiveEventLoop) {
        self.join_worker(); // дождаться записи файла
        if let Some(recording) = self.recording.take() {
            recording.close();
        }
        update::settle();
        self.close_panel();
        self.tray = None;
    }
}

/// Событие Windows, которым второй экземпляр просит первый показать лаунчер.
fn show_event() -> HANDLE {
    unsafe { CreateEventW(std::ptr::null(), 0, 0, wide("Lunashot.ShowLauncher").as_ptr()) }
}

/// `false` — программа уже запущена. После обновления ждём, пока закроется прежняя версия.
fn become_only_instance(wait: bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(if wait { 15 } else { 0 });
    loop {
        unsafe {
            let mutex = CreateMutexW(std::ptr::null(), 0, wide("Lunashot.SingleInstance").as_ptr());
            if GetLastError() != ERROR_ALREADY_EXISTS {
                return true; // мьютекс живёт до конца процесса
            }
            CloseHandle(mutex);
        }
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(100));
    }
}

fn main() {
    // Без консоли сбой выглядел бы как молчаливое закрытие.
    std::panic::set_hook(Box::new(|info| error(&format!("Программа сломалась и закроется. Запись об этом есть в журнале ошибок.\n\n{info}"))));
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |flag: &str| args.iter().any(|a| a == flag);
    if let [flag, dir] = &args[..] {
        if flag == "--sounds" {
            return sound::export(Path::new(dir)).unwrap_or_else(|e| error(&e));
        }
    }
    let exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(e) => return error(&e.to_string()),
    };
    let preview = preview::Args::parse(&args);
    if preview.is_none() {
        if !become_only_instance(has("--restart")) {
            if !has("--tray") {
                unsafe {
                    AllowSetForegroundWindow(ASFW_ANY);
                    SetEvent(show_event());
                }
            }
            return;
        }
        update::clean(&exe);
    }
    let el = match EventLoop::<Event>::with_user_event().build() {
        Ok(el) => el,
        Err(e) => return error(&e.to_string()),
    };
    el.set_control_flow(ControlFlow::Wait);
    let mut app = App {
        proxy: el.create_proxy(),
        settings: Settings::load(&settings::path()),
        exe,
        update: update::State::Idle,
        update_asked: false,
        gl: None,
        panel: None,
        session: None,
        countdown: None,
        recording: None,
        choosing: false,
        away: false,
        last: None,
        pen: editor::Pen::default(),
        cross: None,
        heard: 0.0,
        worker: None,
        hotkeys: None,
        active: None,
        tray: None,
        show_on_start: !has("--tray"),
        preview,
    };
    if let Err(e) = el.run_app(&mut app) {
        error(&e.to_string());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monitors_keep_their_place_when_the_window_moves() {
        let rect = |x, y, w, h| capture::Rect { x, y, w, h };
        let (main, side) = (rect(0, 0, 1920, 1080), rect(1920, 200, 1280, 720));
        let all = rect(0, 0, 3200, 1080);
        assert_eq!(area_in(all, main), [0, EXTRA_ROWS, 1920, 1080]);
        assert_eq!(area_in(all, side), [1920, EXTRA_ROWS + 160, 1280, 720]);
        // Окно ушло на боковой монитор: он занимает его целиком, а главный остался за краем.
        assert_eq!(area_in(side, side), [0, EXTRA_ROWS, 1280, 720]);
        let [x, _, w, _] = area_in(side, main);
        assert!(x + w <= 0);
    }
}
