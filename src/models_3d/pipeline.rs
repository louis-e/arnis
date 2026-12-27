//! Orchestrates 3D-model substitution: Wikidata → catalogue, each leaving what an
//! earlier one claimed, and both what a landmark or a building entry holds.

use crate::args::Args;
use crate::coordinate_system::geographic::LLBBox;
use crate::models_3d::{catalogue, wikidata};
use crate::osm_parser::ProcessedElement;
use crate::world_editor::WorldEditor;
use std::collections::HashSet;

pub struct Models3dPipeline {
    wikidata: wikidata::PrescanResult,
    catalogue: catalogue::PrescanResult,
    union_suppressed: HashSet<(&'static str, u64)>,
}

impl Models3dPipeline {
    /// Downloads the models; none takes what a landmark claims or an entry holds.
    pub fn prescan(
        elements: &[ProcessedElement],
        args: &Args,
        already_suppressed: &HashSet<(&'static str, u64)>,
        held: &HashSet<(&'static str, u64)>,
        llbbox: LLBBox,
    ) -> Self {
        let mut combined: HashSet<(&'static str, u64)> =
            already_suppressed.union(held).copied().collect();
        let wikidata = wikidata::prescan(elements, &combined, args.rotation, args.scale);
        combined.extend(wikidata.suppressed_ids.iter().copied());
        let catalogue = catalogue::prescan(elements, &combined, llbbox, args);
        combined.extend(catalogue.suppressed_ids.iter().copied());
        combined.retain(|key| !held.contains(key) || already_suppressed.contains(key));

        Self {
            wikidata,
            catalogue,
            union_suppressed: combined,
        }
    }

    pub fn suppressed(&self) -> &HashSet<(&'static str, u64)> {
        &self.union_suppressed
    }

    /// Regions each 3D placement may write to, in `place` order, so stream-to-disk can keep
    /// them resident until it is placed.
    pub fn placement_regions(&self, scale: f64) -> Vec<Vec<(i32, i32)>> {
        let mut out = self.wikidata.placement_regions(scale);
        out.extend(self.catalogue.placement_regions());
        out
    }

    pub fn placement_count(&self) -> usize {
        self.wikidata.placement_count() + self.catalogue.placement_count()
    }

    /// Places `indices` (into `placement_regions`, ascending).
    pub fn place(&self, editor: &mut WorldEditor, indices: &[usize]) {
        let [wd, cat] = split_indices(indices, self.wikidata.placement_count());
        wikidata::place_wikidata_models(editor, &self.wikidata, &wd);
        catalogue::place_catalogue_models(editor, &self.catalogue, &cat);
    }
}

/// `indices` into the placements of both sources in turn, given how many Wikidata placed, as
/// each source's own indices.
fn split_indices(indices: &[usize], wikidata: usize) -> [Vec<usize>; 2] {
    let (wd, cat): (Vec<usize>, Vec<usize>) = indices.iter().partition(|&&i| i < wikidata);
    [wd, cat.into_iter().map(|i| i - wikidata).collect()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_an_entry_holds_is_claimed_and_not_suppressed() {
        use clap::Parser;
        let args = Args::parse_from(["arnis", "--bbox=40.7432,-73.9983,40.7454,-73.9953"]);
        let llbbox = LLBBox::new(40.7432, -73.9983, 40.7454, -73.9953).unwrap();
        let replaced: HashSet<(&'static str, u64)> = [("way", 1), ("way", 2)].into();
        let held: HashSet<(&'static str, u64)> = [("way", 2), ("way", 3)].into();
        let pipeline = Models3dPipeline::prescan(&[], &args, &replaced, &held, llbbox);
        assert_eq!(pipeline.suppressed(), &replaced);
        assert_eq!(pipeline.placement_count(), 0);
    }

    #[test]
    fn catalogue_placements_follow_those_of_wikidata() {
        assert_eq!(split_indices(&[0, 2, 3], 2), [vec![0], vec![0, 1]]);
        assert_eq!(split_indices(&[0, 1], 0), [vec![], vec![0, 1]]);
        assert_eq!(split_indices(&[1], 2), [vec![1], vec![]]);
    }
}
