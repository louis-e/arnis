//! Ride parts in blocks relative to their anchor. Use only vanilla textures and the
//! five element angles supported on 1.21.4, even for the curved rims and ship hull.

use crate::block_definitions::*;
use crate::datapack::rides::Ride;
use serde_json::json;
use std::f64::consts::PI;
use std::hash::Hasher;

type Point = [f64; 3];

#[derive(Default)]
pub(super) struct Model {
    elements: Vec<(Block, Point, Point, i32, bool)>,
}

impl Model {
    fn block(&mut self, material: Block, centre: Point, size: Point) {
        self.tilt(material, centre, size, 0);
    }

    /// Positive angles raise the right end. Each notch is 22.5 degrees. A quarter
    /// turn just swaps two dimensions, keeping every element within +/-45 degrees.
    fn tilt(&mut self, material: Block, centre: Point, size: Point, notch: i32) {
        self.oriented(material, centre, size, notch, false);
    }

    fn oriented(
        &mut self,
        material: Block,
        centre: Point,
        mut size: Point,
        notch: i32,
        horizontal: bool,
    ) {
        let turn = (notch + 2).rem_euclid(4) - 2;
        if (notch - turn).rem_euclid(8) == 4 {
            size.swap(0, if horizontal { 2 } else { 1 });
        }
        self.elements
            .push((material, centre, size, turn, horizontal));
    }

    /// Pack even a 150-block wheel inside Java's [-16, 32] model coordinate range.
    /// The display scales it back up. Mirror X and Z here to cancel the item's own
    /// half turn, leaving the pose and its pivot in world axes.
    pub(super) fn item(self, ride: &mut Ride, kind: &str) -> (String, f64) {
        let mut extent: f64 = 1.0;
        for (_, centre, size, _, _) in &self.elements {
            for i in 0..3 {
                extent = extent.max(centre[i].abs() + size[i] / 2.0);
            }
        }
        let scale = (extent / 1.49).ceil();
        let px = |x: f64| ((8.0 + x * 16.0 / scale) * 10000.0).round() * 0.0001;
        let mut textures = json!({"particle": "minecraft:block/iron_block"});
        let mut elements = Vec::new();
        for (mat, [x, y, z], size, turn, horizontal) in self.elements {
            let name = mat.name();
            textures[name] = json!(format!("minecraft:block/{name}"));
            let c = [-x, y, -z];
            let end = |d: f64| [0, 1, 2].map(|i| px(c[i] + d * size[i]));
            let face = json!({"texture": format!("#{name}"), "uv":[0,0,16,16]});
            let mut elem = json!({
                "from":end(-0.5), "to":end(0.5),
                "faces":{"up":face,"down":face,"north":face,"south":face,"west":face,"east":face}
            });
            if turn != 0 {
                elem["rotation"] = json!({"axis":if horizontal {"y"} else {"z"},"angle":f64::from(turn)*-22.5,"origin":c.map(px)});
            }
            if matches!(mat, SEA_LANTERN | GLOWSTONE) {
                elem["shade"] = json!(false);
                elem["light_emission"] = json!(15);
            }
            elements.push(elem);
        }
        let model = json!({"textures":textures, "elements":elements});
        let bytes = serde_json::to_vec(&model).expect("ride geometry is JSON");
        // Identical parts at other parks reuse the same pair of files.
        let mut hash = fnv::FnvHasher::default();
        hash.write(&bytes);
        let id = format!("park_{kind}_{:016x}", hash.finish());
        let path = format!("assets/arnis/models/item/{id}.json");
        if !ride.assets.iter().any(|(file, _)| file == &path) {
            ride.assets.push((path, bytes));
            let item =
                json!({"model":{"type":"minecraft:model","model":format!("arnis:item/{id}")}});
            ride.assets.push((
                format!("assets/arnis/items/{id}.json"),
                item.to_string().into_bytes(),
            ));
        }
        (format!("arnis:{id}"), scale)
    }
}

