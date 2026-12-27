//! Compile camera and display motion into sparse, two-tick keyframes. Only
//! the active viewer pays for the timeline, and Minecraft interpolates between
//! poses. No forced chunks, game rule changes or scheduled callbacks.
use super::{Flight, CROSSOVER, END, WAIT};
use serde_json::json;
use std::collections::BTreeMap;

const CAM: &str = "@e[type=block_display,tag=arnis.orbit.cam,limit=1]";
const MODE: &[&str] = &["creative", "adventure", "survival", "spectator"];

fn summon(k: &str, tr: &str, position: &str) -> String {
    format!(
        r#"summon item_display {position} {{Tags:["arnis.orbit.fx","arnis.orbit.{k}"],billboard:"center",item_display:"none",view_range:3f,brightness:{{sky:15,block:15}},teleport_duration:2,item:{{id:"minecraft:stone",count:1,components:{{"minecraft:item_model":"arnis:orbit/{k}"}}}},transformation:{tr}}}"#
    )
}
fn sound(name: &str, volume: f64, pitch: f64) -> String {
    format!("execute at @s run playsound minecraft:{name} ambient @s ~ ~ ~ {volume} {pitch}")
}

fn frames(f: &Flight, position: &str) -> BTreeMap<i32, Vec<String>> {
    let mut cues = BTreeMap::<i32, Vec<String>>::new();
    let yaw = f.yaw;
    cues.insert(10, vec![format!("spectate {CAM} @s")]);
    // Reattach after chunk loading, while both cameras are stationary.
    cues.insert(
        100,
        vec![
            "spectate @e[type=block_display,tag=arnis.orbit.reserve,limit=1] @s".into(),
            format!("kill {CAM}"),
            "tag @e[tag=arnis.orbit.reserve] add arnis.orbit.cam".into(),
            "tag @e[tag=arnis.orbit.reserve] remove arnis.orbit.reserve".into(),
        ],
    );
    cues.insert(
        WAIT + 86,
        vec![format!("data merge entity {CAM} {{teleport_duration:32}}")],
    );
    cues.insert(WAIT + 90, vec![format!("tp {CAM} {position} {yaw} 90")]);
    cues.insert(
        WAIT + 140,
        vec![format!("data merge entity {CAM} {{teleport_duration:2}}")],
    );
    cues.insert(WAIT+CROSSOVER-7,vec![
        "title @s clear".into(),"title @s times 7 3 14".into(),
        r##"title @s title {"text":"\ue012","font":"arnis:diffusion","shadow_color":0,"color":"#e3eaf0"}"##.into()
    ]);
    cues.insert(WAIT+34,vec![r##"title @s actionbar [{"keybind":"key.sneak","color":"#999999"},{"text":"  ·  Skip","color":"#999999"}]"##.into()]);
    for (tick, name, v, p) in [
        (14, "block.beacon.activate", 0.18, 0.56),
        (111, "item.elytra.flying", 0.27, 0.55),
        (174, "item.elytra.flying", 0.36, 0.74),
        (211, "entity.breeze.slide", 0.34, 0.66),
        (222, "item.elytra.flying", 0.43, 0.69),
    ] {
        cues.entry(tick).or_default().push(sound(name, v, p));
    }
    let mut here = f.layers(0);
    for t in (0..END).step_by(2) {
        let line = cues.entry(WAIT + t).or_default();
        if t <= CROSSOVER {
            let after = f.layers(t + 2);
            for k in here.keys().filter(|k| !after.contains_key(*k)) {
                line.push(format!("kill @e[type=item_display,tag=arnis.orbit.{k}]"));
            }
            for (k, tr) in &after {
                if !here.contains_key(k) {
                    line.push(summon(k, tr, position));
                } else if here.get(k) != Some(tr) {
                    line.push(format!("data merge entity @e[type=item_display,tag=arnis.orbit.{k},limit=1] {{start_interpolation:0,interpolation_duration:2,transformation:{tr}}}"));
                }
            }
            here = after;
        }
        if t >= CROSSOVER {
            let ([x, y, z], pitch) =
                f.camera(f64::from(t + 2 - CROSSOVER) / f64::from(END - CROSSOVER));
            line.push(format!("tp {CAM} {x:.5} {y:.5} {z:.5} {yaw:.6} {pitch:.6}"));
        }
    }
    cues
}

pub(super) fn files(f: &Flight, location: &str) -> Vec<(String, String)> {
    let mut files = Vec::new();
    for event in ["load", "tick"] {
        files.push((
            format!("minecraft/tags/function/{event}.json"),
            json!({"values":[format!("arnis:orbit/{event}")]}).to_string(),
        ));
    }
    files.push(("arnis/predicate/orbit_skip.json".into(),json!({
        "type":"minecraft:entity_properties","entity":"this","predicate":{"minecraft:type_specific/player":{"input":{"sneak":true}}}
    }).to_string()));
    let mut function = |name: &str, commands: Vec<String>| {
        files.push((
            format!("arnis/function/{name}.mcfunction"),
            commands.join("\n") + "\n",
        ));
    };
    // Mark an interrupted showing for immediate recovery on rejoin or reload.
    function(
        "orbit/load",
        vec![
            "scoreboard objectives add ar_orbit dummy".into(),
            "scoreboard players set #running ar_orbit 0".into(),
        ],
    );
    function("orbit/tick",vec![
        "execute if score #running ar_orbit matches 1 unless entity @a[tag=arnis.orbit] run scoreboard players set #running ar_orbit 0".into(),
        "execute unless score #seen ar_orbit matches 1 as @a[limit=1] at @s if dimension minecraft:overworld run function arnis:replay".into(),
        "execute as @a[tag=arnis.orbit] at @s run function arnis:orbit/camera".into(),
    ]);
    function(
        "skip",
        vec!["execute if entity @s[tag=arnis.orbit] at @s run function arnis:orbit/land".into()],
    );
    let [x, y, z] = f.start;
    let pos = format!("{x} {y} {z}");
    let yaw = f.yaw;
    let mut start = vec![
        "execute unless entity @s[type=player] run return 0".into(),
        "execute unless dimension minecraft:overworld run return 0".into(),
        "execute if entity @a[tag=arnis.orbit] run return 0".into(),
        "scoreboard players set #seen ar_orbit 1".into(),
        "scoreboard players set #running ar_orbit 1".into(),
        "tag @s add arnis.orbit".into(),
    ];
    for mode in MODE {
        start.push(format!("tag @s[gamemode={mode}] add arnis.orbit.{mode}"));
    }
    start.extend([
        "gamemode spectator @s".into(),
        "kill @e[tag=arnis.orbit.fx]".into(),
        format!("tp @s {x} {} {z} {yaw} 26.71875", y - 1.62),
    ]);
    for id in ["cam", "reserve"] {
        start.push(format!(r#"summon block_display {pos} {{Tags:["arnis.orbit.fx","arnis.orbit.{id}"],Rotation:[{yaw}f,26.71875f],teleport_duration:2,view_range:5f}}"#));
    }
    start.push("scoreboard players set @s ar_orbit 0".into());
    start.extend(f.layers(0).iter().map(|(k, tr)| summon(k, tr, &pos)));
    function("replay", start);

    let [lx, ly, lz] = f.end;
    let mut land = vec![
        "spectate".into(),
        "stopsound @s ambient minecraft:item.elytra.flying".into(),
        "tag @s remove arnis.orbit".into(),
        "kill @e[tag=arnis.orbit.fx]".into(),
        format!(
            "execute in minecraft:overworld run tp @s {lx} {ly} {lz} {yaw} {}",
            f.pitch
        ),
    ];
    for mode in MODE {
        land.push(format!("gamemode {mode} @s[tag=arnis.orbit.{mode}]"));
        land.push(format!("tag @s remove arnis.orbit.{mode}"));
    }
    land.extend([
        "scoreboard players reset @s ar_orbit".into(),
        "scoreboard players set #running ar_orbit 0".into(),
        "title @s clear".into(),
        "title @s reset".into(),
        format!(
            "title @s actionbar {}",
            json!({"text":location,"color":"white","italic":false})
        ),
        sound("block.amethyst_block.chime", 0.32, 0.78),
    ]);
    function("orbit/land", land);

    let mut tick = vec![
        "execute unless score #running ar_orbit matches 1 run return run function arnis:orbit/land"
            .into(),
        "execute if predicate arnis:orbit_skip run return run function arnis:orbit/land".into(),
        format!("execute unless entity {CAM} run return run function arnis:orbit/land"),
        "scoreboard players add @s ar_orbit 1".into(),
        format!(
            "execute if score @s ar_orbit matches {}.. run return run function arnis:orbit/land",
            WAIT + END + 6
        ),
    ];
    let mut seconds = BTreeMap::<i32, Vec<String>>::new();
    for (t, commands) in frames(f, &pos) {
        let name = format!("orbit/frame/{t}");
        function(&name, commands);
        seconds.entry(t / 20).or_default().push(format!(
            "execute if score @s ar_orbit matches {t} run function arnis:{name}"
        ));
    }
    for (s, commands) in seconds {
        let name = format!("orbit/second/{s}");
        function(&name, commands);
        tick.push(format!(
            "execute if score @s ar_orbit matches {}..{} run function arnis:{name}",
            s * 20,
            s * 20 + 19
        ));
    }
    function("orbit/camera", tick);
    files
}
