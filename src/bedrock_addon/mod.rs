//! Moving vehicles for Bedrock worlds. A behavior pack holds each vehicle body as an
//! entity and a script that drives them by the lanes, routes and timetables planned for
//! the Java pack; a resource pack draws them. Both go into the .mcworld. They are made for
//! that one world, so each world gets pack ids of its own.

use crate::element_processing::cars::{CarNetwork, Chase};
use crate::element_processing::plane_bodies::Airframe;
use crate::element_processing::trains::TrainNetwork;
use crate::vehicle_models::{self, Look};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};

/// The newest Script API module 1.21.120 has, the oldest version an Arnis world opens in.
const SERVER_MODULE: &str = "2.3.0";
const MIN_ENGINE: [u32; 3] = [1, 21, 120];
const ENTITY_FORMAT: &str = "1.21.90";
/// A car's speed property counts half blocks a second, up to this: 130 km/h on a world at
/// the largest scale, 3, is some 216. cars.js holds the same.
const SPEED_MAX: u32 = 255;

const SCRIPTS: [(&str, &[u8]); 7] = [
    (
        "scripts/main.js",
        include_bytes!("../../assets/minecraft/bedrock_addon/scripts/main.js"),
    ),
    (
        "scripts/cars.js",
        include_bytes!("../../assets/minecraft/bedrock_addon/scripts/cars.js"),
    ),
    (
        "scripts/trains.js",
        include_bytes!("../../assets/minecraft/bedrock_addon/scripts/trains.js"),
    ),
    (
        "scripts/flight.js",
        include_bytes!("../../assets/minecraft/bedrock_addon/scripts/flight.js"),
    ),
    (
        "scripts/util.js",
        include_bytes!("../../assets/minecraft/bedrock_addon/scripts/util.js"),
    ),
    (
        "scripts/wheel.js",
        include_bytes!("../../assets/minecraft/bedrock_addon/scripts/wheel.js"),
    ),
    (
        "scripts/police.js",
        include_bytes!("../../assets/minecraft/bedrock_addon/scripts/police.js"),
    ),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fleet {
    Car,
    Train,
    /// An aircraft: run with the trains, and pitched and its wheels folded besides.
    Plane,
}

impl Fleet {
    fn family(self) -> &'static str {
        match self {
            Fleet::Car => "arnis_car",
            // The trains' script runs both and tells its entities by this.
            Fleet::Train | Fleet::Plane => "arnis_train",
        }
    }
}

/// Most an aircraft pitches or banks, in tenths of a degree.
const PITCH_MAX: i32 = 450;
const PITCH_ANIMATION: &str = "animation.arnis.pitch";
/// The bone an aircraft's other bones hang from, which its pitch turns.
const PITCH_BONE: &str = "air";

/// A vehicle body, the entity `arnis:<name>`: a model in a livery, at `size` blocks per
/// metre. A car someone can get into has a seat, and the police car's light bar is drawn
/// by parts of its own, each shown when its condition holds.
pub struct Body {
    pub name: String,
    pub fleet: Fleet,
    pub look: Look,
    pub size: f64,
    pub ride: Option<Ride>,
    pub parts: Vec<Part>,
}

/// Where a rider sits, from the entity's origin in blocks, ahead and up; and the box a
/// player taps to get in, width and height in blocks.
#[derive(Clone, Copy, Debug)]
pub struct Ride {
    pub ahead: f64,
    pub up: f64,
    pub width: f64,
    pub height: f64,
    /// Optional third-person camera distance, in blocks.
    pub camera_radius: Option<f64>,
}

/// At the main wheels the seat stays on the pitch axis. Put it high enough to see
/// over the fuselage even in first person. Unlike the model the seat cannot pitch.
pub(crate) fn pilot(frame: Airframe, size: f64) -> (Ride, Value) {
    let handling = frame.handling();
    let height = (frame.seats_m().1 + 0.4 * frame.cabin_m()) * size;
    let seat = Ride {
        ahead: 0.0,
        up: height - vehicle_models::LIFT,
        width: (frame.cabin_m() * size + 1.0).max(2.0),
        height: height.max(1.5),
        // The default camera would be inside the fuselage or looking into the fin.
        camera_radius: Some((frame.size_m().0 * size * 1.3).clamp(6.0, 64.0)),
    };
    let data = json!({
        "takeoff": handling.takeoff_mps,
        "top": handling.max_mps,
        "accel": handling.accel_mps2,
        "brake": handling.brake_mps2,
        "turn": handling.turn_dps,
        "fixedGear": !frame.retracts(),
        "seat": height,
        "nose": frame.reach_m().0 * size,
        "tail": frame.reach_m().1 * size,
        "wing": frame.size_m().1 * size * 0.5,
    });
    (seat, data)
}