/// Two interleaved sets of sixteen tangent chords make a 32-sided rim. They
/// rotate as one, the second offset by half a chord. That half-angle is available
/// on a display, though not on an element in the oldest supported resource packs.
pub(super) fn wheel(r: f64, gap: f64, hooks: usize, out: f64, paint: Block, second: bool) -> Model {
    let mut m = Model::default();
    let chord = 2.0 * r * (PI / 32.0).tan();
    let truss = (r * 0.085).clamp(0.5, 1.65);
    let rod = (r / 95.0).clamp(0.12, 0.36);
    for i in 0..16 {
        let angle = f64::from(i) * PI / 8.0;
        let at = |d: f64, z| [angle.cos() * d, angle.sin() * d, z];
        let hook = (2 * i as usize + usize::from(second)).is_multiple_of(32 / hooks);
        for side in [-gap, gap] {
            m.tilt(paint, at(r, side), [rod * 2.7, chord + 0.07, rod * 2.7], i);
            m.tilt(
                IRON_BLOCK,
                at(r - truss, side),
                [rod * 1.6, chord + 0.02, rod * 1.6],
                i,
            );
            m.tilt(
                paint,
                at(r - truss * 0.5, side),
                [truss, rod * 1.6, rod * 1.6],
                i,
            );
            m.block(
                if second { GLOWSTONE } else { SEA_LANTERN },
                at(r, side + side.signum() * rod * 1.45),
                [rod * 2.4; 3],
            );
            if !second {
                m.tilt(WHITE_CONCRETE, at(r * 0.5, side), [r, rod, rod], i);
                // Inner compression ring and wide spoke roots.
                let inner = r * 0.26;
                m.tilt(
                    paint,
                    at(inner, side),
                    [rod * 1.6, inner * 0.41, rod * 1.6],
                    i,
                );
                m.tilt(
                    IRON_BLOCK,
                    at(inner * 0.5, side),
                    [inner, rod * 3.0, rod * 2.0],
                    i,
                );
            }
            if hook && out > 0.0 {
                m.tilt(paint, at(r + out * 0.5, side), [out, 0.28, 0.3], i);
            }
        }
        if hook && out == 0.0 {
            m.tilt(
                GRAY_CONCRETE,
                at(r + out, 0.0),
                [0.2, 0.2, 2.0 * gap + 0.3],
                i,
            );
        }
    }
    m
}

/// An open observation band between the low sill and the eaves keeps the view
/// clear in first person. The anchor is at the seat, below the overhead axle.
pub(super) fn gondola(colour: Block, gap: f64, hanger: f64, capsule: bool) -> Model {
    let mut m = Model::default();
    let x = if capsule { 1.7 } else { 1.13 };
    let z = gap - 0.56;
    m.block(IRON_BLOCK, [0.0, -0.6, 0.0], [2.0 * x, 0.18, 2.0 * z]);
    m.block(
        colour,
        [0.0, -0.39, 0.0],
        [2.0 * x + 0.12, 0.25, 2.0 * z + 0.1],
    );
    m.block(RED_WOOL, [0.0, -0.12, 0.0], [1.35, 0.24, 0.84]);
    m.block(
        colour,
        [0.0, 1.92, 0.0],
        [2.0 * x + 0.14, 0.2, 2.0 * z + 0.14],
    );
    m.block(WHITE_CONCRETE, [0.0, 2.11, 0.0], [1.65 * x, 0.18, 1.6 * z]);
    for s in [-1.0, 1.0] {
        let edge = s * z;
        for t in [-1.0, 1.0] {
            m.block(colour, [s * x, 0.8, t * z], [0.12, 2.12, 0.12]);
            m.block(SEA_LANTERN, [s * x, 1.74, t * z], [0.22; 3]);
        }
        m.block(GOLD_BLOCK, [s * x, 0.22, 0.0], [0.1, 0.11, 2.0 * z]);
        for t in [-1.0, 1.0] {
            m.block(
                GOLD_BLOCK,
                [x * t * 0.72, 0.22, edge],
                [x * 0.56, 0.11, 0.1],
            );
            m.block(colour, [x * t * 0.45, -0.03, edge], [0.09, 0.55, 0.09]);
        }
        if capsule {
            m.block(WHITE_CONCRETE, [0.0, 0.78, edge], [0.14, 2.12, 0.15]);
            m.block(
                IRON_BLOCK,
                [0.0, hanger, edge + s * 0.28],
                [0.42, 0.42, 0.72],
            );
        } else {
            m.block(
                IRON_BLOCK,
                [0.0, (hanger + 2.05) / 2.0, edge * 0.72],
                [0.15, hanger - 1.96, 0.15],
            );
            m.block(GOLD_BLOCK, [0.0, hanger, edge * 0.72], [0.36; 3]);
        }
    }
    m
}

