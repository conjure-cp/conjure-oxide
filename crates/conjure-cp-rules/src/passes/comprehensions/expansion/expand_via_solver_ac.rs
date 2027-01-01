use std::{
    cell::RefCell,
    collections::{BTreeSet, VecDeque},
    sync::{Arc, Mutex},
};

use conjure_cp::{
    ast::{
        Atom, DeclarationKind, DeclarationPtr, Definedness, Expression, Metadata, Model, Moo, Name,
        Reference, ReturnType, SymbolTable, Typeable as _,
        ac_operators::ACOperatorKind,
        comprehension::{Comprehension, ComprehensionQualifier},
        serde::HasId as _,
    },
    bug_assert,
    collections::{HashMap, HashMapExt},
    rule_engine::resolve_rule_sets,
    settings::{SolverFamily, current_rewriter},
    solver::{Solver, SolverError, adaptors::Minion},
};
use tracing::debug;
use uniplate::{Biplate, zipper::Zipper};

use super::via_solver_common::{
    comprehension_has_empty_generator, generator_model, instantiate_return_expressions_from_values,
    retain_quantified_solution_values, rewrite_model_with_configured_rewriter, simplify_expression,
    split_symbolic_guards, temporarily_materialise_quantified_vars_as_finds, with_temporary_model,
};

/// Expands the comprehension using Minion, returning the resulting expressions.
///
/// This method is only suitable for comprehensions inside an AC operator. The AC operator that
/// contains this comprehension should be passed into the `ac_operator` argument.
///
/// This method performs additional pruning of "uninteresting" values, only possible when the
/// comprehension is inside an AC operator.
pub fn expand_via_solver_ac(
    comprehension: Comprehension,
    ac_operator: ACOperatorKind,
) -> Result<Vec<Expression>, SolverError> {
    if comprehension_has_empty_generator(&comprehension) {
        return Ok(vec![]);
    }

    // Guards over non-quantified decision variables belong to the outer model, not the generator
    // submodel; hold them back and re-apply them per element with this operator's skip semantics.
    let (comprehension, symbolic_guards) = split_symbolic_guards(&comprehension);
    let quantified_vars = comprehension.quantified_vars();

    // Add the return-expression constraint only when it can restrict at least one quantified
    // variable. If dummy replacement removes every quantified dependency, the constraint cannot
    // prune the generator assignments and ordinary guard-only solver expansion is cheaper.
    let (generator_model, _) = prepare_ac_generator_model(&comprehension, ac_operator);

    // REWRITE GENERATOR MODEL AND PASS TO MINION
    // ==========================================

    let generator_model = with_temporary_model(generator_model, Some(quantified_vars.clone()));

    let extra_rule_sets = &["Base", "Bubble"];

    let rule_sets = resolve_rule_sets(SolverFamily::Minion, extra_rule_sets).unwrap();
    let configured_rewriter = current_rewriter();

    // REWRITE RETURN EXPRESSION
    // =========================

    // Keep return expressions unreduced until quantified assignments are substituted.
    // Rewriting before substitution can introduce index auxiliaries that remain symbolic and may
    // produce unsupported Minion shapes after expansion.
    let return_expression_model =
        with_temporary_model(comprehension.to_return_expression_model(), None);

    let values = {
        let solver_model = generator_model.clone();
        // Minion expects quantified variables in the temporary generator model as find
        // declarations. Keep this conversion scoped to solver-backed expansion.
        let _temp_finds =
            temporarily_materialise_quantified_vars_as_finds(&solver_model, &quantified_vars);

        // Rewrite with quantified vars materialised as finds so Minion flattening can
        // introduce auxiliaries for constraints involving quantified variables.
        let solver_model =
            rewrite_model_with_configured_rewriter(solver_model, &rule_sets, configured_rewriter)?;
        let symbols_for_solution = solver_model.symbols().clone();

        let minion = Solver::new(Minion::new());
        let minion = minion.load_model(solver_model);

        let minion = match minion {
            Err(e) => {
                // Callers fall back to native expansion, so this is a routine outcome rather
                // than a problem; the model is large, so keep it out of the default log.
                debug!(why=%e,model=%generator_model,"Loading generator model failed, failing solver-backed AC comprehension expansion rule");
                return Err(e);
            }
            Ok(minion) => minion,
        };

        let values = Arc::new(Mutex::new(Vec::new()));
        let values_ptr = Arc::clone(&values);
        let quantified_vars_for_solution = quantified_vars.clone();

        // SOLVE FOR THE QUANTIFIED VARIABLES, AND SUBSTITUTE INTO THE RETURN EXPRESSION
        // ============================================================================

        tracing::debug!(model=%generator_model,comprehension=%comprehension,"Minion solving comprehnesion (ac mode)");

        minion.solve(Box::new(move |sols| {
            // Only keep quantified assignments; discard solver auxiliaries/locals.
            let values = &mut *values_ptr.lock().unwrap();
            values.push(retain_quantified_solution_values(
                sols,
                &quantified_vars_for_solution,
                &symbols_for_solution,
            ));
            true
        }))?;

        values.lock().unwrap().clone()
    };
    instantiate_return_expressions_from_values(
        values,
        &return_expression_model,
        &quantified_vars,
        &symbolic_guards,
        Some(ac_operator),
    )
}

