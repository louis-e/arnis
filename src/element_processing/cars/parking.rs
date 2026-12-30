//! Parked models start without a lane or a traffic controller. Java only needs a
//! display until someone approaches. Bedrock's script brings in nearby bays by cell.
use super::*;
use crate::world_editor::WorldFormat;
use std::sync::Mutex;

pub(super) const FORMULA_COLOURS: &[(&str, u32)] = &[
    ("minecraft:red_concrete", 1),
    ("minecraft:cyan_concrete", 1),
    ("minecraft:yellow_concrete", 1),
];
pub(super) const GT_COLOURS: &[(&str, u32)] = &[
    ("minecraft:blue_concrete", 1),
    ("minecraft:orange_concrete", 1),
    ("minecraft:green_concrete", 1),
];

impl Kind {
    pub(super) fn racing(self) -> bool {
        matches!(self, Kind::Formula | Kind::Gt)
    }

    /// The stall grid and parking decks have fixed block dimensions. A car taken
    /// from a bay keeps its 1:1 body, seat and wheelbase on a scaled map.
    fn parked_name(self, size: f64) -> String {
        if size != 1.0 && !self.racing() {
            format!("park_{}", self.name())
        } else {
            self.name().to_owned()
        }
    }
}

#[derive(Clone, Copy)]
struct Parked {
    x: f64,
    y: i32,
    z: f64,
    yaw: f64,
    kind: Kind,
    colour: &'static str,
}

#[derive(Default)]
pub(super) struct Parking {
    grid: FnvHashMap<u64, Vec<Parked>>,
    // The tile owning the centre records each bay once. The Java path never locks.
    bedrock: Mutex<Vec<Parked>>,
}

impl Parking {
    pub(super) fn plan(
        elements: &[ProcessedElement],
        scale: f64,
        world: &XZBBox,
        surface_y: &impl Fn(&ProcessedWay, i32, i32) -> i32,
        built: &impl Fn(i32, i32) -> bool,
    ) -> Self {
        let mut plan = Self::default();
        let spots = crate::element_processing::raceways::starting_grid(elements, scale, world);
        if spots.is_empty() {
            return plan;
        }
        let ways: FnvHashMap<_, _> = elements
            .iter()
            .filter_map(|e| match e {
                ProcessedElement::Way(w)
                    if w.tags.get("highway").is_some_and(|v| v == "raceway") =>
                {
                    Some((w.id, w))
                }
                _ => None,
            })
            .collect();
        let size = scale.clamp(0.4, 3.0);
        for spot in spots {
            let Some(&way) = ways.get(&spot.way) else {
                continue;
            };
            let kind = if spot.slot % 2 == 0 {
                Kind::Formula
            } else {
                Kind::Gt
            };
            let palette = kind.colours();
            let colour = palette[spot.slot / 2 % palette.len()].0;
            let x = f64::from(spot.x) + 0.5;
            let z = f64::from(spot.z) + 0.5;
            let y = surface_y(way, spot.x, spot.z);
            let (sin, cos) = spot.yaw.to_radians().sin_cos();
            let (length, width) = kind.size_m();
            // The first movement should never have to free a car from a wall,
            // a building, a steep step or the edge of a cropped selection.
            let clear = [-0.45, 0., 0.45].into_iter().all(|l| {
                [-0.4, 0., 0.4].into_iter().all(|w| {
                    let bx = (x + (w * width * cos - l * length * sin) * size).floor() as i32;
                    let bz = (z + (w * width * sin + l * length * cos) * size).floor() as i32;
                    world.contains(&XZPoint::new(bx, bz))
                        && !built(bx, bz)
                        && surface_y(way, bx, bz) == y
                })
            });
            if clear {
                plan.grid.entry(way.id).or_default().push(Parked {
                    x,
                    y: y + 1,
                    z,
                    yaw: spot.yaw,
                    kind,
                    colour,
                });
            }
        }
        plan
    }

    pub(super) fn place_grid(&self, editor: &mut WorldEditor, way: u64, size: f64) {
        for car in self.grid.get(&way).into_iter().flatten() {
            self.place(editor, *car, size);
        }
    }

    fn place(&self, editor: &mut WorldEditor, car: Parked, size: f64) {
        let (x, z) = (car.x.floor() as i32, car.z.floor() as i32);
        if !editor.in_bounds(x, z) || !editor.owns(x, z) {
            return;
        }
        if editor.format() == WorldFormat::BedrockMcWorld {
            self.bedrock
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(car);
            return;
        }
        let look = car.kind.look(car.colour);
        let mut nbt = vehicle_models::display_nbt(
            look.model,
            &vehicle_models::parked_item_model(&look),
            size,
            false,
        );
        nbt.insert(
            "Rotation".into(),
            Value::List(vec![Value::Float(car.yaw as f32), Value::Float(0.0)]),
        );
        let mut tags = vec![
            Value::String("arnis.parked".into()),
            Value::String(format!("arnis.bay_{}", car.kind.name())),
            Value::String(format!("arnis.paint_{}", colour_name(car.colour))),
        ];
        if !car.kind.racing() {
            tags.push(Value::String("arnis.car.full".into()));
        }
        nbt.insert("Tags".into(), Value::List(tags));
        nbt.insert("view_range".into(), Value::Float(2.0));
        editor.add_entity_exact(
            "minecraft:item_display",
            car.x,
            car.y.into(),
            car.z,
            0x5041524b,
            nbt,
        );
    }

