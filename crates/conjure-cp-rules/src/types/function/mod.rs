mod as_relation;
mod explicit;
mod graph;
mod horizontal;
mod packed;

pub use as_relation::FunctionAsRelation;
pub use explicit::FunctionExplicit;
pub use packed::FunctionPacked;

use conjure_cp::ast::{Literal, distinct_mappings};

/// Align images with the representation's domain, leaving missing keys for partial functions.
fn images_in_domain_order<'a>(
    domain: &[Literal],
    pairs: &'a [(Literal, Literal)],
) -> Result<Vec<Option<&'a Literal>>, &'static str> {
    let mappings = distinct_mappings(pairs.iter().collect())
        .map_err(|_| "function literal has conflicting images")?;
    let images: Vec<_> = domain
        .iter()
        .map(|key| {
            mappings
                .binary_search_by(|(candidate, _)| candidate.essence_cmp(key))
                .ok()
                .map(|i| &mappings[i].1)
        })
        .collect();
    if images.iter().flatten().count() != mappings.len() {
        return Err("function literal has a key outside its domain");
    }
    Ok(images)
}
