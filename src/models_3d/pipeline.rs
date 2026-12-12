//! Orchestrates 3D-model substitution: 3DMR → Wikidata → catalogue, each leaving what an
//! earlier one claimed.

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
    /// `already_suppressed` holds elements a landmark model already claims.
    pub fn prescan(
        elements: &[ProcessedElement],
        args: &Args,
        already_suppressed: &HashSet<(&'static str, u64)>,
        llbbox: LLBBox,
    ) -> Self {
        let three_dmr = three_dmr::prescan(elements, already_suppressed, args.rotation);

        let mut combined: HashSet<(&'static str, u64)> = already_suppressed.clone();
        combined.extend(three_dmr.suppressed_ids.iter().copied());
        let wikidata = wikidata::prescan(elements, &combined, args.rotation, args.scale);
        combined.extend(wikidata.suppressed_ids.iter().copied());
        let catalogue = catalogue::prescan(elements, &combined, llbbox, args);
        combined.extend(catalogue.suppressed_ids.iter().copied());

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
        let dmr = self.three_dmr.placement_count();
        let wd = dmr + self.wikidata.placement_count();
        let range = |lo: usize, hi: usize| -> Vec<usize> {
            indices
                .iter()
                .filter(|&&i| (lo..hi).contains(&i))
                .map(|&i| i - lo)
                .collect()
        };
        three_dmr::place_three_dmr_models(editor, args, &self.three_dmr, &range(0, dmr));
        wikidata::place_wikidata_models(editor, args, &self.wikidata, &range(dmr, wd));
        catalogue::place_catalogue_models(editor, &self.catalogue, &range(wd, usize::MAX));
    }
}
