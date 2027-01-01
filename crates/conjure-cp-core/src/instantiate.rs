use crate::{
    Model,
    ast::{
        DeclarationKind, DeclarationPtr, Expression, GroundDomain, Literal, Name,
        declaration::Declaration, eval_constant,
    },
};
use anyhow::anyhow;

/// Instantiate a problem model with values from a parameter model.
///
/// For each `given` declaration in `problem_model`, this looks for a corresponding value `letting`
/// in `param_model`, checks it is a constant and within the given domain, and replaces the `given`
/// with a value-letting in the returned model.
pub fn instantiate_model(mut problem_model: Model, param_model: Model) -> anyhow::Result<Model> {
    let param_table = param_model.symbols();
    instantiate_enum_types(&mut problem_model, |name| {
        param_table
            .lookup(name)
            .and_then(|decl| decl.as_enumerated_type().map(|ty| ty.variants.clone()))
            .ok_or_else(|| anyhow!("Missing enum definition for `{name}`"))
    })?;
    instantiate_model_with(problem_model, |name, _| {
        let param_decl = param_table.lookup(name);
        param_decl.as_ref().and_then(DeclarationPtr::as_value_letting).map(|expr|expr.clone())
            .ok_or_else(|| anyhow!("Given declaration `{name}` does not have corresponding letting in parameter file"))
    })
}

/// Bind the named types before resolving any parameter domains that refer to them.
pub fn instantiate_enum_types(
    problem: &mut Model,
    mut read: impl FnMut(&Name) -> anyhow::Result<Vec<Name>>,
) -> anyhow::Result<()> {
    use crate::ast::{
        Moo,
        enumerated::{EnumVariant, EnumeratedType},
    };
    let symbols = problem.symbols();
    let mut members = std::collections::BTreeMap::new();
    for (name, decl) in symbols.iter_local() {
        if !decl.as_enumerated_type().is_some_and(|ty| ty.is_empty()) {
            continue;
        }
        let variants = read(name)?;
        if variants.is_empty() {
            return Err(anyhow!("Expected at least one member of enum `{name}`"));
        }
        let ty = Moo::new(EnumeratedType::new(name.clone(), variants));
        for (index, member) in ty.variants.iter().enumerate() {
            let value = Literal::EnumVariant(EnumVariant::new(ty.clone(), index as u32));
            if symbols.lookup(member).is_some() || members.insert(member.clone(), value).is_some() {
                return Err(anyhow!("Enum member `{member}` is already declared"));
            }
        }
        decl.clone().replace(Declaration::new(
            name.clone(),
            DeclarationKind::EnumeratedType(ty),
        ));
    }
    drop(symbols);
    for (member, value) in members {
        problem
            .symbols_mut()
            .insert(DeclarationPtr::new_value_letting(member, value.into()));
    }
    Ok(())
}

/// Read each parameter once its domain is ground. A format such as simplified JSON
/// needs the bound domain to distinguish enum members, indices and collection shapes.
pub fn instantiate_model_with(
    mut problem_model: Model,
    mut read: impl FnMut(&Name, &GroundDomain) -> anyhow::Result<Expression>,
) -> anyhow::Result<Model> {
    let symbol_table = problem_model.symbols_ptr_unchecked().write();
    let mut pending_givens = symbol_table
        .iter_local()
        .filter_map(|(name, decl)| decl.as_given().map(|_| name.clone()))
        .collect::<Vec<_>>();

    while !pending_givens.is_empty() {
        let mut next_pending = Vec::new();
        let mut made_progress = false;

        for name in pending_givens {
            let mut decl = symbol_table
                .lookup_local(&name)
                .ok_or_else(|| anyhow!("Given declaration `{name}` not found in problem model"))?;

            let Some(domain) = decl.as_given() else {
                continue;
            };

            let Ok(ground_domain) = domain.resolve() else {
                next_pending.push(name);
                continue;
            };

            let expr = read(&name, &ground_domain)?;
            let expr_value = eval_constant(&expr)
                .ok_or_else(|| anyhow!("Letting expression `{expr}` cannot be evaluated"))?;

            if !ground_domain.contains(&expr_value)? {
                return Err(anyhow!(
                    "Domain of given statement `{name}` does not contain letting value"
                ));
            }

            // The given domain is a validity check, but after instantiation the parameter is a
            // constant. Keep the tighter domain inferred from its value when possible so bounds
            // derived from instantiated parameters (for example optimisation auxiliaries) stay
            // finite.
            // An empty axis has no entries from which to infer the remaining
            // labels or the element type. Keep them from the given instead.
            let instantiated_domain = match ground_domain.as_ref() {
                GroundDomain::Matrix(_, axes, _)
                    if axes.iter().any(|axis| axis.length() == Ok(0)) =>
                {
                    domain.clone()
                }
                _ => expr.domain_of().unwrap_or_else(|| domain.clone()),
            };
            // Keep the evaluated scalar matrix. Re-evaluating the original expression for
            // every subscript would reconstruct every cell on each lookup.
            let expr = match ground_domain.as_ref() {
                GroundDomain::Matrix(inner, axes, _)
                    if matches!(inner.as_ref(), GroundDomain::Int(..) | GroundDomain::Bool)
                        && axes.iter().all(|axis| axis.length() != Ok(0)) =>
                {
                    expr_value.into()
                }
                _ => expr,
            };
            let new_decl = Declaration::new(
                name.clone(),
                DeclarationKind::ValueLetting(expr, Some(instantiated_domain)),
            );
            drop(domain);
            decl.replace(new_decl);
            made_progress = true;

            tracing::info!("Replaced {name} given with letting.");
        }

        if next_pending.is_empty() {
            break;
        }

        if !made_progress {
            return Err(anyhow!(
                "Domain of given statement `{}` cannot be resolved",
                next_pending[0]
            ));
        }

        pending_givens = next_pending;
    }

    for (name, decl) in symbol_table.iter_local() {
        if let Some(size) = decl.as_unnamed_type() {
            let n = size
                .unnamed_size()
                .map_err(|_| anyhow!("Unnamed type size must be positive for `{name}`"))?;
            if !matches!(*size, crate::ast::IntVal::Const(_)) {
                drop(size);
                let _ = decl
                    .clone()
                    .replace_kind(DeclarationKind::UnnamedType(n.into()));
            }
        }
    }
    drop(symbol_table);
    ground_collection_valued_domains(&mut problem_model);
    validate_instantiation_conditions(&mut problem_model)?;
    Ok(problem_model)
}

