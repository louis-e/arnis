//! `--flood-level`: each region takes its water as it is written, once its blocks are final.
//! Where the water reaches and how high comes from `crate::flood::FloodMap`.
//!
//! A flooded column fills from the top of the water down. Air takes water; grass becomes
//! seagrass and other plants wash away; stairs, slabs, fences, leaves and the like are
//! waterlogged. Floors, walls and roofs above the ground are passed, so the rooms under them
//! fill too, and the water stops at the first block at or below the ground: a cellar under its
//! floor stays dry. Below the ground it follows open air down a little way, into a sunken
//! street or a pit, but never into the void.

use super::common::ChunkToModify;
use super::WorldEditor;
use crate::block_definitions::{
    Block, BlockWithProperties, AIR, SEAGRASS, TALL_SEAGRASS_BOTTOM, TALL_SEAGRASS_TOP, WATER,
};
use fastnbt::Value;
use fnv::FnvHashMap;
use std::sync::Arc;

/// Deepest below the ground the water follows open air down. Past it, or with nothing below,
/// the column keeps its air: water over nothing would hang in the air.
const MAX_BELOW: i32 = 48;

/// How the water takes a block, by its name.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    /// Washed away: water takes the cell.
    Washed,
    /// Short grass, which seagrass stands in for under water.
    Grass,
    /// One half of tall grass or a large fern.
    TallGrass,
    /// One half of a tall flower, washed away with its other half.
    TallPlant,
    /// Takes the water in.
    Waterlogs,
    /// Water already, or something that only lives in it.
    Water,
    /// Keeps the water out.
    Solid,
}

/// What the water does to a block, by its name. Only blocks the 1.20.1 game can waterlog are
/// waterlogged; anything unknown keeps the water out.
fn kind_of(name: &str) -> Kind {
    let n = name.strip_prefix("minecraft:").unwrap_or(name);
    match n {
        "water" | "bubble_column" | "kelp" | "kelp_plant" | "seagrass" | "tall_seagrass"
        | "sea_pickle" | "conduit" => return Kind::Water,
        "short_grass" | "grass" | "fern" => return Kind::Grass,
        "tall_grass" | "large_fern" => return Kind::TallGrass,
        "sunflower" | "lilac" | "rose_bush" | "peony" | "pitcher_plant" => return Kind::TallPlant,
        "torch"
        | "wall_torch"
        | "soul_torch"
        | "soul_wall_torch"
        | "redstone_torch"
        | "redstone_wall_torch"
        | "redstone_wire"
        | "snow"
        | "fire"
        | "soul_fire"
        | "cobweb"
        | "lily_pad"
        | "tripwire"
        | "sugar_cane"
        | "dead_bush"
        | "bush"
        | "firefly_bush"
        | "sweet_berry_bush"
        | "leaf_litter"
        | "pink_petals"
        | "wildflowers"
        | "short_dry_grass"
        | "tall_dry_grass"
        | "vine"
        | "wheat"
        | "carrots"
        | "potatoes"
        | "beetroots"
        | "melon_stem"
        | "pumpkin_stem"
        | "attached_melon_stem"
        | "attached_pumpkin_stem"
        | "torchflower_crop"
        | "pitcher_crop"
        | "brown_mushroom"
        | "red_mushroom"
        | "dandelion"
        | "poppy"
        | "blue_orchid"
        | "allium"
        | "azure_bluet"
        | "oxeye_daisy"
        | "cornflower"
        | "lily_of_the_valley"
        | "wither_rose"
        | "torchflower"
        | "open_eyeblossom"
        | "closed_eyeblossom"
        | "moss_carpet"
        | "pale_moss_carpet"
        | "pale_hanging_moss" => return Kind::Washed,
        "iron_bars" | "chain" | "iron_chain" | "lantern" | "soul_lantern" | "ladder" | "rail"
        | "chest" | "trapped_chest" | "ender_chest" | "scaffolding" | "light" | "lightning_rod"
        | "mangrove_roots" | "mangrove_propagule" | "big_dripleaf" | "big_dripleaf_stem"
        | "small_dripleaf" | "hanging_roots" | "glow_lichen" | "pointed_dripstone"
        | "amethyst_cluster" | "decorated_pot" | "glass_pane" => return Kind::Waterlogs,
        _ => {}
    }
    if n.ends_with("_tulip") || n.ends_with("_sapling") || n.ends_with("_carpet") {
        return Kind::Washed;
    }
    if n.ends_with("_stairs")
        || n.ends_with("_slab")
        || n.ends_with("_fence")
        || n.ends_with("_wall")
        || n.ends_with("_pane")
        || n.ends_with("_trapdoor")
        || n.ends_with("_sign")
        || n.ends_with("_rail")
        || n.ends_with("_leaves")
        || n.ends_with("_amethyst_bud")
    {
        return Kind::Waterlogs;
    }
    if n.ends_with("_coral") || n.ends_with("_coral_fan") || n.ends_with("_coral_wall_fan") {
        return Kind::Water;
    }
    Kind::Solid
}