/// Another model drawn with a body, in the same frame, while `shown` (Molang) holds.
pub struct Part {
    pub key: &'static str,
    pub look: Look,
    pub shown: &'static str,
}

/// The police car's siren, as the resource pack's sound `arnis.police.siren`.
const SIREN: &[u8] = include_bytes!("../../assets/minecraft/sounds/police_siren.ogg");

pub struct Pack {
    pub id: String,
    pub folder: &'static str,
    /// (path in the pack, contents)
    pub files: Vec<(String, Vec<u8>)>,
}

pub struct Addon {
    pub behavior: Pack,
    pub resources: Pack,
}

/// Numbers as one comma-separated string. The script keeps a long list as text until a
/// vehicle needs it, which takes a quarter of the memory a list of numbers does.
pub fn list<T: std::fmt::Display>(values: impl IntoIterator<Item = T>) -> String {
    let mut out = String::new();
    for (k, v) in values.into_iter().enumerate() {
        if k > 0 {
            out.push(',');
        }
        out.push_str(&v.to_string());
    }
    out
}

/// The add-on for a world's cars and trains, or None when nothing would drive.
/// `rail_y` gives the block a way's rail lies in at a column. With `chase`, the police
/// chase runs too.
pub fn vehicles(
    cars: Option<&CarNetwork>,
    trains: Option<&TrainNetwork>,
    rail_y: impl Fn(u64, i32, i32) -> Option<i32>,
    chase: Option<&Chase>,
) -> Option<Addon> {
    let cars = cars.filter(|net| net.car_count() > 0 || net.has_parked_cars());
    let trains = trains
        .map(|net| net.bedrock_data(rail_y))
        .filter(|(data, _)| data["services"].as_array().is_some_and(|s| !s.is_empty()));
    if cars.is_none() && trains.is_none() {
        return None;
    }
    let mut bodies = Vec::new();
    let mut data = json!({ "cars": null, "trains": null });
    if let Some(net) = cars {
        data["cars"] = net.bedrock_data();
        data["cars"]["drive"] = net.bedrock_drive(chase);
        bodies.extend(net.bedrock_bodies(chase.is_some()));
    }
    if let Some((train_data, train_bodies)) = trains {
        data["trains"] = train_data;
        bodies.extend(train_bodies);
    }
    Some(build(&data, &bodies, new_uuid))
}

