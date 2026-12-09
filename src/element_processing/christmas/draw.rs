//! Drawing in a model's own frame: u to its right, v to its back, y up from its floor.

use crate::block_definitions::*;
use crate::element_processing::structure_kit::{facing_name, with_props};
use crate::world_editor::WorldEditor;

pub(super) struct Canvas<'e, 'w> {
    pub ed: &'e mut WorldEditor<'w>,
    pub origin: (i32, i32),
    pub right: (i32, i32),
    pub back: (i32, i32),
    /// The floor's height: y 0 is the ground the model stands on.
    pub base: i32,
}

impl<'e, 'w> Canvas<'e, 'w> {
    pub fn new(
        ed: &'e mut WorldEditor<'w>,
        origin: (i32, i32),
        right: (i32, i32),
        back: (i32, i32),
        base: i32,
    ) -> Self {
        Self {
            ed,
            origin,
            right,
            back,
            base,
        }
    }

    pub fn cell(&self, u: i32, v: i32) -> (i32, i32) {
        (
            self.origin.0 + u * self.right.0 + v * self.back.0,
            self.origin.1 + u * self.right.1 + v * self.back.1,
        )
    }

    /// The world step of local direction (du, dv).
    pub fn dir(&self, du: i32, dv: i32) -> (i32, i32) {
        (
            du * self.right.0 + dv * self.back.0,
            du * self.right.1 + dv * self.back.1,
        )
    }

    pub fn facing(&self, du: i32, dv: i32) -> &'static str {
        facing_name(self.dir(du, dv))
    }

    /// Sets a block where the cell is empty or holds only grass or flowers.
    pub fn put(&mut self, u: i32, v: i32, y: i32, block: Block) {
        self.put_p(u, v, y, BlockWithProperties::simple(block));
    }

    pub fn put_p(&mut self, u: i32, v: i32, y: i32, block: BlockWithProperties) {
        let (x, z) = self.cell(u, v);
        let y = self.base + y;
        let over: Option<&[Block]> = self
            .ed
            .get_block_absolute(x, y, z)
            .is_some_and(crate::ground_decoration::is_undergrowth)
            .then_some(&[]);
        self.ed
            .set_block_with_properties_absolute(block, x, y, z, None, over);
    }

    /// Clears grass and flowers from a cell meant to stay open.
    pub fn weed(&mut self, u: i32, v: i32, y: i32) {
        let (x, z) = self.cell(u, v);
        let y = self.base + y;
        if self
            .ed
            .get_block_absolute(x, y, z)
            .is_some_and(crate::ground_decoration::is_undergrowth)
        {
            self.ed.clear_block_absolute(x, y, z);
        }
    }

    /// Writes over whatever stands there, as a floor laid over paving.
    pub fn force(&mut self, u: i32, v: i32, y: i32, block: Block) {
        let (x, z) = self.cell(u, v);
        self.ed
            .set_block_absolute(block, x, self.base + y, z, None, Some(&[]));
    }

    /// Stairs climbing toward local direction `toward`.
    pub fn stairs(&mut self, u: i32, v: i32, y: i32, block: Block, toward: (i32, i32)) {
        let b = with_props(
            block,
            &[
                ("facing", self.facing(toward.0, toward.1)),
                ("half", "bottom"),
            ],
        );
        self.put_p(u, v, y, b);
    }

    pub fn lantern(&mut self, u: i32, v: i32, y: i32, hanging: bool) {
        let b = with_props(
            LANTERN,
            &[("hanging", if hanging { "true" } else { "false" })],
        );
        self.put_p(u, v, y, b);
    }

    pub fn candles(&mut self, u: i32, v: i32, y: i32, block: Block, count: u8) {
        let n = count.clamp(1, 4).to_string();
        self.put_p(
            u,
            v,
            y,
            with_props(block, &[("candles", &n), ("lit", "true")]),
        );
    }

    /// A log or chain lying along local (du, dv), or standing when both are 0.
    pub fn along(&mut self, u: i32, v: i32, y: i32, block: Block, du: i32, dv: i32) {
        let (dx, _) = self.dir(du, dv);
        let axis = if du == 0 && dv == 0 {
            "y"
        } else if dx != 0 {
            "x"
        } else {
            "z"
        };
        self.put_p(u, v, y, with_props(block, &[("axis", axis)]));
    }

    /// A banner hung on the wall behind it, toward local (du, dv).
    pub fn wall_banner(&mut self, u: i32, v: i32, y: i32, block: Block, du: i32, dv: i32) {
        let b = with_props(block, &[("facing", self.facing(-du, -dv))]);
        self.put_p(u, v, y, b);
    }

    /// Ground under each column, so a model on a slope stands on a footing, not on air.
    pub fn footing(&mut self, u: i32, v: i32, block: Block) {
        let (x, z) = self.cell(u, v);
        let ground = self.ed.get_ground_level(x, z);
        for y in ground + 1..=self.base {
            self.ed.set_block_absolute(block, x, y, z, None, None);
        }
    }
}

/// The highest ground under the cells, which a model's floor is laid at.
pub(super) fn floor_level(ed: &WorldEditor, cells: impl Iterator<Item = (i32, i32)>) -> i32 {
    cells
        .map(|(x, z)| ed.get_ground_level(x, z))
        .max()
        .unwrap_or_else(|| ed.get_ground_level(0, 0))
}

/// Whether anything already stands in the cells from one to `height` over the floor.
pub(super) fn crowded(
    ed: &WorldEditor,
    cells: impl Iterator<Item = (i32, i32)>,
    base: i32,
    height: i32,
) -> bool {
    // Undergrowth is left out: a tile's halo drops it, and both tiles must agree.
    cells.filter(|&(x, z)| ed.in_bounds(x, z)).any(|(x, z)| {
        (base + 1..=base + height).any(|y| {
            ed.get_block_absolute(x, y, z)
                .is_some_and(|b| b != AIR && !crate::ground_decoration::is_undergrowth(b))
        })
    })
}

/// Leaves that never decay, whatever log is near.
pub(super) fn leaves(block: Block) -> BlockWithProperties {
    with_props(block, &[("persistent", "true")])
}

/// A lit campfire whose smoke rises.
pub(super) fn campfire(facing: &str) -> BlockWithProperties {
    with_props(
        CAMPFIRE,
        &[
            ("lit", "true"),
            ("signal_fire", "false"),
            ("facing", facing),
        ],
    )
}