/// Check collection literals and comprehensions once any givens are known.
fn validate_instantiated_literals(model: &Model) -> anyhow::Result<()> {
    use crate::ast::{
        AbstractLiteral, Expression,
        comprehension::ComprehensionKind,
        eval::{
            checked_comprehension, validate_function_literal, validate_partition_literal,
            validate_permutation_literal,
        },
    };
    use uniplate::Biplate;

    for root in Biplate::<Expression>::children_bi(model) {
        let mut result = Ok(());
        root.any_instantiated_expression(|expr| {
            result = match expr {
                Expression::Comprehension(_, comp)
                    if matches!(
                        comp.kind,
                        ComprehensionKind::Permutation
                            | ComprehensionKind::Function
                            | ComprehensionKind::Partition
                    ) =>
                {
                    checked_comprehension(comp).map(|_| ())
                }
                Expression::Table(_, inputs, rows) | Expression::NegativeTable(_, inputs, rows) => {
                    crate::ast::matrix::validate_table_width(inputs, rows)
                }
                Expression::ShortTable(_, inputs, rows) => {
                    crate::ast::matrix::validate_short_table(inputs, rows)
                }
                Expression::Comprehension(_, comp) if comp.kind.is_matrix() => {
                    crate::ast::matrix::validate_generated_rows(expr)
                }
                Expression::AbstractLiteral(_, AbstractLiteral::Matrix(entries, axis)) => {
                    crate::ast::matrix::validate_literal(axis, entries)
                        .and_then(|()| crate::ast::matrix::validate_generated_rows(expr))
                }
                Expression::AbstractLiteral(_, AbstractLiteral::Function(entries)) => {
                    validate_function_literal(entries)
                }
                Expression::AbstractLiteral(_, AbstractLiteral::Partition(parts)) => {
                    validate_partition_literal(parts)
                }
                Expression::AbstractLiteral(_, AbstractLiteral::Permutation(cycles)) => {
                    validate_permutation_literal(cycles)
                }
                _ => return false,
            };
            result.is_err()
        });
        result?;
    }
    Ok(())
}

/// Check a `where` condition before evaluating it. The parser also runs
/// this check so it can underline the condition in the source model.
pub fn check_where_category(condition: &Expression) -> anyhow::Result<()> {
    if let Some(name) = condition.decision_dependency() {
        return Err(anyhow!(
            "Category error in `where`: `{name}` has category decision. The condition must be known at instantiation time."
        ));
    }
    Ok(())
}

