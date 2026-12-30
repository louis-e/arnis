//! The pack of a world written for 1.21.1: a base layer for 1.21.1 made from the one 1.21.4
//! runs, which moves to an overlay. Displays name their model by number, attributes by old ids.
//! A 1.20.1 world's pack also holds its files under the folder names 1.20.1 reads.

use crate::java_version::{attribute_before_1_21_2, JavaVersion, ModelNumbers};
use std::collections::HashMap;

/// The overlay that gives 1.21.4 and later the files the base layer has for 1.21.1.
pub const OVERLAY: (u32, &str) = (61, "ov61");

/// The overlay 1.21.2 and 1.21.3 read, by the formats it is read from, both ends in. It holds
/// the files whose attributes the base layer names the 1.21.1 way, by the names they took
/// then, and driving.
pub const OVERLAY_1_21_2: (u32, u32, &str) = (57, 60, "ov57");

/// Files that need 1.21.2, the first version to report the keys a player holds: driving. They
/// go to the overlays, and the base layer keeps the ones other files call, left empty.
const NEEDS_1_21_2: &[&str] = &[
    "data/arnis/function/cars/wheel/",
    "data/arnis/function/trains/flight/",
    "data/arnis/predicate/wheel/",
];
const CALLED: &[&str] = &[
    "data/arnis/function/cars/wheel/face.mcfunction",
    "data/arnis/function/cars/wheel/open.mcfunction",
    "data/arnis/function/cars/wheel/parking.mcfunction",
    "data/arnis/function/cars/wheel/tick.mcfunction",
    "data/arnis/function/cars/wheel/load.mcfunction",
    "data/arnis/function/trains/flight/load.mcfunction",
    "data/arnis/function/trains/flight/tick.mcfunction",
];

/// The overlay that gives 1.20.5 and 1.20.6, which read the folder names of 1.20.1 and the
/// items of 1.21.1, the 1.21.1 files under those names.
pub const COMPONENT_OVERLAY: (u32, u32, &str) = (41, 47, "ov41");

/// Base files 1.21.1 runs in a version of their own, where a model comes in by a macro.
pub const BASE: &[(&str, &[u8])] = static_files![
    "v48/data/arnis/function/cars/respawn_colour.mcfunction",
    "v48/data/arnis/function/cars/respawn_body.mcfunction",
    "v48/data/arnis/function/trains/air_gear0.mcfunction",
    "v48/data/arnis/function/trains/air_gear1.mcfunction",
];

/// Base files 1.20.1 runs in a version of their own, having no `return run`.
pub const BASE_1_20_1: &[(&str, &[u8])] = static_files![
    "v15/data/arnis/function/traffic/catch_up.mcfunction",
    "v15/data/arnis/function/util/ground_step.mcfunction",
];

const CAR_NETWORK: &str = "data/arnis/function/cars/network.mcfunction";

/// What the 1.21.1 layer needs beyond the files.
#[derive(Clone, Debug)]
pub struct Legacy {
    /// 1.21.1, or 1.20.1 for a pack that holds a 1.20.1 copy too.
    pub version: JavaVersion,
    pub numbers: ModelNumbers,
    /// The storage line that gives each car colour its model number, with cars.
    pub car_numbers: Option<String>,
}

/// `files` as 1.21.4 runs them, with the base layer made 1.21.1's and each base file that
/// changes kept for 1.21.4 and later in `OVERLAY`. A model id new to `numbers` gets the next one.
pub fn layer(
    files: Vec<(String, Vec<u8>)>,
    legacy: &Legacy,
    numbers: &mut ModelNumbers,
) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::with_capacity(files.len());
    let mut moved = Vec::new();
    let mut renamed = Vec::new();
    for (path, bytes) in files {
        if NEEDS_1_21_2.iter().any(|p| path.starts_with(p)) {
            if CALLED.contains(&path.as_str()) {
                out.push((
                    path.clone(),
                    b"# Driving reads the keys a player holds, which 1.21.1 does not report.\n"
                        .to_vec(),
                ));
            }
            let text = String::from_utf8_lossy(&bytes).into_owned();
            renamed.push((format!("{}/{path}", OVERLAY_1_21_2.2), text));
            moved.push((format!("{}/{path}", OVERLAY.1), bytes));
            continue;
        }
        if path.starts_with("ov") || path == "pack.mcmeta" || !path.ends_with(".mcfunction") {
            out.push((path, bytes));
            continue;
        }
        let mut text = match BASE
            .iter()
            .find(|(p, _)| p.strip_prefix("v48/") == Some(&path))
        {
            Some((_, own)) => String::from_utf8_lossy(own).into_owned(),
            None => {
                let numbered = numbered(&String::from_utf8_lossy(&bytes), numbers);
                let text = attributes(&numbered);
                if text != numbered {
                    renamed.push((format!("{}/{path}", OVERLAY_1_21_2.2), numbered));
                }
                text
            }
        };
        if path == CAR_NETWORK {
            if let Some(line) = &legacy.car_numbers {
                text.push_str(line);
            }
        }
        if text.as_bytes() != bytes.as_slice() {
            moved.push((format!("{}/{path}", OVERLAY.1), bytes));
        }
        out.push((path, text.into_bytes()));
    }
    out.extend(moved);
    out.extend(renamed.into_iter().map(|(p, t)| (p, t.into_bytes())));
    if legacy.version == JavaVersion::V1_20_1 {
        let old = before_1_21(&out);
        out.extend(old);
    }
    out
}

