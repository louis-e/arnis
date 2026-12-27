//! An optional first-join camera for new Java Earth worlds. Only the modern
//! overlays carry assets or entry points, so older clients get a normal spawn.
mod assets;
mod camera;
mod imagery;
mod surface;
mod timeline;

use crate::args::Args;
use crate::coordinate_system::geographic::LLBBox;
use crate::projection::ProjectionSpec;
use serde_json::json;
use std::{fs, path::Path};

const PACK: &str = "arnis_orbit";
const R: f64 = 6_378_137.;
/// Width in metres of each successively finer view, starting with the globe.
const WIDTH: [f64; 11] = [
    0., 8_000_000., 3_000_000., 1_050_000., 350_000., 117_000., 39_000., 13_000., 4300., 1450.,
    484.,
];
const ANGLE: f64 = 360. / 256.;
const CROSSOVER: i32 = 212;
const END: i32 = 336;
const WAIT: i32 = 30;

struct Flight {
    start: [f64; 3],
    end: [f64; 3],
    yaw: f64,
    pitch: f64,
    scale: f64,
}

pub(crate) fn installed(world: &Path) -> bool {
    world
        .join("datapacks")
        .join(PACK)
        .join("pack.mcmeta")
        .is_file()
}

pub(crate) fn install(
    world: &Path,
    args: &Args,
    area: &LLBBox,
    extent: &crate::coordinate_system::cartesian::XZBBox,
    ground: &crate::ground::Ground,
    marker: Option<(i32, i32)>,
) -> Result<(), String> {
    use crate::coordinate_system::cartesian::XZPoint;
    // The usual corner spawn shows two edges of the world throughout the dive.
    let (x, z) = marker.unwrap_or_else(|| extent.center_spawn());
    let spec = ProjectionSpec::from_args(args);
    let (transform, rect) = spec.transformer(area)?;
    let bounds = spec.shaped(area, rect, args.shapes.as_ref())?;
    let surface = surface::Surface::read(world, x, z, args.scale)?;
    let flight = surface.flight(x, z, args.scale, marker.is_some(), |x, z| {
        extent
            .contains(&XZPoint::new(x, z))
            .then(|| ground.level(XZPoint::new(x - extent.min_x(), z - extent.min_z())))
    })?;
    let [cx, _, cz] = flight.start;
    let (u, v) = crate::map_transformation::rotate::rotate_xz_f64(
        cx - 0.5,
        cz - 0.5,
        -args.rotation,
        &bounds,
    );
    let (lat, lon) = transform.untransform_point_f64(u, v);
    if !lat.is_finite() || lat.abs() > 90. || !lon.is_finite() {
        return Err("Invalid geographic target".into());
    }
    let maps = imagery::Maps::fetch(lat, lon);
    let textures = maps.render(&flight, &surface, args.rotation)?;
    let files = assets::pack(&flight, textures);
    let location = crate::world_utils::level_name(world)
        .and_then(|n| n.split_once(": ").map(|(_, a)| a.to_owned()))
        .unwrap_or_else(|| {
            let (x, z) = crate::map_transformation::rotate::rotate_xz_f64(
                flight.end[0] - 0.5,
                flight.end[2] - 0.5,
                -args.rotation,
                &bounds,
            );
            let (lat, lon) = transform.untransform_point_f64(x, z);
            let lon = (lon + 180.).rem_euclid(360.) - 180.;
            format!("{lat:.4}°   {lon:.4}°")
        });
    write(
        world,
        &flight,
        &location,
        &files,
        args.mc_version.resource_pack_format(),
    )?;
    let [x, y, z] = flight.end;
    crate::world_utils::set_spawn_in_level_dat(world, x.floor() as i32, y as i32, z.floor() as i32)
}

