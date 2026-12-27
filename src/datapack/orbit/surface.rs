//! Read only the neighbourhood of spawn. This also sees the last roads, trees,
//! roofs and bridges placed after the elevation grid was built.
use super::Flight;
use crate::saved_chunks::{Saved, SavedRegion};
use crate::world_editor::common::{world_max_y, Section};
use std::path::Path;

#[derive(Clone, Copy)]
struct Top {
    y: i32,
    color: [u8; 3],
    safe: bool,
    margin: u8,
}

pub(super) struct Surface {
    x0: i32,
    z0: i32,
    side: usize,
    cells: Vec<Option<Top>>,
}

impl Surface {
    pub fn read(world: &Path, x: i32, z: i32, scale: f64) -> Result<Self, String> {
        // Bound memory even on a continent-sized export. One region open at a time.
        let radius = (540.0 * scale).clamp(128.0, 640.0) as i32;
        let (x0, z0) = (x - radius, z - radius);
        let side = (radius * 2 + 1) as usize;
        let mut map = Self {
            x0,
            z0,
            side,
            cells: vec![None; side * side],
        };
        let dir = world.join("region");
        for rz in (z0 >> 9)..=((z + radius) >> 9) {
            for rx in (x0 >> 9)..=((x + radius) >> 9) {
                if !dir.join(format!("r.{rx}.{rz}.mca")).is_file() {
                    continue;
                }
                let Some(region) = SavedRegion::open(&dir, rx, rz).map_err(|e| e.to_string())?
                else {
                    continue;
                };
                for cz in (z0 >> 4).max(rz * 32)..=((z + radius) >> 4).min(rz * 32 + 31) {
                    for cx in (x0 >> 4).max(rx * 32)..=((x + radius) >> 4).min(rx * 32 + 31) {
                        if let Saved::Chunk(mut chunk) = region.chunk(cx & 31, cz & 31) {
                            chunk
                                .sections
                                .sort_unstable_by_key(|s| std::cmp::Reverse(s.y));
                            for section in &chunk.sections {
                                map.scan(cx * 16, cz * 16, section);
                            }
                        }
                    }
                }
            }
        }
        map.measure_margins();
        Ok(map)
    }

    fn index(&self, x: i32, z: i32) -> Option<usize> {
        let (u, v) = ((x - self.x0) as usize, (z - self.z0) as usize);
        (u < self.side && v < self.side).then(|| v * self.side + u)
    }
    fn get(&self, x: i32, z: i32) -> Option<Top> {
        self.cells[self.index(x, z)?]
    }

    fn scan(&mut self, x0: i32, z0: i32, section: &Section) {
        let states = &section.block_states;
        let palette: Vec<_> = states
            .palette
            .iter()
            .map(|item| {
                let name = item.name.trim_start_matches("minecraft:");
                if matches!(name, "air" | "cave_air" | "void_air") {
                    return None;
                }
                // Restrict landings to known solid surfaces. Decorations and
                // foliage still contribute to the view and block camera paths.
                let safe = matches!(
                    name,
                    "grass_block"
                        | "snow_block"
                        | "stone"
                        | "dirt"
                        | "coarse_dirt"
                        | "gravel"
                        | "sand"
                        | "red_sand"
                        | "podzol"
                        | "dirt_path"
                        | "andesite"
                        | "polished_andesite"
                        | "diorite"
                        | "polished_diorite"
                        | "granite"
                        | "polished_granite"
                        | "cobblestone"
                        | "mossy_cobblestone"
                        | "smooth_stone"
                        | "terracotta"
                        | "sandstone"
                        | "red_sandstone"
                        | "calcite"
                        | "tuff"
                        | "clay"
                        | "moss_block"
                        | "deepslate"
                        | "cobbled_deepslate"
                        | "bricks"
                        | "quartz_block"
                        | "mud"
                        | "packed_mud"
                        | "mycelium"
                        | "muddy_mangrove_roots"
                        | "packed_ice"
                ) || [
                    "_concrete",
                    "_concrete_powder",
                    "_terracotta",
                    "_bricks",
                    "_planks",
                    "_wool",
                    "_tiles",
                    "_sandstone",
                ]
                .iter()
                .any(|suffix| name.ends_with(suffix));
                let color = match name {
                    "water" => [25, 69, 87],
                    _ => crate::map_renderer::surface_color(name).map_or([91, 113, 63], |c| c.0),
                };
                Some(Top {
                    y: 0,
                    color,
                    safe,
                    margin: u8::MAX,
                })
            })
            .collect();
        let bits = palette
            .len()
            .saturating_sub(1)
            .checked_ilog2()
            .map_or(4, |b| (b + 1).max(4)) as usize;
        let per = 64 / bits;
        for i in 0..256 {
            let Some(cell) = self.index(x0 + (i % 16) as i32, z0 + (i / 16) as i32) else {
                continue;
            };
            if self.cells[cell].is_some() {
                continue;
            }
            for y in (0..16).rev() {
                let n = y * 256 + i;
                let id = states
                    .data
                    .as_ref()
                    .and_then(|d| d.get(n / per))
                    .map_or(0, |word| {
                        ((*word as u64 >> ((n % per) * bits)) & ((1 << bits) - 1)) as usize
                    });
                if let Some(Some(top)) = palette.get(id) {
                    self.cells[cell] = Some(Top {
                        y: i32::from(section.y) * 16 + y as i32,
                        ..*top
                    });
                    break;
                }
            }
        }
    }

