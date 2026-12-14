//! Comprehension expansion rules

mod expand_native;
mod expand_via_solver;
mod expand_via_solver_ac;
mod via_solver_common;

pub use expand_native::expand_native;
pub use expand_via_solver::expand_via_solver;
pub use expand_via_solver_ac::expand_via_solver_ac;

use conjure_cp::{
    ast::{
        DeclarationPtr, Domain, DomainPtr, Expression as Expr, IntVal, Metadata, Moo, Name, Range,
        Reference, SymbolTable, UnresolvedDomain,
        ac_operators::ACOperatorKind,
        comprehension::{Comprehension, ComprehensionQualifier},
        eval_constant,
        serde::{HasId, ObjId},
    },
    collections::{HashMap, HashMapExt},
    into_matrix_expr,
    rule_engine::{
        ApplicationError::RuleNotApplicable, ApplicationResult, RuleEffect, register_rule,
    },
    settings::{QuantifiedExpander, comprehension_expander},
};
use std::collections::BTreeSet;
use tracing::debug;
use uniplate::{Biplate, Uniplate};

use via_solver_common::simplify_expression;

/// Candidate assignments below this limit are cheaper to enumerate natively. The Pythagorean
/// benchmark brackets the crossover between 125 assignments (native wins) and 1,000 assignments
/// (solver-backed expansion wins decisively), so use a deliberately coarse power-of-two boundary.
const AUTO_SOLVER_THRESHOLD: u64 = 512;

/// Resolve `auto` to one of the concrete expansion implementations for this comprehension.
fn selected_comprehension_expander(comprehension: &Comprehension) -> QuantifiedExpander {
    match comprehension_expander() {
        QuantifiedExpander::Auto => auto_comprehension_expander(comprehension),
        explicit => explicit,
    }
}

/// Choose native expansion unless the candidate space is large and the temporary solver model
/// has a constraint that can potentially discard quantified assignments.
fn auto_comprehension_expander(comprehension: &Comprehension) -> QuantifiedExpander {
    let Some(candidate_assignments) = estimated_candidate_assignments(comprehension) else {
        if has_dependent_generators_and_nested_return(comprehension) {
            return QuantifiedExpander::ViaSolverAc;
        }
        return QuantifiedExpander::Native;
    };

    if candidate_assignments < AUTO_SOLVER_THRESHOLD {
        return QuantifiedExpander::Native;
    }

    let useful_guard = has_useful_quantified_guard(comprehension);
    let useful_ac_pruning = match comprehension.skip_operator {
        Some(
            ACOperatorKind::And
            | ACOperatorKind::Or
            | ACOperatorKind::Sum
            | ACOperatorKind::Product,
        ) => has_cheap_ac_return_pruning(comprehension),
        _ => false,
    };

    if useful_guard || useful_ac_pruning {
        QuantifiedExpander::ViaSolverAc
    } else {
        QuantifiedExpander::Native
    }
}

/// Estimate the maximum number of generator assignments before guards are applied.
///
/// Dependent or otherwise unresolved domains deliberately return `None`: native expansion already
/// handles them one binding at a time, whereas guessing a solver-backed path risks changing which
/// models are supported. Multiplication saturates because only comparison with the threshold is
/// relevant.
fn estimated_candidate_assignments(comprehension: &Comprehension) -> Option<u64> {
    let mut assignments = 1u64;

    for qualifier in &comprehension.qualifiers {
        match qualifier {
            ComprehensionQualifier::Generator { ptr } => {
                let domain = ptr.domain()?;
                let length = domain.resolve().ok()?.length().ok()?;
                assignments = assignments.saturating_mul(length);
            }
            ComprehensionQualifier::ExpressionGenerator { .. } => return None,
            ComprehensionQualifier::Condition(_) => {}
        }
    }

    Some(assignments)
}

/// Detect the supported dependent-generator shape where native expansion repeatedly duplicates a
/// nested comprehension. The solver expander binds the outer assignment first and then expands the
/// nested return, which is substantially cheaper for models such as car sequencing.
///
/// This remains a narrow syntactic check: expression generators and missing domains stay native.
fn has_dependent_generators_and_nested_return(comprehension: &Comprehension) -> bool {
    if !matches!(
        comprehension.skip_operator,
        Some(
            ACOperatorKind::And
                | ACOperatorKind::Or
                | ACOperatorKind::Sum
                | ACOperatorKind::Product
        )
    ) {
        return false;
    }

    let mut generator_count = 0;
    for qualifier in &comprehension.qualifiers {
        match qualifier {
            ComprehensionQualifier::Generator { ptr } if ptr.domain().is_some() => {
                generator_count += 1;
            }
            ComprehensionQualifier::Generator { .. }
            | ComprehensionQualifier::ExpressionGenerator { .. } => return false,
            ComprehensionQualifier::Condition(_) => {}
        }
    }

    generator_count >= 2
        && comprehension
            .return_expression
            .any_expression(|expression| matches!(expression, Expr::Comprehension(_, _)))
}

/// A useful guard is a nonconstant condition whose remaining references include at least one
/// quantified variable and no non-quantified decision variable.
fn has_useful_quantified_guard(comprehension: &Comprehension) -> bool {
    let quantified_vars: BTreeSet<_> = comprehension.quantified_vars().into_iter().collect();

    comprehension.qualifiers.iter().any(|qualifier| {
        let ComprehensionQualifier::Condition(condition) = qualifier else {
            return false;
        };

        comprehension.is_quantified_guard(condition)
            && Biplate::<Name>::universe_bi(condition)
                .iter()
                .any(|name| quantified_vars.contains(name))
    })
}

