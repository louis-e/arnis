//! ImmersiveMap catalogue: building models matched to the OSM elements they replace, from a list
//! the catalogue's API keeps up to date, each judged by this build's own rules.

mod client;
mod decisions;
mod gate;
mod index;
mod list;
mod materials;
mod placement;
mod rules;
mod verdicts;

pub(crate) use client::cache_root;
pub use list::{hold_for_pieces, read_list_meanwhile, HELD_LIST_ENV};
pub use placement::{look_at, place_catalogue_models, prescan, PrescanResult};
