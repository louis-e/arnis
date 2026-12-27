//! Item display meshes for the moving lifts. Model dimensions below are in blocks,
//! with the station platform at y = 0 and the front window towards positive z.

use super::{motion::ORIGIN, tag, Carrier, Line};
use crate::datapack::rides::Seat;
use serde_json::{json, Value};

/// Keep even a tram's overhead trolley inside Java's -16..32 element bounds.
pub(super) const SCALE: f64 = 6.0;
const FLOOR: f64 = ORIGIN - 1.0;

pub(super) struct Model {
    pub id: String,
    pub seat: Seat,
}

/// Item displays turn the model half a revolution around Y before the pose is applied.
fn coords([x, y, z]: [f64; 3]) -> [f64; 3] {
    [-x, y - FLOOR, -z].map(|v| ((8.0 + v * 16.0 / SCALE) * 1000.0).round() / 1000.0)
}

#[derive(Default)]
struct Mesh(Vec<Value>);

impl Mesh {
    fn block(&mut self, paint: &str, a: [f64; 3], b: [f64; 3]) {
        let (a, b) = (coords(a), coords(b));
        let from = [0, 1, 2].map(|i| a[i].min(b[i]));
        let to = [0, 1, 2].map(|i| a[i].max(b[i]));
        let face = json!({ "texture": format!("#{paint}"), "uv": [0, 0, 16, 16] });
        self.0.push(json!({
            "from": from, "to": to,
            "faces": {
                "down": face, "up": face, "north": face,
                "south": face, "east": face, "west": face,
            }
        }));
    }

    fn tilt(&mut self, pivot: [f64; 3], angle: f64) {
        self.0.last_mut().unwrap()["rotation"] =
            json!({ "axis": "x", "angle": angle, "origin": coords(pivot) });
    }

    /// Two captive rollers per side, a black grip block and the painted hanger head.
    fn grip(&mut self, h: f64) {
        self.block("dark", [-0.17, h - 0.26, -0.5], [0.17, h - 0.08, 0.5]);
        for side in [-1.0, 1.0] {
            for z in [-0.3, 0.3] {
                self.block(
                    "steel",
                    [side * 0.07, h - 0.14, z - 0.12],
                    [side * 0.19, h + 0.1, z + 0.12],
                );
                self.block(
                    "dark",
                    [side * 0.19, h - 0.08, z - 0.06],
                    [side * 0.21, h + 0.04, z + 0.06],
                );
            }
        }
        self.block("paint", [-0.16, h - 0.4, -0.2], [0.16, h - 0.26, 0.2]);
    }

