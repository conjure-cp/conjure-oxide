//! Check the domains we need to search or enumerate after tightening.
//! Membership tests and annotations can use an open range as a predicate.

use super::generators;
use crate::ast::{
    Domain, Expression, Model, Name,
    comprehension::{Comprehension, ComprehensionQualifier as Q},
};
use crate::rule_engine::RewriteError;

/// Check each declaration, including unused auxiliaries. Do this before
/// selecting representations or giving a solver any default integer limits.
pub(crate) fn prepare_domains(model: &mut Model) -> Result<(), RewriteError> {
    let mut changed = false;
    for (name, decl) in model.symbols().iter_local() {
        if let Some(var) = decl.as_find() {
            let keyword = if decl.is_find_auxiliary() {
                "findAux"
            } else {
                "find"
            };
            check_domain(keyword, name, &var.domain)?;
        }
        let Some(value) = decl.as_value_letting() else {
            continue;
        };
        if check_generators(&value)? {
            let replacement = generators::prepare(value.clone())?;
            drop(value);
            if let Some(mut body) = decl.clone().as_value_letting_mut() {
                *body = replacement;
                changed = true;
            }
        }
    }
    if changed {
        model.symbols_mut().refresh_local_binding_hashes();
    }
    for expr in model
        .dominance
        .iter_mut()
        .chain(model.branching.iter_mut().flatten())
        .chain(
            model
                .objective
                .iter_mut()
                .map(|objective| &mut objective.expression),
        )
    {
        if check_generators(expr)? {
            *expr = generators::prepare(expr.clone())?;
        }
    }
    if check_generators(model.root())? {
        model.replace_root(generators::prepare(model.root().clone())?);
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
/// Return whether any generator needs a finite superset and a guard.
pub(crate) fn check_generators(expr: &Expression) -> Result<bool, RewriteError> {
    fn check(c: &Comprehension) -> Result<bool, RewriteError> {
        let mut symbolic = false;
        for q in &c.qualifiers {
            match q {
                Q::Generator { ptr } => {
                    if let Some(domain) = ptr.domain() {
                        check_domain("generator", &ptr.name(), &domain)?;
                        symbolic |= generators::needs_filter(&domain);
                    }
                }
                Q::ExpressionGenerator { ptr } => {
                    if let Some(source) = ptr.as_quantified_expr() {
                        symbolic |= check_generators(&source)?;
                    }
                }
                Q::Letting { ptr } => {
                    if let Some(body) = ptr.as_value_letting() {
                        symbolic |= check_generators(&body)?;
                    }
                }
                Q::Condition(guard) => symbolic |= check_generators(guard)?,
            }
        }
        symbolic |= check_generators(&c.return_expression)?;
        Ok(symbolic)
    }
    let mut symbolic = false;
    let mut result = Ok(());
    expr.any_instantiated_expression(|e| {
        if let Expression::Comprehension(_, c) = e {
            result = check(c).map(|needs_filter| symbolic |= needs_filter);
        }
        result.is_err()
    });
    result.map(|()| symbolic)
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
        let error = prepare_domains(&mut model).unwrap_err().to_string();
        assert!(error.contains("generator i"));
        assert!(error.contains("upper bound"));
    }
}
