//! Minion solver adaptor
mod adaptor;
mod dominance_injection;
mod parse_model;

pub use adaptor::{Minion, MinionValueOrder, MinionVariableOrder};

use crate::ast::{DomainPtr, GroundDomain, Range};

/// Minion allocates one vertex per value in the spanning interval and can
/// allocate an edge for each variable and value. Limit both costs, even
/// when every individual domain is small. These are propagation heuristics.
pub fn matching_too_large(inputs: impl IntoIterator<Item = DomainPtr>) -> bool {
    const MAX_VALUES: u64 = 65_536;
    const MAX_EDGES: u64 = 4_000_000;

    let (mut low, mut high) = (i32::MAX, i32::MIN);
    let mut count = 0;
    for domain in inputs {
        let Ok(domain) = domain.resolve() else {
            continue;
        };
        let (lo, hi) = match domain.as_ref() {
            GroundDomain::Int(ranges, _) if !ranges.is_empty() => {
                Range::spanning(ranges).int_bounds_with_defaults()
            }
            GroundDomain::Bool => (0, 1),
            _ => continue,
        };
        count += 1;
        low = low.min(lo);
        high = high.max(hi);
        let span = u64::from(high.abs_diff(low)) + 1;
        if span > MAX_VALUES || span.saturating_mul(count) > MAX_EDGES {
            return true;
        }
    }
    false
}
