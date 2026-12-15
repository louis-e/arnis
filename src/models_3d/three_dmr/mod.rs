//! 3D Model Repository (3DMR): fetch + voxelize + place glTF models for `3dmr=<id>` elements.

pub(crate) mod client;
mod placement;

#[cfg(test)]
pub(crate) use placement::extra_fit;
pub use placement::{place_three_dmr_models, prescan, PrescanResult};
