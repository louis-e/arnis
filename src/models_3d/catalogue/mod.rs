//! ImmersiveMap catalogue: building models a bundled index matches to the OSM elements they replace.

mod client;
mod gate;
mod index;
mod materials;
mod placement;

pub(crate) use client::cache_root;
pub use placement::{place_catalogue_models, prescan, PrescanResult};
