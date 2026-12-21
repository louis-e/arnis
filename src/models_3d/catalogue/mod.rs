//! ImmersiveMap catalogue: building models matched to the OSM elements they replace, from a list
//! the project's scheduled bake judges and publishes; a run places only what that list passes.

mod bake;
pub(super) mod client;
pub(super) mod decisions;
mod gate;
pub(super) mod index;
mod list;
mod materials;
mod placement;
mod rules;

pub use bake::{judge_file, run as bake};
pub(crate) use client::cache_root;
pub(in crate::models_3d) use gate::contains;
pub use list::{hold_for_pieces, read_list_meanwhile, HELD_LIST_ENV};
pub use placement::{place_catalogue_models, prescan, PrescanResult};
