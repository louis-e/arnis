//! Building entries: single real buildings the project publishes, by values or by a drawing.

mod drawing;
mod list;
mod relief;
mod squares;
mod whole;

pub(crate) use drawing::say;
pub use drawing::{prescan, prewarm};
pub(crate) use list::cache_root;
pub use list::{hold_for_pieces, read_list_meanwhile, HELD_ENV};
pub(crate) use relief::{
    forget as forget_reliefs, held_masks as relief_masks, plan_for as relief_plan,
};
pub(crate) use whole::{keep as keep_whole, listed_in_piece};

use crate::args::Args;
use crate::building_values::Record;
use crate::coordinate_system::geographic::LLBBox;
use crate::osm_parser::{keeps_members_whole, OsmData};
use std::collections::BTreeSet;

/// Whether this run reads the entries: with 3D models on, where it builds buildings on Earth.
pub fn active(args: &Args) -> bool {
    args.use_3d && !args.skip_objects() && args.buildings && args.body.is_earth()
}

/// The entries that replace an element of `data`, in the list's order.
fn present(list: &list::Entries, data: &OsmData) -> BTreeSet<usize> {
    let elements = data.elements().iter();
    elements
        .filter_map(|e| list.entry_for(&e.r#type, e.id))
        .collect()
}

/// The values of the entries whose buildings the map data holds, as building-values records.
pub fn values_for(args: &Args, data: &OsmData) -> Vec<Record> {
    if !active(args) {
        return Vec::new();
    }
    let list = list::snapshot();
    if list.entries.is_empty() {
        return Vec::new();
    }
    let present = present(&list, data);
    let values = |i: usize| list.entries[i].values.iter().cloned();
    present.into_iter().flat_map(values).collect()
}

fn lift(d: &list::Drawing) -> i32 {
    match d.levelled {
        true => crate::landmarks::MAX_LEVELLED_SPREAD,
        false => 0,
    }
}

/// Whether a world of `args` can hold `d` at all: one it leaves out asks no room of its terrain.
fn has_room(d: &list::Drawing, args: &Args) -> bool {
    use crate::ground::{auto_height, min_ground_level, world_top_y};
    let extended = args.disable_height_limit || auto_height(args);
    let height = crate::landmarks::drawing_height(d.size[1] - d.origin[1], args.scale);
    let room = world_top_y(args, extended) - min_ground_level(args, extended);
    crate::landmarks::cut_allowed(height - room, height)
}

/// Where a drawing at (`lat`, `lon`) counts in `area`: at its anchor, or for one outside at the nearest
/// edge if it can be placed. Its building ends `pad` past the edge unless it is held `whole`.
fn counted_at(
    d: &list::Drawing,
    (lat, lon): (f64, f64),
    area: &LLBBox,
    scale: f64,
    pad: i32,
    whole: bool,
) -> Option<(f64, f64)> {
    use crate::landmarks::{FAR_FROM_BUILDING, MOST_BEYOND_PERCENT, NEAR_BUILDING};
    if crate::elevation::peaks::inside(area, lat, lon) {
        return Some((lat, lon));
    }
    let (lo, hi) = (area.min(), area.max());
    let k = 111_195.0;
    let kx = k * lat.to_radians().cos();
    let (west, east) = ((lo.lng() - lon) * kx, (hi.lng() - lon) * kx);
    let (north, south) = ((lat - hi.lat()) * k, (lat - lo.lat()) * k);
    // Its cells as they lie on the map, the turn of the world it was drawn in taken back.
    let (sin, cos) = d.turn.to_radians().sin_cos();
    let past = |x: i32, z: i32| {
        let (x, z) = (f64::from(x - d.origin[0]), f64::from(z - d.origin[2]));
        let (x, z) = (x * cos + z * sin, z * cos - x * sin);
        (west - x).max(x - east).max(north - z).max(z - south)
    };
    // A sample of a big one, its last rows always: it may reach into the area by them alone.
    let step = (d.size[0].max(d.size[2]) / 64).max(1);
    let sampled = |n: i32| (0..n).filter(move |i| i % step == 0 || *i == n - 1);
    let cells: Vec<f64> = sampled(d.size[0])
        .flat_map(|x| sampled(d.size[2]).map(move |z| past(x, z)))
        .collect();
    let beyond = |most: i32| {
        // past is in metres, but the piece halo and placement limits are in blocks.
        let limit = crate::landmarks::drawing_margin(most, scale) + pad;
        let over = cells.iter().filter(|&&p| p * scale > f64::from(limit));
        over.count()
    };
    let near = beyond(FAR_FROM_BUILDING) == 0
        && beyond(NEAR_BUILDING) * 100 <= cells.len() * MOST_BEYOND_PERCENT;
    (cells.iter().any(|&p| p <= 0.0) && (whole || near))
        .then(|| (lat.clamp(lo.lat(), hi.lat()), lon.clamp(lo.lng(), hi.lng())))
}

/// Whether `data` holds a building of `entry` as a multipolygon, whose members no edge cuts.
fn held_whole(entry: &list::Entry, data: &OsmData) -> bool {
    data.elements().iter().any(|e| {
        e.r#type == "relation"
            && entry.replaces.contains(&("relation", e.id))
            && e.tags.as_ref().is_some_and(keeps_members_whole)
    })
}

/// The drawings this world may take, each as high as it stands, for the build height.
/// `rotation` is the world's, or `None` while it is not settled, which counts every drawing.
pub fn tall_models_in(
    data: &OsmData,
    args: &Args,
    rotation: Option<f64>,
) -> Vec<crate::elevation::TallModel> {
    if !drawing::placed(args) {
        return Vec::new();
    }
    let list = list::snapshot();
    if list.entries.is_empty() {
        return Vec::new();
    }
    let pad = crate::projection::ProjectionSpec::from_args(args).clip_pad;
    let entries = present(&list, data).into_iter().map(|i| &list.entries[i]);
    entries
        .filter_map(|e| Some((e, e.drawing.as_ref()?)))
        .filter(|(_, d)| has_room(d, args))
        .filter(|(_, d)| rotation.is_none_or(|r| d.fits(r)))
        .filter_map(|(e, d)| {
            let (lat, lon) = match &args.bbox {
                Some(area) => counted_at(
                    d,
                    (e.lat, e.lon),
                    area,
                    args.scale,
                    pad,
                    held_whole(e, data),
                )?,
                None => (e.lat, e.lon),
            };
            Some(crate::elevation::TallModel {
                lat,
                lon,
                // One that stands level may stand this much over the ground at its anchor.
                height_m: f64::from(
                    crate::landmarks::drawing_height(d.size[1] - d.origin[1], args.scale) + lift(d),
                ) / args.scale,
            })
        })
        .collect()
}
