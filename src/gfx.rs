//! Тонкий слой над OpenGL: полноэкранные шейдеры, фигуры и текст.
use glow::HasContext;
use std::collections::HashMap;

pub type Color = [f32; 4];

pub fn fade(c: Color, a: f32) -> Color {
    [c[0], c[1], c[2], c[3] * a.clamp(0.0, 1.0)]
}

/// Общий вид картинки: поворот цвета и детали воды.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    tint: [[f32; 3]; 3],
    water: f32,
    bubbles: f32,
}

impl Look {
    /// Цвета как есть.
    pub const PLAIN: Look = Look {
        tint: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
        water: 1.0,
        bubbles: 1.0,
    };

    /// Матрица hue-rotate из CSS: яркость сохраняется, поэтому текст остаётся читаемым.
    pub fn new(hue: f32, saturation: f32, water: f32, bubbles: bool) -> Self {
        let (sin, cos) = hue.to_radians().sin_cos();
        let (s, c) = (sin * saturation, cos * saturation);
        let tint = [
            [0.213 + c * 0.787 - s * 0.213, 0.715 - c * 0.715 - s * 0.715, 0.072 - c * 0.072 + s * 0.928],
            [0.213 - c * 0.213 + s * 0.143, 0.715 + c * 0.285 + s * 0.140, 0.072 - c * 0.072 - s * 0.283],
            [0.213 - c * 0.213 - s * 0.787, 0.715 - c * 0.715 + s * 0.715, 0.072 + c * 0.928 + s * 0.072],
        ];
        Look { tint, water, bubbles: bubbles as i32 as f32 }
    }

    pub fn apply(&self, c: Color) -> Color {
        let row = |r: [f32; 3]| (r[0] * c[0] + r[1] * c[1] + r[2] * c[2]).clamp(0.0, 1.0);
        [row(self.tint[0]), row(self.tint[1]), row(self.tint[2]), c[3]]
    }
}

/// Аффинное преобразование: масштаб, поворот, сдвиг.
#[derive(Clone, Copy)]
pub struct Xf {
    cos: f32,
    sin: f32,
    x: f32,
    y: f32,
}