/// Evaluate and remove all top-level `where` conditions after parameter instantiation.
pub fn validate_instantiation_conditions(model: &mut Model) -> anyhow::Result<()> {
    for (name, decl) in model.symbols().iter_local() {
        if decl.as_enumerated_type().is_some_and(|ty| ty.is_empty()) {
            return Err(anyhow!("Missing enum definition for `{name}`"));
        }
    }
    // The library can also receive a model constructed without the parser.
    for condition in model.instantiation_conditions() {
        check_where_category(condition)?;
        crate::domain_tightening::finite::check_generators(condition)?;
    }
    validate_instantiated_literals(model)?;
    for condition in model.take_instantiation_conditions() {
        crate::ast::eval::check_constant_operands(&condition)?;
        match eval_constant(&condition) {
            Some(Literal::Bool(true)) => {}
            Some(Literal::Bool(false)) => {
                return Err(anyhow!(
                    "invalid instance: where condition `{condition}` evaluated to false"
                ));
            }
            Some(value) => {
                return Err(anyhow!(
                    "where condition `{condition}` evaluated to non-boolean value `{value}`"
                ));
            }
            None => {
                return Err(anyhow!(
                    "could not evaluate where condition `{condition}` after parameter instantiation"
                ));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::{
        Atom, Domain, Expression, GroundDomain, IntVal, Metadata, Name, Objective,
        OptimiseDirection, Range, Reference,
    };

    #[test]
    fn instantiated_given_uses_the_tighter_value_domain() {
        let name = Name::user("n");
        let mut problem = Model::default();
        problem
            .add_symbol(DeclarationPtr::new_given(
                name.clone(),
                Domain::int(vec![Range::UnboundedR(1)]),
            ))
            .unwrap();

        let mut parameters = Model::default();
        parameters
            .add_symbol(DeclarationPtr::new_value_letting(
                name.clone(),
                crate::ast::Expression::Atomic(Metadata::new(), Atom::Literal(Literal::Int(7))),
            ))
            .unwrap();

        let instantiated = instantiate_model(problem, parameters).unwrap();
        let declaration = instantiated
            .symbols()
            .lookup(&name)
            .expect("instantiated parameter should exist");

        assert_eq!(
            declaration.domain().unwrap().resolve().unwrap().as_ref(),
            &GroundDomain::Int(vec![Range::Single(7)], None)
        );
    }

    #[test]
    fn instantiation_invalidates_cached_expression_domains() {
        let parameter_name = Name::user("n");
        let parameter = DeclarationPtr::new_given(
            parameter_name.clone(),
            Domain::int(vec![Range::UnboundedR(1)]),
        );
        let variable = DeclarationPtr::new_find(
            Name::user("x"),
            Domain::int(vec![Range::Bounded(
                IntVal::Const(1),
                IntVal::Reference(Reference::new(parameter.clone())),
            )]),
        );
        let reference = Expression::Atomic(Metadata::new(), Atom::new_ref(variable.clone()));

        let mut problem = Model::default();
        problem.add_symbol(parameter).unwrap();
        problem.add_symbol(variable).unwrap();
        problem.objective = Some(Objective {
            direction: OptimiseDirection::Minimising,
            expression: reference,
        });

        let cached_domain = problem
            .objective
            .as_ref()
            .unwrap()
            .expression
            .domain_of()
            .unwrap();
        assert!(cached_domain.resolve().is_err());

        let mut parameters = Model::default();
        parameters
            .add_symbol(DeclarationPtr::new_value_letting(
                parameter_name,
                Expression::Atomic(Metadata::new(), Atom::Literal(Literal::Int(7))),
            ))
            .unwrap();

        let instantiated = instantiate_model(problem, parameters).unwrap();
        let objective_domain = instantiated
            .objective
            .as_ref()
            .unwrap()
            .expression
            .domain_of()
            .unwrap();

        assert_eq!(
            objective_domain.resolve().unwrap().as_ref(),
            &GroundDomain::Int(vec![Range::Bounded(1, 7)], None)
        );
    }
}

/// Grounds declaration domains that take their values from a collection expression.
///
/// `int([i | i <- nums])` stays an expression until the parameters arrive, and resolving it means
/// evaluating the collection afresh -- which the rewriter would otherwise do on every domain
/// query, per node per rule attempt. Doing it once here is the difference between a second and
/// twenty minutes.
///
/// Only these domains are grounded. Resolving every domain is not safe to do blindly: a full-width
/// `int` resolves to an enormous ground domain.
fn ground_collection_valued_domains(model: &mut Model) {
    for (_, decl) in model.symbols_mut().iter_local_mut() {
        // Only decision variables, and reached through `as_find_mut` rather than `domain()`:
        // the latter computes a domain for every declaration, which for a value letting over a
        // large expression is itself expensive.
        let Some(mut var) = decl.as_find_mut() else {
            continue;
        };
        if !crate::ast::domain_has_int_from_values(&var.domain) {
            continue;
        }
        let Ok(ground) = var.domain.resolve() else {
            continue;
        };
        var.domain = ground.into();
    }
}
