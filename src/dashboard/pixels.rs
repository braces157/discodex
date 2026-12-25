//! Pixel-art drawing: block sheets, big digits and the city skyline.
use gpui::{
    Bounds, IntoElement, Pixels, Window, canvas, fill, linear_color_stop, linear_gradient, point,
    prelude::*, px, rgb, rgba, size,
};

use super::{theme::with_alpha, ui::INK};

#[derive(Clone, Copy, Debug, PartialEq)]
struct Block {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    color: u32,
    radius: f32,
}

/// Rectangles in local coordinates, painted on whole device pixels so gaps stay even.
#[derive(Clone, Debug, Default)]
pub struct Sheet {
    blocks: Vec<Block>,
}

impl Sheet {
    /// `color` is `0xRRGGBBAA`.
    pub fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, color: u32) {
        self.rounded(x, y, w, h, color, 0.);
    }

    pub fn rounded(&mut self, x: f32, y: f32, w: f32, h: f32, color: u32, radius: f32) {
        self.blocks.push(Block {
            x,
            y,
            w,
            h,
            color,
            radius,
        });
    }

    pub fn paint(&self, bounds: Bounds<Pixels>, window: &mut Window) {
        let scale = window.scale_factor();
        let (left, top) = (f32::from(bounds.left()), f32::from(bounds.top()));
        let snap = |value: f32| (value * scale).round() / scale;
        for block in &self.blocks {
            let (x0, y0) = (snap(left + block.x), snap(top + block.y));
            let x1 = snap(left + block.x + block.w).max(x0 + 1. / scale);
            let y1 = snap(top + block.y + block.h).max(y0 + 1. / scale);
            let area = Bounds::new(point(px(x0), px(y0)), size(px(x1 - x0), px(y1 - y0)));
            window.paint_quad(fill(area, rgba(block.color)).corner_radii(px(block.radius)));
        }
    }

    pub fn element(self, width: f32, height: f32) -> impl IntoElement + Styled {
        canvas(
            |_, _, _| {},
            move |bounds, (), window, _| self.paint(bounds, window),
        )
        .w(px(width))
        .h(px(height))
        .flex_none()
    }
}

fn glyph(character: char) -> &'static [&'static str] {
    match character {
        '0' => &[
            ".####.", "##..##", "##..##", "##..##", "##..##", "##..##", ".####.",
        ],
        '1' => &[".##.", "###.", ".##.", ".##.", ".##.", ".##.", "####"],
        '2' => &[
            ".####.", "##..##", "....##", "..###.", ".##...", "##....", "######",
        ],
        '3' => &[
            ".####.", "##..##", "....##", "..###.", "....##", "##..##", ".####.",
        ],
        '4' => &[
            "...##.", "..###.", ".####.", "##.##.", "######", "...##.", "...##.",
        ],
        '5' => &[
            "######", "##....", "#####.", "....##", "....##", "##..##", ".####.",
        ],
        '6' => &[
            ".####.", "##....", "##....", "#####.", "##..##", "##..##", ".####.",
        ],
        '7' => &[
            "######", "....##", "...##.", "..##..", "..##..", "..##..", "..##..",
        ],
        '8' => &[
            ".####.", "##..##", "##..##", ".####.", "##..##", "##..##", ".####.",
        ],
        '9' => &[
            ".####.", "##..##", "##..##", ".#####", "....##", "....##", ".####.",
        ],
        '$' => &[
            "..##..", ".#####", "##....", ".####.", "....##", "#####.", "..##..",
        ],
        ',' => &["..", "..", "..", "..", "..", "##", "##", "#."],
        '.' => &["..", "..", "..", "..", "..", "##", "##"],
        'B' => &[
            "#####.", "##..##", "##..##", "#####.", "##..##", "##..##", "#####.",
        ],
        'M' => &[
            "##...##", "###.###", "#######", "##.#.##", "##...##", "##...##", "##...##",
        ],
        'K' => &[
            "##..##", "##.##.", "####..", "###...", "####..", "##.##.", "##..##",
        ],
        _ => &[],
    }
}

/// Width of `text` in glyph pixels.
pub fn digits_width(text: &str) -> usize {
    text.chars()
        .filter_map(|character| glyph(character).first().map(|row| row.len() + 1))
        .sum::<usize>()
        .saturating_sub(1)
}

/// Big pixel numbers. The dollar sign takes the accent color.
pub fn digits(text: &str, unit: f32, accent: u32) -> impl IntoElement + Styled + use<> {
    let mut sheet = Sheet::default();
    let mut x = 0;
    for character in text.chars() {
        let rows = glyph(character);
        let color = with_alpha(if character == '$' { accent } else { INK }, 255);
        for (y, row) in rows.iter().enumerate() {
            for (column, cell) in row.bytes().enumerate() {
                if cell == b'#' {
                    let left = (x + column) as f32 * unit;
                    sheet.rect(left, y as f32 * unit, unit, unit, color);
                }
            }
        }
        x += rows.first().map_or(0, |row| row.len() + 1);
    }
    sheet.element(digits_width(text) as f32 * unit, 8. * unit)
}