    fn cabin(&mut self, w: f64, l: f64, tram: bool, h: f64) {
        // A stepped underframe with rubber rub rails, a plank floor and a contrasting belt.
        self.block("dark", [0.2 - w, 0.12, 0.2 - l], [w - 0.2, 0.26, l - 0.2]);
        self.block(
            "paint",
            [0.08 - w, 0.26, 0.08 - l],
            [w - 0.08, 0.41, l - 0.08],
        );
        self.block(
            "floor",
            [0.09 - w, 0.41, 0.09 - l],
            [w - 0.09, 0.45, l - 0.09],
        );
        for s in [-1.0, 1.0] {
            let (x, z) = (s * w, s * l);
            for (mat, lo, hi, lip) in [
                ("dark", 0.39, 0.47, 0.03),
                ("paint", 0.47, 0.91, 0.0),
                ("white", 0.91, 1.02, 0.01),
                ("seal", 1.02, 1.1, 0.0),
                ("glass", 1.1, 1.42, -0.03),
                ("glass", 2.27, 2.49, -0.03),
                ("seal", 2.49, 2.58, 0.0),
            ] {
                self.block(mat, [x - s * 0.1, lo, -l + 0.1], [x + s * lip, hi, l - 0.1]);
                self.block(mat, [-w + 0.1, lo, z - s * 0.1], [w - 0.1, hi, z + s * lip]);
            }
            // End benches leave the middle open for the passenger. Keep the centre
            // of each panoramic window clear, also on the fast graphics setting.
            self.block(
                "seat",
                [0.14 - w, 0.61, z - s * 0.6],
                [w - 0.14, 0.81, z - s * 0.12],
            );
            self.block(
                "seat",
                [0.14 - w, 0.81, z - s * 0.23],
                [w - 0.14, 1.29, z - s * 0.12],
            );
            for k in [-1.0, 1.0] {
                let edge = l * k;
                self.block(
                    "paint",
                    [x - s * 0.13, 0.42, edge - k * 0.13],
                    [x, 2.58, edge],
                );
                self.block(
                    "lamp",
                    [x - s * 0.43, 0.57, edge],
                    [x - s * 0.18, 0.73, edge + k * 0.04],
                );
                if tram {
                    self.block(
                        "seal",
                        [x - s * 0.08, 1.1, edge * 0.63 - 0.046],
                        [x, 2.49, edge * 0.63 + 0.046],
                    );
                    self.block(
                        "seal",
                        [x * 0.48 - 0.05, 1.1, edge - k * 0.08],
                        [x * 0.48 + 0.05, 2.49, edge],
                    );
                }
                // Stainless door jambs, pull handles and a low threshold.
                self.block(
                    "steel",
                    [x, 0.42, k * 0.57],
                    [x + s * 0.046, 2.58, k * 0.64],
                );
                self.block("dark", [x, 0.63, k * 0.08], [x + s * 0.06, 0.86, k * 0.15]);
            }
            self.block("dark", [x, 0.31, -0.65], [x + s * 0.14, 0.4, 0.65]);
        }
        // Overhanging roof with two ventilators and a lamp in the ceiling.
        self.block(
            "paint",
            [-w - 0.06, 2.58, -l - 0.06],
            [w + 0.06, 2.72, l + 0.06],
        );
        self.block(
            "white",
            [0.02 - w, 2.72, 0.02 - l],
            [w - 0.02, 2.82, l - 0.02],
        );
        self.block("lamp", [-0.16, 2.53, -0.48], [0.16, 2.58, 0.48]);
        for s in [-1.0, 1.0] {
            self.block(
                "metal",
                [w * s * 0.49, 2.82, -0.46],
                [w * s * 0.71, 2.92, 0.46],
            );
        }
        // A triangulated hanger. A 22.5° rake works all the way back to 1.21.4.
        let pivot = h - 0.38;
        let run = (pivot - 2.88) * 22.5_f64.to_radians().tan();
        self.block("dark", [-0.23, 2.82, -run - 0.08], [0.23, 2.97, run + 0.08]);
        self.block("metal", [-0.09, 2.97, -0.09], [0.09, pivot, 0.09]);
        let len = (pivot - 2.88).hypot(run);
        for s in [-1.0, 1.0] {
            self.block(
                "steel",
                [-0.065, pivot - len, -0.065],
                [0.065, pivot, 0.065],
            );
            self.tilt([0.0, pivot, 0.0], 22.5 * s);
        }
    }

    fn chair(&mut self, count: i32, w: f64, bubble: bool, h: f64) {
        let pitch = 2.0 * w / f64::from(count);
        // Upholstered individual seat pans, dark frame and padded backs.
        self.block("metal", [-w, 0.58, -0.48], [w, 0.68, 0.32]);
        self.block("paint", [-w, 0.7, -0.59], [w, 1.6, -0.48]);
        for n in 0..count {
            let x = (f64::from(n) + 0.5) * pitch - w;
            let r = pitch * 0.47;
            self.block("seat", [x - r, 0.68, -0.42], [x + r, 0.81, 0.36]);
            self.block("seal", [x - r, 0.81, -0.47], [x + r, 1.53, -0.31]);
            self.block("paint", [x - r, 1.53, -0.47], [x + r, 1.62, -0.31]);
        }
        self.block("metal", [-w - 0.09, 1.12, 0.5], [w + 0.09, 1.22, 0.59]);
        self.block("dark", [-w, 0.11, 0.52], [w, 0.18, 0.73]);
        self.block("metal", [-0.06, 2.52, -0.06], [0.06, h - 0.36, 0.06]);
        self.block("steel", [-w, 2.5, -0.07], [w, 2.62, 0.07]);
        for s in [-1.0, 1.0] {
            let x = w * s;
            self.block("steel", [x - 0.055, 0.62, -0.06], [x + 0.055, 2.62, 0.06]);
            self.block("metal", [x - 0.045, 1.13, -0.35], [x + 0.045, 1.21, 0.5]);
            self.block(
                "metal",
                [x * 0.75 - 0.04, 0.18, 0.51],
                [x * 0.75 + 0.04, 1.12, 0.58],
            );
        }
        if bubble {
            self.block("paint", [-w - 0.1, 2.38, -0.65], [w + 0.1, 2.49, 0.59]);
            self.block("glass", [-w, 1.6, -0.67], [w, 2.38, -0.61]);
            self.block("glass", [-w, 2.06, 0.55], [w, 2.38, 0.63]);
            self.tilt([0.0, 2.38, 0.59], 22.5);
            for s in [-1.0, 1.0] {
                self.block("glass", [s * w, 1.6, -0.62], [s * (w + 0.07), 2.38, 0.55]);
            }
        }
    }