/// A prancing horse facing +Z with a brass pole, blanket, saddle and bridle.
pub(super) fn horse(coat: Block, trim: Block) -> Model {
    let mut m = Model::default();
    m.block(coat, [0.0, -0.44, 0.0], [0.66, 0.6, 1.42]);
    m.block(trim, [0.0, -0.27, 0.0], [0.76, 0.28, 0.85]);
    m.block(DARK_OAK_PLANKS, [0.0, -0.07, 0.0], [0.78, 0.14, 0.65]);
    m.block(coat, [0.0, 0.06, 0.64], [0.43, 0.89, 0.45]);
    m.block(coat, [0.0, 0.5, 0.84], [0.49, 0.42, 0.67]);
    m.block(coat, [0.0, 0.37, 1.17], [0.4, 0.32, 0.32]);
    m.block(DARK_OAK_PLANKS, [0.0, 0.15, 0.4], [0.24, 0.83, 0.14]);
    m.block(trim, [0.0, 0.45, 1.07], [0.45, 0.48, 0.1]);
    for side in [-1.0, 1.0] {
        m.block(coat, [side * 0.15, 0.76, 0.67], [0.12, 0.2, 0.13]);
        m.block(
            BLACK_CONCRETE,
            [side * 0.25, 0.53, 0.87],
            [0.045, 0.1, 0.11],
        );
        m.block(GOLD_BLOCK, [side * 0.38, -0.3, 0.0], [0.08, 0.17, 0.19]);
        for end in [-1.0, 1.0] {
            let h = if end == side { -0.78 } else { -0.91 };
            m.block(coat, [side * 0.21, h, 0.54 * end], [0.2, 0.52, 0.24]);
            m.block(
                BLACK_CONCRETE,
                [side * 0.21, h - 0.28, 0.59 * end],
                [0.21, 0.15, 0.3],
            );
        }
    }
    m.block(DARK_OAK_PLANKS, [0.0, -0.57, -0.84], [0.2, 0.8, 0.29]);
    m.block(GOLD_BLOCK, [0.0, 1.03, -0.6], [0.09, 5.84, 0.09]);
    m
}

fn chair(m: &mut Model, centre: f64, colour: Block) {
    m.block(BLACK_CONCRETE, [centre, -0.1, 0.0], [0.86, 0.2, 0.86]);
    m.block(colour, [centre, 0.42, -0.4], [0.92, 1.23, 0.22]);
    m.block(BLACK_WOOL, [centre, 0.92, -0.25], [0.43, 0.33, 0.14]);
    for s in [-1.0, 1.0] {
        m.block(colour, [centre + s * 0.45, 0.03, 0.0], [0.12, 0.48, 0.88]);
        m.block(
            GOLD_BLOCK,
            [centre + s * 0.45, 0.29, 0.0],
            [0.13, 0.07, 0.84],
        );
    }
    m.block(IRON_BLOCK, [centre, 0.33, 0.39], [0.95, 0.07, 0.09]);
}

pub(super) fn swings(length: f64, colour: Block) -> Model {
    let mut m = Model::default();
    chair(&mut m, 0.0, colour);
    for side in [-0.46, 0.46] {
        m.block(
            IRON_BLOCK,
            [side, length / 2.0, 0.0],
            [0.055, length, 0.055],
        );
        m.block(GOLD_BLOCK, [side, length, 0.0], [0.19; 3]);
    }
    m
}

pub(super) fn tower(colour: Block, half: i32) -> Model {
    let mut m = Model::default();
    for x in -half..=half {
        chair(&mut m, f64::from(x) * 1.13, colour);
    }
    let width = f64::from(2 * half + 1) * 1.13;
    for y in [-0.32, 1.38] {
        m.block(IRON_BLOCK, [0.0, y, -0.41], [width + 0.2, 0.21, 0.78]);
        m.block(colour, [0.0, y, 0.01], [width + 0.24, 0.27, 0.18]);
        for s in [-1.0, 1.0] {
            m.block(SEA_LANTERN, [s * width * 0.49, y, 0.1], [0.18; 3]);
            if y > 0.0 {
                continue;
            }
            m.block(
                GRAY_CONCRETE,
                [s * width * 0.5, 0.47, -0.55],
                [0.14, 1.8, 0.14],
            );
        }
    }
    m
}