/// Cheaply detect return-expression pruning that is likely to repay solver setup.
///
/// A fully quantified return can be passed to the temporary solver without dummy variables. For
/// mixed returns, require a quantified-only conjunction: this recognises selective filters such as
/// the Pythagorean antecedent while rejecting single weak comparisons and pairwise representation
/// implications. This is deliberately syntactic; `auto` must not build or simplify a temporary
/// model merely to decide whether to build one.
fn has_cheap_ac_return_pruning(comprehension: &Comprehension) -> bool {
    let quantified_vars: BTreeSet<_> = comprehension.quantified_vars().into_iter().collect();
    let return_expression = &comprehension.return_expression;

    if !comprehension_has_non_quantified_guards(comprehension)
        && expression_depends_only_on_quantified_decisions(
            comprehension,
            return_expression,
            &quantified_vars,
        )
    {
        return true;
    }

    has_quantified_conjunction_in_pruning_position(
        comprehension,
        return_expression,
        &quantified_vars,
    )
}

/// Look only where an `and` can filter AC identities: at the return root or in an implication's
/// antecedent. A conjunction in the consequent describes the emitted constraint; treating it as a
/// filter made battleship-style returns pay for solver expansion without useful pruning.
fn has_quantified_conjunction_in_pruning_position(
    comprehension: &Comprehension,
    expression: &Expr,
    quantified_vars: &BTreeSet<Name>,
) -> bool {
    match expression {
        Expr::And(_, terms) => {
            if expression_depends_only_on_quantified_decisions(
                comprehension,
                expression,
                quantified_vars,
            ) {
                return true;
            }

            terms.unwrap_list_cow().is_some_and(|terms| {
                terms.iter().any(|term| {
                    has_quantified_conjunction_in_pruning_position(
                        comprehension,
                        term,
                        quantified_vars,
                    )
                })
            })
        }
        Expr::Imply(_, antecedent, _) => antecedent.any_expression(|subexpression| {
            matches!(subexpression, Expr::And(_, _))
                && expression_depends_only_on_quantified_decisions(
                    comprehension,
                    subexpression,
                    quantified_vars,
                )
        }),
        _ => false,
    }
}

fn expression_depends_only_on_quantified_decisions(
    comprehension: &Comprehension,
    expression: &Expr,
    quantified_vars: &BTreeSet<Name>,
) -> bool {
    let referenced_names = Biplate::<Name>::universe_bi(expression);
    referenced_names
        .iter()
        .any(|name| quantified_vars.contains(name))
        && comprehension.is_quantified_guard(expression)
}

/// Expand a filtered comprehension to (guard, value) pairs. Keeping the pair
/// together avoids relying on two solver runs visiting assignments in the same order.
pub(crate) fn expand_guarded_entries(
    comp: &Comprehension,
    symbols: &mut SymbolTable,
) -> Option<Vec<[Expr; 2]>> {
    use conjure_cp::ast::AbstractLiteral;

    if comp
        .qualifiers
        .iter()
        .any(|q| matches!(q, ComprehensionQualifier::ExpressionGenerator { .. }))
    {
        return None;
    }
    let (mut paired, guards) = via_solver_common::split_symbolic_guards(comp);
    if guards.is_empty() {
        return None;
    }
    let guard = Expr::And(Metadata::new(), Moo::new(into_matrix_expr![guards]));
    paired.return_expression = AbstractLiteral::Tuple(vec![guard, paired.return_expression]).into();
    paired.skip_operator = None;
    paired.is_function = false;
    let entries = match selected_comprehension_expander(comp) {
        QuantifiedExpander::ViaSolver | QuantifiedExpander::ViaSolverAc => {
            expand_via_solver(paired.clone()).or_else(|_| expand_native(paired, symbols))
        }
        _ => expand_native(paired, symbols),
    }
    .ok()?;
    entries
        .iter()
        .map(|entry| {
            crate::shared::utils::tuple_expr_entries(entry)?
                .try_into()
                .ok()
        })
        .collect()
}

/// Simplifies an expanded comprehension under its AC operator before the rewrite is committed.
///
/// This folds identities and dominates constant bounds (via [`simplify_expression`] / partial
/// evaluation) so huge `and([x > k_i, ...])` expansions collapse before rule-trace snapshots and
/// later rewriting see them.
fn simplify_expanded_ac_results(results: Vec<Expr>, ac_operator: ACOperatorKind) -> Vec<Expr> {
    let simplified = simplify_expression(ac_operator.as_expression(into_matrix_expr!(results)));
    match (&ac_operator, &simplified) {
        (ACOperatorKind::And, Expr::And(_, matrix))
        | (ACOperatorKind::Or, Expr::Or(_, matrix))
        | (ACOperatorKind::Sum, Expr::Sum(_, matrix))
        | (ACOperatorKind::Product, Expr::Product(_, matrix))
        | (ACOperatorKind::Min, Expr::Min(_, matrix))
        | (ACOperatorKind::Max, Expr::Max(_, matrix)) => matrix
            .unwrap_list_cow()
            .map(std::borrow::Cow::into_owned)
            .unwrap_or_else(|| vec![simplified]),
        _ => vec![simplified],
    }
}

