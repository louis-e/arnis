//! Orchestrates 3D-model substitution: Wikidata → catalogue, each leaving what an
//! earlier one claimed, and both what a landmark or a building entry holds.

use crate::args::Args;
use crate::coordinate_system::geographic::LLBBox;
use crate::models_3d::{catalogue, entries, wikidata};
use crate::osm_parser::{self, OsmData, ProcessedElement};
use crate::world_editor::WorldEditor;
use std::collections::HashSet;

pub struct Models3dPipeline {
    wikidata: wikidata::PrescanResult,
    catalogue: catalogue::PrescanResult,
    union_suppressed: HashSet<(&'static str, u64)>,
}

impl Models3dPipeline {
    /// Fetch model files for Download Now and --prewarm. Apply the same mode
    /// filter as generation before asking either model source for a file.
    pub fn prewarm(raw: OsmData, bbox: LLBBox, args: &Args) {
        let elements = prewarm_elements(raw, bbox, args);
        if elements.is_empty() {
            return;
        }
        entries::prewarm(&elements, args);
        Self::prescan(&elements, args, &HashSet::new(), &HashSet::new(), bbox);
    }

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

fn prewarm_elements(raw: OsmData, bbox: LLBBox, args: &Args) -> Vec<ProcessedElement> {
    if !args.use_3d || args.skip_objects() {
        return Vec::new();
    }
    let (mut elements, ..) = osm_parser::parse_osm_data(
        raw,
        bbox,
        args.debug,
        &crate::projection::ProjectionSpec::from_args(args),
    );
    crate::mode_filter::retain_for_mode(&mut elements, args.mode, args.buildings);
    elements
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
    fn prewarm_only_considers_models_the_run_can_use() {
        use clap::Parser;
        let candidates = |extra: &[&str]| {
            let raw = serde_json::from_str(
                r#"{"elements": [
                    {"type":"node","id":1,"lat":48.001,"lon":11.001},
                    {"type":"node","id":2,"lat":48.001,"lon":11.002},
                    {"type":"node","id":3,"lat":48.002,"lon":11.002},
                    {"type":"way","id":4,"nodes":[1,2,3,1],"tags":{"building":"yes","wikidata":"Q35525"}},
                    {"type":"node","id":5,"lat":48.004,"lon":11.004,"tags":{"historic":"monument","wikidata":"Q9202"}},
                    {"type":"node","id":6,"lat":48.003,"lon":11.003,"tags":{"building":"yes","wikidata":"Q35525"}}
                ]}"#,
            )
            .unwrap();
            let mut cmd = vec!["arnis", "--bbox=48,11,48.005,11.005"];
            cmd.extend_from_slice(extra);
            let mut args = Args::parse_from(cmd);
            crate::args::apply_body_defaults(&mut args);
            let mut ids: Vec<_> = prewarm_elements(raw, args.bbox.unwrap(), &args)
                .iter()
                .map(ProcessedElement::id)
                .collect();
            ids.sort_unstable();
            ids
        };
        assert_eq!(candidates(&[]), [4, 5, 6]);
        assert_eq!(candidates(&["--no-buildings"]), [5]);
        for flag in [
            "--mode=blueprint",
            "--mode=terrain-only",
            "--scale=0.25",
            "--no-3d",
        ] {
            assert!(candidates(&[flag]).is_empty(), "{flag}");
        }
    }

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
