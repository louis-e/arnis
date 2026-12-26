//! 3D Model Repository (3DMR): fetch + voxelize + place glTF models for `3dmr=<id>` elements.

pub(crate) mod client;
mod placement;

#[cfg(test)]
pub(crate) use placement::{extra_fit, tests::prescan_stubbed};
pub use placement::{place_three_dmr_models, prescan, PrescanResult};

use std::collections::HashMap;

/// Models that beat the generator's own building; any other `3dmr` id counts as no tag at all.
const REVIEWED: &[u64] = &[
    3,   // Petronas Towers
    4,   // Eiffel Tower, where the built-in one is switched off
    89,  // Abbey of Mont-Saint-Michel
    98,  // Notre-Dame de la Garde
    108, // Willis Tower
    119, // Burj Khalifa
    120, // CN Tower
    134, // Oriental Pearl Tower
    138, // Tokyo Skytree
];

/// The reviewed 3DMR model these tags name.
pub(crate) fn reviewed_model(tags: &HashMap<String, String>) -> Option<u64> {
    let id = tags.get("3dmr")?.trim().parse().ok()?;
    REVIEWED.contains(&id).then_some(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_reviewed_id_names_a_model() {
        let named = |id: &str| reviewed_model(&HashMap::from([("3dmr".into(), id.into())]));
        assert_eq!(named("120"), Some(120));
        assert_eq!(named(" 3 "), Some(3));
        for other in ["109", "", "not-a-number", "-3", "3;120"] {
            assert_eq!(named(other), None, "{other}");
        }
        assert_eq!(reviewed_model(&HashMap::new()), None);
    }
}