    fn tow(&mut self, carrier: Carrier, h: f64) {
        // Set the stem ahead of the rider and bring the saddle back under them.
        self.block("metal", [-0.07, h - 0.58, -0.1], [0.07, h - 0.4, 0.56]);
        self.block("steel", [-0.07, h - 0.58, 0.46], [0.37, h - 0.48, 0.56]);
        self.block("steel", [0.27, 0.8, 0.46], [0.37, h - 0.48, 0.56]);
        self.block("paint", [0.235, 0.76, 0.43], [0.405, 1.42, 0.59]);
        self.block("metal", [0.26, 0.74, -0.05], [0.38, 0.84, 0.46]);
        self.block("metal", [0.0, 0.74, -0.05], [0.26, 0.84, 0.05]);
        match carrier {
            Carrier::Bar { .. } => self.block("seat", [-0.8, 0.72, -0.085], [0.8, 0.88, 0.085]),
            Carrier::JBar => self.block("seat", [-0.52, 0.72, -0.1], [0.12, 0.88, 0.1]),
            _ => self.block("paint", [-0.29, 0.74, -0.29], [0.29, 0.84, 0.29]),
        }
    }
}

pub(super) fn model(line: &Line, carrier: Carrier, assets: &mut Vec<(String, Vec<u8>)>) -> Model {
    let h = line.spec.station_rope - 1.0;
    let mut mesh = Mesh::default();
    mesh.grip(h);
    let (style, width, offset) = match carrier {
        Carrier::Cabin { half_w, half_l } | Carrier::Tram { half_w, half_l } => {
            let tram = matches!(carrier, Carrier::Tram { .. });
            let w = if tram {
                2.0 + 0.3 * f64::from(half_w - 2)
            } else {
                1.18 + 0.35 * f64::from(half_w - 1)
            };
            let l = if tram {
                2.1 + 0.66 * f64::from(half_l - 2)
            } else {
                1.15 + 0.48 * f64::from(half_l - 1)
            };
            mesh.cabin(w, l, tram, h);
            (format!("cabin_{half_w}_{half_l}"), 2.0 * w, 1.0)
        }
        Carrier::Chair { half, bubble } => {
            let count = tag(&line.way.tags, "aerialway:occupancy")
                .and_then(|v| v.trim().parse::<i32>().ok())
                .filter(|n| (1..=8).contains(n))
                .unwrap_or(if half == 2 { 6 } else { 4 });
            let w = (0.33 * f64::from(count)).clamp(0.47, 2.0);
            mesh.chair(count, w, bubble, h);
            (
                format!("chair_{count}_{bubble}"),
                (2.0 * w + 0.12).max(1.3),
                0.82,
            )
        }
        Carrier::Bar { .. } | Carrier::JBar | Carrier::Platter => {
            mesh.tow(carrier, h);
            let style = match carrier {
                Carrier::Bar { .. } => "t_bar",
                Carrier::JBar => "j_bar",
                _ => "platter",
            };
            (style.to_owned(), 1.4, 0.84)
        }
        Carrier::Bucket => unreachable!("goods lifts do not carry passengers"),
    };
    let paint = line.colour.name();
    let name = format!("lift_{style}_{}_{paint}", (10.0 * h) as u32);
    let model = json!({
        "textures": {
            "particle": "minecraft:block/iron_block",
            "paint": format!("minecraft:block/{paint}"),
            "steel": "minecraft:block/iron_block",
            "metal": "minecraft:block/gray_concrete",
            "seal": "minecraft:block/black_concrete",
            "dark": "minecraft:block/polished_blackstone",
            "glass": "minecraft:block/light_blue_stained_glass",
            "seat": "minecraft:block/gray_wool",
            "white": "minecraft:block/white_concrete",
            "floor": "minecraft:block/oak_planks",
            "lamp": "minecraft:block/sea_lantern"
        },
        "elements": mesh.0
    });
    let item =
        json!({ "model": { "type": "minecraft:model", "model": format!("arnis:item/{name}") } });
    assets.push((
        format!("assets/arnis/models/item/{name}.json"),
        model.to_string().into_bytes(),
    ));
    assets.push((
        format!("assets/arnis/items/{name}.json"),
        item.to_string().into_bytes(),
    ));
    Model {
        id: format!("arnis:{name}"),
        seat: Seat {
            width,
            height: 1.6,
            offset: offset - FLOOR,
        },
    }
}