/// Keep filtered min/max partial when every generated element is excluded.
pub(super) fn guard_extremum_presence(comprehension: &Comprehension, expanded: Expr) -> Expr {
    if !matches!(
        comprehension.skip_operator,
        Some(ACOperatorKind::Min | ACOperatorKind::Max)
    ) {
        return expanded;
    }
    let condition = if expanded.list_len() == Some(0) {
        false.into()
    } else if comprehension_has_symbolic_guards(comprehension) {
        // Test whether any assignment satisfies the filters, independently of its return value.
        let mut present = comprehension.clone();
        present.return_expression = true.into();
        present.skip_operator = Some(ACOperatorKind::Or);
        Expr::Or(
            Metadata::new(),
            Moo::new(Expr::Comprehension(Metadata::new(), Moo::new(present))),
        )
    } else {
        return expanded;
    };
    Expr::Bubble(Metadata::new(), Moo::new(expanded), Moo::new(condition))
}

/// Rewrite top-level `exists` comprehensions into constraints over fresh auxiliary `find`s.
///
/// `exists` is represented as `or([comprehension])`. The quantified variables become
/// [`DeclarationKind::FindAuxiliary`] entries so Minion does not branch on them.
#[register_rule("Base", 2003, [Root])]
fn exists_quantified_to_finds(expr: &Expr, symbols: &SymbolTable) -> ApplicationResult {
    let Expr::Root(metadata, constraints) = expr else {
        return Err(RuleNotApplicable);
    };

    let mut new_symbols = symbols.clone();
    let mut new_constraints = Vec::with_capacity(constraints.len());
    let mut changed = false;

    for constraint in constraints {
        let Some(comprehension) = as_exists_comprehension(constraint) else {
            new_constraints.push(constraint.clone());
            continue;
        };

        let Some(new_constraints_for_exists) =
            rewrite_exists_comprehension_to_constraints(&comprehension, &mut new_symbols)
        else {
            new_constraints.push(constraint.clone());
            continue;
        };

        new_constraints.extend(new_constraints_for_exists);
        changed = true;
    }

    if changed {
        Ok(RuleEffect::with_symbols(
            Expr::Root(metadata.clone(), new_constraints),
            new_symbols,
        ))
    } else {
        Err(RuleNotApplicable)
    }
}

/// Expand comprehensions inside AC operators using `--comprehension-expander native`.
///
/// Guarded comprehensions with symbolic guards are expanded here (not by
/// [`expand_comprehension_native`]) so matrix representation can run first.
/// Skip semantics come from [`Comprehension::skip_operator`].
#[register_rule("Base", 1999, [And, Or, Sum, Product])]
fn expand_ac_comprehension_native(expr: &Expr, symbols: &SymbolTable) -> ApplicationResult {
    let ac_operator_kind = expr.to_ac_operator_kind().ok_or(RuleNotApplicable)?;
    let children = expr.children();
    debug_assert_eq!(
        children.len(),
        1,
        "AC expressions should have exactly one child."
    );

    let comprehension = children
        .front()
        .and_then(as_single_comprehension)
        .ok_or(RuleNotApplicable)?;

    if selected_comprehension_expander(&comprehension) != QuantifiedExpander::Native {
        return Err(RuleNotApplicable);
    }

    if comprehension.skip_operator.is_none() {
        return Err(RuleNotApplicable);
    }

    if !comprehension_has_symbolic_guards(&comprehension) {
        return Err(RuleNotApplicable);
    }

    for qual in &comprehension.qualifiers {
        if let ComprehensionQualifier::ExpressionGenerator { .. } = qual {
            return Err(RuleNotApplicable);
        }
    }

    let mut symbols = symbols.clone();
    let results = expand_native(comprehension, &mut symbols).or(Err(RuleNotApplicable))?;
    let results = simplify_expanded_ac_results(results, ac_operator_kind);

    Ok(RuleEffect::with_symbols(
        ac_operator_kind.as_expression(into_matrix_expr!(results)),
        symbols,
    ))
}

/// Preserve the collection kind after substituting the quantified variables.
fn expanded_collection(
    comp: &Comprehension,
    results: Vec<Expr>,
) -> Result<Expr, conjure_cp::solver::SolverError> {
    if !comp.is_function {
        return Ok(into_matrix_expr!(results));
    }
    let mappings = results
        .iter()
        .map(|pair| {
            let [key, image] = pair.tuple_entries()?.try_into().ok()?;
            Some((key, image))
        })
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| {
            conjure_cp::solver::SolverError::ModelInvalid(
                "Expected a key and an image in a function comprehension".to_owned(),
            )
        })?;
    Ok(conjure_cp::ast::AbstractLiteral::Function(mappings).into())
}

/// Expand comprehensions using `--comprehension-expander native`.
///
/// Does not unroll expression generators (`i <- expr`): quantification over decision variables
/// is handled by representation-specific vertical rules, not by enumerating values here.
/// Constant quantifier collections are constant-folded via [`eval_constant`] instead.
#[register_rule("Base", 2000, [Comprehension])]
fn expand_comprehension_native(expr: &Expr, symbols: &SymbolTable) -> ApplicationResult {
    let Expr::Comprehension(_, comprehension) = expr else {
        return Err(RuleNotApplicable);
    };

    let comprehension = comprehension.as_ref();

    if selected_comprehension_expander(comprehension) != QuantifiedExpander::Native {
        return Err(RuleNotApplicable);
    }

    for qual in &comprehension.qualifiers {
        if let ComprehensionQualifier::ExpressionGenerator { .. } = qual {
            return Err(RuleNotApplicable);
        }
    }

    let mut symbols = symbols.clone();
    let comprehension_domain = comprehension.domain_of();
    let skip_operator = comprehension.skip_operator;
    let results = expand_native(comprehension.clone(), &mut symbols).or(Err(RuleNotApplicable))?;
    let results = match skip_operator {
        Some(op) => simplify_expanded_ac_results(results, op),
        None => results,
    };
    let expanded = expanded_collection(comprehension, results).map_err(|_| RuleNotApplicable)?;
    let expanded = match comprehension_domain {
        Some(domain) if expanded.list_len() == Some(0) => {
            Expr::DomainAnnotation(Metadata::new(), Moo::new(expanded), domain)
        }
        _ => expanded,
    };
    let expanded = guard_extremum_presence(comprehension, expanded);
    Ok(RuleEffect::with_symbols(expanded, symbols))
}