/// Stable pseudo-random value in `0..1` for scattering windows and stars.
pub fn scatter(a: usize, b: usize) -> f32 {
    let mut hash = (a as u64)
        .wrapping_mul(0x9E37_79B9_7F4A_7C15)
        .wrapping_add((b as u64).wrapping_mul(0xC2B2_AE3D_27D4_EB4F));
    hash = (hash ^ (hash >> 31)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    hash ^= hash >> 29;
    (hash % 10_000) as f32 / 10_000.
}

const TOWER_WIDTH: f32 = 12.;

/// A city whose front towers are the most recent `days`, tallest for the busiest.
/// With an `hour` it also paints the sky for that time of day.
pub fn skyline(
    width: f32,
    height: f32,
    days: &[f64],
    hour: Option<u32>,
) -> impl IntoElement + Styled + use<> {
    let mut sheet = Sheet::default();
    let count = (width / TOWER_WIDTH).ceil().max(1.) as usize;
    let recent = &days[days.len().saturating_sub(count)..];
    let highest = recent.iter().copied().fold(0., f64::max);
    let (ground, glow) = if hour.is_some() {
        (0.92, 0.85)
    } else {
        (0.5, 0.35)
    };
    let shade = |color: u32, opacity: f32| with_alpha(color, (opacity * 255.) as u8);

    if let Some(hour) = hour {
        let night = !(5..20).contains(&hour);
        if night || !(7..19).contains(&hour) {
            for star in 0..34 {
                let x = (scatter(star, 0) * width / 2.).floor() * 2.;
                let y = (scatter(star, 3) * height * 0.3).floor() * 2.;
                let opacity = 0.25 + 0.6 * scatter(star, 7);
                sheet.rect(x, y, 2., 2., shade(0xFFFFFF, opacity));
            }
        }
        const DISC: [(f32, f32, f32); 8] = [
            (2., 0., 4.),
            (1., 1., 6.),
            (0., 2., 8.),
            (0., 3., 8.),
            (0., 4., 8.),
            (0., 5., 8.),
            (1., 6., 6.),
            (2., 7., 4.),
        ];
        let left = (width * 0.82).floor();
        let color = if night { 0xF1EBD2 } else { 0xFFE2A3 };
        for (x, y, w) in DISC {
            sheet.rect(left + x * 3., 14. + y * 3., w * 3., 3., shade(color, 0.92));
        }
        if night {
            for (x, y, w) in [(4., 2., 2.), (2., 5., 1.)] {
                sheet.rect(left + x * 3., 14. + y * 3., w * 3., 3., shade(0xD3CCAB, 1.));
            }
        }
    }
    for index in 0..=count {
        let tall = ((0.35 + 0.5 * scatter(index, 9)) * height * 0.62 / 4.).round() * 4.;
        let x = index as f32 * TOWER_WIDTH - 5.;
        let left = x.max(0.);
        let right = (x + 11.).min(width);
        let opacity = if hour.is_some() { 0.38 } else { 0.25 };
        sheet.rect(
            left,
            height - tall,
            right - left,
            tall,
            shade(0x0A0C16, opacity),
        );
    }
    let start = width - recent.len() as f32 * TOWER_WIDTH;
    for (index, day) in recent.iter().enumerate() {
        let share = if highest > 0. {
            (day / highest) as f32
        } else {
            0.
        };
        let tall = ((share * height * 0.74 / 4.).round() * 4.).max(4.);
        let x = start + index as f32 * TOWER_WIDTH;
        let left = x.max(0.);
        sheet.rect(
            left,
            height - tall,
            x + 11. - left,
            tall,
            shade(0x0A0B12, ground),
        );
        let mut y = height - tall + 4.;
        while y < height - 3. {
            for column in 0..2 {
                let window_x = x + 2. + column as f32 * 4.;
                if window_x >= 0. && scatter(index * 97 + y as usize, column) > 0.52 {
                    sheet.rect(window_x, y, 3., 3., shade(0xFFD98A, glow));
                }
            }
            y += 6.;
        }
    }

    let sky = hour.map(|hour| match hour {
        5..8 => (0x2B2C5C, 0xC98274),
        8..17 => (0x2C567F, 0x6D9FBD),
        17..20 => (0x332F60, 0xBD6A72),
        _ => (0x0C1026, 0x1D2450),
    });
    canvas(
        |_, _, _| {},
        move |bounds, (), window, _| {
            if let Some((top, bottom)) = sky {
                window.paint_quad(fill(
                    bounds,
                    linear_gradient(
                        180.,
                        linear_color_stop(rgb(top), 0.),
                        linear_color_stop(rgb(bottom), 1.),
                    ),
                ));
            }
            sheet.paint(bounds, window);
        },
    )
    .w(px(width))
    .h(px(height))
    .flex_none()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_headline_character_has_an_even_glyph() {
        for character in "0123456789$,.KMB".chars() {
            let rows = glyph(character);
            assert!(rows.len() >= 7, "{character} is missing");
            assert!(rows.iter().all(|row| row.len() == rows[0].len()));
        }
        assert_eq!(digits_width("$1"), 6 + 1 + 4);
        assert_eq!(digits_width(""), 0);
    }

    #[test]
    fn scatter_is_stable_and_spread_out() {
        assert_eq!(scatter(3, 4), scatter(3, 4));
        let lit = (0..1_000).filter(|i| scatter(*i, 1) > 0.5).count();
        assert!((400..600).contains(&lit), "{lit} of 1000");
    }
}
