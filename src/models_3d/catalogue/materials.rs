//! The catalogue's named materials (`lm_<name>`, with `.glass` and `.reveal` variants, and `rim`)
//! as blocks, using the generator's own picks for the same materials.

use crate::block_definitions::*;
use crate::block_palette::facade_block_for_color;

/// What a catalogue material becomes.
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
    if name == "rim" {
        return Material::Rim;
    }
    let Some(rest) = name.strip_prefix("lm_") else {
        return Material::Unknown;
    };
    let (base, variant) = rest.split_once('.').unwrap_or((rest, ""));
    let base_material = base_material(base);
    match variant {
        "" | "reveal" => base_material,
        "glass" if base_material != Material::Unknown => Material::Glass(GRAY_STAINED_GLASS),
        _ => Material::Unknown,
    }
}

fn base_material(base: &str) -> Material {
    use Material::{Block as B, Glass, Paint};
    match base {
        "brick" | "dark_brick" => B(BRICK),
        "terracotta" => B(TERRACOTTA),
        "stone" => B(STONE_BRICKS),
        "granite" => B(POLISHED_ANDESITE),
        "limestone" => B(MUSHROOM_STEM),
        "marble" => B(QUARTZ_BLOCK),
        "sandstone" | "sand" | "buff" => B(SMOOTH_SANDSTONE),
        "concrete" => B(LIGHT_GRAY_CONCRETE),
        "slate" => B(COBBLED_DEEPSLATE),
        "roof" | "zinc" => B(POLISHED_ANDESITE),
        "copper" | "patina" => B(WAXED_OXIDIZED_COPPER),
        "steel" => B(IRON_BLOCK),
        "iron" | "cast_iron" => B(GRAY_CONCRETE),
        "gold" => B(GOLD_BLOCK),
        "wood" | "timber" => B(SPRUCE_PLANKS),
        "glass" => Glass(GRAY_STAINED_GLASS),
        "sky_glass" => Glass(LIGHT_BLUE_STAINED_GLASS),
        "white" | "cream" | "ivory" | "beige" | "butter" | "yellow" | "ochre" | "peach"
        | "salmon" | "rose" | "pink" | "red" | "dark_red" | "orange" | "brown" | "tan"
        | "khaki" | "olive" | "green" | "dark_green" | "pastel_green" | "mint" | "teal" | "sky"
        | "blue" | "navy" | "lilac" | "purple" | "grey" | "light_grey" | "dark_grey" | "dark"
        | "black" => Paint,
        _ => Material::Unknown,
    }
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
mod tests {
    use super::*;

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
        assert_eq!(material("lm_unobtainium"), Material::Unknown);
        assert_eq!(material("Material.001"), Material::Unknown);
        assert_eq!(material("lm_unobtainium.glass"), Material::Unknown);
    }

    #[test]
    fn glass_comes_out_as_glass() {
        for name in [
            "lm_glass",
            "lm_sky_glass",
            "lm_cream.glass",
            "lm_stone.glass",
        ] {
            let Material::Glass(b) = material(name) else {
                panic!("{name} is not glass");
            };
            assert!(b.name().ends_with("glass"), "{name}: {}", b.name());
        }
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