fn write(
    world: &Path,
    flight: &Flight,
    location: &str,
    files: &[(String, Vec<u8>)],
    format: u32,
) -> Result<(), String> {
    let pack = world.join("datapacks").join(PACK);
    if pack.exists() {
        return Err(format!("{PACK} already exists"));
    }
    // Publish the entry points only after all assets and functions are ready.
    let staging = world.join(".arnis_orbit.tmp");
    fs::create_dir(&staging).map_err(|e| e.to_string())?;
    let result = (|| -> Result<(), String> {
        // The compatibility overlay keeps the legacy `formats` field valid
        // on both sides of the format 82 metadata change.
        let meta = json!({
            "pack":{"pack_format":61,"supported_formats":[61,999],"min_format":61,
              "max_format":[999,0],"description":"Arnis • From Orbit"},
            "overlays":{"entries":[
                {"directory":"ov61","formats":[61,999],"min_format":61,"max_format":[999,0]},
                {"directory":"ov129","formats":[129,999],"min_format":129,"max_format":[999,0]}
            ]}
        });
        fs::write(staging.join("pack.mcmeta"), meta.to_string()).map_err(|e| e.to_string())?;
        let compat = staging.join("ov61/data/arnis/function");
        fs::create_dir_all(&compat).map_err(|e| e.to_string())?;
        fs::write(
            compat.join("replay.mcfunction"),
            "tellraw @s \"From Orbit requires Minecraft Java 26.4.1 or later.\"\n",
        )
        .map_err(|e| e.to_string())?;
        for (path, body) in timeline::files(flight, location) {
            let path = staging.join("ov129/data").join(path);
            fs::create_dir_all(path.parent().unwrap()).map_err(|e| e.to_string())?;
            fs::write(path, body).map_err(|e| e.to_string())?;
        }
        let resources = files.iter().collect::<Vec<_>>();
        super::resources::install(world, false, &resources, format)?;
        fs::create_dir_all(pack.parent().unwrap()).map_err(|e| e.to_string())?;
        fs::rename(&staging, &pack).map_err(|e| e.to_string())?;
        crate::world_utils::enable_datapack_in_level_dat(world, PACK)
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(&staging);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn route() -> Flight {
        Flight {
            start: [-42.5, 118., 0.5],
            end: [2.5, 23., 0.5],
            yaw: -90.,
            pitch: -14.0625,
            scale: 1.,
        }
    }

    #[test]
    fn camera_arrives_at_eye_height_and_cleans_up_every_mode() {
        let f = route();
        let (first, pitch) = f.camera(0.);
        assert_eq!((first, pitch), (f.start, 90.));
        let (last, pitch) = f.camera(1.);
        assert_eq!(last, [2.5, 24.62, 0.5]);
        assert_eq!(pitch, f.pitch);
        assert!(f.layers(CROSSOVER + 2).is_empty());
        let files = timeline::files(&f, "Test\nkill @a")
            .into_iter()
            .collect::<BTreeMap<_, _>>();
        let land = &files["arnis/function/orbit/land.mcfunction"];
        assert!(!land.contains("\nkill @a"));
        assert!(land.contains("kill @e[tag=arnis.orbit.fx]"));
        for mode in ["survival", "creative", "spectator", "adventure"] {
            assert!(land.contains(&format!("gamemode {mode} @s[tag=arnis.orbit.{mode}]")));
        }
        for (path, body) in &files {
            if path.ends_with(".json") {
                serde_json::from_str::<serde_json::Value>(body).unwrap();
            }
            for line in body.lines() {
                if let Some((_, target)) = line.rsplit_once("function arnis:") {
                    assert!(
                        files.contains_key(&format!("arnis/function/{target}.mcfunction")),
                        "{path} calls missing {target}"
                    );
                }
            }
        }
    }

    #[test]
    fn foreign_resources_prevent_activation() {
        let dir = tempfile::tempdir().unwrap();
        let world = dir.path();
        let pack = world.join("resources.zip");
        fs::write(&pack, b"existing").unwrap();
        assert!(write(world, &route(), "Test", &[("sample".into(), vec![1])], 46).is_err());
        assert_eq!(fs::read(pack).unwrap(), b"existing");
        assert!(!installed(world));
        assert!(!world.join(".arnis_orbit.tmp").exists());
    }

    #[test]
    fn only_modern_overlays_enable_the_camera() {
        let dir = tempfile::tempdir().unwrap();
        let world = dir.path();
        fs::write(
            world.join("level.dat"),
            include_bytes!("../../../assets/minecraft/level.dat"),
        )
        .unwrap();
        let f = route();
        let art = assets::pack(&f, vec![vec![]; WIDTH.len()]);
        write(world, &f, "Test", &art, 46).unwrap();
        assert!(installed(world));
        let data = world.join("datapacks").join(PACK);
        let tick = "data/minecraft/tags/function/tick.json";
        assert!(data.join("ov129").join(tick).is_file());
        assert!(!data.join(tick).exists() && !data.join("ov61").join(tick).exists());
        let meta: serde_json::Value =
            serde_json::from_slice(&fs::read(data.join("pack.mcmeta")).unwrap()).unwrap();
        let mut archive =
            zip::ZipArchive::new(fs::File::open(world.join("resources.zip")).unwrap()).unwrap();
        let resources: serde_json::Value =
            serde_json::from_reader(archive.by_name("pack.mcmeta").unwrap()).unwrap();
        for (meta, legacy, modern) in [(meta, 61, 129), (resources, 46, 104)] {
            let entries = &meta["overlays"]["entries"];
            assert_eq!(entries[0]["min_format"], legacy);
            assert_eq!(entries[1]["min_format"], modern);
        }
        assert!(archive
            .by_name("ov104/assets/arnis/items/orbit/earth.json")
            .is_ok());
    }
}
