//! Moving attractions and lifts in the Java extras pack.
//!
//! Every part follows a closed path on a common clock, shared between players and
//! preserved across /reload. A chairlift can have many chairs, but its poses are
//! written only once. There is no permanent controller entity at the station: a
//! player midway up the mountain sees chairs even when both ends are unloaded.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write;
use std::sync::Arc;

#[derive(Clone, Debug, Default)]
pub(crate) struct Ride {
    pub parts: Vec<Part>,
    /// Files in the world's resource pack, including their assets/ prefix.
    pub assets: Vec<(String, Vec<u8>)>,
}

#[derive(Clone, Debug)]
pub(crate) struct Part {
    pub model: String,
    pub scale: f64,
    /// Ticks between poses, also the display's interpolation duration.
    pub interval: u32,
    pub poses: Arc<Vec<Pose>>,
    /// First index in the shared loop.
    pub phase: usize,
    pub seat: Option<Seat>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Pose {
    pub x: f64,
    pub y: f64,
    pub z: f64,
    /// Unit quaternion in world axes (x, y, z, w).
    pub rotation: [f64; 4],
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Seat {
    /// Mount and bottom of the click box, in blocks above the model origin.
    pub offset: f64,
    pub width: f64,
    pub height: f64,
}

const VIEW: i64 = 192;
// A shorter line than Minecraft's 32k command limit even at the world border.
const POSES_PER_LINE: usize = 128;

fn file(name: &str, body: impl Into<String>) -> (String, String) {
    (
        format!("data/arnis/function/rides/{name}.mcfunction"),
        body.into(),
    )
}

/// Keep one fractional digit in horizontal coordinates. Whole-number absolute
/// coordinates substituted into 'execute positioned' get half a block added.
fn coord(v: f64) -> String {
    let n = format!("{v:.3}");
    let n = n.trim_end_matches('0');
    if n.ends_with('.') {
        format!("{n}0")
    } else {
        n.to_string()
    }
}

fn quaternion([x, y, z, w]: [f64; 4]) -> String {
    format!("[{x:.6}f,{y:.6}f,{z:.6}f,{w:.6}f]")
}

#[derive(Clone, Copy)]
struct Path {
    id: usize,
    rotating: bool,
    radius: f64,
    min: [f64; 3],
    max: [f64; 3],
}

impl Path {
    /// Path storage is only written at load. Keep the small, frequently updated
    /// macro arguments in a separate storage from these potentially long lists.
    fn write(load: &mut String, id: usize, poses: &[Pose]) -> Self {
        let mut path = Self {
            id,
            rotating: false,
            radius: 1.0,
            min: [f64::INFINITY; 3],
            max: [f64::NEG_INFINITY; 3],
        };
        let mut prev = poses.last().expect("non-empty loop");
        for p in poses {
            for (i, v) in [p.x, p.y, p.z].into_iter().enumerate() {
                path.min[i] = path.min[i].min(v);
                path.max[i] = path.max[i].max(v);
            }
            path.radius = path
                .radius
                .max((p.x - prev.x).hypot(p.z - prev.z).hypot(p.y - prev.y) + 1.0);
            path.rotating |= p.rotation != prev.rotation;
            prev = p;
        }
        let _ = writeln!(
            load,
            "scoreboard players set #n{id} arnis.ride {}\ndata modify storage arnis:rides p{id} set value []",
            poses.len()
        );
        for chunk in poses.chunks(POSES_PER_LINE) {
            let _ = writeln!(
                load,
                "data modify storage arnis:ride tmp set value [{}]\n\
                 data modify storage arnis:rides p{id} append from storage arnis:ride tmp[]",
                chunk
                    .iter()
                    .map(|p| {
                        let rotation = if path.rotating {
                            format!(",q:{}", quaternion(p.rotation))
                        } else {
                            String::new()
                        };
                        format!(
                            "{{x:\"{}\",y:\"{}\",z:\"{}\"{rotation}}}",
                            coord(p.x),
                            coord(p.y),
                            coord(p.z)
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(",")
            );
        }
        path
    }

    fn area(&self) -> String {
        let [x, y, z] = self.min.map(|v| v.floor() as i64 - VIEW);
        let [u, v, w] = self.max.map(|v| v.ceil() as i64 + VIEW);
        format!(
            "@a[x={x},y={y},z={z},dx={},dy={},dz={}]",
            u - x,
            v - y,
            w - z
        )
    }
}

/// Compile the selectors once for each part. Only the changing quaternion needs
/// a macro at run time. Each entity can return from an unloaded chunk separately:
/// renew a single nearest copy of each and let the sweep retire the others.
fn draw(part: &Part, id: usize, path: Path, ticks: u32) -> String {
    let scale = part.scale;
    let radius = path.radius.ceil() as u32;
    let pick = |kind: &str| {
        format!("@e[type={kind},tag=arnis.ri{id},distance=..{radius},sort=nearest,limit=1]")
    };
    let body = pick("item_display");
    let (prefix, rotation, update) = if path.rotating {
        (
            "$",
            "$(q)".to_string(),
            "rotate with storage arnis:ride part",
        )
    } else {
        ("", quaternion(part.poses[0].rotation), "move")
    };
    let mut draw = format!(
        "{prefix}execute unless entity {body} run summon item_display ~ ~ ~ {{Tags:[\"arnis.ride\",\"arnis.ri{id}\"],\
         item:{{id:\"minecraft:stone\",count:1,components:{{\"minecraft:item_model\":\"{}\"}}}},\
         teleport_duration:{ticks},interpolation_duration:{ticks},view_range:5f,\
         transformation:{{translation:[0f,0f,0f],scale:[{scale:.5}f,{scale:.5}f,{scale:.5}f],\
         left_rotation:{rotation},right_rotation:[0f,0f,0f,1f]}}}}\n\
         execute as {body} run function arnis:rides/{update}\n",
        part.model,
    );
    if let Some(Seat {
        offset,
        width,
        height,
    }) = part.seat
    {
        let mount = pick("block_display");
        let hit = pick("interaction");
        let _ = writeln!(
            draw,
            "execute positioned ~ ~{offset:.3} ~ unless entity {mount} run summon block_display ~ ~ ~ {{Tags:[\"arnis.ride\",\"arnis.ri{id}\"],teleport_duration:{ticks}}}\n\
             execute positioned ~ ~{offset:.3} ~ unless entity {hit} run summon interaction ~ ~ ~ {{Tags:[\"arnis.ride\",\"arnis.ri{id}\"],width:{width:.3}f,height:{height:.3}f}}\n\
             execute positioned ~ ~{offset:.3} ~ as {mount} run function arnis:rides/move\n\
             execute positioned ~ ~{offset:.3} ~ as {hit} run function arnis:rides/box {{id:{id}}}"
        );
    }
    draw
}

pub(crate) fn functions(rides: &[&Ride]) -> Vec<(String, String)> {
    let mut out = vec![
        file("sample", include_str!("rides/sample.mcfunction")),
        file("move", include_str!("rides/move.mcfunction")),
        file("rotate", include_str!("rides/rotate.mcfunction")),
        file("box", include_str!("rides/box.mcfunction")),
        file("board", include_str!("rides/board.mcfunction")),
        file("click", include_str!("rides/click.mcfunction")),
        file("mount", include_str!("rides/mount.mcfunction")),
        file("rider", include_str!("rides/rider.mcfunction")),
        file("fall", include_str!("rides/fall.mcfunction")),
        file("sweep", include_str!("rides/sweep.mcfunction")),
        file("hint", include_str!("rides/hint.mcfunction")),
        (
            "data/arnis/advancement/rides/board.json".into(),
            include_str!("rides/board.json").into(),
        ),
    ];
    let mut load = String::from(include_str!("rides/load.mcfunction"));
    let mut tick = String::from(include_str!("rides/tick.mcfunction"));
    out.push(file("place", format!(
        "$execute positioned $(x) $(y) $(z) if loaded ~ ~ ~ if entity @a[distance=..{VIEW}] run function arnis:rides/d$(id) with storage arnis:ride part\n"
    )));
    // IDs follow registration order, never pointer or hash order.
    let mut paths = HashMap::new();
    let mut groups = BTreeMap::<u32, BTreeMap<u32, String>>::new();
    let mut next_part = 0usize;
    for (r, ride) in rides.iter().enumerate() {
        let mut runs = BTreeMap::<u32, String>::new();
        let mut bounds: Option<Path> = None;
        for part in &ride.parts {
            if part.poses.is_empty() {
                continue;
            }
            let ticks = part.interval.clamp(1, 20);
            let next = paths.len();
            let path = *paths
                .entry(Arc::as_ptr(&part.poses))
                .or_insert_with(|| Path::write(&mut load, next, &part.poses));
            let area = bounds.get_or_insert(path);
            for axis in 0..3 {
                area.min[axis] = area.min[axis].min(path.min[axis]);
                area.max[axis] = area.max[axis].max(path.max[axis]);
            }
            out.push(file(
                &format!("d{next_part}"),
                draw(part, next_part, path, ticks),
            ));
            let run = runs.entry(ticks).or_default();
            let _ = writeln!(
                run,
                "scoreboard players operation #i arnis.ride = #frame{ticks} arnis.ride\n\
                 scoreboard players add #i arnis.ride {}\n\
                 scoreboard players operation #i arnis.ride %= #n{} arnis.ride\n\
                 data modify storage arnis:ride part set value {{id:{next_part},path:{}}}\n\
                 execute store result storage arnis:ride part.i int 1 run scoreboard players get #i arnis.ride\n\
                 function arnis:rides/sample with storage arnis:ride part",
                part.phase % part.poses.len(), path.id, path.id
            );
            next_part += 1;
        }
        if let Some(bounds) = bounds {
            for (ticks, run) in runs {
                let name = format!("r{r}_{ticks}");
                out.push(file(&name, run));
                // Spread a park's rides over the interval, without separating
                // the parts of any ride or making their clocks drift apart.
                let slot = ticks - (r % ticks as usize) as u32;
                let _ = writeln!(
                    groups.entry(ticks).or_default().entry(slot).or_default(),
                    "execute if entity {} run function arnis:rides/{name}",
                    bounds.area()
                );
            }
        }
    }
    for (ticks, mut groups) in groups {
        let _ = writeln!(
            load,
            "scoreboard players add #frame{ticks} arnis.ride 0\nscoreboard players add #t{ticks} arnis.ride 0"
        );
        let _ = writeln!(tick, "scoreboard players add #t{ticks} arnis.ride 1");
        let last = groups.remove(&ticks).unwrap_or_default();
        for (slot, group) in groups {
            let name = format!("t{ticks}_{slot}");
            let _ = writeln!(tick, "execute if score #t{ticks} arnis.ride matches {slot} run function arnis:rides/{name}");
            out.push(file(&name, group));
        }
        let _ = writeln!(tick, "execute if score #t{ticks} arnis.ride matches {ticks}.. run function arnis:rides/t{ticks}");
        out.push(file(
            &format!("t{ticks}"),
            format!(
                "scoreboard players set #t{ticks} arnis.ride 0\n\
                 {last}scoreboard players add #frame{ticks} arnis.ride 1\n"
            ),
        ));
    }
    load.push_str("data remove storage arnis:ride tmp\n");
    out.push(file("load", load));
    out.push(file("tick", tick));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chair() -> Part {
        let start = Pose {
            x: -41.0,
            y: 66.125,
            z: 124.0,
            rotation: [0.0, 0.0, 0.0, 1.0],
        };
        Part {
            model: "arnis:chair".into(),
            scale: 1.5,
            interval: 4,
            poses: Arc::new(vec![start, Pose { x: -40.0, ..start }]),
            phase: 0,
            seat: Some(Seat {
                offset: -0.5,
                width: 1.2,
                height: 1.5,
            }),
        }
    }

    fn get<'a>(files: &'a [(String, String)], name: &str) -> &'a str {
        let path = format!("data/arnis/function/rides/{name}.mcfunction");
        &files.iter().find(|(p, _)| p == &path).unwrap().1
    }

    #[test]
    fn loop_is_shared_but_seats_have_independent_phases_and_click_targets() {
        let first = chair();
        let second = Part {
            phase: 3,
            ..first.clone()
        };
        let ride = Ride {
            parts: vec![first, second],
            ..Ride::default()
        };
        let files = functions(&[&ride]);
        let load = get(&files, "load");
        assert_eq!(load.matches(" append from storage ").count(), 1);
        assert!(load.contains(r#"{x:"-41.0",y:"66.125",z:"124.0"}"#));
        assert!(!load.contains(",q:"));
        let run = get(&files, "r0_4");
        for (i, phase) in [(0, 0), (1, 1)] {
            assert!(run.contains(&format!("add #i arnis.ride {phase}")));
            assert!(run.contains(&format!("{{id:{i},path:0}}")));
            let draw = get(&files, &format!("d{i}"));
            assert!(draw.contains(&format!("tag=arnis.ri{i}")));
            assert!(draw.contains(&format!("function arnis:rides/box {{id:{i}}}")));
            assert_eq!(draw.matches("teleport_duration:4").count(), 2);
            assert!(!draw.contains("rides/rotate"));
        }
        assert!(get(&files, "click").contains("on target"));
        assert!(get(&files, "mount").contains("tag=arnis.ri$(id)"));
        assert!(get(&files, "mount").contains("on passengers run return 0"));
        assert!(get(&files, "sweep").contains("tag=!arnis.ride_hint"));
        assert!(get(&files, "hint").contains("key.use"));
        for action in ["hint", "mount"] {
            assert!(get(&files, action).contains("tag @s add arnis.ride_hint"));
        }
    }

    #[test]
    fn rides_are_staggered_but_their_parts_stay_together_on_reload() {
        let ride = Ride {
            parts: vec![chair(), chair()],
            ..Ride::default()
        };
        let files = functions(&[&ride, &ride]);
        assert_eq!(files, functions(&[&ride, &ride]));
        assert!(get(&files, "load").contains("add #frame4 arnis.ride 0"));
        for (r, slot) in [(0, "t4"), (1, "t4_3")] {
            let group = get(&files, slot);
            assert!(group.contains("if entity @a[x="));
            assert!(group.contains(&format!("function arnis:rides/r{r}_4")));
            assert_eq!(
                get(&files, &format!("r{r}_4")).matches("= #frame4").count(),
                2
            );
        }
        assert!(get(&files, "place").contains("if loaded ~ ~ ~ if entity @a[distance="));
        assert!(files.iter().all(|(_, body)| !body.contains("forceload")));
    }

    #[test]
    fn long_rotating_paths_fit_in_commands_and_trim_has_no_seat() {
        let mut part = chair();
        part.seat = None;
        let path = Arc::make_mut(&mut part.poses);
        path.resize(
            POSES_PER_LINE + 1,
            Pose {
                x: -29_000_000.0,
                y: -1024.0,
                z: 29_000_000.0,
                rotation: [0.5, -0.5, 0.5, -0.5],
            },
        );
        let ride = Ride {
            parts: vec![part],
            ..Ride::default()
        };
        let files = functions(&[&ride]);
        assert_eq!(
            get(&files, "load").matches(" append from storage ").count(),
            2
        );
        let draw = get(&files, "d0");
        assert!(draw.contains("left_rotation:$(q)"));
        assert!(!draw.contains("interaction"));
        for (path, body) in files {
            for line in body.lines().filter(|l| !l.starts_with('#')) {
                assert!(line.len() < 32_000, "{path}");
                assert_eq!(line.starts_with('$'), line.contains("$("), "{path}: {line}");
            }
        }
    }
}
