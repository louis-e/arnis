//! The catalogue's named materials (`lm_<name>`, `.glass`, `.reveal`, `rim`) as the generator's blocks.

use crate::block_definitions::*;
use crate::block_palette::facade_block_for_color;
use std::collections::BTreeMap;
use std::sync::Mutex;

/// What a catalogue material becomes. An `lm_` name the table lacks is painted by the colour
/// its file gives it and named once a run; any other name is unknown, which the gate counts.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Material {
    Block(Block),
    /// A coat of paint: the generator's facade match for the colour.
    Paint,
    Glass(Block),
    /// The edge highlight; it takes the material beside it.
    Rim,
    Unknown,
}

pub fn material(name: &str) -> Material {
    material_noting(name, &UNLISTED)
}

fn material_noting(name: &str, unlisted: &Unlisted) -> Material {
    if name == "rim" {
        return Material::Rim;
    }
    let Some(rest) = name.strip_prefix("lm_") else {
        return Material::Unknown;
    };
    let (base, variant) = rest.split_once('.').unwrap_or((rest, ""));
    if variant == "glass" {
        return Material::Glass(GRAY_STAINED_GLASS);
    }
    // A variant not known yet takes its wall's material.
    base_material(base).unwrap_or_else(|| {
        unlisted.note(name);
        Material::Paint
    })
}

fn base_material(base: &str) -> Option<Material> {
    use Material::{Block as B, Glass, Paint};
    Some(match base {
        "brick" | "dark_brick" | "red_brick" | "pink_brick" => B(BRICK),
        "buff_brick" | "stock_brick" => B(CUT_SANDSTONE),
        "grey_brick" => B(STONE_BRICKS),
        "terracotta" | "laterite" | "red_earth" | "pise" | "brownstone" => B(TERRACOTTA),
        "mission_tile" | "roof_tile" => B(TERRACOTTA),
        "roof_orange" => B(ORANGE_TERRACOTTA),
        "red_roof" | "tezontle" => B(RED_TERRACOTTA),
        "adobe" | "mud" => B(MUD_BRICKS),
        "stone" => B(STONE_BRICKS),
        "andesite" => B(ANDESITE),
        "basalt" => B(SMOOTH_BASALT),
        "tuff" => B(TUFF),
        "granite" | "bluestone" => B(POLISHED_ANDESITE),
        "pink_granite" | "red_sandstone" => B(POLISHED_GRANITE),
        "tuff_pink" | "red_tuff" => B(GRANITE),
        "soapstone" | "corrugated" => B(SMOOTH_STONE),
        "limestone" => B(MUSHROOM_STEM),
        "portland" | "coral_stone" | "sillar" => B(CALCITE),
        "cantera" => B(WHITE_TERRACOTTA),
        "marble" | "sail_white" => B(QUARTZ_BLOCK),
        "sandstone" | "sand" | "buff" | "buff_sandstone" | "bath_stone" | "cut_stone"
        | "golden_stone" | "honey_stone" | "jerusalem_stone" | "travertine" => B(SMOOTH_SANDSTONE),
        "concrete" => B(LIGHT_GRAY_CONCRETE),
        "white_concrete" | "plaster" | "stucco" | "whitewash" => B(WHITE_CONCRETE),
        "slate" | "roof_grey" => B(COBBLED_DEEPSLATE),
        "kawara" | "tar" => B(DEEPSLATE_TILES),
        "roof" | "zinc" | "lead" => B(POLISHED_ANDESITE),
        "roof_green" | "glazed_green" | "green_tile" | "zellige_green" => B(DARK_PRISMARINE),
        "copper" | "patina" => B(WAXED_OXIDIZED_COPPER),
        "steel" => B(IRON_BLOCK),
        "iron" | "cast_iron" => B(GRAY_CONCRETE),
        "gold" => B(GOLD_BLOCK),
        "wood" | "timber" | "cedar" | "teak" | "redwood" | "shingle" | "bark_roof" => {
            B(SPRUCE_PLANKS)
        }
        "cypress" => B(OAK_PLANKS),
        "dark_wood" => B(DARK_OAK_PLANKS),
        "thatch" => B(HAY_BALE),
        "glass" => Glass(GRAY_STAINED_GLASS),
        "sky_glass" => Glass(LIGHT_BLUE_STAINED_GLASS),
        "white" | "cream" | "ivory" | "beige" | "butter" | "yellow" | "ochre" | "peach"
        | "salmon" | "rose" | "pink" | "red" | "dark_red" | "orange" | "brown" | "tan"
        | "khaki" | "olive" | "green" | "dark_green" | "pastel_green" | "mint" | "teal" | "sky"
        | "blue" | "navy" | "lilac" | "purple" | "grey" | "light_grey" | "dark_grey" | "dark"
        | "black" => Paint,
        "aegean_blue" | "albero" | "azulejo" | "blue_tile" | "boca_blue" | "boca_yellow"
        | "cobalt" | "colonial_blue" | "colonial_green" | "colonial_yellow" | "dancheong_green"
        | "dancheong_red" | "deco_pink" | "deco_teal" | "emerald" | "glazed_blue"
        | "glazed_yellow" | "green_marble" | "iznik_blue" | "jodhpur_blue" | "lavender"
        | "leaf_green" | "majorelle" | "mustard" | "pale_blue" | "pastel_blue" | "pastel_pink"
        | "pastel_yellow" | "pink_marble" | "rosa" | "rust" | "saffron" | "sage"
        | "shutter_blue" | "sienna" | "temple_red" | "tile_blue" | "tunis_blue" | "turquoise"
        | "vermilion" | "weatherboard_green" | "yellow_tile" => Paint,
        _ => return None,
    })
}