pub(super) fn flyer_hub(colour: Block, accent: Block) -> Model {
    let mut m = Model::default();
    for i in 0..16 {
        let a = f64::from(i) * PI / 8.0;
        let pos = |r: f64, h| [r * a.cos(), h, r * a.sin()];
        let paint = if i % 2 == 0 { colour } else { accent };
        // A central rail with a lamp above every joint. The radial trusses
        // stop short of the square mast through which the crown travels.
        m.oriented(paint, pos(5.7, 0.0), [0.95, 0.67, 2.32], i, true);
        m.oriented(GOLD_BLOCK, pos(5.7, 0.38), [1.04, 0.09, 2.34], i, true);
        m.oriented(IRON_BLOCK, pos(2.95, 0.26), [0.56, 0.71, 1.22], i, true);
        m.oriented(WHITE_CONCRETE, pos(4.21, 0.17), [2.62, 0.26, 0.27], i, true);
        m.block(SEA_LANTERN, pos(6.21, 0.0), [0.24; 3]);
    }
    m
}

pub(super) fn teacup(colour: Block) -> Model {
    let mut m = Model::default();
    m.block(WHITE_CONCRETE, [0.0, -0.63, 0.0], [2.65, 0.12, 2.65]);
    m.block(colour, [0.0, -0.47, 0.0], [1.88, 0.24, 1.88]);
    m.block(RED_WOOL, [0.0, -0.18, 0.0], [1.04, 0.36, 0.9]);
    for sign in [-1.0, 1.0] {
        for (y, r, paint) in [
            (-0.22, 1.03, colour),
            (0.06, 1.12, WHITE_CONCRETE),
            (0.31, 1.19, colour),
            (0.47, 1.22, GOLD_BLOCK),
        ] {
            let h = if y > 0.4 { 0.09 } else { 0.3 };
            m.block(paint, [sign * r, y, 0.0], [0.16, h, 1.68]);
            m.block(paint, [0.0, y, sign * r], [1.68, h, 0.16]);
            for end in [-1.0, 1.0] {
                m.block(paint, [sign * r * 0.77, y, end * r * 0.77], [0.44, h, 0.44]);
            }
        }
    }
    for y in [-0.26, 0.32] {
        m.block(GOLD_BLOCK, [1.45, y, 0.0], [0.69, 0.13, 0.18]);
    }
    m.block(GOLD_BLOCK, [1.78, 0.03, 0.0], [0.13, 0.68, 0.18]);
    m.block(IRON_BLOCK, [0.0, -0.01, 0.7], [0.12, 0.66, 0.12]);
    m.block(DARK_OAK_PLANKS, [0.0, 0.32, 0.7], [0.56, 0.09, 0.56]);
    m
}

pub(super) fn car(colour: Block, arm: Option<f64>) -> Model {
    let mut m = Model::default();
    chair(&mut m, 0.0, colour);
    m.block(BLACK_CONCRETE, [0.0, -0.37, 0.1], [1.55, 0.3, 2.02]);
    m.block(colour, [0.0, -0.22, 0.1], [1.46, 0.26, 1.94]);
    m.block(colour, [0.0, 0.03, 0.77], [1.3, 0.46, 0.59]);
    m.block(GOLD_BLOCK, [0.0, 0.24, 0.75], [0.74, 0.08, 0.44]);
    for side in [-1.0, 1.0] {
        m.block(colour, [side * 0.63, 0.02, -0.1], [0.24, 0.48, 1.29]);
        m.block(SEA_LANTERN, [side * 0.41, 0.03, 1.07], [0.28, 0.19, 0.1]);
        m.block(RED_CONCRETE, [side * 0.51, -0.1, -0.9], [0.23, 0.13, 0.14]);
    }
    if let Some(distance) = arm {
        m.block(
            IRON_BLOCK,
            [-distance / 2.0, -0.19, 0.0],
            [distance, 0.24, 0.28],
        );
        m.block(
            GOLD_BLOCK,
            [-distance / 2.0, -0.05, 0.0],
            [distance, 0.07, 0.19],
        );
    } else {
        m.block(IRON_BLOCK, [0.0, 1.66, -0.75], [0.065, 3.5, 0.065]);
        m.block(GOLD_BLOCK, [0.0, 3.37, -0.75], [0.42, 0.09, 0.19]);
    }
    m
}

