//! The project city: one isometric tower per project, taller for bigger ones.
use gpui::{Bounds, Path, Pixels, Point, Window, point, px, rgb};

use super::{
    model::{Agents, block_unit, share_blocks},
    pixels::scatter,
    ui::{BG, blend},
};

pub const LOTS: usize = 8;
const FLOORS: usize = 19;
/// Lots from the back to the front, so nearer towers cover farther ones.
const SPOTS: [(f32, f32); LOTS] = [
    (0., 0.),
    (1., 0.),
    (0., 1.),
    (2., 0.),
    (1., 1.),
    (3., 0.),
    (2., 1.),
    (3., 1.),
];

type At = (f32, f32);

/// What a tower is built from.
pub struct Lot {
    pub by_agent: Vec<f64>,
    /// Share of windows with the light on.
    pub lit: f32,
    pub active: bool,
    pub seed: usize,
}

#[derive(Clone, Debug)]
pub struct Tower {
    pub x: f32,
    /// Ground level at the middle of the lot.
    pub ground: f32,
    /// Middle of the roof.
    pub roof: f32,
    /// Agent index per floor, from the ground up.
    floors: Vec<usize>,
    lit: f32,
    /// Someone is working on this project right now.
    pub active: bool,
    seed: usize,
}

#[derive(Clone, Debug)]
pub struct City {
    pub width: f32,
    pub height: f32,
    pub half_width: f32,
    pub half_depth: f32,
    pub lot: f32,
    floor: f32,
    top: f32,
    pub towers: Vec<Tower>,
}

impl City {
    /// `lots` come biggest first. `headroom` leaves space for signs and the pet.
    pub fn new(lots: Vec<Lot>, width: f32, headroom: f32) -> Self {
        let lot = (width / 6.02).min(112.);
        let half_width = lot * 0.4;
        let half_depth = half_width / 2.;
        let floor = (lot / 10.).round().max(7.);
        let highest = lots
            .iter()
            .map(|lot| lot.by_agent.iter().sum::<f64>())
            .fold(0., f64::max);
        let unit = block_unit(highest, 1, FLOORS);
        let top = FLOORS as f32 * floor + half_depth + headroom;
        let mut city = Self {
            width,
            height: top + 5. * lot / 2. + 16.,
            half_width,
            half_depth,
            lot,
            floor,
            top,
            towers: Vec::new(),
        };
        for (lot, spot) in lots.into_iter().zip(SPOTS) {
            let (x, ground) = city.at(spot.0, spot.1);
            let total: f64 = lot.by_agent.iter().sum();
            let count = ((total / unit).round() as usize).clamp(1, FLOORS);
            let floors: Vec<usize> = share_blocks(&lot.by_agent, count)
                .into_iter()
                .enumerate()
                .flat_map(|(agent, floors)| std::iter::repeat_n(agent, floors))
                .collect();
            city.towers.push(Tower {
                x,
                ground,
                roof: ground - count as f32 * floor + 1.,
                floors,
                lit: lot.lit,
                active: lot.active,
                seed: lot.seed,
            });
        }
        city
    }

    /// Screen position of a point on the ground plan.
    fn at(&self, x: f32, y: f32) -> At {
        (
            self.width / 2. - self.lot + (x - y) * self.lot,
            self.top + (x + y) * self.lot / 2.,
        )
    }