impl Xf {
    pub fn new(x: f32, y: f32, degrees: f32, scale: f32) -> Self {
        let r = degrees.to_radians();
        Xf { cos: r.cos() * scale, sin: r.sin() * scale, x, y }
    }
    pub fn at(&self, x: f32, y: f32) -> [f32; 2] {
        [self.x + x * self.cos - y * self.sin, self.y + x * self.sin + y * self.cos]
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Face {
    Black,
    Semi,
}

#[derive(Clone, Copy)]
struct Glyph {
    uv: [f32; 4],
    left: f32,
    top: f32,
    w: f32,
    h: f32,
    advance: f32,
}

#[derive(Clone, Copy)]
pub enum Fill {
    Solid = 0,
    Glyph = 1,
    Shot = 2,
    Shard = 3,
    Thumb = 4,
    /// Размытый снимок: уровень уменьшения — в красной составляющей.
    Blur = 5,
}

pub struct ScreenPass {
    pub mode: i32,
    pub time: f32,
    pub wipe: f32,
    /// Докуда волна уже сошла с выбранного: 0..1.
    pub clear: f32,
    pub sel: [f32; 4],
    pub ripple: [f32; 3],
}

const ATLAS: (u32, u32) = (4096, 2048);
const MAX_GLYPH_PX: f32 = 420.0;
/// Миниатюры лежат сеткой: ячеек по ширине и высоте, размер ячейки.
const GRID: (usize, usize) = (5, 5);
const CELL: (u32, u32) = (480, 270);
const FLOATS: usize = 10;

pub struct Gfx {
    gl: glow::Context,
    screen: glow::Program,
    shape: glow::Program,
    empty_vao: glow::VertexArray,
    vao: glow::VertexArray,
    vbo: glow::Buffer,
    shot: glow::Texture,
    atlas: glow::Texture,
    thumbs: glow::Texture, // миниатюры снимков, пусто вне галереи
    has_thumbs: bool,
    pen: (u32, u32, u32), // x, y, высота строки
    glyphs: HashMap<(Face, char, u32), Glyph>,
    fonts: [fontdue::Font; 2],
    verts: Vec<f32>,
    /// Вид, с которым рисуются следующие фигуры.
    pub look: Look,
    density: f32, // пикселей окна на единицу координат
    tex: [f32; 2], // размер снимка
    from: [f32; 2], // какая точка снимка лежит в начале координат
    /// Сдвиг следующих фигур; `view` его сбрасывает.
    pub shift: [f32; 2],
    w: f32,
    h: f32,
}

unsafe fn program(gl: &glow::Context, vs: &str, fs: &str) -> Result<glow::Program, String> {
    let p = gl.create_program()?;
    for (kind, src) in [(glow::VERTEX_SHADER, vs), (glow::FRAGMENT_SHADER, fs)] {
        let s = gl.create_shader(kind)?;
        gl.shader_source(s, src);
        gl.compile_shader(s);
        if !gl.get_shader_compile_status(s) {
            return Err(gl.get_shader_info_log(s));
        }
        gl.attach_shader(p, s);
    }
    gl.link_program(p);
    if !gl.get_program_link_status(p) {
        return Err(gl.get_program_info_log(p));
    }
    Ok(p)
}

impl Gfx {
    pub fn new(gl: glow::Context) -> Result<Self, String> {
        let common = include_str!("common.glsl");
        let font = |bytes: &[u8]| {
            let s = fontdue::FontSettings { scale: 160.0, ..Default::default() };
            fontdue::Font::from_bytes(bytes, s).map_err(str::to_string)
        };
        let fonts = [
            font(include_bytes!("../assets/FiraSansExtraCondensed-BlackItalic.ttf"))?,
            font(include_bytes!("../assets/FiraSansExtraCondensed-SemiBoldItalic.ttf"))?,
        ];
        unsafe {
            let screen = program(
                &gl,
                include_str!("screen.vert"),
                &format!("{common}{}", include_str!("screen.frag")),
            )?;
            let shape = program(
                &gl,
                include_str!("shape.vert"),
                &format!("{common}{}", include_str!("shape.frag")),
            )?;
            let empty_vao = gl.create_vertex_array()?;
            let vao = gl.create_vertex_array()?;
            let vbo = gl.create_buffer()?;
            gl.bind_vertex_array(Some(vao));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(vbo));
            let mut offset = 0;
            for (i, n) in [3, 2, 4, 1].into_iter().enumerate() {
                gl.enable_vertex_attrib_array(i as u32);
                let stride = (FLOATS * 4) as i32;
                gl.vertex_attrib_pointer_f32(i as u32, n, glow::FLOAT, false, stride, offset * 4);
                offset += n;
            }

            let tex = |min: u32| -> Result<glow::Texture, String> {
                let t = gl.create_texture()?;
                gl.bind_texture(glow::TEXTURE_2D, Some(t));
                for (k, v) in [
                    (glow::TEXTURE_MIN_FILTER, min),
                    (glow::TEXTURE_MAG_FILTER, glow::LINEAR),
                    (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE),
                    (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE),
                ] {
                    gl.tex_parameter_i32(glow::TEXTURE_2D, k, v as i32);
                }
                Ok(t)
            };
            let shot = tex(glow::LINEAR_MIPMAP_LINEAR)?;
            let thumbs = tex(glow::LINEAR)?;
            let atlas = tex(glow::LINEAR)?;
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
            gl.tex_image_2d(
                glow::TEXTURE_2D, 0, glow::R8 as i32, ATLAS.0 as i32, ATLAS.1 as i32, 0,
                glow::RED, glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(Some(&vec![0; (ATLAS.0 * ATLAS.1) as usize])),
            );
            gl.enable(glow::BLEND);
            gl.blend_func(glow::SRC_ALPHA, glow::ONE_MINUS_SRC_ALPHA);
            gl.enable(glow::MULTISAMPLE);

            Ok(Gfx {
                gl, screen, shape, empty_vao, vao, vbo, shot, atlas, thumbs,
                has_thumbs: false,
                pen: (1, 1, 0),
                glyphs: HashMap::new(),
                fonts,
                verts: Vec::new(),
                look: Look::PLAIN,
                density: 1.0,
                tex: [1.0; 2],
                from: [0.0; 2],
                shift: [0.0; 2],
                w: 1.0,
                h: 1.0,
            })
        }
    }

    pub fn set_shot(&mut self, bgra: &[u8], w: u32, h: u32) {
        self.tex = [w as f32, h as f32];
        unsafe {
            self.gl.bind_texture(glow::TEXTURE_2D, Some(self.shot));
            self.gl.tex_image_2d(
                glow::TEXTURE_2D, 0, glow::RGB8 as i32, w as i32, h as i32, 0,
                glow::BGRA, glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(Some(bgra)),
            );
            self.gl.generate_mipmap(glow::TEXTURE_2D);
        }
    }

    /// Освобождает память снимка, пока программа ждёт в трее.
    pub fn drop_shot(&mut self) {
        self.set_shot(&[0; 4], 1, 1);
        self.verts = Vec::new();
    }

    pub const THUMBS: usize = GRID.0 * GRID.1;
    pub const THUMB: (u32, u32) = CELL;

    fn cell_at(cell: usize) -> (u32, u32) {
        ((cell % GRID.0) as u32 * CELL.0, (cell / GRID.0) as u32 * CELL.1)
    }

    /// Углы миниатюры в текстуре. Полпикселя внутрь, чтобы не просвечивали соседи.
    pub fn thumb_uv(cell: usize, [w, h]: [u32; 2]) -> [[f32; 2]; 4] {
        let (x, y) = Self::cell_at(cell);
        let (tw, th) = ((GRID.0 as u32 * CELL.0) as f32, (GRID.1 as u32 * CELL.1) as f32);
        let (u0, v0) = ((x as f32 + 0.5) / tw, (y as f32 + 0.5) / th);
        let (u1, v1) = (((x + w) as f32 - 0.5) / tw, ((y + h) as f32 - 0.5) / th);
        [[u0, v0], [u1, v0], [u1, v1], [u0, v1]]
    }

    /// Кладёт картинку не больше `THUMB` в ячейку.
    pub fn set_thumb(&mut self, cell: usize, rgba: &[u8], w: u32, h: u32) {
        assert!(cell < Self::THUMBS && w <= CELL.0 && h <= CELL.1 && rgba.len() == (w * h * 4) as usize);
        if !self.has_thumbs {
            self.size_thumbs(GRID.0 as u32 * CELL.0, GRID.1 as u32 * CELL.1);
            self.has_thumbs = true;
        }
        let (x, y) = Self::cell_at(cell);
        unsafe {
            self.gl.bind_texture(glow::TEXTURE_2D, Some(self.thumbs));
            self.gl.tex_sub_image_2d(
                glow::TEXTURE_2D, 0, x as i32, y as i32, w as i32, h as i32, glow::RGBA,
                glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(Some(rgba)),
            );
        }
    }

    /// Обновляет на видеокарте изменившуюся часть снимка.
    pub fn patch_shot(&mut self, bgra: &[u8], x: u32, y: u32, w: u32, h: u32) {
        assert!(bgra.len() == (w * h * 4) as usize);
        unsafe {
            self.gl.bind_texture(glow::TEXTURE_2D, Some(self.shot));
            self.gl.tex_sub_image_2d(
                glow::TEXTURE_2D, 0, x as i32, y as i32, w as i32, h as i32, glow::BGRA,
                glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(Some(bgra)),
            );
            self.gl.generate_mipmap(glow::TEXTURE_2D);
        }
    }

    pub fn font(&self, face: Face) -> &fontdue::Font {
        &self.fonts[face as usize]
    }

    pub fn drop_thumbs(&mut self) {
        self.size_thumbs(1, 1);
        self.has_thumbs = false;
    }

    fn size_thumbs(&mut self, w: u32, h: u32) {
        unsafe {
            self.gl.bind_texture(glow::TEXTURE_2D, Some(self.thumbs));
            self.gl.tex_image_2d(
                glow::TEXTURE_2D, 0, glow::RGB8 as i32, w as i32, h as i32, 0, glow::RGBA,
                glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(None),
            );
        }
    }

    /// Область окна `[x, y от нижнего края, w, h]` в пикселях, где рисуется сцена размером `size`.
    /// `from` — точка снимка, с которой сцена начинается.
    pub fn view(&mut self, area: [i32; 4], size: [f32; 2], from: [f32; 2]) {
        self.flush();
        self.from = from;
        self.shift = [0.0; 2];
        [self.w, self.h] = size;
        self.density = area[3] as f32 / size[1];
        unsafe { self.gl.viewport(area[0], area[1], area[2], area[3]) }
    }

    /// Координаты текстуры для точки сцены.
    pub fn shot_uv(&self, [x, y]: [f32; 2]) -> [f32; 2] {
        [(x + self.from[0]) / self.tex[0], (y + self.from[1]) / self.tex[1]]
    }

    /// Наибольшая сторона снимка, которую примет видеокарта.
    pub fn max_shot(&self) -> u32 {
        unsafe { self.gl.get_parameter_i32(glow::MAX_TEXTURE_SIZE) as u32 }
    }

    /// Начало кадра.
    pub fn begin(&mut self) {
        self.verts.clear();
        unsafe {
            self.gl.clear_color(0.0, 0.0, 0.0, 1.0);
            self.gl.clear(glow::COLOR_BUFFER_BIT);
        }
    }

    pub fn screen_pass(&mut self, p: ScreenPass) {
        self.flush();
        unsafe {
            let gl = &self.gl;
            gl.use_program(Some(self.screen));
            let u = |n: &str| gl.get_uniform_location(self.screen, n);
            gl.uniform_2_f32(u("u_res").as_ref(), self.w, self.h);
            gl.uniform_2_f32(u("u_from").as_ref(), self.from[0], self.from[1]);
            gl.uniform_1_f32(u("u_time").as_ref(), p.time);
            gl.uniform_1_i32(u("u_mode").as_ref(), p.mode);
            gl.uniform_1_f32(u("u_wipe").as_ref(), p.wipe);
            gl.uniform_1_f32(u("u_clear").as_ref(), p.clear);
            gl.uniform_4_f32_slice(u("u_sel").as_ref(), &p.sel);
            gl.uniform_3_f32_slice(u("u_ripple").as_ref(), &p.ripple);
            self.set_look(self.screen);
            gl.uniform_1_f32(u("u_water").as_ref(), self.look.water);
            gl.uniform_1_f32(u("u_bubbles").as_ref(), self.look.bubbles);
            gl.uniform_1_i32(u("u_shot").as_ref(), 0);
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(self.shot));
            gl.bind_vertex_array(Some(self.empty_vao));
            gl.draw_arrays(glow::TRIANGLES, 0, 3);
        }
    }