fn build(data: &Value, bodies: &[Body], mut uuid: impl FnMut() -> String) -> Addon {
    let (bp, rp) = (uuid(), uuid());
    let pretty = |v: &Value| serde_json::to_vec_pretty(v).expect("JSON values always serialise");
    let icon = include_bytes!("../../assets/minecraft/icon.png").to_vec();

    let mut behavior: Vec<(String, Vec<u8>)> = vec![
        (
            "manifest.json".to_string(),
            pretty(&json!({
                "format_version": 2,
                "header": {
                    "name": "Arnis Vehicles",
                    "description": "Cars and trains that drive this world's streets and tracks.",
                    "uuid": bp,
                    "version": [1, 0, 0],
                    "min_engine_version": MIN_ENGINE,
                },
                "modules": [
                    { "type": "data", "uuid": uuid(), "version": [1, 0, 0] },
                    {
                        "type": "script",
                        "language": "javascript",
                        "uuid": uuid(),
                        "version": [1, 0, 0],
                        "entry": "scripts/main.js",
                    },
                ],
                "dependencies": [
                    { "module_name": "@minecraft/server", "version": SERVER_MODULE },
                    { "uuid": rp, "version": [1, 0, 0] },
                ],
            })),
        ),
        ("pack_icon.png".to_string(), icon.clone()),
        (
            "scripts/data.js".to_string(),
            data_module(data).into_bytes(),
        ),
    ];
    behavior.extend(SCRIPTS.iter().map(|(p, b)| (p.to_string(), b.to_vec())));

    let mut resources: Vec<(String, Vec<u8>)> = vec![
        (
            "manifest.json".to_string(),
            pretty(&json!({
                "format_version": 2,
                "header": {
                    "name": "Arnis Vehicles",
                    "description": "What this world's cars and trains look like.",
                    "uuid": rp,
                    "version": [1, 0, 0],
                    "min_engine_version": MIN_ENGINE,
                },
                "modules": [{ "type": "resources", "uuid": uuid(), "version": [1, 0, 0] }],
            })),
        ),
        ("pack_icon.png".to_string(), icon),
        (
            "render_controllers/arnis_vehicles.render_controllers.json".to_string(),
            pretty(&render_controllers()),
        ),
        (
            "texts/languages.json".to_string(),
            pretty(&json!(["en_US"])),
        ),
    ];
    let mut lang = String::new();
    let mut geometries = HashSet::new();
    let mut animations = BTreeMap::new();
    // Each model's texture is decoded once for all its liveries.
    let mut decoded: HashMap<&str, vehicle_models::Decoded> = HashMap::new();
    for body in bodies {
        let look = &body.look;
        let model = vehicle_models::model(look.model);
        behavior.push((
            format!("entities/{}.json", body.name),
            pretty(&behavior_entity(body)),
        ));
        // One geometry per model and way round, shared by its liveries.
        let geometry = geometry_name(look, body.size);
        if geometries.insert(geometry.clone()) {
            let mut geo = model.bedrock_geometry(&geometry, body.size, look.backward);
            if body.fleet == Fleet::Plane {
                hang_from_pitch_bone(&mut geo);
            }
            // Most of the packs by size, so not indented.
            resources.push((
                format!(
                    "models/entity/{}.geo.json",
                    geometry.trim_start_matches("geometry.")
                ),
                serde_json::to_vec(&geo).expect("JSON values always serialise"),
            ));
        }
        if body.fleet == Fleet::Plane {
            // The nose comes up about the main wheels, which are the model's origin. A
            // bone turned about x by a positive angle tips its front down.
            animations
                .entry(PITCH_ANIMATION.to_string())
                .or_insert_with(|| {
                    json!({
                        "loop": true,
                        "bones": {
                            PITCH_BONE: { "rotation": [
                                "-0.1 * q.property('arnis:pitch')", 0, "-0.1 * q.property('arnis:bank')"
                            ] },
                        },
                    })
                });
        }
        let wheels = model.wheels();
        if body.fleet == Fleet::Car && !wheels.is_empty() {
            animations
                .entry(wheel_animation(look.model))
                .or_insert_with(|| {
                    let bones: serde_json::Map<String, Value> = wheels
                        .iter()
                        .map(|(bone, _)| {
                            (bone.to_string(), json!({ "rotation": ["v.spin", 0, 0] }))
                        })
                        .collect();
                    json!({ "loop": true, "bones": bones })
                });
        }
        resources.push((
            format!("{}.png", texture_path(body)),
            decoded
                .entry(look.model)
                .or_insert_with(|| model.decode())
                .texture(&look.colours, true),
        ));
        for part in &body.parts {
            let part_model = vehicle_models::model(part.look.model);
            let geometry = geometry_name(&part.look, body.size);
            if geometries.insert(geometry.clone()) {
                resources.push((
                    format!(
                        "models/entity/{}.geo.json",
                        geometry.trim_start_matches("geometry.")
                    ),
                    serde_json::to_vec(&part_model.bedrock_geometry(&geometry, body.size, false))
                        .expect("JSON values always serialise"),
                ));
            }
            resources.push((
                format!("{}.png", part_texture_path(&part.look)),
                part_model.decode().texture(&part.look.colours, true),
            ));
        }
        resources.push((
            format!("entity/{}.entity.json", body.name),
            pretty(&client_entity(body, &geometry)),
        ));
        let label = match body.fleet {
            Fleet::Car => "Car",
            Fleet::Train => "Train",
            Fleet::Plane => "Aircraft",
        };
        lang.push_str(&format!("entity.arnis:{}.name={label}\n", body.name));
    }
    if bodies.iter().any(|b| !b.parts.is_empty()) {
        resources.push((
            "sounds/sound_definitions.json".to_string(),
            pretty(&json!({
                "format_version": "1.14.0",
                "sound_definitions": {
                    "arnis.police.siren": {
                        "category": "neutral",
                        "min_distance": 8.0,
                        "max_distance": 96.0,
                        "sounds": [{ "name": "sounds/arnis/police_siren", "volume": 1.0 }],
                    },
                },
            })),
        ));
        resources.push(("sounds/arnis/police_siren.ogg".to_string(), SIREN.to_vec()));
    }
    if !animations.is_empty() {
        resources.push((
            "animations/arnis_wheels.animation.json".to_string(),
            pretty(&json!({ "format_version": "1.8.0", "animations": animations })),
        ));
    }
    resources.push(("texts/en_US.lang".to_string(), lang.into_bytes()));

    Addon {
        behavior: Pack {
            id: bp,
            folder: "arnis_vehicles",
            files: behavior,
        },
        resources: Pack {
            id: rp,
            folder: "arnis_vehicles",
            files: resources,
        },
    }
}