/// The folders 1.21 renamed, as (new, old) under a namespace.
const RENAMED: &[(&str, &str)] = &[
    ("function", "functions"),
    ("advancement", "advancements"),
    ("predicate", "predicates"),
    ("loot_table", "loot_tables"),
    ("item_modifier", "item_modifiers"),
    ("recipe", "recipes"),
    ("structure", "structures"),
    ("tags/function", "tags/functions"),
    ("tags/block", "tags/blocks"),
    ("tags/item", "tags/items"),
    ("tags/entity_type", "tags/entity_types"),
    ("tags/fluid", "tags/fluids"),
    ("tags/game_event", "tags/game_events"),
];

/// Where 1.20.1 reads a base file, or `None` for one it has no folder for.
pub(super) fn path_before_1_21(path: &str) -> Option<String> {
    let rest = path.strip_prefix("data/")?;
    let (namespace, rest) = rest.split_once('/')?;
    RENAMED.iter().find_map(|(new, old)| {
        let tail = rest.strip_prefix(new)?.strip_prefix('/')?;
        Some(format!("data/{namespace}/{old}/{tail}"))
    })
}

/// The base files again under the folder names 1.20.1 reads, as 1.20.1 runs them. 1.21 and
/// later read only the new names, and 1.20.1 only the old, so each finds its own; 1.20.5 and
/// 1.20.6 read the old names too, and get the 1.21.1 files under them from `COMPONENT_OVERLAY`.
fn before_1_21(files: &[(String, Vec<u8>)]) -> Vec<(String, Vec<u8>)> {
    // Functions taking arguments, by id: 1.20.1 has none, so each call with fixed ones gets a
    // function of its own with them filled in.
    let macros: HashMap<String, String> = files
        .iter()
        .filter(|(p, _)| !p.starts_with("ov") && p.ends_with(".mcfunction"))
        .filter_map(|(p, b)| {
            let text = String::from_utf8_lossy(b);
            let rest = p.strip_prefix("data/")?;
            let (namespace, rest) = rest.split_once("/function/")?;
            let id = format!("{namespace}:{}", rest.strip_suffix(".mcfunction")?);
            text.lines()
                .any(|l| l.starts_with('$'))
                .then(|| (id, text.into_owned()))
        })
        .collect();
    let mut filled = Filled::default();
    let mut out = Vec::new();
    for (path, bytes) in files.iter().filter(|(p, _)| !p.starts_with("ov")) {
        let Some(old) = path_before_1_21(path) else {
            continue;
        };
        out.push((format!("{}/{old}", COMPONENT_OVERLAY.2), bytes.clone()));
        let bytes = if path.ends_with(".mcfunction") {
            match BASE_1_20_1
                .iter()
                .find(|(p, _)| p.strip_prefix("v15/") == Some(path.as_str()))
            {
                Some((_, own)) => own.to_vec(),
                None => function_1_20_1(&String::from_utf8_lossy(bytes), &macros, &mut filled)
                    .into_bytes(),
            }
        } else if old.contains("/advancements/") {
            advancement_1_20_1(bytes)
        } else {
            bytes.clone()
        };
        out.push((old, bytes));
    }
    for (id, text) in filled.functions {
        let (namespace, name) = id.split_once(':').unwrap_or(("arnis", &id));
        out.push((
            format!("data/{namespace}/functions/{name}.mcfunction"),
            text.into_bytes(),
        ));
    }
    out
}