/// Build the detached AC generator model and add its derived return constraint when useful.
fn prepare_ac_generator_model(
    comprehension: &Comprehension,
    ac_operator: ACOperatorKind,
) -> (Model, bool) {
    let mut generator_model = generator_model(comprehension);

    // A single undefined summand or factor makes the whole aggregate undefined.
    if matches!(ac_operator, ACOperatorKind::Sum | ACOperatorKind::Product)
        && !matches!(
            comprehension.return_expression.definedness(),
            Definedness::Total
        )
    {
        return (generator_model, false);
    }
    let quantified_vars: BTreeSet<_> = comprehension.quantified_vars().into_iter().collect();
    if requires_plain_expansion(
        &comprehension.return_expression,
        &generator_model.symbols(),
        &quantified_vars,
    ) {
        return (generator_model, false);
    }
    // Return-value pruning is optional. Keep its dummy declarations
    // separate until we know the constraint is both well typed and useful.
    let mut symtab = generator_model.symbols().clone();
    let Some(constraint) = derive_return_expression_constraint(
        comprehension.return_expression.clone(),
        &mut symtab,
        &quantified_vars,
        &ac_operator,
    ) else {
        return (generator_model, false);
    };
    let constraint = simplify_expression(constraint);
    let useful = Biplate::<Name>::universe_bi(&constraint)
        .iter()
        .any(|name| quantified_vars.contains(name));

    if useful {
        *generator_model.symbols_mut() = symtab;
        generator_model.add_constraint(constraint);
    }

    (generator_model, useful)
}

/// Skip return-value pruning for nested scopes, shadowed declarations or partial value lettings.
fn requires_plain_expansion(
    expr: &Expression,
    symbols: &SymbolTable,
    quantified_vars: &BTreeSet<Name>,
) -> bool {
    let mut pending = Vec::new();
    let mut visited = BTreeSet::new();
    let mut inspect = |body: &Expression, pending: &mut Vec<Reference>| {
        body.any_expression(|part| match part {
            // An arm binds its own names. They have neither a domain for
            // a dummy variable nor a meaning outside the selected arm.
            Expression::Comprehension(..) | Expression::Match(..) => true,
            // A bound in a domain can refer to an outer decision. It
            // cannot be replaced by a dummy in the generator model.
            Expression::InDomain(_, _, domain) | Expression::DomainAnnotation(_, _, domain)
                if domain.decision_dependency().is_some() =>
            {
                true
            }
            Expression::Atomic(_, Atom::Reference(reference)) => {
                if !visited.insert(reference.id()) {
                    return false;
                }
                let name = reference.name();
                let local = symbols
                    .lookup_local(&name)
                    .is_some_and(|decl| refers_to_local(reference, &decl));
                if !local
                    && (quantified_vars.contains(&*name)
                        || !reference
                            .ptr()
                            .domain()
                            .is_some_and(|d| d.has_finite_bounds()))
                {
                    return true;
                }
                pending.push(reference.clone());
                false
            }
            _ => false,
        })
    };
    if inspect(expr, &mut pending) {
        return true;
    }
    while let Some(reference) = pending.pop() {
        if reference.with_one_binding(|body| !body.is_safe() || inspect(body, &mut pending))
            == Some(true)
        {
            return true;
        }
    }
    false
}