/// The underside follows a circle about the pivot, so neither end digs into the
/// boarding platform as the pendulum approaches maximum speed.
pub(super) fn ship(length: f64, width: f64, drop: f64, colour: Block) -> Model {
    let mut m = Model::default();
    let slices = (length * 1.5).ceil();
    let step = length / slices;
    for i in 0..slices as usize {
        let x = -length * 0.5 + (i as f64 + 0.5) * step;
        let u = (2.0 * x / length).abs();
        let bottom = drop - ((drop + 1.0).powi(2) - x * x).sqrt();
        let side = width * (1.0 - 0.77 * u.powi(4));
        m.block(DARK_OAK_PLANKS, [x, bottom, 0.0], [step, 0.52, 2.0 * side]);
        m.block(
            SPRUCE_PLANKS,
            [x, bottom + 0.26, 0.0],
            [step, 0.1, 2.0 * side - 0.34],
        );
        if x.abs() < 1.0 {
            continue;
        }
        let rail = bottom + 1.22 + 1.15 * u.powi(4);
        for s in [-1.0, 1.0] {
            let z = s * (side - 0.1);
            m.block(
                DARK_OAK_PLANKS,
                [x, (bottom + rail) * 0.5, z],
                [step, rail - bottom, 0.2],
            );
            m.block(colour, [x, rail - 0.23, z], [step, 0.29, 0.24]);
            m.block(GOLD_BLOCK, [x, rail, z], [step, 0.17, 0.32]);
            if i % 3 == 0 {
                m.block(GOLD_BLOCK, [x, rail - 0.67, z], [0.44, 0.44, 0.29]);
                m.block(BLACK_CONCRETE, [x, rail - 0.67, z], [0.29, 0.29, 0.32]);
            }
        }
        if i % 3 == 1 && u < 0.87 {
            m.block(
                SPRUCE_PLANKS,
                [x, bottom + 0.68, 0.0],
                [0.54, 0.2, 2.0 * side - 0.32],
            );
            m.block(
                RED_WOOL,
                [x + 0.22 * x.signum(), bottom + 1.0, 0.0],
                [0.13, 0.58, 2.0 * side - 0.32],
            );
        }
    }
    m.block(RED_WOOL, [0.0, -0.15, 0.0], [0.84, 0.3, 1.7]);
    for s in [-1.0, 1.0] {
        let x = s * (length / 2.0 - 0.16);
        let y = drop - ((drop + 1.0).powi(2) - x * x).sqrt();
        m.block(
            DARK_OAK_PLANKS,
            [x, y + 1.1, 0.0],
            [0.32, 2.4, 0.54 * width],
        );
        m.block(GOLD_BLOCK, [x, y + 2.36, 0.0], [0.51; 3]);
        m.block(GLOWSTONE, [x, y + 2.81, 0.0], [0.41; 3]);
        for t in [-1.0, 1.0] {
            let arm = drop * 0.99;
            let a = PI / 8.0;
            let z = s * width;
            m.tilt(
                colour,
                [t * arm * a.sin() * 0.5, drop - arm * a.cos() * 0.5, z],
                [0.31, arm, 0.32],
                t as i32,
            );
            m.block(
                GOLD_BLOCK,
                [t * arm * a.sin(), drop - arm * a.cos(), z],
                [0.56; 3],
            );
        }
        m.block(IRON_BLOCK, [0.0, drop, s * width], [0.87; 3]);
    }
    // A black ensign with a stylised white skull. The mast stands abaft the seat.
    let x = -0.21 * length;
    let h = drop * 0.69;
    m.block(
        DARK_OAK_PLANKS,
        [x, h / 2.0 - 0.21, 0.0],
        [0.2, h + 0.84, 0.2],
    );
    m.block(GOLD_BLOCK, [x, h + 0.15, 0.0], [0.36; 3]);
    m.block(BLACK_WOOL, [x + 1.26, h - 0.82, 0.0], [2.5, 1.65, 0.09]);
    m.block(WHITE_WOOL, [x + 1.26, h - 0.69, 0.0], [0.94, 0.75, 0.12]);
    m.block(WHITE_WOOL, [x + 1.26, h - 1.11, 0.0], [0.56, 0.28, 0.12]);
    for s in [-1.0, 1.0] {
        m.block(
            BLACK_CONCRETE,
            [x + 1.26 + s * 0.22, h - 0.71, 0.0],
            [0.23, 0.21, 0.16],
        );
    }
    m
}