/// The functions written for calls with fixed arguments: each call's id by the call, and
/// each function's text by its id.
#[derive(Default)]
struct Filled {
    by_call: HashMap<String, String>,
    functions: Vec<(String, String)>,
}

/// A function as 1.20.1 runs it, from the 1.21.1 one. One taking arguments is left empty; a
/// call with fixed ones goes to a function of its own with them filled in.
fn function_1_20_1(text: &str, macros: &HashMap<String, String>, filled: &mut Filled) -> String {
    if text.lines().any(|l| l.starts_with('$')) {
        return "# Takes arguments, which 1.20.1 has not; its callers each have their own copy.\n"
            .to_string();
    }
    let mut out = String::with_capacity(text.len());
    for line in text.lines() {
        let line = line_1_20_1(line);
        match filled_call(&line, macros, filled) {
            Some(call) => out.push_str(&call),
            None => out.push_str(&line),
        }
        out.push('\n');
    }
    out
}

/// One line as 1.20.1 runs it: a model number is in the item's tag.
fn line_1_20_1(line: &str) -> String {
    line.replace(
        "item.components.\"minecraft:custom_model_data\"",
        "item.tag.CustomModelData",
    )
}

/// A call with fixed arguments, `[execute ... run ]function <id> {k:v,...}`, made a call to a
/// copy of the function with them filled in, so its conditions hold once as before.
fn filled_call(
    line: &str,
    macros: &HashMap<String, String>,
    filled: &mut Filled,
) -> Option<String> {
    let at = find_word(line, "function ")?;
    let (id, args) = line[at + "function ".len()..].split_once(' ')?;
    let body = macros.get(id)?;
    let call = format!("{id} {}", args.trim());
    if let Some(own) = filled.by_call.get(&call) {
        return Some(format!("{}function {own}", &line[..at]));
    }
    let args = args.trim().strip_prefix('{')?.strip_suffix('}')?;
    let values: HashMap<&str, &str> = args
        .split(',')
        .map(|kv| {
            let (k, v) = kv.split_once(':')?;
            Some((k.trim(), v.trim().trim_matches('"')))
        })
        .collect::<Option<_>>()?;
    let mut text = String::new();
    for l in body.lines() {
        let mut l = l.strip_prefix('$').unwrap_or(l).to_string();
        for (k, v) in &values {
            l = l.replace(&format!("$({k})"), v);
        }
        if l.contains("$(") {
            return None;
        }
        text.push_str(&line_1_20_1(&l));
        text.push('\n');
    }
    let own = format!("{id}_{}", filled.functions.len() + 1);
    filled.by_call.insert(call, own.clone());
    filled.functions.push((own.clone(), text));
    Some(format!("{}function {own}", &line[..at]))
}

/// An advancement as 1.20.1 reads it: its icon names the item as `item`.
fn advancement_1_20_1(bytes: &[u8]) -> Vec<u8> {
    let Ok(mut json) = serde_json::from_slice::<serde_json::Value>(bytes) else {
        return bytes.to_vec();
    };
    if let Some(icon) = json
        .pointer_mut("/display/icon")
        .and_then(|i| i.as_object_mut())
    {
        if let Some(id) = icon.remove("id") {
            icon.insert("item".to_string(), id);
        }
        icon.remove("components");
        icon.remove("count");
    }
    serde_json::to_vec_pretty(&json).unwrap_or_else(|_| bytes.to_vec())
}

/// A function as 1.21.1 runs it.
#[cfg(test)]
pub fn function(text: &str, numbers: &mut ModelNumbers) -> String {
    attributes(&numbered(text, numbers))
}

/// A function with its models by number, as 1.21.1 to 1.21.3 draw them.
fn numbered(text: &str, numbers: &mut ModelNumbers) -> String {
    let text = model_components(text, numbers);
    let text = model_values(&text, numbers);
    aircraft_models(&text, numbers)
}

/// `"minecraft:item_model":"<id>"` in an item, as its number. A car's colour comes in by the
/// macro, and its number with it as `cmd`.
fn model_components(text: &str, numbers: &mut ModelNumbers) -> String {
    replace_quoted(text, "\"minecraft:item_model\":\"", |id| {
        if id.ends_with("$(colour)") {
            return Some("\"minecraft:custom_model_data\":$(cmd)".to_string());
        }
        (!id.contains("$("))
            .then(|| format!("\"minecraft:custom_model_data\":{}", numbers.number(id)))
    })
}