/// A quantified declaration can also be referenced through its original generator.
fn refers_to_local(reference: &Reference, local: &DeclarationPtr) -> bool {
    local.id() == reference.id()
        || matches!(&*local.kind(), DeclarationKind::Quantified(q)
            if q.generator().is_some_and(|generator| generator.id() == reference.id()))
}

/// Eliminate all references to non-quantified variables by introducing dummy variables, then
/// derive the constraint that discards AC-identity return values.
///
/// Dummy variables must be the same type as the AC operators identity value.
///
/// To reduce the number of dummy variables, we turn the largest expression containing only
/// non-quantified variables and of the correct type into a dummy variable.
///
/// If there is no such expression, (e.g. and[(a<i) | i: int(1..10)]) , we use the smallest
/// expression of the correct type that contains a non-quantified variable. This ensures that
/// we lose as few references to quantified variables as possible.
fn derive_return_expression_constraint(
    return_expression: Expression,
    symtab: &mut SymbolTable,
    quantified_vars: &BTreeSet<Name>,
    ac_operator: &ACOperatorKind,
) -> Option<Expression> {
    let return_expression = localise_non_local_references_deep(return_expression, symtab);

    let mut zipper = Zipper::new(return_expression);

    // for sum/product we want to put integer expressions into dummy variables,
    // for and/or we want to put boolean expressions into dummy variables.
    let dummy_var_type = ac_operator.identity().return_type();

    'outer: loop {
        let focus = zipper.focus_mut();
        let (outer, local) = partition_variables(focus, quantified_vars);
        if !outer.is_empty() {
            let eligible_child = focus.any_expression_descendant(|child| {
                can_be_dummy_variable(child, &dummy_var_type)
                    && contains_non_quantified_variables(child, quantified_vars)
            });
            // Keep any quantified dependencies we can. In particular,
            // the matrix in [x,x,1][i] is not an integer dummy, even if
            // it depends entirely on outer decisions. Visit its cells.
            if eligible_child
                && (!local.is_empty() || !can_be_dummy_variable(focus, &dummy_var_type))
            {
                zipper.go_down()?;
                continue;
            }
            // A tag or tuple may need its enclosing projection replaced.
            // If it has no finite scalar domain, use guard-only expansion.
            while !can_be_dummy_variable(zipper.focus_mut(), &dummy_var_type) {
                zipper.go_up()?;
            }
            let focus = zipper.focus_mut();
            let domain = focus.domain_of().filter(|d| d.has_finite_bounds())?;
            *focus = Reference::new(symtab.gen_find_auxiliary(&domain)).into();
        }
        while zipper.go_right().is_none() {
            if zipper.go_up().is_none() {
                break 'outer;
            }
        }
    }

    let new_return_expression = Expression::Neq(
        Metadata::new(),
        Moo::new(Expression::Atomic(
            Metadata::new(),
            ac_operator.identity().into(),
        )),
        Moo::new(zipper.rebuild_root()),
    );

    // double check that the above transformation didn't miss any stray non-quantified vars
    bug_assert!(
        Biplate::<DeclarationPtr>::universe_bi(&new_return_expression)
            .iter()
            .all(|x| symtab.lookup_local(&x.name()).is_some()),
        "generator model should only contain references to variables in its symbol table."
    );

    Some(new_return_expression)
}

