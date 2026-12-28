//! Small, freestanding pieces. A quarter turn rotates the footprint and
//! all directional block states together, just like the larger models.

use super::{Model, Rect, StructureSchematic};
use crate::block_definitions::*;
use crate::osm_parser::ProcessedElement;
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub(super) enum Piece {
    Swing,
    DoubleSwing,
    Slide,
}

impl Piece {
    pub(super) fn model(self) -> &'static Model {
        static MODELS: OnceLock<[Model; 3]> = OnceLock::new();
        &MODELS.get_or_init(|| [swing(1), swing(2), slide()])[self as usize]
    }
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) struct Device {
    pub x: i32,
    pub z: i32,
    pub piece: Piece,
    pub turn: Option<u8>,
}

impl Device {
    pub(super) fn mapped(element: &ProcessedElement) -> Option<Self> {
        let tags = element.tags();
        let piece = match tags.get("playground")?.as_str() {
            "swing"
                if tags
                    .get("capacity")
                    .is_some_and(|s| s.parse::<usize>().is_ok_and(|n| n >= 2)) =>
            {
                Piece::DoubleSwing
            }
            "swing" => Piece::Swing,
            "slide" => Piece::Slide,
            _ => return None,
        };
        if tags.contains_key("leisure")
            || !crate::element_processing::leisure::ground_playground(tags)
        {
            return None;
        }
        let (x, z, turn) = match element {
            ProcessedElement::Node(n) => (n.x, n.z, None),
            ProcessedElement::Way(w) => {
                let a = w.nodes.first()?;
                let b = w.nodes.last()?;
                let r = w
                    .nodes
                    .iter()
                    .map(|n| Rect::at(n.x, n.z))
                    .reduce(Rect::union)?;
                let turn = if (a.x, a.z) == (b.x, b.z) {
                    // Closed outlines describe the footprint, with no downhill end.
                    u8::from(r.z1 - r.z0 > r.x1 - r.x0)
                } else {
                    let mut k = if a.x.abs_diff(b.x) >= a.z.abs_diff(b.z) {
                        if b.x >= a.x {
                            0
                        } else {
                            2
                        }
                    } else if b.z >= a.z {
                        1
                    } else {
                        3
                    };
                    if tags.get("incline").is_some_and(|s| {
                        s == "up"
                            || s.trim_end_matches('%')
                                .parse::<f32>()
                                .is_ok_and(|v| v > 0.0)
                    }) {
                        k ^= 2;
                    }
                    k
                };
                let (x, z) = r.centre();
                (x, z, Some(turn))
            }
            ProcessedElement::Relation(_) => return None,
        };
        Some(Self { x, z, piece, turn })
    }
}

fn model(width: i32, voxels: Vec<(i32, i32, i32, BlockWithProperties)>) -> Model {
    let schem = StructureSchematic {
        width,
        length: 3,
        voxels,
        anchor_x: 0,
        anchor_z: 0,
        max_extent: 0,
    }
    .centered();
    Model::new(schem).expect("play equipment has a footprint")
}

/// The pairs of uprights turn into the crossbeam at the top. Each seat
/// hangs from two chains, with a gap between neighbouring seats.
fn swing(seats: i32) -> Model {
    let end = 3 * seats;
    let mut blocks = Vec::new();
    let mut put = |x, y, z, b| blocks.push((x, y, z, BlockWithProperties::simple(b)));
    for x in [0, end] {
        for z in [0, 2] {
            put(x, 0, z, SPRUCE_FENCE);
            put(x, 1, z, SPRUCE_FENCE);
        }
        put(x, 2, 1, SPRUCE_PLANKS);
    }
    for x in 0..=end {
        put(x, 3, 1, WARPED_SLAB);
        if x % 3 != 0 {
            put(x, 2, 1, CHAIN_Y);
            put(x, 1, 1, CHAIN_Y);
            put(x, 0, 1, OAK_SLAB_TOP);
        }
    }
    for x in [0, end] {
        for (z, facing) in [(0, StairFacing::South), (2, StairFacing::North)] {
            let brace = create_stair_with_properties(SPRUCE_STAIRS, facing, StairShape::Straight);
            blocks.push((x, 2, z, brace));
        }
    }
    model(end + 1, blocks)
}

/// The stairs meet back to back at the crest. Each tread has a support
/// underneath, so the two flights rise by half a block at each step.
fn slide() -> Model {
    let mut blocks = Vec::new();
    let mut put = |x, y, z, b| blocks.push((x, y, z, BlockWithProperties::simple(b)));
    for z in [0, 2] {
        put(2, 0, z, SPRUCE_FENCE);
        put(2, 1, z, SPRUCE_FENCE);
        put(2, 2, z, CYAN_CONCRETE);
        put(2, 3, z, SPRUCE_FENCE);
        put(1, 1, z, SPRUCE_PLANKS);
        put(1, 2, z, SPRUCE_FENCE);
        for x in 3..=5 {
            put(x, 5 - x, z, YELLOW_CONCRETE);
        }
    }
    for x in 1..5 {
        put(x, (x - 1).min(4 - x), 1, SPRUCE_PLANKS);
    }
    // Join the stepped yellow edges from below. A half tread at the
    // high end leaves daylight under the chute.
    let brace = top_stair(create_stair_with_properties(
        BAMBOO_STAIRS,
        StairFacing::East,
        StairShape::Straight,
    ));
    for z in [0, 2] {
        for x in 3..=4 {
            blocks.push((x, 4 - x, z, brace.clone()));
        }
    }
    for x in 0..3 {
        let tread =
            create_stair_with_properties(SPRUCE_STAIRS, StairFacing::East, StairShape::Straight);
        let chute = create_stair_with_properties(
            SMOOTH_QUARTZ_STAIRS,
            StairFacing::West,
            StairShape::Straight,
        );
        blocks.push((x, x, 1, tread));
        blocks.push((5 - x, x, 1, chute));
    }
    model(6, blocks)
}