    // Two sweeps give each pixel its distance to the nearest missing column.
    // A continuous fade hides even the corners and holes in a polygon export.
    fn measure_margins(&mut self) {
        let w = self.side;
        let count = self.cells.len();
        for reverse in [false, true] {
            let index = |i: usize| if reverse { count - 1 - i } else { i };
            for i in 0..count {
                let margin = if i < w || i.is_multiple_of(w) {
                    1
                } else {
                    let at = |j: usize| self.cells[index(j)].map_or(0, |cell| cell.margin);
                    at(i - 1).min(at(i - w)).saturating_add(1)
                };
                if let Some(top) = &mut self.cells[index(i)] {
                    top.margin = top.margin.min(margin);
                }
            }
        }
    }

    /// Feather the generated surface into the photo near missing chunks and map edges.
    pub fn sample(&self, x: i32, z: i32) -> Option<([u8; 3], f64)> {
        let here = self.get(x, z)?;
        let mut shadow = 0.0_f64;
        let fade = (self.side as f64 * 0.2).min(180.);
        let weight = super::camera::ease(f64::from(here.margin.saturating_sub(1)) / fade);
        for d in [1, 3, 7, 14, 24, 38] {
            if let Some(t) = self.get(x - d, z - d) {
                shadow = shadow.max(((t.y - here.y) as f64 - 0.75 * d as f64) / 3.);
            }
        }
        let shade = 1.0 - 0.33 * shadow.min(1.);
        Some((here.color.map(|c| (c as f64 * shade) as u8), weight))
    }

    pub fn flight(
        &self,
        sx: i32,
        sz: i32,
        scale: f64,
        marked: bool,
        ground: impl Fn(i32, i32) -> Option<i32>,
    ) -> Result<Flight, String> {
        // Prefer a broad, level patch of street to a roof or a solitary trunk.
        // A safe marker always wins. Only move an unsafe one within its immediate area.
        let radius = if marked { 16 } else { 64 };
        let candidate = |x: i32, z: i32| {
            let top = self.get(x, z)?;
            if !top.safe || top.y + 18 >= world_max_y() {
                return None;
            }
            let relief = (top.y - ground(x, z)?).abs();
            let open = [
                (-1, 0),
                (1, 0),
                (0, 1),
                (0, -1),
                (-2, 0),
                (2, 0),
                (0, 2),
                (0, -2),
            ]
            .into_iter()
            .filter(|(u, v)| {
                self.get(x + u, z + v)
                    .is_some_and(|t| t.safe && (t.y - top.y).abs() <= 1)
            })
            .count();
            let distance = (x - sx).abs() + (z - sz).abs();
            let cost = if marked {
                distance * 10 - open as i32
            } else {
                distance + relief.min(10) * 9 - 5 * open as i32
            };
            Some((cost, x, z, top.y + 1))
        };
        let mut candidates: Vec<_> = (sx - radius..=sx + radius)
            .flat_map(|x| (sz - radius..=sz + radius).map(move |z| (x, z)))
            .filter_map(|(x, z)| candidate(x, z))
            .collect();
        candidates.sort_unstable();
        // Compare a few distinct views at street level. Never move a safe pin to
        // get a better composition, even if it faces straight into a courtyard.
        let mut tried: Vec<(i32, i32)> = Vec::new();
        let mut best = None;
        let mut score = f64::NEG_INFINITY;
        for (cost, x, z, feet) in candidates {
            if tried.iter().any(|(u, v)| (u - x).abs() + (v - z).abs() < 6) {
                continue;
            }
            tried.push((x, z));
            if let Some((view, shot)) = self.approach(x, z, feet, scale) {
                let quality = view - cost as f64 / 8.;
                if quality > score {
                    best = Some(shot);
                    score = quality;
                }
            }
            if marked || tried.len() == 16 {
                break;
            }
        }
        best.ok_or_else(|| "No safe landing close to spawn".into())
    }

