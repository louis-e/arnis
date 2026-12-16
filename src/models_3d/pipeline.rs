//! Orchestrates 3D-model substitution: 3DMR → Wikidata → catalogue, each leaving what an
//! earlier one claimed, and all of them what a landmark or a building entry holds.

use crate::args::Args;
use crate::coordinate_system::geographic::LLBBox;
use crate::models_3d::{catalogue, three_dmr, wikidata};
use crate::osm_parser::ProcessedElement;
use crate::world_editor::WorldEditor;
use std::collections::HashSet;

pub struct Models3dPipeline {
    three_dmr: three_dmr::PrescanResult,
    wikidata: wikidata::PrescanResult,
    catalogue: catalogue::PrescanResult,
    union_suppressed: HashSet<(&'static str, u64)>,
}

impl Models3dPipeline {
    /// `already_suppressed` holds elements a landmark model already claims, `held` those a
    /// building entry leaves to the generator: no model takes either, and only the first
    /// are suppressed.
    pub fn prescan(
        elements: &[ProcessedElement],
        args: &Args,
        already_suppressed: &HashSet<(&'static str, u64)>,
        held: &HashSet<(&'static str, u64)>,
        llbbox: LLBBox,
    ) -> Self {
        let mut combined: HashSet<(&'static str, u64)> =
            already_suppressed.union(held).copied().collect();
        let three_dmr = three_dmr::prescan(elements, &combined, args.rotation);
        combined.extend(three_dmr.suppressed_ids.iter().copied());
        let wikidata = wikidata::prescan(elements, &combined, args.rotation, args.scale);
        combined.extend(wikidata.suppressed_ids.iter().copied());
        let catalogue = catalogue::prescan(elements, &combined, llbbox, args);
        combined.extend(catalogue.suppressed_ids.iter().copied());
        combined.retain(|key| !held.contains(key) || already_suppressed.contains(key));

        Self {
            three_dmr,
            wikidata,
            catalogue,
            union_suppressed: combined,
        }
    }

    /// Wikidata and catalogue models download in `prescan`, 3DMR ones when placed or here.
    pub fn prewarm(&self) {
        self.three_dmr.prewarm();
    }

    pub fn suppressed(&self) -> &HashSet<(&'static str, u64)> {
        &self.union_suppressed
    }

    /// Regions each 3D placement may write to, in `place` order, so stream-to-disk can keep
    /// them resident until it is placed. wikidata uses its size caps; 3DMR (uncapped) uses
    /// a generous assumed extent.
    pub fn placement_regions(&self, scale: f64) -> Vec<Vec<(i32, i32)>> {
        let mut out = self.three_dmr.placement_regions(scale);
        out.extend(self.wikidata.placement_regions(scale));
        out.extend(self.catalogue.placement_regions());
        out
    }

    pub fn placement_count(&self) -> usize {
        self.three_dmr.placement_count()
            + self.wikidata.placement_count()
            + self.catalogue.placement_count()
    }

    /// Places `indices` (into `placement_regions`, ascending).
    pub fn place(&self, editor: &mut WorldEditor, args: &Args, indices: &[usize]) {
        let [dmr, wd, cat] = split_indices(
            indices,
            [
                self.three_dmr.placement_count(),
                self.wikidata.placement_count(),
            ],
        );
        three_dmr::place_three_dmr_models(editor, args, &self.three_dmr, &dmr);
        wikidata::place_wikidata_models(editor, args, &self.wikidata, &wd);
        catalogue::place_catalogue_models(editor, &self.catalogue, &cat);
    }
}

/// `indices` into the placements of all sources in turn, given how many 3DMR and Wikidata
/// placed, as each source's own indices.
fn split_indices(indices: &[usize], counts: [usize; 2]) -> [Vec<usize>; 3] {
    let dmr = counts[0];
    let wd = dmr + counts[1];
    let range = |lo: usize, hi: usize| -> Vec<usize> {
        indices
            .iter()
            .filter(|&&i| (lo..hi).contains(&i))
            .map(|&i| i - lo)
            .collect()
    };
    [range(0, dmr), range(dmr, wd), range(wd, usize::MAX)]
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
    fn catalogue_placements_follow_those_of_3dmr_and_wikidata() {
        // Two 3DMR placements, one Wikidata, then the catalogue's.
        let [dmr, wd, cat] = split_indices(&[0, 2, 3, 4], [2, 1]);
        assert_eq!((dmr, wd, cat), (vec![0], vec![0], vec![0, 1]));
        let [dmr, wd, cat] = split_indices(&[1, 3], [2, 0]);
        assert_eq!((dmr, wd, cat), (vec![1], vec![], vec![1]));
        let [dmr, wd, cat] = split_indices(&[0, 1], [0, 0]);
        assert_eq!((dmr, wd, cat), (vec![], vec![], vec![0, 1]));
    }
}