/// Hangs every bone of an aircraft's geometry from one at its origin, for its pitch to turn:
/// the main wheels, let down under the entity with the rest of the model.
fn hang_from_pitch_bone(geo: &mut Value) {
    if let Some(bones) = geo["minecraft:geometry"][0]["bones"].as_array_mut() {
        for bone in bones.iter_mut() {
            if bone.get("parent").is_none() {
                bone["parent"] = json!(PITCH_BONE);
            }
        }
        let origin = -vehicle_models::LIFT * 16.0;
        bones.insert(0, json!({ "name": PITCH_BONE, "pivot": [0, origin, 0] }));
    }
}

/// The data as a module the script imports. JSON.parse reads a big table faster than the
/// same table written as a literal.
fn data_module(data: &Value) -> String {
    let text = serde_json::to_string(data).expect("JSON values always serialise");
    let mut quoted = String::with_capacity(text.len() + 2);
    for c in text.chars() {
        match c {
            '\\' => quoted.push_str("\\\\"),
            '\'' => quoted.push_str("\\'"),
            '\n' => quoted.push_str("\\n"),
            '\r' => quoted.push_str("\\r"),
            '\u{2028}' => quoted.push_str("\\u2028"),
            '\u{2029}' => quoted.push_str("\\u2029"),
            c => quoted.push(c),
        }
    }
    format!("export const DATA = JSON.parse('{quoted}');\n")
}

fn behavior_entity(body: &Body) -> Value {
    let mut description = json!({
        "identifier": format!("arnis:{}", body.name),
        "is_spawnable": false,
        "is_summonable": true,
    });
    if body.fleet == Fleet::Car {
        description["properties"] = json!({
            "arnis:brake": { "type": "bool", "default": false, "client_sync": true },
            "arnis:speed": {
                "type": "int",
                "range": [0, SPEED_MAX],
                "default": 0,
                "client_sync": true,
            },
        });
        if !body.parts.is_empty() {
            description["properties"]["arnis:siren"] =
                json!({ "type": "bool", "default": false, "client_sync": true });
        }
    }
    if body.fleet == Fleet::Plane {
        description["properties"] = json!({
            "arnis:gear": { "type": "bool", "default": true, "client_sync": true },
            "arnis:pitch": {
                "type": "int",
                "range": [-PITCH_MAX, PITCH_MAX],
                "default": 0,
                "client_sync": true,
            },
            "arnis:bank": {
                "type": "int",
                "range": [-PITCH_MAX, PITCH_MAX],
                "default": 0,
                "client_sync": true,
            },
        });
    }
    let mut families = vec![body.fleet.family(), "inanimate"];
    if !body.parts.is_empty() {
        families.push("arnis_police");
    }
    // Nothing to bump into or hit, like the Java displays, unless it can be got into: then
    // a box to tap, as the Java car's interaction is, over the ground its origin is a block
    // above.
    let hit = match body.ride {
        Some(r) => json!([{
            "width": r.width,
            "height": r.height,
            "pivot": [0.0, r.height / 2.0 - vehicle_models::LIFT, 0.0],
        }]),
        None => json!([{ "width": 0.0, "height": 0.0, "pivot": [0.0, 100.0, 0.0] }]),
    };
    let mut entity = json!({
        "format_version": ENTITY_FORMAT,
        "minecraft:entity": {
            "description": description,
            "components": {
                "minecraft:type_family": { "family": families },
                "minecraft:collision_box": { "width": 0.0001, "height": 0.0001 },
                "minecraft:custom_hit_test": { "hitboxes": hit },
                "minecraft:physics": { "has_gravity": false, "has_collision": false },
                "minecraft:pushable": { "is_pushable": false, "is_pushable_by_piston": false },
                "minecraft:damage_sensor": { "triggers": { "cause": "all", "deals_damage": "no" } },
                "minecraft:fire_immune": {},
                "minecraft:persistent": {},
                // The script turns a vehicle by teleporting it; the body has to turn with it.
                "minecraft:body_rotation_always_follows_head": {},
            },
        },
    });
    // One seat, for a player; the script steers the car or aircraft by what they press.
    if let (Some(r), true) = (body.ride, body.parts.is_empty()) {
        let mut seat = json!({ "position": [0.0, r.up, r.ahead] });
        if let Some(radius) = r.camera_radius {
            seat["third_person_camera_radius"] = json!(radius);
        }
        entity["minecraft:entity"]["components"]["minecraft:rideable"] = json!({
            "seat_count": 1,
            "family_types": ["player"],
            "interact_text": "action.interact.ride.minecart",
            "pull_in_entities": false,
            "seats": [seat],
        });
    }
    entity
}