/// Expand comprehensions using `--comprehension-expander via-solver`.
///
/// Algorithm sketch:
/// 1. Match one comprehension node.
/// 2. Build a temporary generator submodel from its qualifiers/guards.
/// 3. Materialise quantified declarations as temporary `find` declarations.
/// 4. Wrap that submodel as a standalone temporary model, with search order restricted to the
///    quantified names.
/// 5. Rewrite the temporary model using the configured rewriter and Minion-oriented rules.
/// 6. Solve the rewritten temporary model with Minion and keep only quantified assignments from
///    each solution.
/// 7. Instantiate the original return expression under each quantified assignment.
/// 8. Replace the comprehension by a matrix literal containing all instantiated return values.
#[register_rule("Base", 2000, [Comprehension])]
fn expand_comprehension_via_solver(expr: &Expr, symbols: &SymbolTable) -> ApplicationResult {
    let Expr::Comprehension(_, comprehension) = expr else {
        return Err(RuleNotApplicable);
    };

    let comprehension = comprehension.as_ref();

    if !matches!(
        selected_comprehension_expander(comprehension),
        QuantifiedExpander::ViaSolver | QuantifiedExpander::ViaSolverAc
    ) {
        return Err(RuleNotApplicable);
    }

    for qual in &comprehension.qualifiers {
        if let ComprehensionQualifier::ExpressionGenerator { .. } = qual {
            return Err(RuleNotApplicable);
        }
    }

    // A guard over non-quantified decision variables can only be re-attached to the expanded
    // elements through an enclosing AC operator's skip semantics. Without one there is nothing to
    // attach it to, so leave the comprehension alone (the native expander bails here too).
    if comprehension.skip_operator.is_none()
        && comprehension_has_non_quantified_guards(comprehension)
    {
        return Err(RuleNotApplicable);
    }

    // A generator model the solver cannot load means this expander cannot do this comprehension
    // -- a guard over a type Minion has no encoding for, say -- not that something has gone
    // wrong. Expand it natively instead: leaving it alone would strand the comprehension, since
    // the native rule only fires for comprehensions `auto` chose it for.
    let results = match expand_via_solver(comprehension.clone()) {
        Ok(results) => results,
        Err(e) => {
            debug!(why=%e, "via-solver comprehension expansion failed, falling back to native expansion");
            let mut symbols = symbols.clone();
            let results =
                expand_native(comprehension.clone(), &mut symbols).or(Err(RuleNotApplicable))?;
            return Ok(RuleEffect::with_symbols(
                guard_extremum_presence(
                    comprehension,
                    expanded_collection(comprehension, results).map_err(|_| RuleNotApplicable)?,
                ),
                symbols,
            ));
        }
    };
    Ok(RuleEffect::with_symbols(
        guard_extremum_presence(
            comprehension,
            expanded_collection(comprehension, results).map_err(|_| RuleNotApplicable)?,
        ),
        symbols.clone(),
    ))
}

/// Expand comprehensions inside AC operators using `--comprehension-expander via-solver-ac`.
///
/// Algorithm sketch:
/// 1. Match an AC operator whose single child is a comprehension.
/// 2. Build a temporary generator submodel from the comprehension qualifiers/guards.
/// 3. Add a derived constraint from the return expression to this generator model:
///    localise non-local references, and replace non-quantified fragments with dummy variables so
///    the constraint depends only on locally solvable symbols.
/// 4. Materialise quantified declarations as temporary `find` declarations in the temporary model.
/// 5. Rewrite and solve the temporary model with Minion; keep only quantified assignments.
/// 6. Instantiate the original return expression under those assignments.
/// 7. Rebuild the same AC operator around the instantiated matrix literal.
#[register_rule("Base", 2002, [And, Or, Sum, Product])]
fn expand_comprehension_via_solver_ac(expr: &Expr, symbols: &SymbolTable) -> ApplicationResult {
    // Is this an ac expression?
    let ac_operator_kind = expr.to_ac_operator_kind().ok_or(RuleNotApplicable)?;

    let children = expr.children();
    debug_assert_eq!(
        children.len(),
        1,
        "AC expressions should have exactly one child."
    );

    let comprehension = children
        .front()
        .and_then(as_single_comprehension)
        .ok_or(RuleNotApplicable)?;

    if selected_comprehension_expander(&comprehension) != QuantifiedExpander::ViaSolverAc {
        return Err(RuleNotApplicable);
    }

    for qual in &comprehension.qualifiers {
        if let ComprehensionQualifier::ExpressionGenerator { .. } = qual {
            return Err(RuleNotApplicable);
        }
    }

    let results = match expand_via_solver_ac(comprehension.clone(), ac_operator_kind) {
        Ok(results) => results,
        // As in `expand_comprehension_via_solver`: fall back to native expansion rather than
        // stranding a comprehension this expander cannot build a solvable generator model for.
        Err(e) => {
            debug!(why=%e, "via-solver-ac comprehension expansion failed, falling back to native expansion");
            let mut symbols = symbols.clone();
            let results = expand_native(comprehension, &mut symbols).or(Err(RuleNotApplicable))?;
            let results = simplify_expanded_ac_results(results, ac_operator_kind);
            let new_expr = ac_operator_kind.as_expression(into_matrix_expr!(results));
            return Ok(RuleEffect::with_symbols(new_expr, symbols));
        }
    };

    let new_expr = ac_operator_kind.as_expression(into_matrix_expr!(results));
    Ok(RuleEffect::with_symbols(new_expr, symbols.clone()))
}