/// Replaces references to declarations outside `symtab` with local dummy declarations.
///
/// This preserves locality by construction for temporary generator models passed to Minion.
/// All rewrites then operate purely on local references and cannot reintroduce parent-scope vars.
fn localise_non_local_references_deep(expr: Expression, symtab: &mut SymbolTable) -> Expression {
    let symtab_cell = RefCell::new(symtab);

    let expr = expr.transform_bi(&|mut comprehension: Comprehension| {
        {
            let mut symtab_borrow = symtab_cell.borrow_mut();
            let symtab_ref: &mut SymbolTable = &mut symtab_borrow;

            comprehension.return_expression = localise_non_local_references_deep(
                comprehension.return_expression.clone(),
                symtab_ref,
            );

            for qualifier in &mut comprehension.qualifiers {
                if let ComprehensionQualifier::Condition(condition) = qualifier {
                    *condition = localise_non_local_references_deep(condition.clone(), symtab_ref);
                }
            }
        }

        comprehension
    });

    let mut symtab_borrow = symtab_cell.borrow_mut();
    let symtab_ref: &mut SymbolTable = &mut symtab_borrow;
    localise_non_local_references_shallow(expr, symtab_ref)
}

fn localise_non_local_references_shallow(expr: Expression, symtab: &mut SymbolTable) -> Expression {
    let dummy_vars_by_decl_id: RefCell<HashMap<_, DeclarationPtr>> = RefCell::new(HashMap::new());
    let symtab = RefCell::new(symtab);

    expr.transform_bi(&|atom: Atom| {
        let Atom::Reference(reference) = atom else {
            return atom;
        };

        let reference_name = reference.name().clone();

        // A shadowed outer declaration is not local merely because its spelling matches.
        if symtab
            .borrow()
            .lookup_local(&reference_name)
            .is_some_and(|local| refers_to_local(&reference, &local))
        {
            return Atom::Reference(reference);
        }

        let decl = reference.ptr().clone();
        let decl_id = decl.id();

        let existing_dummy = dummy_vars_by_decl_id.borrow().get(&decl_id).cloned();
        let dummy_decl = if let Some(existing_dummy) = existing_dummy {
            existing_dummy
        } else {
            let new_dummy = {
                let domain = decl.domain().unwrap_or_else(|| {
                    conjure_cp::bug!("non-local reference '{}' has no domain", decl.name())
                });
                symtab.borrow_mut().gen_find_auxiliary(&domain)
            };
            dummy_vars_by_decl_id
                .borrow_mut()
                .insert(decl_id, new_dummy.clone());
            new_dummy
        };

        Atom::Reference(Reference::new(dummy_decl))
    })
}

/// Returns the non-quantified and quantified references inside the expression.
///
/// Membership is tested against the comprehension's original quantified names. In particular,
/// dummy declarations introduced while localising outer references are local to the temporary
/// model but remain non-quantified for pruning analysis.
#[inline]
fn partition_variables(
    expr: &Expression,
    quantified_vars: &BTreeSet<Name>,
) -> (VecDeque<Name>, VecDeque<Name>) {
    let (non_quantified_vars, quantified_vars): (VecDeque<Name>, VecDeque<Name>) =
        Biplate::<Name>::universe_bi(expr)
            .into_iter()
            .partition(|name| !quantified_vars.contains(name));

    (non_quantified_vars, quantified_vars)
}

/// Returns `true` if `expr` can be turned into a dummy variable.
#[inline]
fn can_be_dummy_variable(expr: &Expression, dummy_variable_type: &ReturnType) -> bool {
    // do not put root expression in a dummy variable or things go wrong.
    if matches!(expr, Expression::Root(_, _)) {
        return false;
    };

    // is the expression the same type as the dummy variable?
    expr.return_type() == *dummy_variable_type
}

/// Returns `true` if `expr` or its descendants contains non-quantified variables.
#[inline]
fn contains_non_quantified_variables(expr: &Expression, quantified_vars: &BTreeSet<Name>) -> bool {
    let names_referenced: VecDeque<Name> = expr.universe_bi();
    names_referenced
        .iter()
        .any(|name| !quantified_vars.contains(name))
}
