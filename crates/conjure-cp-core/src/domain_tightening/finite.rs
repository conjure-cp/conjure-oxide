//! Check the domains we need to search or enumerate after tightening.
//! Membership tests and annotations can use an open range as a predicate.

use crate::ast::{
    Domain, Expression, Model, Name,
    comprehension::{Comprehension, ComprehensionQualifier as Q},
};
use crate::rule_engine::RewriteError;

/// Check each declaration, including unused auxiliaries. Do this before
/// selecting representations or giving a solver any default integer limits.
pub(crate) fn check_finite_domains(model: &Model) -> Result<(), RewriteError> {
    for (name, decl) in model.symbols().iter_local() {
        if let Some(var) = decl.as_find() {
            let keyword = if decl.is_find_auxiliary() {
                "findAux"
            } else {
                "find"
            };
            check_domain(keyword, name, &var.domain)?;
        }
        if let Some(value) = decl.as_value_letting() {
            check_generators(&value)?;
        }
    }
    check_generators(model.root())?;
    for expr in model
        .dominance
        .iter()
        .chain(model.branching.iter().flatten())
    {
        check_generators(expr)?;
    }
    if let Some(objective) = &model.objective {
        check_generators(&objective.expression)?;
    }
    Ok(())
}

fn check_domain(context: &str, name: &Name, domain: &Domain) -> Result<(), RewriteError> {
    // A parameter can make a collection empty. In that case we need
    // no values from its element domain.
    if domain.has_finite_bounds()
        || domain
            .resolve()
            .is_ok_and(|d| Domain::Ground(d).has_finite_bounds())
    {
        return Ok(());
    }
    let reason = if let Some(ranges) = domain.as_int() {
        match (
            ranges.iter().any(|r| r.low().is_none()),
            ranges.iter().any(|r| r.high().is_none()),
        ) {
            (true, true) => " has no lower or upper bound",
            (true, false) => " has no lower bound",
            (false, true) => " has no upper bound",
            _ => "",
        }
    } else if domain
        .as_sequence()
        .is_some_and(|(a, inner)| a.size.high().is_none() && inner.has_finite_bounds())
    {
        " has no upper bound on its length"
    } else if domain.as_mset().is_some_and(|(a, inner)| {
        a.size.high().is_none() && a.occurrence.high().is_none() && inner.has_finite_bounds()
    }) {
        " has no upper bound on its size or on the number of occurrences"
    } else {
        ""
    };
    Err(RewriteError::UnboundedDomain {
        binding: format!("{context} {name}"),
        domain: domain
            .to_string()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" "),
        reason,
    })
}

/// Visit generator domains even in nested comprehensions and unused lettings.
/// An expression generator ranges over the entries of an existing collection.
pub(crate) fn check_generators(expr: &Expression) -> Result<(), RewriteError> {
    fn check(c: &Comprehension) -> Result<(), RewriteError> {
        for q in &c.qualifiers {
            match q {
                Q::Generator { ptr } => {
                    if let Some(domain) = ptr.domain() {
                        check_domain("generator", &ptr.name(), &domain)?;
                    }
                }
                Q::ExpressionGenerator { ptr } => {
                    if let Some(source) = ptr.as_quantified_expr() {
                        check_generators(&source)?;
                    }
                }
                Q::Letting { ptr } => {
                    if let Some(body) = ptr.as_value_letting() {
                        check_generators(&body)?;
                    }
                }
                Q::Condition(guard) => check_generators(guard)?,
            }
        }
        check_generators(&c.return_expression)
    }
    let mut result = Ok(());
    expr.any_expression(|e| {
        if let Expression::Comprehension(_, c) = e {
            result = check(c);
        }
        result.is_err()
    });
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::{
        DeclarationPtr, Metadata, Moo, Range, SymbolTablePtr, comprehension::ComprehensionBuilder,
    };

    #[test]
    fn an_unused_generator_in_a_constructed_model_also_needs_bounds() {
        let mut model = Model::default();
        let domain = Domain::int_ground(vec![Range::UnboundedR(1)]);
        let c = ComprehensionBuilder::new(SymbolTablePtr::new())
            .generator(DeclarationPtr::new_find(Name::user("i"), domain))
            .with_return_value(1.into());
        model
            .add_symbol(DeclarationPtr::new_value_letting(
                Name::user("xs"),
                Expression::Comprehension(Metadata::new(), Moo::new(c)),
            ))
            .unwrap();
        let error = check_finite_domains(&model).unwrap_err().to_string();
        assert!(error.contains("generator i"));
        assert!(error.contains("upper bound"));
    }
}