    pub fn paint(
        &self,
        bounds: Bounds<Pixels>,
        agents: &Agents,
        accent: u32,
        selected: usize,
        strength: &[f32],
        window: &mut Window,
    ) {
        let mut brush = Brush {
            origin: bounds.origin,
            window,
        };
        let corners = [(-0.5, -0.5), (3.5, -0.5), (3.5, 1.5), (-0.5, 1.5)];
        let [back, right, front, left] = corners.map(|(x, y)| self.at(x, y));
        let down = |(x, y): At| (x, y + 12.);
        brush.quads(&[[left, front, down(front), down(left)]], 0x17171B);
        brush.quads(&[[front, right, down(right), down(front)]], 0x101013);
        brush.quads(&[[back, right, front, left]], 0x212127);
        let streets = [
            ((-0.5, 0.5), (3.5, 0.5)),
            ((0.5, -0.5), (0.5, 1.5)),
            ((1.5, -0.5), (1.5, 1.5)),
            ((2.5, -0.5), (2.5, 1.5)),
        ]
        .map(|(from, to)| (self.at(from.0, from.1), self.at(to.0, to.1)));
        brush.quads(&streets.map(|(from, to)| strip(from, to, 7.)), 0x2F2F38);
        let dashes: Vec<[At; 4]> = streets
            .into_iter()
            .flat_map(|(from, to)| dashes(from, to))
            .collect();
        brush.quads(&dashes, 0x4A4A56);

        for (index, tower) in self.towers.iter().enumerate() {
            let strength = strength.get(index).copied().unwrap_or(1.);
            if index == selected {
                let (x, y) = (tower.x, tower.ground);
                let (w, d) = (self.half_width * 1.5, self.half_depth * 1.5);
                let ring = [(x, y - d), (x + w, y), (x, y + d), (x - w, y)];
                brush.quads(&[ring], blend(0x212127, accent, 0.5 * strength));
            }
            self.paint_tower(tower, agents, strength, &mut brush);
        }
    }

    fn paint_tower(&self, tower: &Tower, agents: &Agents, strength: f32, brush: &mut Brush<'_>) {
        let (w, d, h) = (self.half_width, self.half_depth, self.floor);
        let tone = |color: u32| blend(BG, color, strength);
        let hue = |agent: usize| agents.list[agent].color;
        let left = |base: f32, t: f32, up: f32| (tower.x - w + w * t, base + d * t - up);
        let right = |base: f32, t: f32, up: f32| (tower.x + w * t, base + d - d * t - up);

        let (mut on, mut off) = (Vec::new(), Vec::new());
        let mut from = 0;
        while from < tower.floors.len() {
            let agent = tower.floors[from];
            let count = tower.floors[from..]
                .iter()
                .take_while(|other| **other == agent)
                .count();
            let (mut lefts, mut rights) = (Vec::new(), Vec::new());
            for index in from..from + count {
                let base = tower.ground - index as f32 * h;
                let wall = |side: &dyn Fn(f32, f32) -> At| {
                    [
                        side(0., 0.),
                        side(1., 0.),
                        side(1., h - 1.),
                        side(0., h - 1.),
                    ]
                };
                lefts.push(wall(&|t, up| left(base, t, up)));
                rights.push(wall(&|t, up| right(base, t, up)));
                for pane in 0..3 {
                    let t = 0.13 + pane as f32 * 0.29;
                    let glass = |side: &dyn Fn(f32, f32) -> At| {
                        [
                            side(t, h * 0.26),
                            side(t + 0.17, h * 0.26),
                            side(t + 0.17, h * 0.68),
                            side(t, h * 0.68),
                        ]
                    };
                    let seed = tower.seed * 31 + index * 5 + pane;
                    for (face, quad) in [
                        (1, glass(&|t, up| left(base, t, up))),
                        (2, glass(&|t, up| right(base, t, up))),
                    ] {
                        if scatter(seed, face) < tower.lit {
                            on.push(quad);
                        } else {
                            off.push((agent, face, quad));
                        }
                    }
                }
            }
            brush.quads(&lefts, tone(blend(0, hue(agent), 0.62)));
            brush.quads(&rights, tone(blend(0, hue(agent), 0.86)));
            for (face, shade) in [(1, 0.62), (2, 0.86)] {
                let dark: Vec<[At; 4]> = off
                    .iter()
                    .filter(|(other, side, _)| *other == agent && *side == face)
                    .map(|(_, _, quad)| *quad)
                    .collect();
                brush.quads(&dark, tone(blend(0, hue(agent), shade * 0.78)));
            }
            off.clear();
            from += count;
        }
        brush.quads(&on, tone(0xFFE3A0));
        let (x, y) = (tower.x, tower.roof);
        let roof = tower.floors.last().map_or(0x9A9AA6, |agent| hue(*agent));
        brush.quads(
            &[[(x, y - d), (x + w, y), (x, y + d), (x - w, y)]],
            tone(blend(roof, 0xFFFFFF, 0.22)),
        );
    }
}

