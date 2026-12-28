use conjure_cp::{
    ast::{
        Atom, DeclarationKind, DeclarationPtr, DomainPtr, Expression, Literal, Metadata, Name,
        SymbolTable,
        ac_operators::ACOperatorKind,
        comprehension::{Comprehension, ComprehensionQualifier},
        eval_constant,
    },
    bug, into_matrix_expr,
    solver::SolverError,
};
use uniplate::Uniplate as _;

use super::via_solver_common::{
    detach_comprehension_scopes, instantiate_expression, lift_machine_references_into_parent_scope,
    min_max_skip_value, simplify_expression, strip_guarded_safe_index_conditions,
};

/// Expands the comprehension without calling an external solver.
///
/// Qualifiers are interpreted left-to-right. Generators behave like nested loops, and
/// conditions behave like `if` statements at their position in that loop nest. Constant
/// conditions prune immediately; symbolic conditions in an AC context wrap the expansion
/// of the remaining qualifiers using [`Comprehension::skip_operator`]'s skip semantics.
pub fn expand_native(
    comprehension: Comprehension,
    parent_symbols: &mut SymbolTable,
) -> Result<Vec<Expression>, SolverError> {
    // For Min/Max, the safe value to substitute for a guarded-out element must come from the
    // comprehension's *general* return-expression domain, computed once here before any
    // generator's `with_temporary_quantified_binding` narrows a quantified variable's domain down
    // to one concrete value per branch -- computing it later, from an already-narrowed branch's
    // own (possibly single-valued) result, would make the skip value equal to that one value
    // instead of a bound safe for every possible element, corrupting the guard.
    let min_max_skip_value = min_max_skip_value(
        &comprehension.return_expression,
        comprehension.skip_operator,
    )?;
    expand_qualifiers(
        &comprehension,
        0,
        parent_symbols,
        comprehension.skip_operator,
        min_max_skip_value,
    )
}

/// Visit the suffix of the comprehension under the bindings established so far.
fn expand_qualifiers(
    comprehension: &Comprehension,
    qualifier_index: usize,
    parent_symbols: &mut SymbolTable,
    ac_operator: Option<ACOperatorKind>,
    min_max_skip_value: Option<Literal>,
) -> Result<Vec<Expression>, SolverError> {
    if qualifier_index == comprehension.qualifiers.len() {
        let child_symbols = comprehension.symbols().clone();
        let return_expression =
            instantiate_expression(comprehension.return_expression.clone(), &child_symbols);
        // Comprehensions are leaves in Expression's Uniplate traversal. Expand any nested
        // comprehensions while the current generators still have their temporary bindings, so
        // dependent domains in the nested comprehension can resolve those bindings.
        let return_expression = expand_nested_comprehensions(return_expression, parent_symbols)?;
        let Some(return_expression) = strip_guarded_safe_index_conditions(return_expression) else {
            return Ok(vec![]);
        };
        let return_expression = simplify_expression(return_expression);
        // Drop AC identities here so And/Or/Sum/Product expansions do not materialise a huge
        // vector of tautologies that the rewriter must later strip. Min/Max have no universal
        // identity (ACOperatorKind::identity() panics for them), so this optimisation just
        // doesn't apply to them -- every element stays, which is still correct, just not maximally
        // compact.
        if let Some(op) = ac_operator
            && !matches!(op, ACOperatorKind::Min | ACOperatorKind::Max)
            && let Expression::Atomic(_, Atom::Literal(lit)) = &return_expression
            && lit == &op.identity()
        {
            return Ok(vec![]);
        }
        let return_expression = lift_machine_references_into_parent_scope(
            return_expression,
            &child_symbols,
            parent_symbols,
        );
        return Ok(vec![return_expression]);
    }

    let expanded = match &comprehension.qualifiers[qualifier_index] {
        ComprehensionQualifier::Generator { ptr } => {
            let name = ptr.name().clone();
            let domain = ptr.domain().expect("generator declaration has domain");
            let values = resolve_generator_values(&name, &domain)?;
            let mut expanded = Vec::new();

            for literal in values {
                let mut suffix = with_temporary_quantified_binding(ptr, &literal, || {
                    expand_qualifiers(
                        comprehension,
                        qualifier_index + 1,
                        parent_symbols,
                        ac_operator,
                        min_max_skip_value.clone(),
                    )
                })?;
                expanded.append(&mut suffix);
            }

            expanded
        }
        ComprehensionQualifier::Letting { .. } => expand_qualifiers(
            comprehension,
            qualifier_index + 1,
            parent_symbols,
            ac_operator,
            min_max_skip_value,
        )?,
        ComprehensionQualifier::Condition(condition) => match evaluate_bool_guard(condition)? {
            Some(true) => expand_qualifiers(
                comprehension,
                qualifier_index + 1,
                parent_symbols,
                ac_operator,
                min_max_skip_value,
            )?,
            Some(false) => vec![],
            None => {
                let suffix = expand_qualifiers(
                    comprehension,
                    qualifier_index + 1,
                    parent_symbols,
                    ac_operator,
                    min_max_skip_value.clone(),
                )?;
                apply_guard_to_suffix(
                    condition,
                    suffix,
                    ac_operator,
                    min_max_skip_value,
                    &comprehension.symbols(),
                    parent_symbols,
                )?
            }
        },
        ComprehensionQualifier::ExpressionGenerator { .. } => {
            // A dependent matrix source can now see its prefix bindings. Leave
            // sources needing a bubble to the normal generator rule, since a
            // source check must hold even when the suffix generates no entries.
            let mut suffix = comprehension.clone();
            suffix.qualifiers.drain(..qualifier_index);
            let Some(Expression::Comprehension(_, lowered)) =
                super::lower_nested_matrix(&suffix.into(), parent_symbols)
            else {
                return Err(SolverError::ModelFeatureNotSupported(
                    "cannot expand dependent matrix generator".into(),
                ));
            };
            expand_qualifiers(&lowered, 0, parent_symbols, ac_operator, min_max_skip_value)?
        }
    };

    Ok(expanded)
}