    fn approach(&self, x: i32, z: i32, feet: i32, scale: f64) -> Option<(f64, Flight)> {
        let altitude = (95. * scale)
            .clamp(36., 135.)
            .min(f64::from(world_max_y() - feet - 2));
        let mut best = None;
        let mut score = f64::NEG_INFINITY;
        for step in -12..12 {
            // Entity rotations travel over the network as fractions of a turn.
            let yaw = (step as f64 * 15. / super::ANGLE).round() * super::ANGLE;
            let (s, c) = yaw.to_radians().sin_cos();
            let mut view = 0.;
            let mut pitch = 0.;
            // Sample the centre and the sides of the final field of view.
            // A single missed row of railings can otherwise fill the frame.
            for angle in [-30., -15., 0., 15., 30.] {
                let (u, v) = (yaw + angle).to_radians().sin_cos();
                let blocked = (1..=13).find(|&n| {
                    let px = x - (u * n as f64).round() as i32;
                    let pz = z + (v * n as f64).round() as i32;
                    self.get(px, pz).is_none_or(|t| t.y > feet)
                });
                if let Some(n) = blocked {
                    let weight = if angle == 0. { 2. } else { 1. };
                    view -= weight * (14 - n) as f64;
                }
            }
            for n in [16, 24, 35, 50, 75, 105, 145] {
                let dx = (-s * n as f64).round() as i32;
                let dz = (c * n as f64).round() as i32;
                let Some(t) = self.get(x + dx, z + dz) else {
                    view -= 3.;
                    continue;
                };
                let rise = (t.y - feet) as f64 / n as f64;
                view += rise.clamp(-0.5, 1.5);
                pitch = f64::max(pitch, rise.atan().to_degrees() * 0.46);
            }
            for back in [45, 28, 12, 0] {
                let cx = x + (back as f64 * s).round() as i32;
                let cz = z - (back as f64 * c).round() as i32;
                let shot = Flight {
                    start: [cx as f64 + 0.5, feet as f64 + altitude, cz as f64 + 0.5],
                    end: [x as f64 + 0.5, feet as f64, z as f64 + 0.5],
                    yaw,
                    pitch: -(pitch.clamp(6., 29.) / super::ANGLE).round() * super::ANGLE,
                    scale,
                };
                if (0..=248).all(|t| {
                    let ([px, py, pz], _) = shot.camera(t as f64 / 248.);
                    self.get(px.floor() as i32, pz.floor() as i32)
                        .is_some_and(|top| top.y as f64 + 1.6 < py)
                }) {
                    let quality = view + back as f64 / 12.;
                    if quality > score {
                        score = quality;
                        best = Some(shot);
                    }
                    break;
                }
            }
        }
        best.map(|shot| (score, shot))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_map_blends_into_the_photo_on_both_sides_of_a_hole() {
        let top = Top {
            y: 0,
            color: [0; 3],
            safe: true,
            margin: u8::MAX,
        };
        let mut map = Surface {
            x0: 0,
            z0: 0,
            side: 21,
            cells: vec![Some(top); 441],
        };
        map.cells[10 * 21 + 10] = None;
        map.measure_margins();
        assert!(map.sample(10, 10).is_none());
        for x in [0, 9, 11, 20] {
            assert_eq!(map.sample(x, 10).unwrap().1, 0.);
        }
        let weight = map.sample(7, 10).unwrap().1;
        assert!(weight > 0. && weight < 1.);
        assert_eq!(map.sample(13, 10).unwrap().1, weight);
    }
    #[test]
    fn keeps_a_good_marker_and_avoids_hazards_and_missing_columns() {
        let mut map = Surface {
            x0: -10,
            z0: -10,
            side: 21,
            cells: vec![None; 441],
        };
        assert!(map.flight(0, 0, 1., true, |_, _| Some(0)).is_err());
        let index = map.index(0, 0).unwrap();
        let top = Top {
            y: 0,
            color: [0; 3],
            safe: true,
            margin: u8::MAX,
        };
        map.cells[index] = Some(top);
        assert_eq!(
            map.flight(0, 0, 1., true, |_, _| Some(0)).unwrap().end,
            [0.5, 1., 0.5]
        );
        map.cells[index] = Some(Top { safe: false, ..top });
        map.cells[index - 2] = Some(top);
        assert_eq!(
            map.flight(0, 0, 1., true, |_, _| Some(0)).unwrap().end,
            [-1.5, 1., 0.5]
        );
        assert!(map.flight(0, 0, 1., true, |_, _| None).is_err());
    }
}