/// `data modify ... item.components."minecraft:item_model" set value "<id>"`, as its number.
fn model_values(text: &str, numbers: &mut ModelNumbers) -> String {
    replace_quoted(
        text,
        "item.components.\"minecraft:item_model\" set value \"",
        |id| {
            (!id.contains("$(")).then(|| {
                format!(
                    "item.components.\"minecraft:custom_model_data\" set value {}",
                    numbers.number(id)
                )
            })
        },
    )
}

/// An aircraft's model in the train storage, `m:"<id>"`, as its number and its number
/// with the wheels up.
fn aircraft_models(text: &str, numbers: &mut ModelNumbers) -> String {
    replace_quoted(text, ",m:\"", |id| {
        (id.starts_with("arnis:") && !id.contains("$(")).then(|| {
            let up = numbers.number(&format!("{id}_up"));
            format!(",m:{},mu:{up}", numbers.number(id))
        })
    })
}

/// Replaces each `<prefix><value>"` for which `with` gives a replacement.
fn replace_quoted(
    text: &str,
    prefix: &str,
    mut with: impl FnMut(&str) -> Option<String>,
) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(prefix) {
        let value_at = at + prefix.len();
        let Some(len) = rest[value_at..].find('"') else {
            break;
        };
        let value = &rest[value_at..value_at + len];
        match with(value) {
            Some(new) => {
                out.push_str(&rest[..at]);
                out.push_str(&new);
            }
            None => out.push_str(&rest[..value_at + len + 1]),
        }
        rest = &rest[value_at + len + 1..];
    }
    out.push_str(rest);
    out
}

/// Attribute ids, in an `attribute` command and in an entity's `attributes`, as 1.21.1
/// knows them.
fn attributes(text: &str) -> String {
    let text = in_attribute_lists(text);
    text.lines()
        .map(attribute_command)
        .collect::<Vec<_>>()
        .join("\n")
        + if text.ends_with('\n') { "\n" } else { "" }
}

/// Each `{id:"minecraft:<attribute>"` inside an `attributes:[...]` list renamed, and no other
/// id, as an effect named like an attribute.
fn in_attribute_lists(text: &str) -> String {
    const LIST: &str = "attributes:[";
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(LIST) {
        let open = at + LIST.len();
        out.push_str(&rest[..open]);
        let mut depth = 1;
        let close = rest[open..]
            .char_indices()
            .find_map(|(i, c)| {
                match c {
                    '[' => depth += 1,
                    ']' => depth -= 1,
                    _ => {}
                }
                (depth == 0).then_some(open + i)
            })
            .unwrap_or(rest.len());
        out.push_str(&replace_quoted(
            &rest[open..close],
            "{id:\"minecraft:",
            |name| attribute_before_1_21_2(name).map(|old| format!("{{id:\"minecraft:{old}\"")),
        ));
        rest = &rest[close..];
    }
    out.push_str(rest);
    out
}

/// One line with the id after each `attribute <target>` command renamed.
fn attribute_command(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(at) = find_command(rest, "attribute ") {
        let after = at + "attribute ".len();
        out.push_str(&rest[..after]);
        rest = &rest[after..];
        let target = target_len(rest);
        out.push_str(&rest[..target]);
        rest = &rest[target..];
        let Some(id_at) = rest.strip_prefix(' ').map(|_| 1) else {
            continue;
        };
        let id_len = rest[id_at..].find(' ').unwrap_or(rest.len() - id_at);
        let id = &rest[id_at..id_at + id_len];
        let bare = id.strip_prefix("minecraft:").unwrap_or(id);
        out.push(' ');
        match attribute_before_1_21_2(bare) {
            Some(old) => out.push_str(&format!("minecraft:{old}")),
            None => out.push_str(id),
        }
        rest = &rest[id_at + id_len..];
    }
    out.push_str(rest);
    out
}

/// Where `word` starts as a command: at the start of the line, after a macro's `$` or after
/// an `execute`'s `run`.
fn find_command(text: &str, word: &str) -> Option<usize> {
    text.match_indices(word).map(|(i, _)| i).find(|&i| {
        let before = &text[..i];
        before.is_empty() || before == "$" || before.ends_with(" run ")
    })
}

/// Where `word` starts as a word: at the start of the line, after a macro's `$` or a space.
fn find_word(text: &str, word: &str) -> Option<usize> {
    text.match_indices(word)
        .map(|(i, _)| i)
        .find(|&i| i == 0 || matches!(text.as_bytes()[i - 1], b' ' | b'$'))
}