fn as_single_comprehension(expr: &Expr) -> Option<Comprehension> {
    if let Expr::Comprehension(_, comprehension) = expr {
        return Some(comprehension.as_ref().clone());
    }

    // Borrow the elements: this runs on every `Or` the rewriter visits, and copying the list
    // first made the test cost the whole matrix on a wide disjunction.
    let [Expr::Comprehension(_, comprehension)] = expr.unwrap_list_ref()? else {
        return None;
    };

    Some(comprehension.as_ref().clone())
}

fn as_exists_comprehension(expr: &Expr) -> Option<Comprehension> {
    let Expr::Or(_, or_child) = expr else {
        return None;
    };

    as_single_comprehension(or_child.as_ref())
}

/// True iff some guard references decision variables the comprehension does not quantify over.
///
/// Such a guard cannot be evaluated during expansion, however the quantified variables are bound.
fn comprehension_has_non_quantified_guards(comprehension: &Comprehension) -> bool {
    comprehension.qualifiers.iter().any(|qualifier| {
        let ComprehensionQualifier::Condition(condition) = qualifier else {
            return false;
        };
        !comprehension.is_quantified_guard(condition)
    })
}

fn comprehension_has_symbolic_guards(comprehension: &Comprehension) -> bool {
    comprehension.qualifiers.iter().any(|qualifier| {
        let ComprehensionQualifier::Condition(condition) = qualifier else {
            return false;
        };
        eval_constant(&simplify_expression(condition.clone())).is_none()
    })
}

fn rewrite_exists_comprehension_to_constraints(
    comprehension: &Comprehension,
    symbols: &mut SymbolTable,
) -> Option<Vec<Expr>> {
    // Expression generators carry source membership, not just a value domain.
    if comprehension.qualifiers.iter().any(|qualifier| {
        matches!(
            qualifier,
            ComprehensionQualifier::ExpressionGenerator { .. }
        )
    }) {
        return None;
    }

    let quantified_declarations = quantified_declarations(comprehension)?;

    let mut replacements_by_id: HashMap<ObjId, DeclarationPtr> = HashMap::new();
    let mut replacements_by_name: HashMap<Name, DeclarationPtr> = HashMap::new();

    for decl in quantified_declarations {
        let domain = decl.domain()?;
        let rewritten_domain =
            replace_declaration_ptrs_in_domain(domain, &replacements_by_id, &replacements_by_name);
        let fresh_decl = symbols.gen_find_auxiliary(&rewritten_domain);
        replacements_by_id.insert(decl.id(), fresh_decl.clone());
        replacements_by_name.insert(decl.name().clone(), fresh_decl);
    }

    let mut conjuncts = Vec::new();
    for qualifier in &comprehension.qualifiers {
        if let ComprehensionQualifier::Condition(condition) = qualifier {
            conjuncts.push(replace_declaration_ptrs_in_expr(
                condition.clone(),
                &replacements_by_id,
                &replacements_by_name,
            ));
        }
    }
    conjuncts.push(replace_declaration_ptrs_in_expr(
        comprehension.return_expression.clone(),
        &replacements_by_id,
        &replacements_by_name,
    ));

    Some(conjuncts)
}

fn quantified_declarations(comprehension: &Comprehension) -> Option<Vec<DeclarationPtr>> {
    let quantified_names = comprehension.quantified_vars();
    let symbols = comprehension.symbols();
    quantified_names
        .into_iter()
        .map(|name| symbols.lookup_local(&name))
        .collect()
}

/// Rebind references in an expression, including the bodies and guards of nested comprehensions.
pub(crate) fn replace_declaration_ptrs_in_expr(
    expr: Expr,
    replacements_by_id: &HashMap<ObjId, DeclarationPtr>,
    replacements_by_name: &HashMap<Name, DeclarationPtr>,
) -> Expr {
    let rewritten = expr
        .transform_bi(&|decl: DeclarationPtr| {
            if let Some(replacement) = replacements_by_id.get(&decl.id()) {
                return replacement.clone();
            }

            let name = decl.name().clone();
            replacements_by_name.get(&name).cloned().unwrap_or(decl)
        })
        .transform_bi(&|reference: Reference| {
            replace_reference(reference, replacements_by_id, replacements_by_name)
        });

    rewritten.transform_bi(&|mut comprehension: Comprehension| {
        let shadowed_names = comprehension.quantified_vars();
        let visible_replacements_by_name = replacements_by_name
            .iter()
            .filter(|(name, _)| !shadowed_names.contains(name))
            .map(|(name, declaration)| (name.clone(), declaration.clone()))
            .collect();

        comprehension.return_expression = replace_declaration_ptrs_in_expr(
            comprehension.return_expression,
            replacements_by_id,
            &visible_replacements_by_name,
        );
        for qualifier in &mut comprehension.qualifiers {
            if let ComprehensionQualifier::Condition(condition) = qualifier {
                *condition = replace_declaration_ptrs_in_expr(
                    condition.clone(),
                    replacements_by_id,
                    &visible_replacements_by_name,
                );
            }
        }

        comprehension
    })
}