/// A string property of a block: its stored one, or the one its id carries.
fn prop(block: Block, stored: Option<&Arc<Value>>, key: &str) -> Option<String> {
    let read = |v: &Value| match v {
        Value::Compound(m) => match m.get(key) {
            Some(Value::String(s)) => Some(s.clone()),
            _ => None,
        },
        _ => None,
    };
    stored
        .and_then(|v| read(v))
        .or_else(|| block.properties().as_ref().and_then(read))
}

/// The block's properties with `waterlogged` set.
fn waterlogged(block: Block, stored: Option<&Arc<Value>>) -> Value {
    let mut map = match stored
        .map(|v| v.as_ref().clone())
        .or_else(|| block.properties())
    {
        Some(Value::Compound(m)) => m,
        _ => Default::default(),
    };
    map.insert("waterlogged".to_string(), Value::String("true".to_string()));
    Value::Compound(map)
}

fn stored_props(chunk: &ChunkToModify, lx: u8, y: i32, lz: u8) -> Option<Arc<Value>> {
    let section = chunk.sections.get((y >> 4) as i8)?;
    if section.properties.is_empty() {
        return None;
    }
    let index = super::common::SectionToModify::index(lx, (y & 15) as u8, lz);
    section.properties.get(&index).cloned()
}

/// Kinds by block, so each name is read once a region.
#[derive(Default)]
struct Kinds(FnvHashMap<Block, Kind>);

impl Kinds {
    fn of(&mut self, block: Block) -> Kind {
        *self
            .0
            .entry(block)
            .or_insert_with(|| block.try_name().map_or(Kind::Solid, kind_of))
    }
}