/// Expand nested collections while the enclosing generators are bound.
fn expand_nested_comprehensions(
    expr: Expression,
    parent_symbols: &mut SymbolTable,
) -> Result<Expression, SolverError> {
    // Expand a comprehension before descending into it. Its own generators have to be bound before
    // anything nested in its body is expanded, since a nested generator's domain may depend on them
    // -- `forAll blockLeft : int(1..exposedBlock-1)` inside `exists exposedBlock : ...`. Expanding
    // inside out would reach `blockLeft` while `exposedBlock` is still unbound.
    if let Expression::Comprehension(_, comprehension) = &expr {
        // A filtered collection needs its consumer to interpret the guards.
        if !comprehension.kind.is_matrix()
            && super::comprehension_has_non_quantified_guards(comprehension)
        {
            return Ok(expr);
        }
        // Expression generators are lowered by the collection rules.
        if comprehension.qualifiers.iter().any(|qualifier| {
            matches!(
                qualifier,
                ComprehensionQualifier::ExpressionGenerator { .. }
            )
        }) {
            if let Some(lowered) = super::lower_nested_matrix(comprehension, parent_symbols) {
                return expand_nested_comprehensions(lowered, parent_symbols);
            }
            return Ok(expr);
        }
        // A nested matrix with no aggregate identity must keep its guards
        // until its consumer can count or select the surviving entries.
        if comprehension.skip_operator.is_none()
            && super::comprehension_has_non_quantified_guards(comprehension)
        {
            return Ok(expr);
        }
        let results = expand_native(comprehension.as_ref().clone(), parent_symbols)?;
        let expanded = super::guard_extremum_presence(
            comprehension,
            super::expanded_collection(comprehension, results)?,
        );
        // A dependent witness must expand before the surrounding generator binding expires.
        return if matches!(expanded, Expression::Bubble(..)) {
            expand_nested_comprehensions(expanded, parent_symbols)
        } else {
            Ok(expanded)
        };
    }

    let children = expr
        .children()
        .into_iter()
        .map(|child| expand_nested_comprehensions(child, parent_symbols))
        .collect::<Result<_, _>>()?;
    Ok(expr.with_children(children))
}

/// Instantiate a surviving guard in the scope of its generator bindings.
fn apply_guard_to_suffix(
    guard: &Expression,
    suffix: Vec<Expression>,
    ac_operator: Option<ACOperatorKind>,
    min_max_skip_value: Option<Literal>,
    symbols: &SymbolTable,
    parent_symbols: &mut SymbolTable,
) -> Result<Vec<Expression>, SolverError> {
    if suffix.is_empty() {
        return Ok(vec![]);
    }

    let Some(ac_operator) = ac_operator else {
        return Err(SolverError::ModelInvalid(format!(
            "comprehension has symbolic guard but no AC operator context for native expansion: {guard:?}"
        )));
    };

    let guard = instantiate_expression(guard.clone(), symbols);
    let guard = simplify_expression(expand_nested_comprehensions(guard, parent_symbols)?);
    let suffix = ac_operator.as_expression(into_matrix_expr!(suffix));

    let skip_expr = match (ac_operator, min_max_skip_value) {
        (ACOperatorKind::Min | ACOperatorKind::Max, Some(skip_value)) => {
            ac_operator.make_min_max_skip_operation(guard, suffix, skip_value)
        }
        (ACOperatorKind::Min | ACOperatorKind::Max, None) => {
            bug!("min/max comprehension expansion is missing its precomputed skip value")
        }
        _ => ac_operator.make_skip_operation(guard, suffix),
    };
    Ok(vec![skip_expr])
}

