mod apply;
mod explicit;
mod generator;
mod horizontal;
mod packed;

pub use explicit::SequenceExplicit;
pub use packed::SequencePacked;

pub(crate) use apply::apply_at_position;

use conjure_cp::ast::{GroundDomain, SequenceAttr};

/// Bound the allocated positions without enumerating the alphabet.
/// Even without a maximum size, an injective sequence cannot repeat a value.
/// An empty alphabet needs no positions. Keep track of whether length zero is allowed.
fn size_bounds(attrs: &SequenceAttr, inner: &GroundDomain) -> Option<((i32, i32), bool)> {
    let size = &attrs.size;
    let count = inner.length().ok();
    let min = size.low().copied().unwrap_or(0);
    let max = *attrs.position_range(count).high()?;
    if min < 0 || max < 0 {
        return None;
    }
    Some(if min > max {
        ((0, 0), true)
    } else {
        ((min, max), false)
    })
}
