#![windows_subsystem = "windows"]
//! Lunashot: скриншотер, живущий в трее.

mod capture;
mod gfx;
mod output;
mod preview;
mod scene;

use capture::Shot;
use gfx::Gfx;
use global_hotkey::{
    hotkey::{Code, HotKey, Modifiers},
    GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState,
};
use glutin::{
    config::{ConfigTemplateBuilder, GlConfig},
    context::{ContextApi, ContextAttributesBuilder, PossiblyCurrentContext, Version},
    display::{GetGlDisplay, GlDisplay},
    prelude::*,
    surface::{Surface, SwapInterval, WindowSurface},
};
use glutin_winit::{DisplayBuilder, GlWindow};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use scene::{Overlay, Status};
use std::{ffi::CString, num::NonZeroU32, sync::Arc, thread::JoinHandle, time::Instant};
use tray_icon::{
    menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem},
    MouseButton as TrayButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent,
};
use windows_sys::Win32::{
    Foundation::{GetLastError, ERROR_ALREADY_EXISTS, HWND},
    Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_CLOAK},
    System::Threading::CreateMutexW,
    UI::WindowsAndMessaging::{
        MessageBoxW, SetWindowPos, HWND_TOPMOST, MB_ICONERROR, MB_ICONINFORMATION, SWP_NOACTIVATE,
    },
};
use winit::{
    application::ApplicationHandler,
    dpi::PhysicalSize,
    event::{ElementState, MouseButton, WindowEvent},
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy},
    keyboard::{Key, NamedKey},
    platform::windows::WindowAttributesExtWindows,
    window::{CursorIcon, Window, WindowId, WindowLevel},
};

/// Окно на строку выше экрана: иначе драйвер включает эксклюзивный
/// полноэкранный режим и монитор моргает чёрным.
const EXTRA_ROWS: i32 = 1;

enum Event {
    Shoot,
    OpenFolder,
    Quit,
    Done(output::Outcome),
}

struct Gl {
    window: Window,
    context: PossiblyCurrentContext,
    surface: Surface<WindowSurface>,
    gfx: Gfx,
}

struct Session {
    shot: Shot,
    overlay: Overlay,
    last: Option<Instant>,
}

struct App {
    proxy: EventLoopProxy<Event>,
    gl: Option<Gl>,
    session: Option<Session>,
    worker: Option<JoinHandle<()>>,
    hotkeys: Option<GlobalHotKeyManager>,
    hotkey_name: Option<&'static str>,
    tray: Option<TrayIcon>,
    show_on_start: bool,
    preview: Option<preview::Args>,
}

