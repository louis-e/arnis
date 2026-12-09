//! Christmas markets and decorations, mapped with xmas:feature, while the season is on.

mod decor;
mod draw;
mod layout;
mod lights;
mod plan;
pub mod season;
mod stalls;

pub use plan::{ChristmasPlan, Masks};

use crate::args::{Args, GenerationMode};
use crate::osm_parser::ProcessedElement;
use std::collections::HashMap;

/// Set on a mapped tree the Christmas tree stands in for, so the plain one is not grown too.
pub const REPLACED_TAG: &str = "arnis:xmas";

/// Whether this run puts the decorations up: on, on Earth, with buildings and roads drawn.
pub fn active(args: &Args) -> bool {
    args.christmas.is_on()
        && args.body.is_earth()
        && !args.post_apocalyptic
        && matches!(
            args.mode,
            GenerationMode::GeoTerrain | GenerationMode::GeoOnly
        )
}

/// What an `xmas:feature` value asks for, among the ones drawn.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Feature {
    Market,
    Tree,
    Pyramid,
    Arch,
    Crib,
    Rink,
    Lighting,
    Piece(decor::Small),
}

pub(crate) fn feature(tags: &HashMap<String, String>) -> Option<Feature> {
    use decor::Small;
    let value = tags.get("xmas:feature")?;
    let value = value.split(';').next()?.trim().to_ascii_lowercase();
    Some(match value.as_str() {
        "market" | "christmas_market" => Feature::Market,
        "tree" | "christmas_tree" => Feature::Tree,
        "pyramid" | "pyramide" => Feature::Pyramid,
        "schwibbogen" | "candle_arch" => Feature::Arch,
        "crib" | "nativity" | "nativity_scene" => Feature::Crib,
        "ice_rink" | "ice" => Feature::Rink,
        "lighting" | "lights" | "wire" | "decorated_house" => Feature::Lighting,
        "cone" => Feature::Piece(Small::Cone),
        "santas-letterbox" | "santas_letterbox" => Feature::Piece(Small::Letterbox),
        "advent_wreath" => Feature::Piece(Small::Wreath),
        "snowman" => Feature::Piece(Small::Snowman),
        "star" | "shooting_star" => Feature::Piece(Small::Star),
        "christmas_ball" | "2d_christmas_ball" | "bauble" => Feature::Piece(Small::Bauble),
        "giant_gift_box" => Feature::Piece(Small::Gifts),
        "tree_shop" => Feature::Piece(Small::TreeSale),
        "shop"
            if tags
                .get("xmas:feature:shop")
                .is_some_and(|s| s.contains("christmas_tree")) =>
        {
            Feature::Piece(Small::TreeSale)
        }
        _ => return None,
    })
}

/// In season a mapped Christmas tree gives up its plain tree; out of it xmas-only nodes go.
pub fn prepare(elements: &mut Vec<ProcessedElement>, on: bool) {
    if !on {
        drop_unseasonal_nodes(elements);
        return;
    }
    for e in elements.iter_mut() {
        if let ProcessedElement::Node(n) = e {
            if feature(&n.tags) == Some(Feature::Tree)
                && n.tags.get("natural").is_some_and(|v| v == "tree")
            {
                n.tags.insert(REPLACED_TAG.to_string(), "tree".to_string());
            }
        }
    }
}

/// Removes the standalone nodes fetched only for their `xmas:feature`.
fn drop_unseasonal_nodes(elements: &mut Vec<ProcessedElement>) {
    let only_xmas = |e: &ProcessedElement| match e {
        ProcessedElement::Node(n) => {
            n.tags.contains_key("xmas:feature")
                && !crate::osm_pbf::node_wanted_without(&n.tags, "xmas:feature")
        }
        _ => false,
    };
    let candidates: std::collections::HashSet<u64> = elements
        .iter()
        .filter(|e| only_xmas(e))
        .map(ProcessedElement::id)
        .collect();
    if candidates.is_empty() {
        return;
    }
    let mut corners = std::collections::HashSet::new();
    for e in elements.iter() {
        let ways: Vec<&crate::osm_parser::ProcessedWay> = match e {
            ProcessedElement::Way(w) => vec![w],
            ProcessedElement::Relation(r) => r.members.iter().map(|m| m.way.as_ref()).collect(),
            ProcessedElement::Node(_) => continue,
        };
        for w in ways {
            corners.extend(
                w.nodes
                    .iter()
                    .map(|n| n.id)
                    .filter(|id| candidates.contains(id)),
            );
        }
    }
    elements.retain(|e| !(only_xmas(e) && !corners.contains(&e.id())));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::osm_parser::ProcessedNode;

    fn tags(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    fn node(id: u64, pairs: &[(&str, &str)]) -> ProcessedElement {
        ProcessedElement::Node(ProcessedNode {
            id,
            tags: tags(pairs),
            x: 0,
            z: 0,
        })
    }

    #[test]
    fn values_and_their_variants_are_read() {
        let f = |v: &str| feature(&tags(&[("xmas:feature", v)]));
        assert_eq!(f("market"), Some(Feature::Market));
        assert_eq!(f("Tree"), Some(Feature::Tree));
        assert_eq!(f("pyramide"), Some(Feature::Pyramid));
        assert_eq!(f("schwibbogen;lighting"), Some(Feature::Arch));
        assert_eq!(
            f("santas-letterbox"),
            Some(Feature::Piece(decor::Small::Letterbox))
        );
        assert_eq!(f("shop"), None);
        assert_eq!(f("event"), None);
        assert_eq!(
            feature(&tags(&[
                ("xmas:feature", "shop"),
                ("xmas:feature:shop", "christmas_tree")
            ])),
            Some(Feature::Piece(decor::Small::TreeSale))
        );
    }

    #[test]
    fn out_of_season_only_the_nodes_fetched_for_christmas_go() {
        let mut elements = vec![
            node(1, &[("xmas:feature", "tree"), ("name", "Baum")]),
            node(2, &[("xmas:feature", "tree"), ("natural", "tree")]),
            node(3, &[("amenity", "bench")]),
            node(4, &[("xmas:feature", "crib")]),
            ProcessedElement::Way(crate::osm_parser::ProcessedWay {
                id: 10,
                nodes: vec![ProcessedNode {
                    id: 4,
                    tags: HashMap::new(),
                    x: 0,
                    z: 0,
                }],
                tags: tags(&[("highway", "footway")]),
            }),
        ];
        prepare(&mut elements, false);
        let ids: Vec<u64> = elements.iter().map(ProcessedElement::id).collect();
        assert_eq!(ids, [2, 3, 4, 10]);
        assert!(!elements[0].tags().contains_key(REPLACED_TAG));
    }

    #[test]
    fn in_season_a_mapped_tree_makes_way_for_the_christmas_tree() {
        let mut elements = vec![
            node(1, &[("xmas:feature", "tree"), ("natural", "tree")]),
            node(2, &[("natural", "tree")]),
        ];
        prepare(&mut elements, true);
        assert!(elements[0].tags().contains_key(REPLACED_TAG));
        assert!(!elements[1].tags().contains_key(REPLACED_TAG));
        assert_eq!(elements.len(), 2);
    }
}