    pub(super) fn bedrock_data(&self, size: f64) -> serde_json::Value {
        let mut cars = self.bedrock.lock().unwrap_or_else(|e| e.into_inner());
        // Stable ordinals even if tile workers finish in another order.
        let key = |c: &Parked| (c.x.floor() as i32, c.z.floor() as i32, c.y);
        cars.sort_by_key(|c| (key(c), c.kind.name(), c.colour, c.yaw.to_bits()));
        cars.dedup_by_key(|c| key(c));
        let mut cells = BTreeMap::<String, Vec<serde_json::Value>>::new();
        let cm = |v: f64| (v * 100.).round() / 100.;
        for c in cars.iter() {
            let (x, z, _) = key(c);
            let id = format!("car_{}_{}", c.kind.parked_name(size), colour_name(c.colour));
            cells
                .entry(format!("{}_{}", x.div_euclid(64), z.div_euclid(64)))
                .or_default()
                .push(json!([cm(c.x), c.y, cm(c.z), cm(c.yaw), id]));
        }
        json!(cells)
    }
}

impl CarNetwork {
    pub(crate) fn has_parked_cars(&self) -> bool {
        !self
            .parking
            .bedrock
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty()
    }

    pub(crate) fn park(
        &self,
        editor: &mut WorldEditor,
        (cx, y, cz): (i32, i32, i32),
        yaw: f64,
        h: u64,
        max_height: i32,
    ) {
        let Some((kind, colour)) = parked_kind(h >> 8, f64::from(max_height) - 0.1) else {
            return;
        };
        let unit = |shift: u32| ((h >> shift) & 0xff) as f64 / 255.0 - 0.5;
        let flip = if (h >> 16) & 1 == 0 { 0.0 } else { 180.0 };
        self.parking.place(
            editor,
            Parked {
                x: f64::from(cx) + 0.5 + unit(48) * 0.3,
                z: f64::from(cz) + 0.5 + unit(56) * 0.3,
                y,
                yaw: yaw + flip + unit(40) * 5.,
                kind,
                colour,
            },
            1.0,
        );
    }

    /// Include racing models only on a circuit. They never enter the traffic lottery.
    pub(super) fn kinds(&self) -> impl Iterator<Item = Kind> + '_ {
        kinds(!self.parking.grid.is_empty())
    }

    pub(super) fn variants(&self) -> impl Iterator<Item = (Kind, f64, String)> + '_ {
        self.kinds()
            .map(|kind| (kind, self.size, kind.name().to_owned()))
            .chain(
                KINDS
                    .iter()
                    .filter(|&&(kind, _)| self.size != 1.0 && parks(kind))
                    .map(|&(kind, _)| (kind, 1.0, kind.parked_name(self.size))),
            )
    }

    pub fn parked_looks(&self) -> Vec<Look> {
        parked_looks(!self.parking.grid.is_empty())
    }

    /// A temporary click box within reach, then a normal car with the original
    /// model and paint. The colour lookup also supplies the legacy item number.
    pub(super) fn parking_functions(&self) -> Vec<(String, String)> {
        // Two players can pass the outer distance check in the same tick.
        // Recheck inside each invocation, after any earlier summon has run.
        let mut near = String::from(
            "execute if entity @e[type=interaction,tag=arnis.bay,distance=..0.02] run return 0\n",
        );
        let mut lookup = String::from("data remove storage arnis:cars spawn\n");
        for kind in self.kinds().filter(|k| !k.is_long()) {
            let name = kind.name();
            let size = if kind.racing() { self.size } else { 1.0 };
            let (w, h) = kind.hitbox();
            let _ = writeln!(near, "execute if entity @s[tag=arnis.bay_{name}] run summon interaction ~ ~ ~ {{Tags:[\"arnis.bay\"],width:{:.2}f,height:{:.2}f}}", f64::from(w)*size,f64::from(h)*size);
            let body = kind.parked_name(self.size);
            let colours = respawn_colours(kind.colours());
            for &(colour, _) in kind.colours() {
                let paint = colour_name(colour);
                // Reuse the traffic palette (including the old numbered item models).
                let k = colours
                    .iter()
                    .position(|&c| c == colour)
                    .expect("positive colour weight");
                let _ = writeln!(
                    lookup,
                    "execute if entity @s[tag=arnis.bay_{name},tag=arnis.paint_{paint}] run data modify storage arnis:cars spawn set value {{kind:\"{name}\",body:\"{body}\",k:{k},race:{}b}}",
                    u8::from(kind.racing())
                );
            }
        }
        [("near", near), ("lookup", lookup)]
            .into_iter()
            .map(|(name, text)| {
                (
                    format!("data/arnis/function/cars/wheel/{name}.mcfunction"),
                    text,
                )
            })
            .collect()
    }
}

fn kinds(racing: bool) -> impl Iterator<Item = Kind> {
    KINDS.iter().map(|&(kind, _)| kind).chain(
        [Kind::Formula, Kind::Gt]
            .into_iter()
            .filter(move |_| racing),
    )
}

pub(crate) fn parked_looks(racing: bool) -> Vec<Look> {
    kinds(racing)
        .filter(|kind| !kind.is_long())
        .flat_map(|kind| kind.colours().iter().map(move |&(c, _)| kind.look(c)))
        .collect()
}