    unsafe fn set_look(&self, program: glow::Program) {
        let at = self.gl.get_uniform_location(program, "u_tint");
        self.gl.uniform_matrix_3_f32_slice(at.as_ref(), true, self.look.tint.as_flattened());
    }

    /// Отправляет накопленные фигуры на видеокарту.
    pub fn flush(&mut self) {
        if self.verts.is_empty() {
            return;
        }
        unsafe {
            let gl = &self.gl;
            gl.use_program(Some(self.shape));
            let u = |n: &str| gl.get_uniform_location(self.shape, n);
            gl.uniform_2_f32(u("u_res").as_ref(), self.w, self.h);
            self.set_look(self.shape);
            gl.uniform_1_i32(u("u_shot").as_ref(), 0);
            gl.uniform_1_i32(u("u_glyphs").as_ref(), 1);
            gl.uniform_1_i32(u("u_thumbs").as_ref(), 2);
            gl.active_texture(glow::TEXTURE2);
            gl.bind_texture(glow::TEXTURE_2D, Some(self.thumbs));
            gl.active_texture(glow::TEXTURE1);
            gl.bind_texture(glow::TEXTURE_2D, Some(self.atlas));
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(self.shot));
            gl.bind_vertex_array(Some(self.vao));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(self.vbo));
            let bytes =
                std::slice::from_raw_parts(self.verts.as_ptr() as *const u8, self.verts.len() * 4);
            gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, bytes, glow::STREAM_DRAW);
            gl.draw_arrays(glow::TRIANGLES, 0, (self.verts.len() / FLOATS) as i32);
        }
        self.verts.clear();
    }

    pub fn vertex(&mut self, p: [f32; 3], uv: [f32; 2], c: Color, fill: Fill) {
        let c = if matches!(fill, Fill::Solid | Fill::Glyph) { self.look.apply(c) } else { c };
        self.verts.extend_from_slice(&[
            p[0] + self.shift[0], p[1] + self.shift[1], p[2], uv[0], uv[1], c[0], c[1], c[2], c[3], fill as i32 as f32,
        ]);
    }

    /// Четырёхугольник, вершины по кругу.
    pub fn quad(&mut self, p: [[f32; 2]; 4], uv: [[f32; 2]; 4], c: Color, fill: Fill) {
        for i in [0, 1, 2, 0, 2, 3] {
            self.vertex([p[i][0], p[i][1], 1.0], uv[i], c, fill);
        }
    }

    pub fn solid(&mut self, p: [[f32; 2]; 4], c: Color) {
        self.quad(p, [[0.0; 2]; 4], c, Fill::Solid);
    }

    pub fn rect(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, c: Color) {
        self.solid([[x0, y0], [x1, y0], [x1, y1], [x0, y1]], c);
    }

    pub fn line(&mut self, a: [f32; 2], b: [f32; 2], width: f32, c: Color) {
        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
        let k = width * 0.5 / (dx * dx + dy * dy).sqrt().max(1e-4);
        let (nx, ny) = (-dy * k, dx * k);
        self.solid(
            [[a[0] + nx, a[1] + ny], [b[0] + nx, b[1] + ny], [b[0] - nx, b[1] - ny], [a[0] - nx, a[1] - ny]],
            c,
        );
    }

    /// Плашка-параллелограмм: верхняя кромка сдвинута вправо на `skew`.
    pub fn slab(&mut self, xf: Xf, x: f32, y: f32, w: f32, h: f32, skew: f32, c: Color) {
        self.solid([xf.at(x + skew, y), xf.at(x + w + skew, y), xf.at(x + w, y + h), xf.at(x, y + h)], c);
    }

    fn glyph(&mut self, face: Face, ch: char, px: f32) -> Glyph {
        let key = (face, ch, px.to_bits());
        if let Some(g) = self.glyphs.get(&key) {
            return *g;
        }
        let (m, bits) = self.fonts[face as usize].rasterize(ch, px);
        let (w, h) = (m.width as u32, m.height as u32);
        if self.pen.0 + w + 1 > ATLAS.0 {
            self.pen = (1, self.pen.1 + self.pen.2 + 1, 0);
        }
        if self.pen.1 + h + 1 > ATLAS.1 {
            // Атлас заполнен (сменилось разрешение): дорисовываем старое и начинаем заново.
            self.flush();
            self.glyphs.clear();
            self.pen = (1, 1, 0);
        }
        let (x, y) = (self.pen.0, self.pen.1);
        if w > 0 {
            // Рамка из нулей, чтобы соседние глифы не просвечивали.
            let (bw, bh) = (w + 1, h + 1);
            let mut padded = vec![0u8; (bw * bh) as usize];
            for r in 0..h as usize {
                let d = r * bw as usize;
                padded[d..d + w as usize].copy_from_slice(&bits[r * w as usize..(r + 1) * w as usize]);
            }
            unsafe {
                self.gl.bind_texture(glow::TEXTURE_2D, Some(self.atlas));
                self.gl.tex_sub_image_2d(
                    glow::TEXTURE_2D, 0, x as i32, y as i32, bw as i32, bh as i32, glow::RED,
                    glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(Some(&padded)),
                );
            }
        }
        self.pen.0 += w + 1;
        self.pen.2 = self.pen.2.max(h);
        let (aw, ah) = (ATLAS.0 as f32, ATLAS.1 as f32);
        let g = Glyph {
            uv: [x as f32 / aw, y as f32 / ah, (x + w) as f32 / aw, (y + h) as f32 / ah],
            left: m.xmin as f32,
            top: -(m.ymin as f32 + h as f32),
            w: w as f32,
            h: h as f32,
            advance: m.advance_width,
        };
        self.glyphs.insert(key, g);
        g
    }

    pub fn text_width(&self, face: Face, px: f32, s: &str) -> f32 {
        s.chars().map(|c| self.fonts[face as usize].metrics(c, px).advance_width).sum()
    }

    /// Текст от точки (x, y) на базовой линии в координатах `xf`.
    pub fn text(&mut self, xf: Xf, x: f32, y: f32, face: Face, px: f32, s: &str, c: Color) {
        let raster = (px * self.density).min(MAX_GLYPH_PX).round().max(1.0);
        let k = px / raster;
        let mut pen = x;
        for ch in s.chars() {
            let g = self.glyph(face, ch, raster);
            if g.w > 0.0 {
                let (x0, y0) = (pen + g.left * k, y + g.top * k);
                let (x1, y1) = (x0 + g.w * k, y0 + g.h * k);
                let [u0, v0, u1, v1] = g.uv;
                self.quad(
                    [xf.at(x0, y0), xf.at(x1, y0), xf.at(x1, y1), xf.at(x0, y1)],
                    [[u0, v0], [u1, v0], [u1, v1], [u0, v1]],
                    c,
                    Fill::Glyph,
                );
            }
            pen += g.advance * k;
        }
    }

    /// Готовый кадр в RGBA, строки сверху вниз (для режима предпросмотра).
    pub fn read_frame(&self, bottom: i32) -> Vec<u8> {
        let (w, h) = (self.w as usize, self.h as usize);
        let mut px = vec![0u8; w * h * 4];
        unsafe {
            self.gl.read_pixels(
                0, bottom, w as i32, h as i32, glow::RGBA, glow::UNSIGNED_BYTE,
                glow::PixelPackData::Slice(Some(&mut px)),
            );
        }
        let mut out: Vec<u8> = px.chunks_exact(w * 4).rev().flatten().copied().collect();
        out.iter_mut().skip(3).step_by(4).for_each(|a| *a = 255);
        out
    }

    pub fn finish(&self) {
        unsafe { self.gl.finish() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_look_keeps_colors_and_any_look_keeps_white() {
        let near = |a: Color, b: Color| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-3);
        let azure = [0.05, 0.60, 1.0, 0.5];
        assert!(near(Look::new(0.0, 1.0, 1.0, true).apply(azure), azure));
        for hue in [40.0, 180.0, 300.0] {
            assert!(near(Look::new(hue, 1.5, 1.0, true).apply([1.0; 4]), [1.0; 4]));
        }
        let [r, g, b, _] = Look::new(77.0, 0.0, 1.0, true).apply(azure);
        assert!((r - g).abs() < 1e-3 && (g - b).abs() < 1e-3);
    }
}