/// Length of an entity target at the start of `text`: a selector with its brackets, or a
/// name.
fn target_len(text: &str) -> usize {
    let mut depth = 0;
    for (i, c) in text.char_indices() {
        match c {
            '[' | '{' => depth += 1,
            ']' | '}' => depth -= 1,
            ' ' if depth <= 0 => return i,
            _ => {}
        }
    }
    text.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_models_become_numbers() {
        let mut numbers = ModelNumbers::new(["arnis:vehicle/a".to_string()]);
        let a = numbers.get("arnis:vehicle/a").unwrap();
        let text = "summon item_display ~ ~ ~ {item:{id:\"minecraft:stone\",count:1,components:{\"minecraft:item_model\":\"arnis:vehicle/a\"}}}\n\
                    $summon item_display ~ ~ ~ {item:{components:{\"minecraft:item_model\":\"arnis:vehicle/car_sedan_$(colour)\"}}}\n\
                    data modify entity @s item.components.\"minecraft:item_model\" set value \"arnis:vehicle/b\"\n\
                    data modify storage arnis:trains c set value {r:1,c:2,b:\"k\",d:\"f\",m:\"arnis:vehicle/p\"}\n";
        let out = function(text, &mut numbers);
        assert!(!out.contains("item_model"), "{out}");
        assert!(
            out.contains(&format!("\"minecraft:custom_model_data\":{a}}}")),
            "{out}"
        );
        assert!(
            out.contains("\"minecraft:custom_model_data\":$(cmd)}"),
            "{out}"
        );
        let b = numbers.get("arnis:vehicle/b").unwrap();
        assert!(out.contains(&format!("\"minecraft:custom_model_data\" set value {b}\n")));
        let (p, up) = (
            numbers.get("arnis:vehicle/p").unwrap(),
            numbers.get("arnis:vehicle/p_up").unwrap(),
        );
        assert!(out.contains(&format!(",m:{p},mu:{up}}}")), "{out}");
        // A walker's skin model and a storage key named m that is no model stay.
        let skins = "data modify storage arnis:walk skins set value [{t:\"a\",m:\"wide\"}]";
        assert_eq!(function(skins, &mut numbers), skins);
        assert_eq!(
            function("data modify storage x y set value {s:1,m:3}", &mut numbers),
            "data modify storage x y set value {s:1,m:3}"
        );
    }

    #[test]
    fn attributes_take_their_old_ids_and_nothing_else_does() {
        let text = "tag @s add arnis.gravity\n\
                    attribute @s minecraft:gravity modifier add arnis:body_gravity -0.8349 add_multiplied_base\n\
                    execute as @e[type=zombie,tag=a,limit=1] run attribute @e[tag=b,limit=1] minecraft:scale base set 3\n\
                    $attribute @s follow_range base set $(r)\n\
                    $summon minecraft:villager $(x) $(y) $(z) {NoAI:1b,attributes:[{id:\"minecraft:scale\",base:$(size)}]}\n\
                    effect give @s minecraft:luck 10\n\
                    summon potion ~ ~ ~ {Item:{id:\"minecraft:potion\",components:{\"minecraft:potion_contents\":{custom_effects:[{id:\"minecraft:luck\",duration:9}]}}}}\n\
                    tellraw @a {\"text\":\"an attribute minecraft:scale here\"}\n\
                    give @s minecraft:armor_stand\n\
                    summon item {Item:{id:\"minecraft:stone\"}}";
        let out = attributes(text);
        assert!(
            out.contains("attribute @s minecraft:generic.gravity modifier"),
            "{out}"
        );
        assert!(
            out.contains("attribute @e[tag=b,limit=1] minecraft:generic.scale base"),
            "{out}"
        );
        assert!(
            out.contains("$attribute @s minecraft:generic.follow_range base"),
            "{out}"
        );
        assert!(
            out.contains("{id:\"minecraft:generic.scale\",base:$(size)}"),
            "{out}"
        );
        assert!(out.contains("effect give @s minecraft:luck 10"), "{out}");
        assert!(
            out.contains("custom_effects:[{id:\"minecraft:luck\",duration:9}]"),
            "{out}"
        );
        assert!(out.contains("an attribute minecraft:scale here"), "{out}");
        assert!(out.contains("give @s minecraft:armor_stand\n"), "{out}");
        assert!(out.ends_with("{Item:{id:\"minecraft:stone\"}}"), "{out}");
        assert_eq!(attributes("a\n"), "a\n");
    }

    #[test]
    fn driving_waits_for_1_21_2_and_the_files_calling_it_still_load() {
        let tick = "data/arnis/function/cars/wheel/tick.mcfunction";
        let keys = "data/arnis/function/cars/wheel/keys.mcfunction";
        let forward = "data/arnis/predicate/wheel/forward.json";
        let pass = "data/arnis/tags/block/car_pass.json";
        let files: Vec<(String, Vec<u8>)> = [
            (tick, "function arnis:cars/wheel/drive\n"),
            (
                keys,
                "execute if predicate arnis:wheel/forward run say go\n",
            ),
            (forward, "{}\n"),
            (pass, "{\"values\":[]}\n"),
            ("ov121/data/arnis/predicate/wheel/forward.json", "{}\n"),
        ]
        .iter()
        .map(|(p, t)| (p.to_string(), t.as_bytes().to_vec()))
        .collect();
        let legacy = Legacy {
            version: JavaVersion::V1_21_1,
            numbers: ModelNumbers::default(),
            car_numbers: None,
        };
        let out = layer(files.clone(), &legacy, &mut ModelNumbers::default());
        let get = |p: &str| out.iter().find(|(f, _)| f == p).map(|(_, b)| b.clone());
        // 1.21.1 runs an empty driving tick. Unattended traffic still needs the block tags.
        let stub = String::from_utf8(get(tick).unwrap()).unwrap();
        assert!(
            stub.starts_with('#') && !stub.contains("function"),
            "{stub}"
        );
        assert!(get(keys).is_none() && get(forward).is_none());
        assert!(get(pass).is_some());
        // 1.21.2 and later run it all as it was.
        for (path, bytes) in files
            .iter()
            .filter(|(p, _)| !p.starts_with("ov") && p != pass)
        {
            assert_eq!(get(&format!("ov57/{path}")).as_ref(), Some(bytes), "{path}");
            assert_eq!(get(&format!("ov61/{path}")).as_ref(), Some(bytes), "{path}");
        }
        assert!(get("ov121/data/arnis/predicate/wheel/forward.json").is_some());
    }

    #[test]
    fn a_changed_file_keeps_its_1_21_4_version_in_the_overlay() {
        let files = vec![
            ("pack.mcmeta".to_string(), b"{}".to_vec()),
            (
                "data/arnis/function/x.mcfunction".to_string(),
                b"attribute @s minecraft:scale base set 2\n".to_vec(),
            ),
            (
                "data/arnis/function/y.mcfunction".to_string(),
                b"say hi\n".to_vec(),
            ),
            (
                CAR_NETWORK.to_string(),
                b"data modify storage arnis:cars colours set value {}\n".to_vec(),
            ),
            (
                "data/arnis/function/cars/respawn_body.mcfunction".to_string(),
                b"old\n".to_vec(),
            ),
            (
                "ov80/data/arnis/function/x.mcfunction".to_string(),
                b"rotate @s ~ ~\n".to_vec(),
            ),
        ];
        let legacy = Legacy {
            version: JavaVersion::V1_21_1,
            numbers: ModelNumbers::default(),
            car_numbers: Some("data modify storage arnis:cars numbers set value {}\n".to_string()),
        };
        let out = layer(files, &legacy, &mut ModelNumbers::default());
        let get = |p: &str| {
            out.iter()
                .find(|(f, _)| f == p)
                .map(|(_, b)| String::from_utf8_lossy(b).into_owned())
        };
        assert_eq!(
            get("data/arnis/function/x.mcfunction").unwrap(),
            "attribute @s minecraft:generic.scale base set 2\n"
        );
        assert_eq!(
            get("ov61/data/arnis/function/x.mcfunction").unwrap(),
            "attribute @s minecraft:scale base set 2\n"
        );
        assert!(get("ov61/data/arnis/function/y.mcfunction").is_none());
        assert!(get(&format!("ov61/{CAR_NETWORK}")).is_some());
        assert!(get(CAR_NETWORK)
            .unwrap()
            .ends_with("numbers set value {}\n"));
        assert!(get("data/arnis/function/cars/respawn_body.mcfunction")
            .unwrap()
            .contains("cmd:$(cmd)"));
        assert_eq!(
            get("ov61/data/arnis/function/cars/respawn_body.mcfunction").unwrap(),
            "old\n"
        );
        assert_eq!(
            get("ov80/data/arnis/function/x.mcfunction").unwrap(),
            "rotate @s ~ ~\n"
        );
    }
}
