//! Building entries: how to build single real buildings, from a list the project publishes.
//! An entry carries values, which the generator builds its building from at any turn of the
//! world, and may carry a drawing, the whole building as blocks, which is fetched and placed
//! only where the world's turn fits it. Nothing of it can hold up or fail a run.

mod drawing;
mod list;

pub use drawing::{prescan, prewarm};
pub(crate) use list::cache_root;
pub use list::{hold_for_pieces, read_list_meanwhile, HELD_ENV};

use crate::args::Args;
use crate::building_values::Record;
use crate::osm_parser::OsmData;
use std::collections::BTreeSet;

/// Whether this run reads the entries: with 3D models on, where it builds buildings.
pub fn active(args: &Args) -> bool {
    args.use_3d && !args.skip_objects() && args.buildings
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
        .filter(|(_, d)| {
            rotation.is_none_or(|r| crate::landmarks::quarter_turns(d.turn, r).is_some())
        })
        .map(|(e, d)| crate::elevation::TallModel {
            lat: e.lat,
            lon: e.lon,
            height_m: f64::from(d.size[1] - d.origin[1]),
        })
        .collect()
}