fn resolve_generator_values(name: &Name, domain: &DomainPtr) -> Result<Vec<Literal>, SolverError> {
    let resolved = domain.resolve().map_err(|e| {
        SolverError::ModelFeatureNotSupported(format!(
            "quantified variable '{name}' has unresolved domain after assigning previous generators: {domain}; error: {e}"
        ))
    })?;

    resolved.values().map(|iter| iter.collect()).map_err(|err| {
        SolverError::ModelFeatureNotSupported(format!(
            "quantified variable '{name}' has non-enumerable domain: {err}"
        ))
    })
}

fn with_temporary_quantified_binding<T>(
    quantified: &DeclarationPtr,
    value: &Literal,
    f: impl FnOnce() -> Result<T, SolverError>,
) -> Result<T, SolverError> {
    let mut targets = vec![quantified.clone()];
    if let DeclarationKind::Quantified(inner) = &*quantified.kind()
        && let Some(generator) = inner.generator()
    {
        targets.push(generator.clone());
    }

    let mut originals = Vec::with_capacity(targets.len());
    for mut target in targets {
        let old_kind = target.replace_kind(DeclarationKind::TemporaryValueLetting(
            Expression::Atomic(Metadata::new(), Atom::Literal(value.clone())),
        ));
        originals.push((target, old_kind));
    }

    let result = f();

    for (mut target, old_kind) in originals.into_iter().rev() {
        let _ = target.replace_kind(old_kind);
    }

    result
}

