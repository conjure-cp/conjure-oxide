mod components;
mod horizontal;
mod packed;

pub use components::VariantComponents;
pub use packed::VariantPacked;

/// Can the comparison hold when the alternative is inactive? An inactive
/// Boolean field is false, so only `v[b] = true` and `v[b] != false` can
/// use the direct tag check. Compare other Boolean results after projection.
fn needs_boolean_projection(
    field: &conjure_cp::ast::Expression,
    other: &conjure_cp::ast::Expression,
    neq: bool,
) -> bool {
    use conjure_cp::ast::{Atom, Expression, Literal, ReturnType};
    field.try_return_type() == Some(ReturnType::Bool)
        && !matches!(other, Expression::Atomic(_, Atom::Literal(Literal::Bool(value))) if *value != neq)
}