pub(crate) fn replace_declaration_ptrs_in_domain(
    domain: DomainPtr,
    replacements_by_id: &HashMap<ObjId, DeclarationPtr>,
    replacements_by_name: &HashMap<Name, DeclarationPtr>,
) -> DomainPtr {
    let mut rewritten = domain
        .transform_bi(&|expr: Expr| {
            replace_declaration_ptrs_in_expr(expr, replacements_by_id, replacements_by_name)
        })
        .transform_bi(&|reference: Reference| {
            replace_reference(reference, replacements_by_id, replacements_by_name)
        });

    // `Range<T>` does not participate in the generic biplate traversal, so recurse through
    // unresolved domain structure once to rewrite symbolic integer bounds.
    rewrite_int_ranges_in_domain_ptr(&mut rewritten, replacements_by_id, replacements_by_name);

    rewritten
}

fn replace_reference(
    reference: Reference,
    replacements_by_id: &HashMap<ObjId, DeclarationPtr>,
    replacements_by_name: &HashMap<Name, DeclarationPtr>,
) -> Reference {
    let replacement = replacements_by_id
        .get(&reference.ptr().id())
        .cloned()
        .or_else(|| {
            let name = reference.name().clone();
            replacements_by_name.get(&name).cloned()
        });

    replacement.map(Reference::new).unwrap_or(reference)
}

fn rewrite_int_ranges_in_domain_ptr(
    domain: &mut DomainPtr,
    replacements_by_id: &HashMap<ObjId, DeclarationPtr>,
    replacements_by_name: &HashMap<Name, DeclarationPtr>,
) {
    let mut rewritten = domain.as_ref().clone();
    rewrite_int_ranges_in_domain(&mut rewritten, replacements_by_id, replacements_by_name);
    *domain = Moo::new(rewritten);
}

fn rewrite_int_ranges_in_domain(
    domain: &mut Domain,
    replacements_by_id: &HashMap<ObjId, DeclarationPtr>,
    replacements_by_name: &HashMap<Name, DeclarationPtr>,
) {
    let Domain::Unresolved(unresolved) = domain else {
        return;
    };

    rewrite_int_ranges_in_unresolved_domain(
        Moo::make_mut(unresolved),
        replacements_by_id,
        replacements_by_name,
    );
}

fn rewrite_int_ranges_in_unresolved_domain(
    unresolved: &mut UnresolvedDomain,
    replacements_by_id: &HashMap<ObjId, DeclarationPtr>,
    replacements_by_name: &HashMap<Name, DeclarationPtr>,
) {
    match unresolved {
        UnresolvedDomain::Int(ranges, _) => {
            for range in ranges {
                rewrite_int_range(range, replacements_by_id, replacements_by_name);
            }
        }
        // The collection is an ordinary expression, so quantified references inside it are
        // rewritten by the same walk that handles the rest of the comprehension body.
        UnresolvedDomain::IntFromValues(_) => {}
        UnresolvedDomain::Tuple(inner_domains, _) => {
            for inner_domain in inner_domains {
                rewrite_int_ranges_in_domain_ptr(
                    inner_domain,
                    replacements_by_id,
                    replacements_by_name,
                );
            }
        }
        UnresolvedDomain::Record(entries, _) => {
            for entry in entries {
                rewrite_int_ranges_in_domain_ptr(
                    &mut entry.value,
                    replacements_by_id,
                    replacements_by_name,
                );
            }
        }
        UnresolvedDomain::Variant(entries, _) => {
            for entry in entries {
                rewrite_int_ranges_in_domain_ptr(
                    &mut entry.value,
                    replacements_by_id,
                    replacements_by_name,
                );
            }
        }
        UnresolvedDomain::Matrix(inner, index_domains, _) => {
            rewrite_int_ranges_in_domain_ptr(inner, replacements_by_id, replacements_by_name);
            for index_domain in index_domains {
                rewrite_int_ranges_in_domain_ptr(
                    index_domain,
                    replacements_by_id,
                    replacements_by_name,
                );
            }
        }
        UnresolvedDomain::Sequence(attr, inner) => {
            rewrite_int_range(&mut attr.size, replacements_by_id, replacements_by_name);
            rewrite_int_ranges_in_domain_ptr(inner, replacements_by_id, replacements_by_name);
        }
        UnresolvedDomain::Set(attr, inner) => {
            rewrite_int_range(&mut attr.size, replacements_by_id, replacements_by_name);
            rewrite_int_ranges_in_domain_ptr(inner, replacements_by_id, replacements_by_name);
        }
        UnresolvedDomain::MSet(attr, inner) => {
            rewrite_int_range(&mut attr.size, replacements_by_id, replacements_by_name);
            rewrite_int_range(
                &mut attr.occurrence,
                replacements_by_id,
                replacements_by_name,
            );
            rewrite_int_ranges_in_domain_ptr(inner, replacements_by_id, replacements_by_name);
        }
        UnresolvedDomain::Function(attr, domain, codomain) => {
            rewrite_int_range(&mut attr.size, replacements_by_id, replacements_by_name);
            rewrite_int_ranges_in_domain_ptr(domain, replacements_by_id, replacements_by_name);
            rewrite_int_ranges_in_domain_ptr(codomain, replacements_by_id, replacements_by_name);
        }
        UnresolvedDomain::Relation(attr, domains) => {
            rewrite_int_range(&mut attr.size, replacements_by_id, replacements_by_name);
            for domain in domains {
                rewrite_int_ranges_in_domain_ptr(domain, replacements_by_id, replacements_by_name);
            }
        }
        UnresolvedDomain::Partition(attr, inner) => {
            rewrite_int_range(
                &mut attr.num_parts,
                replacements_by_id,
                replacements_by_name,
            );
            rewrite_int_range(&mut attr.part_len, replacements_by_id, replacements_by_name);
            rewrite_int_ranges_in_domain_ptr(inner, replacements_by_id, replacements_by_name);
        }
        UnresolvedDomain::Permutation(attr, inner) => {
            rewrite_int_range(
                &mut attr.num_moved,
                replacements_by_id,
                replacements_by_name,
            );
            rewrite_int_ranges_in_domain_ptr(inner, replacements_by_id, replacements_by_name);
        }
        UnresolvedDomain::EnumeratedType(_, _) | UnresolvedDomain::UnnamedType(_) => {}
        UnresolvedDomain::Reference(_) => {}
    }
}