/// A line of `width` drawn as a quad.
fn strip(from: At, to: At, width: f32) -> [At; 4] {
    let (dx, dy) = (to.0 - from.0, to.1 - from.1);
    let length = dx.hypot(dy).max(0.001);
    let (nx, ny) = (-dy / length * width / 2., dx / length * width / 2.);
    [
        (from.0 + nx, from.1 + ny),
        (to.0 + nx, to.1 + ny),
        (to.0 - nx, to.1 - ny),
        (from.0 - nx, from.1 - ny),
    ]
}

fn dashes(from: At, to: At) -> Vec<[At; 4]> {
    let (dx, dy) = (to.0 - from.0, to.1 - from.1);
    let length = dx.hypot(dy).max(0.001);
    let along = |distance: f32| {
        let t = (distance / length).min(1.);
        (from.0 + dx * t, from.1 + dy * t)
    };
    (0..(length / 11.) as usize)
        .map(|index| {
            let start = index as f32 * 11.;
            strip(along(start), along(start + 5.), 1.)
        })
        .collect()
}

struct Brush<'a> {
    origin: Point<Pixels>,
    window: &'a mut Window,
}

impl Brush<'_> {
    /// Fills convex quads that share a color in one go.
    fn quads(&mut self, quads: &[[At; 4]], color: u32) {
        let Some(first) = quads.first() else { return };
        let place = |(x, y): At| self.origin + point(px(x), px(y));
        let solid = (point(0., 1.), point(0., 1.), point(0., 1.));
        let mut path = Path::new(place(first[0]));
        for quad in quads {
            let [a, b, c, d] = quad.map(place);
            path.push_triangle((a, b, c), solid);
            path.push_triangle((a, c, d), solid);
        }
        self.window.paint_path(path, rgb(color));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lots(values: &[f64]) -> Vec<Lot> {
        values
            .iter()
            .enumerate()
            .map(|(seed, value)| Lot {
                by_agent: vec![value * 0.75, value * 0.25],
                lit: 0.4,
                active: false,
                seed,
            })
            .collect()
    }

    #[test]
    fn towers_fit_the_picture_and_rank_by_size() {
        for width in [500., 712., 960.] {
            let city = City::new(lots(&[900., 400., 90., 2.]), width, 60.);
            assert_eq!(city.towers.len(), 4);
            for tower in &city.towers {
                assert!(tower.x - city.half_width >= 0. && tower.x + city.half_width <= width);
                assert!(tower.roof - city.half_depth >= 50.);
                assert!(tower.ground + city.half_depth <= city.height);
                assert!(!tower.floors.is_empty(), "small projects still get a floor");
            }
            let floors: Vec<usize> = city.towers.iter().map(|t| t.floors.len()).collect();
            assert!(floors.is_sorted_by(|a, b| a >= b), "{floors:?}");
            assert!(
                floors[0] >= 14,
                "the biggest project uses the height: {floors:?}"
            );
        }
        assert!(City::new(Vec::new(), 500., 60.).towers.is_empty());
    }

    #[test]
    fn nearer_lots_are_painted_later() {
        let city = City::new(lots(&[8., 7., 6., 5., 4., 3., 2., 1.]), 712., 60.);
        let grounds: Vec<f32> = city.towers.iter().map(|tower| tower.ground).collect();
        assert!(grounds.is_sorted(), "{grounds:?}");
    }
}