/// Where the texture of a part, which no entity has to itself, is.
fn part_texture_path(look: &Look) -> String {
    format!("textures/entity/arnis/{}", look.name())
}

/// The geometry a look is drawn with at `size`: one per model, way round and scale.
fn geometry_name(look: &Look, size: f64) -> String {
    let scale = (size * 1000.0).round() as i64;
    let turn = if look.backward { ".back" } else { "" };
    format!("geometry.arnis.{}{turn}.s{scale}", look.model)
}

fn texture_path(body: &Body) -> String {
    format!("textures/entity/arnis/{}", body.name)
}

fn wheel_animation(model: &str) -> String {
    format!("animation.arnis.wheels.{model}")
}

fn client_entity(body: &Body, geometry: &str) -> Value {
    let controller = match body.fleet {
        Fleet::Car => "controller.render.arnis.car",
        Fleet::Train => "controller.render.arnis.vehicle",
        Fleet::Plane => "controller.render.arnis.plane",
    };
    let mut description = json!({
        "identifier": format!("arnis:{}", body.name),
        "materials": { "default": "entity_alphatest", "lit": "entity_emissive" },
        "textures": { "default": texture_path(body) },
        "geometry": { "default": geometry },
        "render_controllers": [controller],
    });
    let model = vehicle_models::model(body.look.model);
    if let (Fleet::Car, Some(&(_, radius))) = (body.fleet, model.wheels().first()) {
        // Turns the wheels as far as the car has rolled: the speed property in half
        // blocks a second, over the wheel's radius in blocks, in degrees.
        let radius_blocks = radius / 16.0 * body.size;
        let per_unit = 0.5 / radius_blocks * 180.0 / std::f64::consts::PI;
        description["scripts"] = json!({
            "pre_animation": [format!(
                "v.spin = math.mod((v.spin ?? 0) + q.property('arnis:speed') * q.delta_time * {per_unit:.3}, 360);"
            )],
            "animate": ["wheels"],
        });
        description["animations"] = json!({ "wheels": wheel_animation(body.look.model) });
    }
    if body.fleet == Fleet::Plane {
        description["scripts"] = json!({ "animate": ["pitch"] });
        description["animations"] = json!({ "pitch": PITCH_ANIMATION });
    }
    for part in &body.parts {
        description["geometry"][part.key] = json!(geometry_name(&part.look, body.size));
        description["textures"][part.key] = json!(part_texture_path(&part.look));
        if let Some(list) = description["render_controllers"].as_array_mut() {
            list.push(json!({ (part_controller(part.key)): part.shown }));
        }
    }
    json!({
        "format_version": "1.10.0",
        "minecraft:client_entity": { "description": description },
    })
}

fn part_controller(key: &str) -> String {
    format!("controller.render.arnis.part.{key}")
}

/// The parts police cars draw: the light bar dark, and lit on one side or the other.
pub const PART_KEYS: [&str; 3] = ["bar_off", "bar_a", "bar_b"];

fn render_controllers() -> Value {
    let materials = json!([{ "*": "Material.default" }, { "lit*": "Material.lit" }]);
    let mut out = json!({
        "format_version": "1.8.0",
        "render_controllers": {
            "controller.render.arnis.vehicle": {
                "geometry": "Geometry.default",
                "materials": materials,
                "textures": ["Texture.default"],
            },
            "controller.render.arnis.car": {
                "geometry": "Geometry.default",
                "materials": materials,
                "textures": ["Texture.default"],
                "part_visibility": [
                    { "brake_off": "!q.property('arnis:brake')" },
                    { "lit_brake": "q.property('arnis:brake')" },
                ],
            },
            // An aircraft's wheels, and the lamps on them, show while they are down.
            "controller.render.arnis.plane": {
                "geometry": "Geometry.default",
                "materials": materials,
                "textures": ["Texture.default"],
                "part_visibility": [
                    { "gear*": "q.property('arnis:gear')" },
                    { "lit_gear*": "q.property('arnis:gear')" },
                ],
            },
        },
    });
    for key in PART_KEYS {
        out["render_controllers"][part_controller(key)] = json!({
            "geometry": format!("Geometry.{key}"),
            "materials": materials,
            "textures": [format!("Texture.{key}")],
        });
    }
    out
}