fn rewrite_int_range(
    range: &mut Range<IntVal>,
    replacements_by_id: &HashMap<ObjId, DeclarationPtr>,
    replacements_by_name: &HashMap<Name, DeclarationPtr>,
) {
    match range {
        Range::Single(value) | Range::UnboundedL(value) | Range::UnboundedR(value) => {
            rewrite_int_value(value, replacements_by_id, replacements_by_name);
        }
        Range::Bounded(lower, upper) => {
            rewrite_int_value(lower, replacements_by_id, replacements_by_name);
            rewrite_int_value(upper, replacements_by_id, replacements_by_name);
        }
        Range::Unbounded => {}
    }
}

fn rewrite_int_value(
    int_val: &mut IntVal,
    replacements_by_id: &HashMap<ObjId, DeclarationPtr>,
    replacements_by_name: &HashMap<Name, DeclarationPtr>,
) {
    match int_val {
        IntVal::Reference(reference) => {
            *reference =
                replace_reference(reference.clone(), replacements_by_id, replacements_by_name);
        }
        IntVal::Expr(expr) => {
            let rewritten = replace_declaration_ptrs_in_expr(
                (**expr).clone(),
                replacements_by_id,
                replacements_by_name,
            );
            *expr = Moo::new(rewritten);
        }
        IntVal::Const(_) => {}
    }
}

#[cfg(test)]
mod tests {
    use conjure_cp::ast::{
        Atom, Domain, Literal, SymbolTablePtr, comprehension::ComprehensionBuilder,
    };

    use super::*;

    fn literal(literal: Literal) -> Expr {
        Expr::Atomic(Metadata::new(), Atom::Literal(literal))
    }

    fn reference(declaration: DeclarationPtr) -> Expr {
        Expr::Atomic(Metadata::new(), Atom::new_ref(declaration))
    }

    fn eq(lhs: Expr, rhs: Expr) -> Expr {
        Expr::Eq(Metadata::new(), Moo::new(lhs), Moo::new(rhs))
    }

    fn comprehension_with_int_generator(
        upper: i32,
        parent: SymbolTablePtr,
    ) -> (Comprehension, DeclarationPtr) {
        let declaration = DeclarationPtr::new_quantified(
            Name::user("i"),
            Domain::int(vec![Range::Bounded(1, upper)]),
        );
        let comprehension = ComprehensionBuilder::new(parent)
            .generator(declaration)
            .with_return_value(literal(Literal::Bool(true)));
        let ComprehensionQualifier::Generator { ptr } = &comprehension.qualifiers[0] else {
            panic!("expected generator qualifier");
        };

        (comprehension.clone(), ptr.clone())
    }

    #[test]
    fn auto_keeps_small_guarded_comprehensions_native() {
        let (mut comprehension, quantified) = comprehension_with_int_generator(
            AUTO_SOLVER_THRESHOLD as i32 - 1,
            SymbolTablePtr::new(),
        );
        comprehension
            .qualifiers
            .push(ComprehensionQualifier::Condition(eq(
                reference(quantified),
                literal(Literal::Int(1)),
            )));

        assert_eq!(
            auto_comprehension_expander(&comprehension),
            QuantifiedExpander::Native
        );
    }

    #[test]
    fn auto_uses_solver_for_large_quantified_guards() {
        let parent = SymbolTablePtr::new();
        let outer = DeclarationPtr::new_find(Name::user("outer"), Domain::bool());
        parent.write().insert(outer.clone());
        let (mut comprehension, quantified) =
            comprehension_with_int_generator(AUTO_SOLVER_THRESHOLD as i32, parent);
        comprehension
            .qualifiers
            .push(ComprehensionQualifier::Condition(eq(
                reference(quantified),
                literal(Literal::Int(1)),
            )));
        comprehension.return_expression = reference(outer);
        comprehension.skip_operator = Some(ACOperatorKind::And);

        assert_eq!(
            auto_comprehension_expander(&comprehension),
            QuantifiedExpander::ViaSolverAc
        );
    }

    #[test]
    fn auto_keeps_single_ac_comparison_with_outer_decision_native() {
        let parent = SymbolTablePtr::new();
        let outer = DeclarationPtr::new_find(Name::user("outer"), Domain::bool());
        parent.write().insert(outer.clone());
        let (mut comprehension, quantified) =
            comprehension_with_int_generator(AUTO_SOLVER_THRESHOLD as i32, parent);
        let quantified_filter = eq(reference(quantified), literal(Literal::Int(1)));
        comprehension.return_expression = Expr::Imply(
            Metadata::new(),
            Moo::new(quantified_filter),
            Moo::new(reference(outer)),
        );
        comprehension.skip_operator = Some(ACOperatorKind::And);

        assert_eq!(
            auto_comprehension_expander(&comprehension),
            QuantifiedExpander::Native
        );
    }

