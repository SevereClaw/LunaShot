//! Прицел вместо системного крестика: белые штрихи с лазурной тенью, середина открыта.
use crate::{
    gfx::Look,
    menu::Canvas,
    scene::{AZURE, INK, WHITE},
};

/// Картинка прицела: RGBA без умножения на прозрачность и сторона в пикселях. Точка попадания — в середине.
pub fn picture(look: &Look, unit: f32) -> (Vec<u8>, u16) {
    let u = unit.clamp(1.0, 4.0);
    let px = |v: f32| (v * u).round();
    // Середина — ровно один пиксель, поэтому и сторона, и толщина штриха нечётные.
    let half = px(18.0);
    let side = half * 2.0 + 1.0;
    let (gap, len, rim) = (px(5.0), px(11.0), px(1.0));
    let thick = px(1.0) * 2.0 + 1.0;
    let mut c = Canvas::new([side as i32; 2]);
    let near = half + 1.0 + gap;
    let far = half - gap - len;
    let across = half - (thick - 1.0) * 0.5;
    let arms = [[far, across, len, thick], [near, across, len, thick], [across, far, thick, len], [across, near, thick, len]];
    let [ink, azure, white] = [INK, AZURE, WHITE].map(|v| look.apply(v));
    // Слоями, а не штрихами: иначе кайма одного легла бы на другой.
    for (shift, grow, color) in [(rim, rim, ink), (0.0, rim, ink), (rim, 0.0, azure), (0.0, 0.0, white)] {
        for [x, y, w, h] in arms {
            c.slab([x + shift - grow, y + shift - grow, w + grow * 2.0, h + grow * 2.0], 0.0, color);
        }
    }
    let out = c.px.iter().flat_map(|[r, g, b, a]| {
        let k = if *a > 0.0 { 1.0 / a } else { 0.0 };
        [r * k, g * k, b * k, *a].map(|v| (v * 255.0).round() as u8)
    });
    (out.collect(), side as u16)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn middle_is_open_and_arms_are_even() {
        for unit in [0.7, 1.0, 1.333, 2.0] {
            let (rgba, side) = picture(&Look::PLAIN, unit);
            let n = side as usize;
            assert_eq!((rgba.len(), n % 2), (n * n * 4, 1));
            let at = |x: usize, y: usize| &rgba[(y * n + x) * 4..][..4];
            let mid = n / 2;
            assert_eq!(at(mid, mid)[3], 0, "пиксель под прицелом виден");
            for i in 0..n {
                let white = |p: &[u8]| p == [255; 4];
                assert_eq!(white(at(i, mid)), white(at(n - 1 - i, mid)));
                assert_eq!(white(at(i, mid)), white(at(mid, i)));
            }
        }
    }
}