/// A random (version 4) UUID.
fn new_uuid() -> String {
    let mut b: [u8; 16] = rand::random();
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let hex: String = b.iter().map(|v| format!("{v:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(name: &str, fleet: Fleet) -> Body {
        Body {
            name: name.to_string(),
            fleet,
            look: Look::plain("car_hatchback", name, "minecraft:red_concrete"),
            size: 1.0,
            ride: None,
            parts: Vec::new(),
        }
    }

    fn file<'a>(pack: &'a Pack, path: &str) -> &'a [u8] {
        &pack
            .files
            .iter()
            .find(|(p, _)| p == path)
            .unwrap_or_else(|| panic!("{path} missing"))
            .1
    }

    fn json(pack: &Pack, path: &str) -> Value {
        serde_json::from_slice(file(pack, path)).unwrap()
    }

    #[test]
    fn the_packs_name_each_other_and_every_body_is_an_entity_drawn_by_its_model() {
        let mut n = 0;
        let addon = build(
            &json!({ "cars": null, "trains": null }),
            &[body("car_x", Fleet::Car), body("train_y", Fleet::Train)],
            || {
                n += 1;
                format!("00000000-0000-4000-8000-{n:012}")
            },
        );
        let (bp, rp) = (&addon.behavior, &addon.resources);
        let bp_manifest = json(bp, "manifest.json");
        let rp_manifest = json(rp, "manifest.json");
        assert_eq!(bp_manifest["header"]["uuid"], bp.id.as_str());
        assert_eq!(rp_manifest["header"]["uuid"], rp.id.as_str());
        let deps = bp_manifest["dependencies"].as_array().unwrap();
        assert!(deps.iter().any(|d| d["uuid"] == rp.id.as_str()));
        assert!(deps
            .iter()
            .any(|d| d["module_name"] == "@minecraft/server" && d["version"] == SERVER_MODULE));
        let mut ids: Vec<String> = [&bp_manifest, &rp_manifest]
            .iter()
            .flat_map(|m| {
                let mut v = vec![m["header"]["uuid"].as_str().unwrap().to_string()];
                v.extend(
                    m["modules"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|x| x["uuid"].as_str().unwrap().to_string()),
                );
                v
            })
            .collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), 5, "every pack and module has an id of its own");

        for (name, controller) in [
            ("car_x", "controller.render.arnis.car"),
            ("train_y", "controller.render.arnis.vehicle"),
        ] {
            let entity = json(bp, &format!("entities/{name}.json"));
            assert_eq!(
                entity["minecraft:entity"]["description"]["identifier"],
                format!("arnis:{name}")
            );
            let client = json(rp, &format!("entity/{name}.entity.json"));
            let desc = &client["minecraft:client_entity"]["description"];
            assert_eq!(desc["render_controllers"][0], controller);
            let geometry = desc["geometry"]["default"].as_str().unwrap();
            let geo = json(
                rp,
                &format!(
                    "models/entity/{}.geo.json",
                    geometry.trim_start_matches("geometry.")
                ),
            );
            assert_eq!(
                geo["minecraft:geometry"][0]["description"]["identifier"],
                geometry
            );
            let texture = desc["textures"]["default"].as_str().unwrap();
            assert!(!file(rp, &format!("{texture}.png")).is_empty());
        }
        // Only cars have the brake light the car controller asks for, and turn their wheels.
        let car = json(bp, "entities/car_x.json");
        assert!(car["minecraft:entity"]["description"]["properties"]["arnis:brake"].is_object());
        assert!(car["minecraft:entity"]["description"]["properties"]["arnis:speed"].is_object());
        let client = json(rp, "entity/car_x.entity.json");
        let animation = client["minecraft:client_entity"]["description"]["animations"]["wheels"]
            .as_str()
            .unwrap()
            .to_string();
        let animations = json(rp, "animations/arnis_wheels.animation.json");
        let bones = animations["animations"][&animation]["bones"]
            .as_object()
            .unwrap();
        assert_eq!(bones.len(), 4);
        // Both bodies share the hatchback's geometry.
        let geos = rp
            .files
            .iter()
            .filter(|(p, _)| p.starts_with("models/entity/"))
            .count();
        assert_eq!(geos, 1);
        let train = json(bp, "entities/train_y.json");
        assert!(train["minecraft:entity"]["description"]["properties"].is_null());

        let rc = json(
            rp,
            "render_controllers/arnis_vehicles.render_controllers.json",
        );
        assert!(
            rc["render_controllers"]["controller.render.arnis.car"]["part_visibility"].is_array()
        );
        let lang = String::from_utf8(file(rp, "texts/en_US.lang").to_vec()).unwrap();
        assert!(lang.contains("entity.arnis:car_x.name=Car"));
        for (path, _) in SCRIPTS {
            assert!(!file(bp, path).is_empty());
        }
        assert_eq!(
            json(bp, "manifest.json")["modules"][1]["entry"],
            "scripts/main.js"
        );
    }

    /// A car can be got into, by a box to tap and a seat; the police car cannot, and draws
    /// its light bar by parts that flash on the client, with the siren in the sounds.
    #[test]
    fn cars_have_a_seat_and_the_police_car_a_flashing_bar_and_a_siren() {
        let mut n = 0;
        let mut car = body("car_red", Fleet::Car);
        car.ride = Some(Ride {
            ahead: 0.3,
            up: -0.87,
            width: 2.4,
            height: 1.5,
            camera_radius: None,
        });
        let looks = crate::element_processing::police::looks();
        let police = Body {
            name: "car_police".to_string(),
            fleet: Fleet::Car,
            look: looks[0].clone(),
            size: 1.0,
            ride: None,
            parts: PART_KEYS
                .iter()
                .zip(&looks[1..])
                .map(|(key, look)| Part {
                    key,
                    look: look.clone(),
                    shown: "q.property('arnis:siren')",
                })
                .collect(),
        };
        let addon = build(
            &json!({ "cars": null, "trains": null }),
            &[car, police],
            || {
                n += 1;
                format!("00000000-0000-4000-8000-{n:012}")
            },
        );
        let (bp, rp) = (&addon.behavior, &addon.resources);
        let entity = json(bp, "entities/car_red.json");
        let parts = &entity["minecraft:entity"]["components"];
        assert_eq!(
            parts["minecraft:rideable"]["seats"][0]["position"],
            json!([0.0, -0.87, 0.3])
        );
        assert_eq!(
            parts["minecraft:custom_hit_test"]["hitboxes"][0]["width"],
            json!(2.4)
        );
        let entity = json(bp, "entities/car_police.json");
        let parts = &entity["minecraft:entity"]["components"];
        assert!(parts.get("minecraft:rideable").is_none());
        assert!(parts["minecraft:type_family"]["family"]
            .as_array()
            .unwrap()
            .contains(&json!("arnis_police")));
        assert_eq!(
            entity["minecraft:entity"]["description"]["properties"]["arnis:siren"]["type"],
            "bool"
        );
        let client = json(rp, "entity/car_police.entity.json");
        let description = &client["minecraft:client_entity"]["description"];
        for key in PART_KEYS {
            let geometry = description["geometry"][key].as_str().unwrap();
            let file = format!(
                "models/entity/{}.geo.json",
                geometry.trim_start_matches("geometry.")
            );
            assert!(rp.files.iter().any(|(p, _)| *p == file), "{file}");
            let texture = description["textures"][key].as_str().unwrap();
            assert!(
                rp.files.iter().any(|(p, _)| *p == format!("{texture}.png")),
                "{texture}"
            );
        }
        assert_eq!(
            description["render_controllers"].as_array().unwrap().len(),
            4
        );
        let controllers = json(
            rp,
            "render_controllers/arnis_vehicles.render_controllers.json",
        );
        assert!(
            controllers["render_controllers"]["controller.render.arnis.part.bar_a"].is_object()
        );
        let sounds = json(rp, "sounds/sound_definitions.json");
        assert_eq!(
            sounds["sound_definitions"]["arnis.police.siren"]["sounds"][0]["name"],
            "sounds/arnis/police_siren"
        );
        assert!(rp
            .files
            .iter()
            .any(|(p, _)| p == "sounds/arnis/police_siren.ogg"));
        for script in ["scripts/wheel.js", "scripts/police.js"] {
            assert!(bp.files.iter().any(|(p, _)| p == script), "{script}");
        }
    }

    /// An aircraft is run with the trains, pitches and banks about its main wheels,
    /// and has a seat for a player who wants to fly it.
    #[test]
    fn an_aircraft_banks_pitches_and_folds_its_wheels() {
        let mut n = 0;
        let (seat, data) = pilot(Airframe::Bizjet, 1.0);
        assert_eq!(data["fixedGear"], false);
        assert!(data["seat"].as_f64().unwrap() > Airframe::Bizjet.seats_m().1);
        assert_eq!(pilot(Airframe::Light, 1.0).1["fixedGear"], true);
        let plane = Body {
            name: "train_plane_bizjet_jw".to_string(),
            fleet: Fleet::Plane,
            look: Look::plain("plane_bizjet", "jw", "minecraft:white_concrete"),
            size: 1.0,
            ride: Some(seat),
            parts: Vec::new(),
        };
        let addon = build(&json!({ "cars": null, "trains": null }), &[plane], || {
            n += 1;
            format!("00000000-0000-4000-8000-{n:012}")
        });
        let (bp, rp) = (&addon.behavior, &addon.resources);
        assert!(!file(bp, "scripts/flight.js").is_empty());
        let entity = json(bp, "entities/train_plane_bizjet_jw.json");
        let components = &entity["minecraft:entity"]["components"];
        assert_eq!(components["minecraft:rideable"]["seat_count"], 1);
        assert_eq!(
            components["minecraft:rideable"]["seats"][0]["third_person_camera_radius"],
            seat.camera_radius.unwrap()
        );
        assert_eq!(
            components["minecraft:rideable"]["seats"][0]["position"],
            json!([0.0, seat.up, 0.0])
        );
        assert_eq!(
            components["minecraft:custom_hit_test"]["hitboxes"][0]["width"],
            seat.width
        );
        let description = &entity["minecraft:entity"]["description"];
        assert_eq!(description["properties"]["arnis:bank"]["client_sync"], true);
        assert_eq!(description["properties"]["arnis:gear"]["default"], true);
        assert_eq!(
            description["properties"]["arnis:pitch"]["range"],
            json!([-450, 450])
        );
        let family = &entity["minecraft:entity"]["components"]["minecraft:type_family"]["family"];
        assert_eq!(
            family[0], "arnis_train",
            "the trains' script finds it by this"
        );
        let client = json(rp, "entity/train_plane_bizjet_jw.entity.json");
        let description = &client["minecraft:client_entity"]["description"];
        assert_eq!(
            description["render_controllers"][0],
            "controller.render.arnis.plane"
        );
        assert_eq!(description["animations"]["pitch"], PITCH_ANIMATION);
        assert_eq!(description["scripts"]["animate"][0], "pitch");
        // Every bone hangs from the one the pitch turns, and the gear is in bones the
        // render controller hides.
        let geometry = description["geometry"]["default"].as_str().unwrap();
        let geo = json(
            rp,
            &format!(
                "models/entity/{}.geo.json",
                geometry.trim_start_matches("geometry.")
            ),
        );
        let bones = geo["minecraft:geometry"][0]["bones"].as_array().unwrap();
        assert_eq!(bones[0]["name"], PITCH_BONE);
        // It turns about the main wheels, let down under the entity with the model.
        assert_eq!(
            bones[0]["pivot"],
            json!([0, -vehicle_models::LIFT * 16.0, 0])
        );
        assert!(bones[1..].iter().all(|b| b["parent"] == PITCH_BONE));
        assert!(bones
            .iter()
            .any(|b| b["name"].as_str().unwrap().starts_with("gear")));
        let controllers = json(
            rp,
            "render_controllers/arnis_vehicles.render_controllers.json",
        );
        let hidden =
            &controllers["render_controllers"]["controller.render.arnis.plane"]["part_visibility"];
        assert_eq!(hidden[0]["gear*"], "q.property('arnis:gear')");
        let animations = json(rp, "animations/arnis_wheels.animation.json");
        let turn = &animations["animations"][PITCH_ANIMATION]["bones"][PITCH_BONE]["rotation"];
        assert_eq!(turn[0], "-0.1 * q.property('arnis:pitch')");
        assert_eq!(turn[2], "-0.1 * q.property('arnis:bank')");
    }

    #[test]
    fn the_data_module_survives_quotes_and_line_breaks() {
        let data = json!({ "name": "O'Brien \\ \"x\"\n\u{2028}" });
        let text = data_module(&data);
        assert!(text.starts_with("export const DATA = JSON.parse('"));
        let inner = text
            .trim_start_matches("export const DATA = JSON.parse('")
            .trim_end_matches("');\n");
        // Undo the JS string escapes, then it must be the JSON again.
        let mut unescaped = String::new();
        let mut chars = inner.chars();
        while let Some(c) = chars.next() {
            if c != '\\' {
                assert_ne!(c, '\'', "an unescaped quote ends the string");
                unescaped.push(c);
                continue;
            }
            match chars.next().unwrap() {
                'n' => unescaped.push('\n'),
                'r' => unescaped.push('\r'),
                'u' => {
                    let hex: String = chars.by_ref().take(4).collect();
                    unescaped.push(char::from_u32(u32::from_str_radix(&hex, 16).unwrap()).unwrap());
                }
                other => unescaped.push(other),
            }
        }
        assert_eq!(serde_json::from_str::<Value>(&unescaped).unwrap(), data);
        assert!(!inner.contains('\n') && !inner.contains('\u{2028}'));
    }

    #[test]
    fn uuids_are_version_4() {
        let id = new_uuid();
        assert_eq!(id.len(), 36);
        assert_eq!(&id[14..15], "4");
        assert!(matches!(&id[19..20], "8" | "9" | "a" | "b"));
        assert_ne!(id, new_uuid());
    }
}
