//! Предпросмотр для разработки: проигрывает сценарий на картинке и пишет кадры в PNG.
//! `lunashot --preview фон.png папка [fps]`
use crate::{capture::Rect, gfx::Gfx, output, scene::{Overlay, Status}, settings::Style};
use std::{fs::File, path::PathBuf};
use winit::window::Window;

pub struct Args {
    image: PathBuf,
    out: PathBuf,
    fps: f32,
}

impl Args {
    pub fn parse(args: &[String]) -> Option<Self> {
        match args {
            [flag, image, out, rest @ ..] if flag == "--preview" => Some(Args {
                image: image.into(),
                out: out.into(),
                fps: rest.first().and_then(|s| s.parse().ok()).unwrap_or(30.0),
            }),
            _ => None,
        }
    }
}

fn load(path: &PathBuf) -> Result<(Vec<u8>, u32, u32), String> {
    let file = File::open(path).map_err(|e| e.to_string())?;
    let mut dec = png::Decoder::new(std::io::BufReader::new(file));
    dec.set_transformations(png::Transformations::normalize_to_color8() | png::Transformations::ALPHA);
    let mut r = dec.read_info().map_err(|e| e.to_string())?;
    let mut buf = vec![0; r.output_buffer_size().ok_or("слишком большая картинка")?];
    let info = r.next_frame(&mut buf).map_err(|e| e.to_string())?;
    if info.color_type != png::ColorType::Rgba {
        return Err("нужен цветной PNG".into());
    }
    buf.truncate(info.buffer_size());
    buf.chunks_exact_mut(4).for_each(|p| p.swap(0, 2));
    Ok((buf, info.width, info.height))
}

/// Показательный снимок: курсор сам выделяет область и отпускает кнопку.
pub struct Demo {
    pub overlay: Overlay,
    screen: Rect,
    now: f32,
    pressed: bool,
    taken: bool,
    told: bool,
}

impl Demo {
    pub fn new(screen: Rect, style: Style) -> Self {
        let hint = "КЛИК — ВЕСЬ ЭКРАН   /   ESC — ОТМЕНА   /   PRTSCN — СНОВА".into();
        Demo {
            overlay: Overlay::new(vec![screen], screen.center(), hint, style),
            screen,
            now: 0.0,
            pressed: false,
            taken: false,
            told: false,
        }
    }

    /// `area` — место показа в окне. `false` — показ закончился.
    pub fn frame(&mut self, g: &mut Gfx, dt: f32, area: [i32; 4]) -> bool {
        self.now += dt * self.overlay.style.speed;
        let t = self.now;
        let r = self.screen;
        let at = |x: f32, y: f32| [r.x as f32 + r.w as f32 * x, r.y as f32 + r.h as f32 * y];
        let (middle, from, to) = (at(0.5, 0.5), at(0.24, 0.20), at(0.70, 0.72));
        let lerp = |a: [f32; 2], b: [f32; 2], t: f32| {
            let k = t.clamp(0.0, 1.0);
            let k = k * k * (3.0 - 2.0 * k);
            [a[0] + (b[0] - a[0]) * k, a[1] + (b[1] - a[1]) * k]
        };
        let o = &mut self.overlay;
        o.mouse = if t < 1.3 { lerp(middle, from, (t - 0.7) / 0.6) } else { lerp(from, to, (t - 1.4) / 0.8) };
        if t >= 1.35 && !self.pressed {
            self.pressed = true;
            o.press();
        }
        if t >= 2.4 && !self.taken {
            self.taken = true;
            o.release();
        }
        if t >= 2.7 && !self.told {
            self.told = true;
            o.set_status(Status {
                ok: true,
                title: "СОХРАНЕНО".into(),
                detail: "Lunashot\\2026-12-25_00-00-00.png   +   в буфере обмена".into(),
            });
        }
        o.frame(g, dt, |_| area)
    }
}

pub fn run(args: Args, window: &Window, g: &mut Gfx) -> Result<(), String> {
    let (bgra, w, h) = load(&args.image)?;
    std::fs::create_dir_all(&args.out).map_err(|e| e.to_string())?;
    crate::place(window, &crate::capture::Shot { x: 0, y: 0, w, h, bgra: Vec::new(), screens: Vec::new() });
    g.set_shot(&bgra, w, h);
    let mut demo = Demo::new(Rect { x: 0, y: 0, w, h }, Style::default());
    for n in 0.. {
        g.begin();
        let alive = demo.frame(g, if n == 0 { 0.0 } else { 1.0 / args.fps }, [0, 0, w as i32, h as i32]);
        let px = g.read_frame(0);
        let f = File::create(args.out.join(format!("{n:04}.png"))).map_err(|e| e.to_string())?;
        output::write_png(f, &px, w, h)?;
        if !alive {
            break;
        }
    }
    Ok(())
}
