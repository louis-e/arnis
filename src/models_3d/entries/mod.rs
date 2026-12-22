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
use crate::osm_parser::OsmData;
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
    let height = d.size[1] - d.origin[1];
    let room = world_top_y(args, extended) - min_ground_level(args, extended);
    crate::landmarks::cut_allowed(height - room, height)
}

/// Where `area` counts the height of a drawing at (`lat`, `lon`): at its edge for one that only reaches in.
fn counted_at(d: &list::Drawing, (lat, lon): (f64, f64), area: Option<&LLBBox>) -> (f64, f64) {
    let Some(area) = area else {
        return (lat, lon);
    };
    let (lo, hi) = (area.min(), area.max());
    let near = (lat.clamp(lo.lat(), hi.lat()), lon.clamp(lo.lng(), hi.lng()));
    let k = 111_320.0;
    let off = ((near.0 - lat) * k).hypot((near.1 - lon) * k * lat.to_radians().cos());
    let far = |axis: usize| d.origin[axis].max(d.size[axis] - d.origin[axis]);
    match off <= f64::from(far(0)).hypot(f64::from(far(2))) {
        true => near,
        false => (lat, lon),
    }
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
    let entries = present(&list, data).into_iter().map(|i| &list.entries[i]);
    entries
        .filter_map(|e| Some((e, e.drawing.as_ref()?)))
        .filter(|(_, d)| has_room(d, args))
        .filter(|(_, d)| {
            rotation.is_none_or(|r| crate::landmarks::quarter_turns(d.turn, r).is_some())
        })
        .map(|(e, d)| {
            let (lat, lon) = counted_at(d, (e.lat, e.lon), args.bbox.as_ref());
            crate::elevation::TallModel {
                lat,
                lon,
                // One that stands level may stand this much over the ground at its anchor.
                height_m: f64::from(d.size[1] - d.origin[1] + lift(d)),
            }
        })
        .collect()
}