    #[test]
    fn auto_uses_solver_for_quantified_conjunction_in_ac_return() {
        let parent = SymbolTablePtr::new();
        let outer = DeclarationPtr::new_find(Name::user("outer"), Domain::bool());
        parent.write().insert(outer.clone());
        let (mut comprehension, quantified) =
            comprehension_with_int_generator(AUTO_SOLVER_THRESHOLD as i32, parent);
        let filters = vec![
            eq(reference(quantified.clone()), literal(Literal::Int(1))),
            eq(reference(quantified), literal(Literal::Int(2))),
        ];
        let quantified_filter = Expr::And(Metadata::new(), Moo::new(into_matrix_expr!(filters)));
        comprehension.return_expression = Expr::Imply(
            Metadata::new(),
            Moo::new(quantified_filter),
            Moo::new(reference(outer)),
        );
        comprehension.skip_operator = Some(ACOperatorKind::And);

        assert_eq!(
            auto_comprehension_expander(&comprehension),
            QuantifiedExpander::ViaSolverAc
        );
    }

    #[test]
    fn auto_ignores_quantified_conjunctions_in_implication_consequents() {
        let parent = SymbolTablePtr::new();
        let outer = DeclarationPtr::new_find(Name::user("outer"), Domain::bool());
        parent.write().insert(outer.clone());
        let (mut comprehension, quantified) =
            comprehension_with_int_generator(AUTO_SOLVER_THRESHOLD as i32, parent);
        let single_filter = eq(reference(quantified.clone()), literal(Literal::Int(1)));
        let quantified_conjunction = Expr::And(
            Metadata::new(),
            Moo::new(into_matrix_expr!(vec![
                eq(reference(quantified.clone()), literal(Literal::Int(1)),),
                eq(reference(quantified), literal(Literal::Int(2))),
            ])),
        );
        let consequent = Expr::And(
            Metadata::new(),
            Moo::new(into_matrix_expr!(vec![
                quantified_conjunction,
                reference(outer),
            ])),
        );
        comprehension.return_expression = Expr::Imply(
            Metadata::new(),
            Moo::new(single_filter),
            Moo::new(consequent),
        );
        comprehension.skip_operator = Some(ACOperatorKind::And);

        assert_eq!(
            auto_comprehension_expander(&comprehension),
            QuantifiedExpander::Native
        );
    }

    #[test]
    fn auto_uses_solver_for_dependent_generators_with_nested_returns() {
        let parent = SymbolTablePtr::new();
        let (mut comprehension, outer) =
            comprehension_with_int_generator(AUTO_SOLVER_THRESHOLD as i32, parent);
        let dependent_domain = Domain::int(vec![Range::Bounded(
            IntVal::Const(1),
            IntVal::Reference(Reference::new(outer)),
        )]);
        let inner_generator = DeclarationPtr::new_quantified(Name::user("j"), dependent_domain);
        comprehension
            .qualifiers
            .push(ComprehensionQualifier::Generator {
                ptr: inner_generator,
            });
        let nested = ComprehensionBuilder::new(SymbolTablePtr::new())
            .with_return_value(literal(Literal::Bool(true)));
        comprehension.return_expression = Expr::Comprehension(Metadata::new(), Moo::new(nested));
        comprehension.skip_operator = Some(ACOperatorKind::And);

        assert_eq!(
            auto_comprehension_expander(&comprehension),
            QuantifiedExpander::ViaSolverAc
        );
    }

    #[test]
    fn auto_keeps_large_unprunable_comprehensions_native() {
        let parent = SymbolTablePtr::new();
        let outer = DeclarationPtr::new_find(Name::user("outer"), Domain::bool());
        parent.write().insert(outer.clone());
        let (mut comprehension, _) =
            comprehension_with_int_generator(AUTO_SOLVER_THRESHOLD as i32, parent);
        comprehension.return_expression = reference(outer);
        comprehension.skip_operator = Some(ACOperatorKind::And);

        assert_eq!(
            auto_comprehension_expander(&comprehension),
            QuantifiedExpander::Native
        );
    }

    #[test]
    fn replaces_references_in_expressions() {
        let quantified = DeclarationPtr::new_quantified(Name::user("matrix_bools"), Domain::bool());
        let replacement = DeclarationPtr::new_find(Name::Machine(0), Domain::bool());
        let safe_index = Expr::SafeIndex(
            Metadata::new(),
            Moo::new(Expr::Atomic(
                Metadata::new(),
                Atom::new_ref(quantified.clone()),
            )),
            vec![Expr::Atomic(
                Metadata::new(),
                Atom::Literal(Literal::Int(1)),
            )],
        );
        let inner_comprehension =
            ComprehensionBuilder::new(SymbolTablePtr::new()).with_return_value(safe_index);
        let expr = Expr::Comprehension(Metadata::new(), Moo::new(inner_comprehension));

        let replacements_by_id = HashMap::from_iter([(quantified.id(), replacement.clone())]);
        let replacements_by_name =
            HashMap::from_iter([(quantified.name().clone(), replacement.clone())]);
        let rewritten =
            replace_declaration_ptrs_in_expr(expr, &replacements_by_id, &replacements_by_name);

        let Expr::Comprehension(_, comprehension) = rewritten else {
            panic!("expected a comprehension expression");
        };
        let Expr::SafeIndex(_, subject, _) = &comprehension.return_expression else {
            panic!("expected a safe index return expression");
        };
        let Expr::Atomic(_, Atom::Reference(reference)) = subject.as_ref() else {
            panic!("expected a reference subject");
        };
        assert_eq!(reference.id(), replacement.id());
    }
}