/// Names painted for want of an entry, each with whether the output has named it, and the
/// run they were met in: the window's next run names them afresh.
struct Unlisted {
    seen: Mutex<(u64, BTreeMap<String, bool>)>,
    run: fn() -> u64,
}

static UNLISTED: Unlisted = Unlisted {
    seen: Mutex::new((0, BTreeMap::new())),
    run: crate::net::run_number,
};

impl Unlisted {
    fn of_this_run(&self) -> std::sync::MutexGuard<'_, (u64, BTreeMap<String, bool>)> {
        let mut seen = self.seen.lock().unwrap_or_else(|e| e.into_inner());
        let run = (self.run)();
        if seen.0 != run {
            *seen = (run, BTreeMap::new());
        }
        seen
    }

    fn note(&self, name: &str) {
        self.of_this_run()
            .1
            .entry(name.to_string())
            .or_insert(false);
    }

    /// The names noted since the last call, each handed out once.
    fn to_report(&self) -> Vec<String> {
        self.of_this_run()
            .1
            .iter_mut()
            .filter_map(|(name, told)| (!std::mem::replace(told, true)).then(|| name.clone()))
            .collect()
    }
}

/// Painted names met in this run that its output has not named yet.
pub fn unlisted_to_report() -> Vec<String> {
    UNLISTED.to_report()
}