/// Fills one column from `top` down; `floor` is the height of its ground.
fn flood_column(
    chunk: &mut ChunkToModify,
    lx: u8,
    lz: u8,
    top: i32,
    floor: i32,
    kinds: &mut Kinds,
) {
    let bottom = crate::world_editor::min_y();
    let mut y = top;
    while y >= bottom {
        let Some(block) = chunk.get_block(lx, y, lz) else {
            if y > floor {
                chunk.set_block(lx, y, lz, WATER);
                y -= 1;
                continue;
            }
            // Open air at or below the ground: follow it down to the block it opens onto.
            let limit = (floor - MAX_BELOW).max(bottom);
            let mut below = y - 1;
            while below >= limit && chunk.get_block(lx, below, lz).is_none() {
                below -= 1;
            }
            if below < limit {
                return;
            }
            for fill in below + 1..=y {
                chunk.set_block(lx, fill, lz, WATER);
            }
            y = below;
            continue;
        };
        let stored = stored_props(chunk, lx, y, lz);
        let kind = match kinds.of(block) {
            Kind::Waterlogs
                if block.name().ends_with("_slab")
                    && prop(block, stored.as_ref(), "type").as_deref() == Some("double") =>
            {
                Kind::Solid
            }
            Kind::Waterlogs
                if prop(block, stored.as_ref(), "waterlogged").as_deref() == Some("true") =>
            {
                Kind::Water
            }
            k => k,
        };
        let upper = || prop(block, stored.as_ref(), "half").as_deref() == Some("upper");
        match kind {
            Kind::Washed => chunk.set_block(lx, y, lz, WATER),
            Kind::Grass => chunk.set_block(lx, y, lz, SEAGRASS),
            Kind::TallGrass | Kind::TallPlant => {
                let is_upper = upper();
                // Seen from the top down, an upper half is always under water with its
                // lower one; a lower half may have its upper one above the surface.
                let upper_dry = !is_upper && y >= top;
                let replacement = match (kind == Kind::TallGrass, is_upper, upper_dry) {
                    (true, true, _) => TALL_SEAGRASS_TOP,
                    (true, false, false) => TALL_SEAGRASS_BOTTOM,
                    (true, false, true) => SEAGRASS,
                    (false, _, _) => WATER,
                };
                chunk.set_block(lx, y, lz, replacement);
                if upper_dry {
                    // Its upper half stands over the water and goes with it.
                    let above = chunk.get_block(lx, y + 1, lz).filter(|&b| {
                        kinds.of(b) == kind
                            && prop(b, stored_props(chunk, lx, y + 1, lz).as_ref(), "half")
                                .as_deref()
                                == Some("upper")
                    });
                    if above.is_some() {
                        chunk.set_block(lx, y + 1, lz, AIR);
                    }
                }
            }
            Kind::Waterlogs => chunk.set_block_with_properties(
                lx,
                y,
                lz,
                BlockWithProperties::new(block, Some(waterlogged(block, stored.as_ref()))),
            ),
            Kind::Water | Kind::Solid => {}
        }
        if y <= floor && kind != Kind::Washed && kind != Kind::Grass {
            return;
        }
        y -= 1;
    }
}

