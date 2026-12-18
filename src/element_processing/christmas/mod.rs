//! Christmas markets and decorations, mapped with xmas:feature, while the season is on.

mod decor;
mod draw;
mod layout;
mod lights;
mod plan;
pub mod season;
mod stalls;

pub use plan::{ChristmasPlan, Masks, Own};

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

/// Out of season, what was fetched only for `xmas:feature` goes again.
pub fn prepare(elements: &mut Vec<ProcessedElement>, on: bool) {
    if !on {
        drop_unseasonal(elements);
    }
}

const KEY: &str = "xmas:feature";

/// Leaves the elements a download without `xmas:feature` would have brought: its nodes and
/// relations go, with the untagged ways only such relations held, and its way corners keep
/// their place but, as fetched for their way alone, no tags.
fn drop_unseasonal(elements: &mut Vec<ProcessedElement>) {
    use std::collections::HashSet;
    let mut nodes: HashSet<u64> = HashSet::new();
    let mut relations: HashSet<u64> = HashSet::new();
    for e in elements.iter() {
        match e {
            ProcessedElement::Node(n)
                if n.tags.contains_key(KEY)
                    && !crate::osm_pbf::node_wanted_without(&n.tags, KEY) =>
            {
                nodes.insert(n.id);
            }
            ProcessedElement::Relation(r)
                if r.tags.contains_key(KEY)
                    && !crate::osm_pbf::relation_wanted_without(&r.tags, KEY) =>
            {
                relations.insert(r.id);
            }
            _ => {}
        }
    }
    if nodes.is_empty() && relations.is_empty() {
        return;
    }
    let members = |keep: bool| -> HashSet<u64> {
        elements
            .iter()
            .filter_map(|e| match e {
                ProcessedElement::Relation(r) if relations.contains(&r.id) != keep => Some(r),
                _ => None,
            })
            .flat_map(|r| r.members.iter().map(|m| m.way.id))
            .collect()
    };
    let kept_members = members(true);
    let lone: HashSet<u64> = members(false)
        .into_iter()
        .filter(|id| !kept_members.contains(id))
        .collect();
    elements.retain(|e| match e {
        ProcessedElement::Node(n) => !nodes.contains(&n.id),
        ProcessedElement::Relation(r) => !relations.contains(&r.id),
        ProcessedElement::Way(w) => !(w.tags.is_empty() && lone.contains(&w.id)),
    });
    if nodes.is_empty() {
        return;
    }
    let bare = |way: &mut crate::osm_parser::ProcessedWay| {
        for n in &mut way.nodes {
            if nodes.contains(&n.id) {
                n.tags = Default::default();
            }
        }
    };
    for e in elements.iter_mut() {
        match e {
            ProcessedElement::Way(w) => bare(w),
            ProcessedElement::Relation(r) => {
                for m in &mut r.members {
                    if m.way.nodes.iter().any(|n| nodes.contains(&n.id)) {
                        bare(std::sync::Arc::make_mut(&mut m.way));
                    }
                }
            }
            ProcessedElement::Node(_) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::osm_parser::{
        ProcessedMember, ProcessedMemberRole, ProcessedNode, ProcessedRelation, ProcessedWay,
    };

    fn tags(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    fn node(id: u64, pairs: &[(&str, &str)]) -> ProcessedElement {
        ProcessedElement::Node(ProcessedNode {
            id,
            tags: tags(pairs).into(),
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

    fn way(id: u64, corners: &[(u64, &[(&str, &str)])], pairs: &[(&str, &str)]) -> ProcessedWay {
        ProcessedWay {
            id,
            nodes: corners
                .iter()
                .map(|&(id, t)| ProcessedNode {
                    id,
                    tags: tags(t).into(),
                    x: 0,
                    z: 0,
                })
                .collect(),
            tags: tags(pairs),
        }
    }

    fn relation(id: u64, member: ProcessedWay, pairs: &[(&str, &str)]) -> ProcessedElement {
        ProcessedElement::Relation(ProcessedRelation {
            id,
            tags: tags(pairs),
            members: vec![ProcessedMember {
                role: ProcessedMemberRole::Outer,
                way: std::sync::Arc::new(member),
            }],
        })
    }

    #[test]
    fn out_of_season_only_what_was_fetched_for_christmas_goes() {
        let corner: &[(&str, &str)] = &[("xmas:feature", "crib")];
        let mut elements = vec![
            node(1, &[("xmas:feature", "tree"), ("name", "Baum")]),
            node(2, &[("xmas:feature", "tree"), ("natural", "tree")]),
            node(3, &[("amenity", "bench")]),
            node(4, corner),
            ProcessedElement::Way(way(10, &[(4, corner)], &[("highway", "footway")])),
            // A market mapped as a relation and nothing else, and the bare way it held.
            relation(
                20,
                way(21, &[], &[]),
                &[("type", "multipolygon"), ("xmas:feature", "market")],
            ),
            ProcessedElement::Way(way(21, &[], &[])),
            // A market place with its market: fetched anyway, so kept with its way.
            relation(
                22,
                way(23, &[(4, corner)], &[]),
                &[
                    ("type", "multipolygon"),
                    ("amenity", "marketplace"),
                    ("xmas:feature", "market"),
                ],
            ),
            ProcessedElement::Way(way(23, &[(4, corner)], &[])),
        ];
        prepare(&mut elements, false);
        let ids: Vec<u64> = elements.iter().map(ProcessedElement::id).collect();
        assert_eq!(ids, [2, 3, 10, 22, 23]);
        // The corner stays in its ways, untagged, as a download without the season has it.
        let ProcessedElement::Way(w) = &elements[2] else {
            panic!()
        };
        assert!(w.nodes[0].tags.is_empty());
        let ProcessedElement::Relation(r) = &elements[3] else {
            panic!()
        };
        assert!(r.members[0].way.nodes[0].tags.is_empty());
    }

    #[test]
    fn in_season_nothing_is_dropped_or_marked_before_the_plan() {
        let mut elements = vec![
            node(1, &[("xmas:feature", "tree"), ("natural", "tree")]),
            node(2, &[("xmas:feature", "crib")]),
        ];
        prepare(&mut elements, true);
        assert_eq!(elements.len(), 2);
        assert!(!elements[0].tags().contains_key(REPLACED_TAG));
    }
}