pub fn message(text: &str, error: bool) {
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let icon = if error { MB_ICONERROR } else { MB_ICONINFORMATION };
    unsafe { MessageBoxW(std::ptr::null_mut(), wide(text).as_ptr(), wide("Lunashot").as_ptr(), icon) };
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
    Ok(Gl { window, context, surface, gfx: Gfx::new(gl)? })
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

        let manager = GlobalHotKeyManager::new().map_err(|e| e.to_string())?;
        for (key, name) in [
            (HotKey::new(None, Code::PrintScreen), "PrtScn"),
            (HotKey::new(Some(Modifiers::CONTROL | Modifiers::SHIFT), Code::F12), "Ctrl+Shift+F12"),
        ] {
            if manager.register(key).is_ok() {
                self.hotkey_name = Some(name);
                break;
            }
        }
        self.hotkeys = Some(manager);
        let p = self.proxy.clone();
        GlobalHotKeyEvent::set_event_handler(Some(move |e: GlobalHotKeyEvent| {
            if e.state == HotKeyState::Pressed {
                let _ = p.send_event(Event::Shoot);
            }
        }));

        let shoot = MenuItem::new("Сделать снимок", true, None);
        let folder = MenuItem::new("Открыть папку со снимками", true, None);
        let quit = MenuItem::new("Выход", true, None);
        let menu = Menu::with_items(&[&shoot, &folder, &PredefinedMenuItem::separator(), &quit])
            .map_err(|e| e.to_string())?;
        let (shoot, folder, quit) = (shoot.into_id(), folder.into_id(), quit.into_id());
        let p = self.proxy.clone();
        MenuEvent::set_event_handler(Some(Arc::new(move |e: MenuEvent| {
            let event = if e.id == shoot {
                Event::Shoot
            } else if e.id == folder {
                Event::OpenFolder
            } else if e.id == quit {
                Event::Quit
            } else {
                return;
            };
            let _ = p.send_event(event);
        })));
        let p = self.proxy.clone();
        TrayIconEvent::set_event_handler(Some(move |e: TrayIconEvent| {
            if let TrayIconEvent::Click {
                button: TrayButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = e
            {
                let _ = p.send_event(Event::Shoot);
            }
        }));
        let icon = tray_icon::Icon::from_rgba(include_bytes!("../assets/tray.rgba").to_vec(), 32, 32)
            .map_err(|e| e.to_string())?;
        self.tray = Some(
            TrayIconBuilder::new()
                .with_menu(Box::new(menu))
                .with_menu_on_left_click(false)
                .with_tooltip(format!("Lunashot — {}", self.hotkey_name.unwrap_or("клик по значку")))
                .with_icon(icon)
                .build()
                .map_err(|e| e.to_string())?,
        );
        if self.show_on_start {
            self.shoot()?;
        }
        Ok(())
    }

    fn shoot(&mut self) -> Result<(), String> {
        if self.session.is_some() {
            return Ok(());
        }
        let shot = capture::grab_monitor_under_cursor()?;
        let hint = match self.hotkey_name {
            Some(k) => format!("КЛИК — ВЕСЬ ЭКРАН   /   ESC — ОТМЕНА   /   {} — СНОВА", k.to_uppercase()),
            None => "КЛИК — ВЕСЬ ЭКРАН   /   ESC — ОТМЕНА".into(),
        };
        self.open(shot, hint);
        Ok(())
    }

    fn open(&mut self, shot: Shot, hint: String) {
        let Some(gl) = &mut self.gl else { return };
        let (cx, cy) = capture::cursor();
        let mouse = [(cx - shot.x) as f32, (cy - shot.y) as f32];
        let overlay = Overlay::new(shot.w, shot.h, mouse, hint);
        gl.gfx.set_shot(&shot.bgra, shot.w, shot.h);
        cloak(&gl.window, true);
        gl.window.set_visible(true);
        // Дважды: при переходе на монитор с другим DPI Windows меняет размер сама.
        for _ in 0..2 {
            place(&gl.window, &shot);
        }
        self.session = Some(Session { shot, overlay, last: None });
        self.draw();
        if let Some(gl) = &self.gl {
            gl.gfx.finish();
            cloak(&gl.window, false);
            gl.window.focus_window();
        }
    }

    fn draw(&mut self) {
        let (Some(gl), Some(s)) = (&mut self.gl, &mut self.session) else { return };
        let now = Instant::now();
        // Подвисший кадр не должен «съедать» анимацию.
        let dt = s.last.map_or(0.0, |l| (now - l).as_secs_f32().min(0.05));
        s.last = Some(now);
        gl.gfx.begin(EXTRA_ROWS);
        let alive = s.overlay.frame(&mut gl.gfx, dt);
        let _ = gl.surface.swap_buffers(&gl.context);
        if alive {
            gl.window.request_redraw();
        } else {
            gl.window.set_visible(false);
            gl.gfx.drop_shot();
            self.session = None;
        }
    }

    fn deliver(&mut self, rect: capture::Rect) {
        let Some(s) = &self.session else { return };
        let rgba = s.shot.crop_rgba(rect);
        let proxy = self.proxy.clone();
        self.join_worker();
        self.worker = Some(std::thread::spawn(move || {
            let _ = proxy.send_event(Event::Done(output::deliver(rgba, rect.w, rect.h)));
        }));
    }

    fn join_worker(&mut self) {
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
    }
}

