//! Presentation only. Positions are interpolated after collision resolution and
//! rounded once, at framebuffer resolution. Headings use the simulation's compass.
use crate::assets::{Assets, Image};
use crate::fb::Frame;
use cardul_sim::combat::motion::heading_diff;
use std::collections::HashMap;
use std::sync::OnceLock;

pub(crate) fn turn(from: u8, to: u8, progress: f32) -> f32 {
    from as f32 + heading_diff(from, to) as f32 * progress
}

/// Poses in the enhanced set: pass through standing between opposing strides.
/// The two back views alternate. Each pose lasts two successful steps.
pub(crate) fn walker(facing: usize, steps: u32) -> usize {
    let cycle = match facing {
        1 | 3 => [1, 3, 1, 3],
        7..=9 => [7, 8, 7, 9],
        5 | 6 | 10 => [10, 5, 10, 6],
        _ => [0, 2, 0, 4],
    };
    16 + cycle[steps.div_ceil(2) as usize % 4]
}

// Six samples per heading cover even the slowest driving setting (10 Hz).
const SAMPLES: usize = 6;
const ANGLES: usize = 16 * SAMPLES;
pub(crate) struct Turns(HashMap<usize, Vec<OnceLock<Image>>>);

impl Turns {
    pub fn new(indices: &[usize]) -> Self {
        Self(indices.iter().map(|&i| (i, vec![OnceLock::new(); ANGLES])).collect())
    }
}

impl Assets {
    /// All poses of one vehicle share a single scale and pivot. Packs without a
    /// rotation source (including classic and individual fallback sprites) keep
    /// their authored directional frames.
    pub(crate) fn draw_turn(&self, fb: &mut Frame, source: usize, heading: f32, (x, y): (i32, i32)) -> bool {
        let Some(cache) = self.turns.0.get(&source) else { return false };
        let Some(src) = self.shapes.get(source).filter(|img| img.scale == fb.scale) else { return false };
        let angle = ((4.0 - heading) * SAMPLES as f32).round() as i32;
        let index = angle.rem_euclid(ANGLES as i32) as usize;
        let img = cache[index].get_or_init(|| rotate(src, index));
        fb.blit_at_px(img, x - img.w / 2, y - img.h / 2);
        true
    }
}

/// Inverse-map pixel centres so opposite headings turn on the same point.
/// Filter premultiplied colour to keep transparent edges free of dark halos.
fn rotate(src: &Image, index: usize) -> Image {
    let (sin, cos) = (std::f32::consts::TAU * index as f32 / ANGLES as f32).sin_cos();
    let half = ((src.w as f32).hypot(src.h as f32) * 0.5).ceil() as i32;
    let size = 2 * half;
    let mut px = Vec::with_capacity((size * size) as usize);
    for y in -half..half {
        for x in -half..half {
            let (u, v) = (x as f32 + 0.5, y as f32 + 0.5);
            let sx = cos * u + sin * v + (src.w - 1) as f32 * 0.5;
            let sy = cos * v - sin * u + (src.h - 1) as f32 * 0.5;
            px.push(sample(src, sx, sy));
        }
    }
    Image { w: size, h: size, scale: src.scale, px }
}

fn sample(img: &Image, x: f32, y: f32) -> u32 {
    let (ix, iy) = (x.floor() as i32, y.floor() as i32);
    let (tx, ty) = (x - ix as f32, y - iy as f32);
    let mut alpha = 0.0;
    let mut rgb = [0.0; 3];
    for (sy, wy) in [(iy, 1.0 - ty), (iy + 1, ty)] {
        for (sx, wx) in [(ix, 1.0 - tx), (ix + 1, tx)] {
            if sx < 0 || sx >= img.w || sy < 0 || sy >= img.h {
                continue;
            }
            let [a, r, g, b] = img.px[(sy * img.w + sx) as usize].to_be_bytes();
            let weight = a as f32 * wx * wy;
            alpha += weight;
            for (sum, channel) in rgb.iter_mut().zip([r, g, b]) {
                *sum += channel as f32 * weight;
            }
        }
    }
    if alpha < 0.5 {
        return 0;
    }
    let [r, g, b] = rgb.map(|value| (value / alpha).round() as u8);
    u32::from_be_bytes([alpha.round() as u8, r, g, b])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turns_take_the_short_arc_across_east() {
        assert_eq!(turn(15, 1, 0.5), 16.0);
        assert_eq!(turn(1, 15, 0.5), 0.0);
    }

    #[test]
    fn walking_keeps_facing_and_returns_to_rest() {
        for (facing, cycle) in [
            (3, [17, 19, 17, 19]),
            (4, [16, 18, 16, 20]),
            (8, [23, 24, 23, 25]),
            (6, [26, 21, 26, 22]),
        ] {
            assert_eq!([0, 2, 4, 6].map(|n| walker(facing, n)), cycle);
            assert_eq!(walker(facing, 8), cycle[0]);
        }
    }

    #[test]
    fn rotation_preserves_coverage_of_the_shipped_cars_without_a_dos_import() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../assets/gfx_enhanced/shapes");
        let coverage = |img: &Image| img.px.iter().map(|p| p >> 24).sum::<u32>();
        for index in [0, 27, 35, 43, 51, 59, 69] {
            let img = Image::load(&root.join(format!("nm_{index:03}.png")), 4).unwrap();
            let area = coverage(&img);
            assert!(area > 0);
            for angle in 0..ANGLES {
                let pose = rotate(&img, angle);
                assert!(coverage(&pose).abs_diff(area) < area / 100, "shape {index}, angle {angle}");
            }
        }
    }

    #[test]
    fn transparency_does_not_darken_rotated_edges() {
        let img = Image { w: 2, h: 1, scale: 1, px: vec![0xffee7700, 0] };
        assert_eq!(sample(&img, 0.5, 0.0), 0x80ee7700);
    }
}