impl WorldEditor<'_> {
    /// Fills region (rx, rz) with the flood's water, if the world is built flooded. Runs once
    /// a region, just before it is written.
    pub(crate) fn flood_region(&mut self, rx: i32, rz: i32) {
        let Some(map) = self.flood.clone() else {
            return;
        };
        let Some(region) = self.world.regions.get(&(rx, rz)) else {
            return;
        };
        // The columns and their ground first, read while nothing is borrowed for writing.
        let mut columns: Vec<(i32, i32, u8, u8, i32, i32)> = Vec::new();
        for ((cx, cz), _) in region.chunks.iter() {
            let (bx, bz) = ((rx * 32 + cx) * 16, (rz * 32 + cz) * 16);
            for lz in 0..16u8 {
                for lx in 0..16u8 {
                    let (x, z) = (bx + i32::from(lx), bz + i32::from(lz));
                    if !self.in_bounds(x, z) {
                        continue;
                    }
                    if let Some(top) = map.top_at(x, z) {
                        columns.push((cx, cz, lx, lz, top, self.get_ground_level(x, z)));
                    }
                }
            }
        }
        if columns.is_empty() {
            return;
        }
        let Some(region) = self.world.regions.get_mut(&(rx, rz)) else {
            return;
        };
        let mut kinds = Kinds::default();
        for (cx, cz, lx, lz, top, floor) in columns {
            if let Some(chunk) = region.chunks.get_mut(cx, cz) {
                flood_column(chunk, lx, lz, top, floor, &mut kinds);
            }
        }
    }

    /// Floods every region still in memory: all of them unless regions were streamed out.
    pub(crate) fn flood_resident(&mut self) {
        if self.flood.is_none() {
            return;
        }
        let mut keys: Vec<(i32, i32)> = self.world.regions.keys().copied().collect();
        keys.sort_unstable();
        for (rx, rz) in keys {
            self.flood_region(rx, rz);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block_definitions::{
        DIRT, GRASS_BLOCK, OAK_LEAVES, OAK_LOG, OAK_PLANKS, OAK_STAIRS, STONE,
    };

    fn column(chunk: &ChunkToModify, from: i32, to: i32) -> Vec<Option<Block>> {
        (from..=to).map(|y| chunk.get_block(0, y, 0)).collect()
    }

    #[test]
    fn names_sort_into_kinds() {
        assert_eq!(kind_of("oak_stairs"), Kind::Waterlogs);
        assert_eq!(kind_of("minecraft:stone_brick_wall"), Kind::Waterlogs);
        assert_eq!(kind_of("oak_wall_sign"), Kind::Waterlogs);
        assert_eq!(kind_of("oak_fence"), Kind::Waterlogs);
        assert_eq!(kind_of("oak_fence_gate"), Kind::Solid);
        assert_eq!(kind_of("oak_leaves"), Kind::Waterlogs);
        assert_eq!(kind_of("powered_rail"), Kind::Waterlogs);
        assert_eq!(kind_of("red_tulip"), Kind::Washed);
        assert_eq!(kind_of("oak_sapling"), Kind::Washed);
        assert_eq!(kind_of("white_carpet"), Kind::Washed);
        assert_eq!(kind_of("short_grass"), Kind::Grass);
        assert_eq!(kind_of("tall_grass"), Kind::TallGrass);
        assert_eq!(kind_of("peony"), Kind::TallPlant);
        assert_eq!(kind_of("brain_coral_fan"), Kind::Water);
        assert_eq!(kind_of("grass_block"), Kind::Solid);
        assert_eq!(kind_of("oak_door"), Kind::Solid);
        assert_eq!(kind_of("flower_pot"), Kind::Solid);
        assert_eq!(kind_of("mushroom_stem"), Kind::Solid);
    }

    #[test]
    fn a_house_fills_to_the_top_and_its_cellar_stays_dry() {
        let mut chunk = ChunkToModify::default();
        // Ground at 64 with a cellar under the floor, a room 65-67, a roof at 68.
        for y in 55..=60 {
            chunk.set_block(0, y, 0, STONE);
        }
        chunk.set_block(0, 64, 0, OAK_PLANKS);
        chunk.set_block(0, 68, 0, OAK_PLANKS);
        flood_column(&mut chunk, 0, 0, 70, 64, &mut Kinds::default());
        assert_eq!(chunk.get_block(0, 70, 0), Some(WATER));
        assert_eq!(chunk.get_block(0, 69, 0), Some(WATER));
        assert_eq!(chunk.get_block(0, 68, 0), Some(OAK_PLANKS));
        assert_eq!(column(&chunk, 65, 67), vec![Some(WATER); 3]);
        assert_eq!(chunk.get_block(0, 64, 0), Some(OAK_PLANKS));
        assert_eq!(column(&chunk, 61, 63), vec![None; 3]);
        assert_eq!(chunk.get_block(0, 71, 0), None);
    }

    #[test]
    fn water_follows_a_sunken_street_but_not_into_the_void() {
        let mut chunk = ChunkToModify::default();
        chunk.set_block(0, 62, 0, STONE);
        flood_column(&mut chunk, 0, 0, 66, 64, &mut Kinds::default());
        assert_eq!(column(&chunk, 63, 66), vec![Some(WATER); 4]);
        assert_eq!(chunk.get_block(0, 62, 0), Some(STONE));

        let mut empty = ChunkToModify::default();
        empty.set_block(5, 0, 5, STONE);
        flood_column(&mut empty, 0, 0, 66, 64, &mut Kinds::default());
        assert_eq!(empty.get_block(0, 66, 0), Some(WATER));
        assert_eq!(empty.get_block(0, 65, 0), Some(WATER));
        assert_eq!(column(&empty, 0, 64), vec![None; 65]);
    }

    #[test]
    fn plants_go_under_and_stairs_and_leaves_take_water_in() {
        let mut chunk = ChunkToModify::default();
        chunk.set_block(0, 64, 0, GRASS_BLOCK);
        chunk.set_block(0, 63, 0, DIRT);
        chunk.set_block(0, 65, 0, crate::block_definitions::GRASS);
        flood_column(&mut chunk, 0, 0, 67, 64, &mut Kinds::default());
        assert_eq!(chunk.get_block(0, 65, 0), Some(SEAGRASS));
        assert_eq!(chunk.get_block(0, 64, 0), Some(GRASS_BLOCK));

        let mut chunk = ChunkToModify::default();
        chunk.set_block(0, 64, 0, GRASS_BLOCK);
        chunk.set_block(0, 65, 0, OAK_LOG);
        chunk.set_block(0, 66, 0, OAK_STAIRS);
        chunk.set_block(0, 67, 0, OAK_LEAVES);
        flood_column(&mut chunk, 0, 0, 68, 64, &mut Kinds::default());
        let wet = |y: i32| {
            prop(
                chunk.get_block(0, y, 0).unwrap(),
                stored_props(&chunk, 0, y, 0).as_ref(),
                "waterlogged",
            )
        };
        assert_eq!(wet(66).as_deref(), Some("true"));
        assert_eq!(wet(67).as_deref(), Some("true"));
        // The leaves keep what they had.
        assert_eq!(
            prop(
                OAK_LEAVES,
                stored_props(&chunk, 0, 67, 0).as_ref(),
                "persistent"
            )
            .as_deref(),
            Some("true")
        );
        assert_eq!(chunk.get_block(0, 65, 0), Some(OAK_LOG));
        assert_eq!(chunk.get_block(0, 68, 0), Some(WATER));
    }

    #[test]
    fn tall_grass_over_the_surface_shrinks_to_seagrass() {
        let mut chunk = ChunkToModify::default();
        chunk.set_block(0, 64, 0, GRASS_BLOCK);
        chunk.set_block(0, 65, 0, crate::block_definitions::TALL_GRASS_BOTTOM);
        chunk.set_block(0, 66, 0, crate::block_definitions::TALL_GRASS_TOP);
        flood_column(&mut chunk, 0, 0, 65, 64, &mut Kinds::default());
        assert_eq!(chunk.get_block(0, 65, 0), Some(SEAGRASS));
        assert_eq!(chunk.get_block(0, 66, 0), None);

        let mut chunk = ChunkToModify::default();
        chunk.set_block(0, 64, 0, GRASS_BLOCK);
        chunk.set_block(0, 65, 0, crate::block_definitions::TALL_GRASS_BOTTOM);
        chunk.set_block(0, 66, 0, crate::block_definitions::TALL_GRASS_TOP);
        flood_column(&mut chunk, 0, 0, 70, 64, &mut Kinds::default());
        assert_eq!(chunk.get_block(0, 65, 0), Some(TALL_SEAGRASS_BOTTOM));
        assert_eq!(chunk.get_block(0, 66, 0), Some(TALL_SEAGRASS_TOP));

        // A lower half under something else leaves that standing.
        let mut chunk = ChunkToModify::default();
        chunk.set_block(0, 64, 0, GRASS_BLOCK);
        chunk.set_block(0, 65, 0, crate::block_definitions::TALL_GRASS_BOTTOM);
        chunk.set_block(0, 66, 0, OAK_LEAVES);
        flood_column(&mut chunk, 0, 0, 65, 64, &mut Kinds::default());
        assert_eq!(chunk.get_block(0, 65, 0), Some(SEAGRASS));
        assert_eq!(chunk.get_block(0, 66, 0), Some(OAK_LEAVES));
    }

    #[test]
    fn the_water_rests_on_a_river_already_there() {
        let mut chunk = ChunkToModify::default();
        chunk.set_block(0, 60, 0, DIRT);
        for y in 61..=63 {
            chunk.set_block(0, y, 0, WATER);
        }
        flood_column(&mut chunk, 0, 0, 66, 64, &mut Kinds::default());
        assert_eq!(column(&chunk, 61, 66), vec![Some(WATER); 6]);
        assert_eq!(chunk.get_block(0, 60, 0), Some(DIRT));
    }
}