fn place(window: &Window, shot: &Shot) {
    unsafe {
        SetWindowPos(
            hwnd(window), HWND_TOPMOST, shot.x, shot.y, shot.w as i32, shot.h as i32 + EXTRA_ROWS,
            SWP_NOACTIVATE,
        );
    }
}

pub fn describe(o: &output::Outcome) -> Status {
    let name = |p: &std::path::Path| {
        let file = p.file_name().unwrap_or_default().to_string_lossy();
        format!("Lunashot\\{file}")
    };
    match (&o.file, &o.clipboard) {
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
    }
}

impl ApplicationHandler<Event> for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.gl.is_some() {
            return;
        }
        if let Err(e) = self.start(el) {
            message(&e, true);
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
                if let Err(e) = self.shoot() {
                    message(&format!("Снимок не получился: {e}"), true);
                }
            }
            Event::OpenFolder => {
                let dir = output::folder();
                let _ = std::fs::create_dir_all(&dir);
                let _ = std::process::Command::new("explorer").arg(dir).spawn();
            }
            Event::Done(outcome) => {
                if let Some(s) = &mut self.session {
                    s.overlay.set_status(describe(&outcome));
                }
            }
            Event::Quit => el.exit(),
        }
    }

    fn window_event(&mut self, _: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        if let WindowEvent::RedrawRequested = event {
            return self.draw();
        }
        let Some(s) = &mut self.session else { return };
        let mut taken = None;
        match event {
            WindowEvent::ScaleFactorChanged { mut inner_size_writer, .. } => {
                let size = PhysicalSize::new(s.shot.w, s.shot.h + EXTRA_ROWS as u32);
                let _ = inner_size_writer.request_inner_size(size);
            }
            WindowEvent::CursorMoved { position, .. } => {
                s.overlay.mouse = [position.x as f32, position.y as f32];
            }
            WindowEvent::MouseInput { state, button, .. } => match (button, state) {
                (MouseButton::Left, ElementState::Pressed) => s.overlay.press(),
                (MouseButton::Left, ElementState::Released) => taken = s.overlay.release(),
                (MouseButton::Right, ElementState::Pressed) => s.overlay.dismiss(),
                _ => {}
            },
            WindowEvent::KeyboardInput { event, .. }
                if event.state == ElementState::Pressed && !event.repeat =>
            {
                match event.logical_key {
                    Key::Named(NamedKey::Escape) => s.overlay.dismiss(),
                    Key::Named(NamedKey::Enter) => taken = s.overlay.take_full(),
                    _ => {}
                }
            }
            // Alt+F4 закрывает оверлей, а не программу.
            WindowEvent::CloseRequested => s.overlay.dismiss(),
            _ => {}
        }
        if let Some(rect) = taken {
            self.deliver(rect);
        }
    }

    fn exiting(&mut self, _: &ActiveEventLoop) {
        self.join_worker(); // дождаться записи файла
        self.tray = None;
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let preview = preview::Args::parse(&args);
    if preview.is_none() {
        // Второй экземпляр не нужен: горячая клавиша уже занята первым.
        let name: Vec<u16> = "Lunashot.SingleInstance\0".encode_utf16().collect();
        let already = unsafe {
            CreateMutexW(std::ptr::null(), 0, name.as_ptr());
            GetLastError() == ERROR_ALREADY_EXISTS
        };
        if already {
            return message("Lunashot уже запущен — ищите луну в трее.", false);
        }
    }
    let el = match EventLoop::<Event>::with_user_event().build() {
        Ok(el) => el,
        Err(e) => return message(&e.to_string(), true),
    };
    el.set_control_flow(ControlFlow::Wait);
    let mut app = App {
        proxy: el.create_proxy(),
        gl: None,
        session: None,
        worker: None,
        hotkeys: None,
        hotkey_name: None,
        tray: None,
        show_on_start: !args.iter().any(|a| a == "--tray"),
        preview,
    };
    if let Err(e) = el.run_app(&mut app) {
        message(&e.to_string(), true);
    }
}