impl Material {
    /// The block for a voxel of this material whose base colour factor is `srgb`.
    pub fn block(self, srgb: (u8, u8, u8)) -> Option<Block> {
        match self {
            Material::Block(b) | Material::Glass(b) => Some(b),
            Material::Paint => Some(facade_block_for_color(srgb)),
            Material::Rim | Material::Unknown => None,
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// The catalogue's list (`/api/models/materials`, 15 December 2026): name and colour.
    const LISTED: &str = "adobe C99A70, aegean_blue 3F72B2, albero E2B450, andesite 807C78, \
        azulejo 3F6FA6, bark_roof 6B5344, basalt 4C4C50, bath_stone DCC48E, black 3A3A40, \
        blue 4E7FA8, blue_tile 3F6FA6, bluestone 7C858C, boca_blue 3F6FAE, boca_yellow E8C052, \
        brick A5553F, brownstone 7A5444, buff D6BE94, buff_brick D3B58C, buff_sandstone D9BA8C, \
        butter E9D47F, cantera CDB5A6, cast_iron 5A5F63, cedar 6E4B32, cobalt 2F559E, \
        colonial_blue 4F7FB8, colonial_green 4F8A6F, colonial_yellow E8C66E, concrete B9B3A8, \
        copper 6E9A84, coral_stone EAE3D2, corrugated 9AA0A6, cream E8D6B2, cut_stone D8CAAA, \
        cypress B28B62, dancheong_green 3F8A7A, dancheong_red A8432F, dark 4B4752, \
        dark_brick 7E4134, dark_green 3E5E52, dark_wood 5C4030, deco_pink E6B4A6, \
        deco_teal 6FAFA8, emerald 2F7D5B, glass 7E9DB0, glazed_blue 2F559E, glazed_green 3F8062, \
        glazed_yellow DDB045, gold D8A93F, golden_stone D9B97E, granite 8F8A86, green 5E8C74, \
        green_marble 6F8F7C, green_tile 4F8A6F, grey B9B9B9, grey_brick 8E9194, \
        honey_stone E3CC96, iron 3F4247, iznik_blue 2F6C9E, jerusalem_stone E2D3AE, \
        jodhpur_blue 7FA0CF, kawara 5F646B, laterite B5603F, lavender B5A6CC, lead 8E949B, \
        leaf_green 4F9A6F, limestone D9CDB4, majorelle 4A63B8, marble F2EFE8, mint A3CBB6, \
        mission_tile BC6A46, mud B99066, mustard D4A24A, navy 3F556E, ochre E3BE7E, \
        pale_blue A9C1D3, pastel_blue A9C1D6, pastel_green A9C6A4, pastel_pink E3B1B4, \
        pastel_yellow E8CF8A, patina 7FAE9C, peach EBB79A, pink DDA6B4, pink_brick CF9078, \
        pink_granite C99A8A, pink_marble E6C9BE, pise C97F5E, plaster F3F0E8, portland E3DED2, \
        red AA6152, red_brick A8553F, red_earth B5603F, red_roof 9E4A3C, red_sandstone B4735E, \
        red_tuff 7A5A4E, redwood 7C4C3A, roof CBC5BC, roof_green 2F7D5B, roof_grey 6A6F75, \
        roof_orange CC6B33, roof_tile C26A44, rosa D96A86, rose D39A8A, rust 9E5A40, \
        saffron E0913A, sage 93A98D, sail_white F4F2EC, sand D8C39A, sandstone B89C7A, \
        shingle 7A5A44, shutter_blue 8FA8BA, sienna C98C58, sillar EDE8DC, sky 8FB3D1, \
        sky_glass 4E92D6, slate 6D7E8F, soapstone 9A9C97, steel A9B0B6, stock_brick C9A870, \
        stone ABA7A3, stucco F3EEE2, tar 3B3836, teak 6E4B32, teal 5F9EA0, temple_red B8482F, \
        terracotta B5653F, tezontle 8E443E, thatch B49A6A, tile_blue 2FA6A8, timber 5C4838, \
        travertine E4DAC4, tuff 8B8377, tuff_pink C9917E, tunis_blue 4F86BC, turquoise 3FA3A0, \
        vermilion C24A33, weatherboard_green 7FA08A, white EEE8DC, white_concrete EDEAE2, \
        whitewash F5F1E7, wood 6E4B32, yellow E6C46E, yellow_tile E0B84A, zellige_green 2F7D5B, \
        zinc 8F9BA8";
    const LISTED_GLASS: [&str; 2] = ["glass", "sky_glass"];

    fn listed() -> Vec<(&'static str, (u8, u8, u8))> {
        LISTED
            .split(", ")
            .map(|item| {
                let (name, hex) = item.split_once(' ').unwrap();
                let c = u32::from_str_radix(hex, 16).unwrap();
                (name, ((c >> 16) as u8, (c >> 8) as u8, c as u8))
            })
            .collect()
    }

    /// What every listed name becomes.
    pub fn table() -> String {
        let row = |(name, _): (&str, _)| format!("{name}={:?}", material(&format!("lm_{name}")));
        listed().into_iter().map(row).collect::<Vec<_>>().join(",")
    }

    #[test]
    fn named_materials_map_to_the_generators_blocks() {
        assert_eq!(material("lm_brick"), Material::Block(BRICK));
        assert_eq!(material("lm_brick.reveal"), Material::Block(BRICK));
        assert_eq!(
            material("lm_patina"),
            Material::Block(WAXED_OXIDIZED_COPPER)
        );
        assert_eq!(material("lm_cream"), Material::Paint);
        assert_eq!(material("rim"), Material::Rim);
        assert_eq!(material("Material.001"), Material::Unknown);
        assert_eq!(material("sign:station"), Material::Unknown);
    }

    #[test]
    fn every_listed_material_is_in_the_table_and_gives_a_block() {
        let listed = listed();
        assert_eq!(listed.len(), 144);
        let unlisted = fresh();
        for (name, colour) in listed {
            for variant in ["", ".reveal", ".glass"] {
                let full = format!("lm_{name}{variant}");
                let m = material_noting(&full, &unlisted);
                let block = m.block(colour).unwrap_or_else(|| panic!("{full}: {m:?}"));
                let glass = variant == ".glass" || LISTED_GLASS.contains(&name);
                assert_eq!(matches!(m, Material::Glass(_)), glass, "{full}");
                assert_eq!(block.name().ends_with("glass"), glass, "{full}");
            }
        }
        assert_eq!(unlisted.to_report(), Vec::<String>::new());
    }

    #[test]
    fn glass_comes_out_as_glass() {
        for name in [
            "lm_glass",
            "lm_sky_glass",
            "lm_cream.glass",
            "lm_stone.glass",
            "lm_unobtainium.glass",
        ] {
            let Material::Glass(b) = material(name) else {
                panic!("{name} is not glass");
            };
            assert!(b.name().ends_with("glass"), "{name}: {}", b.name());
        }
    }

    static TEST_RUN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

    fn fresh() -> Unlisted {
        Unlisted {
            seen: Mutex::new((0, BTreeMap::new())),
            run: || TEST_RUN.load(std::sync::atomic::Ordering::SeqCst),
        }
    }

    #[test]
    fn a_name_the_table_lacks_is_painted_and_named_once_a_run() {
        let unlisted = fresh();
        let of = |name: &str| material_noting(name, &unlisted);
        assert_eq!(of("lm_new_stone"), Material::Paint);
        assert_eq!(of("lm_new_stone.reveal"), Material::Paint);
        assert!(of("lm_new_stone").block((120, 90, 70)).is_some());
        assert!(matches!(of("lm_new_stone.glass"), Material::Glass(_)));
        // A variant not known yet takes its wall's block and is not among the painted.
        assert_eq!(of("lm_brick.sill"), Material::Block(BRICK));
        // Names from elsewhere stay unknown, for the gate to count.
        assert_eq!(of("Material.001"), Material::Unknown);
        assert_eq!(
            unlisted.to_report(),
            ["lm_new_stone", "lm_new_stone.reveal"]
        );
        of("lm_new_stone");
        assert!(unlisted.to_report().is_empty(), "named once");
        // The window's next run names it again.
        TEST_RUN.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        of("lm_new_stone");
        assert_eq!(unlisted.to_report(), ["lm_new_stone"]);
    }

    #[test]
    fn paint_reads_the_colour_as_stored() {
        // The catalogue stores sRGB bytes: brick red must not pale into stone.
        let red = Material::Paint.block((155, 88, 76)).unwrap();
        let white = Material::Paint.block((217, 211, 205)).unwrap();
        assert_ne!(red, white);
        assert!(Material::Rim.block((0, 0, 0)).is_none());
    }
}
