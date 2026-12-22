mod rotator;
// quick access to parent trait for this mod
use super::operator::Operator;

// interface for generation from json
pub use rotator::rotator_from_json;

pub(crate) use rotator::compass_bearing_degrees;

// interface for direct function call (used by CLI/GUI)
pub use rotator::rotate_world_onto;

// interface for rotating a single point (used for spawn rotation)
pub use rotator::{rotate_xz_f64, rotate_xz_point};
