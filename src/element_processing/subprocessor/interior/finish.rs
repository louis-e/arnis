//! Floors and lamps for every unit but homes, which lay and hang their own.

use super::canvas::{hanging_lantern, mix, Canvas};
use super::uses::{Eatery, Faith, Goods, Use};
use super::FloorCtx;
use crate::block_definitions::*;
use crate::element_processing::buildings::cached_prop_block;

/// How a floor is laid: one block, a checkerboard of two, the first flecked with
/// the second, or a carpet over what is there.
#[derive(Clone, Copy)]
pub(super) enum Floor {
    Plain(Block),
    Checker(Block, Block),
    Fleck(Block, Block),
    Carpet(Block),
}

impl Floor {
    fn at(self, x: i32, z: i32) -> Block {
        match self {
            Floor::Plain(b) | Floor::Carpet(b) => b,
            Floor::Checker(a, b) => {
                if (x + z).rem_euclid(2) == 0 {
                    a
                } else {
                    b
                }
            }
            Floor::Fleck(a, b) => {
                if mix(x, z, 0xF1EC).is_multiple_of(5) {
                    b
                } else {
                    a
                }
            }
        }
    }
}

#[derive(Clone, Copy)]
enum Lamp {
    /// A lantern hung from the ceiling, for warm rooms.
    Lantern,
    /// A rod lamp, for shops, offices and wards.
    Rod,
}

/// Lays a floor over every cell of a room not yet relaid.
pub(super) fn lay(c: &mut Canvas, zone: u16, floor: Floor) {
    for (x, z) in c.cells(zone) {
        if c.floored(x, z) {
            continue;
        }
        match floor {
            Floor::Carpet(b) => {
                c.cover(x, z, b);
            }
            _ => c.floor(x, z, floor.at(x, z)),
        }
    }
}

fn floor_for(use_: Use, ctx: &FloorCtx) -> Option<Floor> {
    let marble = Floor::Checker(POLISHED_DIORITE, POLISHED_ANDESITE);
    let tiles = Floor::Checker(WHITE_CONCRETE, LIGHT_GRAY_CONCRETE);
    let terracotta = Floor::Checker(TERRACOTTA, WHITE_TERRACOTTA);
    Some(match use_ {
        Use::Home => return None,
        Use::Shop(goods) => match goods {
            Goods::General | Goods::Grocery | Goods::Butcher => tiles,
            Goods::Bakery | Goods::Florist | Goods::Drinks => terracotta,
            Goods::Books => Floor::Plain(DARK_OAK_PLANKS),
            Goods::Clothes => Floor::Plain(PALE_OAK_PLANKS),
            Goods::Toys => Floor::Plain(BIRCH_PLANKS),
            Goods::Furniture => Floor::Plain(ctx.wood.planks),
            Goods::Electronics => Floor::Plain(LIGHT_GRAY_CONCRETE),
            Goods::Hardware => Floor::Fleck(POLISHED_ANDESITE, GRAY_CONCRETE),
            Goods::Pharmacy => Floor::Plain(CALCITE),
            Goods::Jewelry => marble,
            Goods::Salon => Floor::Checker(WHITE_CONCRETE, BLACK_CONCRETE),
        },
        Use::Supermarket => tiles,
        Use::Food(Eatery::FastFood) => Floor::Checker(WHITE_CONCRETE, RED_CONCRETE),
        Use::Food(Eatery::Bar) => Floor::Plain(DARK_OAK_PLANKS),
        Use::Food(_) => Floor::Plain(ctx.wood.planks),
        Use::Office => Floor::Carpet(LIGHT_GRAY_CARPET),
        Use::Bank => marble,
        Use::Workshop | Use::Factory => Floor::Fleck(POLISHED_ANDESITE, GRAY_CONCRETE),
        Use::School | Use::Kindergarten => Floor::Plain(BIRCH_PLANKS),
        Use::Library | Use::Museum => Floor::Plain(DARK_OAK_PLANKS),
        // Grey linoleum, so the white beds stand out.
        Use::Clinic | Use::Hospital => Floor::Plain(LIGHT_GRAY_CONCRETE),
        // The lobby downstairs in marble, the rooms in boards under their carpet.
        Use::Hotel if ctx.floor == 0 && ctx.floors > 1 => marble,
        Use::Hotel => Floor::Plain(DARK_OAK_PLANKS),
        Use::Station => Floor::Checker(SMOOTH_STONE, POLISHED_ANDESITE),
        Use::Worship(Faith::Muslim) => return None,
        Use::Worship(_) => marble,
        Use::SportsHall => Floor::Plain(ctx.wood.planks),
        Use::Gym | Use::Auditorium => Floor::Plain(GRAY_CONCRETE),
        Use::Warehouse => Floor::Plain(LIGHT_GRAY_CONCRETE),
        // Boards strewn with straw; bare earth would grow grass.
        Use::Barn => Floor::Fleck(SPRUCE_PLANKS, HAY_BALE),
    })
}

fn lamp_for(use_: Use) -> Option<Lamp> {
    match use_ {
        Use::Home => None,
        Use::Shop(goods) => Some(match goods {
            Goods::Electronics
            | Goods::Hardware
            | Goods::Pharmacy
            | Goods::Jewelry
            | Goods::Clothes
            | Goods::Toys
            | Goods::Salon => Lamp::Rod,
            _ => Lamp::Lantern,
        }),
        Use::Supermarket
        | Use::Office
        | Use::Bank
        | Use::School
        | Use::Clinic
        | Use::Hospital
        | Use::Museum
        | Use::Gym
        | Use::SportsHall
        | Use::Auditorium
        | Use::Food(Eatery::FastFood) => Some(Lamp::Rod),
        _ => Some(Lamp::Lantern),
    }
}

/// Lamps spread evenly over a room, unless it is tall enough for chandeliers.
fn lamps(c: &mut Canvas, zone: u16, lamp: Lamp) {
    let Some(b) = c.bounds(zone) else {
        return;
    };
    if c.tall() {
        return;
    }
    let (block, spacing) = match lamp {
        Lamp::Lantern => (hanging_lantern(), 5),
        Lamp::Rod => (cached_prop_block(END_ROD, &[("facing", "down")]), 6),
    };
    let (w, d) = (b.max_x - b.min_x + 1, b.max_z - b.min_z + 1);
    let (nx, nz) = (
        ((w + spacing / 2) / spacing).max(1),
        ((d + spacing / 2) / spacing).max(1),
    );
    for i in 0..nx {
        for k in 0..nz {
            let x = b.min_x + (2 * i + 1) * w / (2 * nx);
            let z = b.min_z + (2 * k + 1) * d / (2 * nz);
            for (dx, dz) in [(0, 0), (1, 0), (0, 1), (-1, 0), (0, -1)] {
                if c.hang(x + dx, z + dz, block.clone()) {
                    break;
                }
            }
        }
    }
}

/// Floors and lamps over a unit and the rooms it was split into.
pub(super) fn finish(c: &mut Canvas, rooms: &[u16], use_: Use, ctx: &FloorCtx) {
    let floor = floor_for(use_, ctx);
    let lamp = lamp_for(use_);
    for &room in rooms {
        c.focus(room);
        if let Some(floor) = floor {
            lay(c, room, floor);
        }
        if let Some(lamp) = lamp {
            lamps(c, room, lamp);
        }
    }
}