/// Returns `Ok(Some(bool))` for constant guards, `Ok(None)` for symbolic guards.
fn evaluate_bool_guard(guard: &Expression) -> Result<Option<bool>, SolverError> {
    // A ground guard can be evaluated under the current generator bindings.
    // In particular, a parameter lookup need not materialise its whole matrix.
    if let Some(Literal::Bool(value)) = eval_constant(guard) {
        return Ok(Some(value));
    }
    let simplified = simplify_expression(detach_comprehension_scopes(guard.clone()));
    match eval_constant(&simplified) {
        Some(Literal::Bool(value)) => Ok(Some(value)),
        Some(other) => Err(SolverError::ModelInvalid(format!(
            "native comprehension guard must evaluate to Bool, got {other}: {guard}"
        ))),
        None => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use conjure_cp::ast::{
        DeclarationPtr, Domain, IntVal, Moo, Range, Reference, SymbolTablePtr,
        comprehension::ComprehensionBuilder,
    };

    use super::*;

    fn atom_ref(ptr: DeclarationPtr) -> Expression {
        Expression::Atomic(Metadata::new(), Atom::new_ref(ptr))
    }

    fn int(value: i32) -> Expression {
        Expression::Atomic(Metadata::new(), Atom::Literal(Literal::Int(value)))
    }

    #[test]
    fn constant_guard_prunes_false_branches_without_identity_elements() {
        let parent_symbols = SymbolTablePtr::new();
        let mut builder = ComprehensionBuilder::new(parent_symbols.clone());
        builder = builder.generator(DeclarationPtr::new_find(
            Name::user("i"),
            Domain::int(vec![Range::Bounded(1, 9)]),
        ));
        let i = builder
            .generator_symboltable()
            .read()
            .lookup_local(&Name::user("i"))
            .expect("i should be in comprehension scope");

        let i_expr = atom_ref(i);
        builder = builder.guard(Expression::Eq(
            Metadata::new(),
            Moo::new(Expression::UnsafeMod(
                Metadata::new(),
                Moo::new(i_expr.clone()),
                Moo::new(int(2)),
            )),
            Moo::new(int(0)),
        ));

        let comprehension = builder.with_return_value(i_expr);
        let expanded = expand_native(comprehension, &mut parent_symbols.read().clone()).unwrap();

        assert_eq!(expanded, vec![int(2), int(4), int(6), int(8)]);
    }

    #[test]
    fn min_max_skip_value_uses_the_return_expressions_domain_bound() {
        let i = DeclarationPtr::new_find(Name::user("i"), Domain::int(vec![Range::Bounded(5, 8)]));
        let i_expr = atom_ref(i);

        assert_eq!(
            min_max_skip_value(&i_expr, Some(ACOperatorKind::Min)).unwrap(),
            Some(Literal::Int(8)),
            "min's skip value should be the upper bound"
        );
        assert_eq!(
            min_max_skip_value(&i_expr, Some(ACOperatorKind::Max)).unwrap(),
            Some(Literal::Int(5)),
            "max's skip value should be the lower bound"
        );
    }

    #[test]
    fn min_comprehension_with_a_symbolic_guard_never_lets_the_skip_value_win() {
        // Regression test: min/max comprehensions used to be tagged with ACOperatorKind::Sum as
        // their skip_operator, so a symbolic guard substituted 0 (Sum's identity) for guarded-out
        // elements -- not a neutral value for min. Domain is entirely positive (6..8) so 0 would
        // have won the min if the bug were still present.
        let parent_symbols = SymbolTablePtr::new();
        let b = DeclarationPtr::new_find(Name::user("b"), Domain::bool());
        parent_symbols.write().insert(b.clone());

        let mut builder = ComprehensionBuilder::new(parent_symbols.clone()).generator(
            DeclarationPtr::new_find(Name::user("i"), Domain::int(vec![Range::Bounded(6, 8)])),
        );
        let i = builder
            .generator_symboltable()
            .read()
            .lookup_local(&Name::user("i"))
            .expect("i should be in comprehension scope");
        let i_expr = atom_ref(i);

        // `i != 6 \/ b`: with b left symbolic, only i=6's guard is undetermined at expansion time.
        builder = builder.guard(Expression::Or(
            Metadata::new(),
            Moo::new(conjure_cp::matrix_expr![
                Expression::Neq(Metadata::new(), Moo::new(i_expr.clone()), Moo::new(int(6))),
                atom_ref(b),
            ]),
        ));

        let mut comprehension = builder.with_return_value(i_expr);
        comprehension.skip_operator = Some(ACOperatorKind::Min);
        let expanded = expand_native(comprehension, &mut parent_symbols.read().clone()).unwrap();

        // Every literal `0` in the expanded tree would indicate the old Sum-identity bug; the
        // skip value must be the domain's own upper bound (8) instead.
        let flat = format!("{expanded:?}");
        assert!(
            !flat.contains("Int(0)"),
            "min skip value must not be Sum's identity (0): {flat}"
        );
        assert!(
            flat.contains("Int(8)"),
            "min skip value should be the domain upper bound (8): {flat}"
        );
    }

    #[test]
    fn native_expansion_drops_and_identity_results() {
        let parent_symbols = SymbolTablePtr::new();
        let mut comprehension = ComprehensionBuilder::new(parent_symbols.clone())
            .generator(DeclarationPtr::new_find(
                Name::user("i"),
                Domain::int(vec![Range::Bounded(1, 3)]),
            ))
            .with_return_value(Expression::from(true));
        comprehension.skip_operator = Some(ACOperatorKind::And);

        let expanded = expand_native(comprehension, &mut parent_symbols.read().clone()).unwrap();
        assert!(expanded.is_empty());
    }

    #[test]
    fn nested_comprehension_domains_see_outer_generator_bindings() {
        let parent_symbols = SymbolTablePtr::new();
        let mut outer = ComprehensionBuilder::new(parent_symbols.clone()).generator(
            DeclarationPtr::new_find(Name::user("i"), Domain::int(vec![Range::Bounded(1, 2)])),
        );
        let i = outer
            .generator_symboltable()
            .read()
            .lookup_local(&Name::user("i"))
            .expect("i should be in outer comprehension scope");

        let mut inner = ComprehensionBuilder::new(outer.generator_symboltable()).generator(
            DeclarationPtr::new_find(
                Name::user("j"),
                Domain::int(vec![Range::Single(IntVal::Reference(Reference::new(i)))]),
            ),
        );
        let j = inner
            .generator_symboltable()
            .read()
            .lookup_local(&Name::user("j"))
            .expect("j should be in inner comprehension scope");
        let inner = Expression::Comprehension(
            Metadata::new(),
            Moo::new(inner.with_return_value(atom_ref(j))),
        );
        let outer = outer.with_return_value(inner);

        let expanded = expand_native(outer, &mut parent_symbols.read().clone()).unwrap();

        assert_eq!(
            expanded,
            vec![
                simplify_expression(into_matrix_expr!(vec![int(1)])),
                simplify_expression(into_matrix_expr!(vec![int(2)])),
            ]
        );
    }
}
