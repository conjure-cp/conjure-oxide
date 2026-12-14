use std::{
    collections::hash_map::Entry,
    sync::{Arc, RwLock},
};

use crate::types::matrix::try_lower_const_unsafe_index_matrix_components;
use conjure_cp::{
    ast::{
        Atom, DecisionVariable, DeclarationKind, DeclarationPtr, Expression, GroundDomain, Literal,
        Metadata, Model, Moo, Name, Range, Reference, SymbolTable, SymbolTablePtr,
        ac_operators::ACOperatorKind,
        comprehension::{Comprehension, ComprehensionQualifier},
        eval_constant, run_partial_evaluator,
        serde::{HasId as _, ObjId},
    },
    bug,
    collections::{HashMap, HashMapExt},
    context::Context,
    representation::{ReprStore, util::try_up},
    rule_engine::{
        RuleSet,
        rewrite_model_with_configured_rewriter as rewrite_model_with_configured_rewriter_core,
    },
    settings::{Rewriter, SolverFamily, with_compact_heuristic, with_solver_family},
    solver::SolverError,
};
use uniplate::{Biplate, Uniplate as _};

use super::expand_via_solver;

/// Whether any domain generator of `comprehension` ranges over nothing.
pub(super) fn comprehension_has_empty_generator(comprehension: &Comprehension) -> bool {
    comprehension.qualifiers.iter().any(|qualifier| {
        let ComprehensionQualifier::Generator { ptr } = qualifier else {
            return false;
        };
        ptr.domain().is_some_and(|domain| {
            domain
                .resolve()
                .ok()
                .and_then(|resolved| resolved.values().ok())
                .is_some_and(|mut values| values.next().is_none())
        })
    })
}

/// Configures a temporary model for solver-based comprehension expansion.
pub(super) fn with_temporary_model(model: Model, search_order: Option<Vec<Name>>) -> Model {
    let mut model = model;
    model.context = Arc::new(RwLock::new(Context::default()));
    model.search_order = search_order;
    model
}

/// Keep solver auxiliaries out of the caller's scope. If local values are present,
/// copy their declarations too. Otherwise rewriting a bound or guard in the
/// temporary model can change the value used to construct subsequent elements.
pub(super) fn generator_model(comprehension: &Comprehension) -> Model {
    if comprehension.has_local_lettings() {
        let expr = Expression::Comprehension(Metadata::new(), Moo::new(comprehension.clone()));
        let Expression::Comprehension(_, detached) = detach_comprehension_scopes(expr) else {
            unreachable!()
        };
        return detached.to_generator_model();
    }
    let mut model = comprehension.to_generator_model();
    let detached = model.symbols_ptr_unchecked_mut().detach();
    *model.symbols_ptr_unchecked_mut() = detached;
    model
}

/// Rewrites a temporary model using the currently configured rewriter and Minion-oriented rule
/// sets.
///
/// Representations for a throwaway model are chosen compactly rather than by the configured
/// heuristic, and for Minion rather than the outer model's solver. The rewritten model is passed
/// directly to Minion, so inheriting (for example) Z3 array/LIA applicability would produce a model
/// Minion cannot consume.
pub(super) fn rewrite_model_with_configured_rewriter<'a>(
    model: Model,
    rule_sets: &Vec<&'a RuleSet<'a>>,
    configured_rewriter: Rewriter,
) -> Model {
    with_solver_family(SolverFamily::Minion, || {
        with_compact_heuristic(|| {
            rewrite_model_with_configured_rewriter_core(model, rule_sets, configured_rewriter)
                .unwrap()
        })
    })
}

/// Splits out the guards that reference non-quantified decision variables.
///
/// These guards cannot be decided while expanding: the outer decision variables they mention do
/// not belong to the generator submodel, so putting them in it both asks Minion a meaningless
/// question and leaves undeclared names (e.g. the components of a represented outer matrix) in
/// the model handed to it. They are re-applied to each expanded element instead, through the
/// enclosing AC operator's skip semantics -- the same treatment the native expander gives them.
///
/// Returns the comprehension with those guards removed, alongside the guards themselves.
pub(super) fn split_symbolic_guards(
    comprehension: &Comprehension,
) -> (Comprehension, Vec<Expression>) {
    let mut symbolic_guards = vec![];
    let mut qualifiers = vec![];

    for qualifier in &comprehension.qualifiers {
        match qualifier {
            ComprehensionQualifier::Condition(condition)
                if !comprehension.is_quantified_guard(condition) =>
            {
                symbolic_guards.push(condition.clone());
            }
            qualifier => qualifiers.push(qualifier.clone()),
        }
    }

    let mut stripped = comprehension.clone();
    stripped.qualifiers = qualifiers;
    (stripped, symbolic_guards)
}

/// A guarded-out element must not decrease a minimum or increase a maximum.
pub(super) fn min_max_skip_value(
    return_expression: &Expression,
    operator: Option<ACOperatorKind>,
) -> Result<Option<Literal>, SolverError> {
    let bound = match operator {
        Some(ACOperatorKind::Min) => Range::high,
        Some(ACOperatorKind::Max) => Range::low,
        _ => return Ok(None),
    };
    let not_supported = || {
        SolverError::ModelFeatureNotSupported(format!(
            "min/max comprehension with a symbolic guard: could not determine a bounded domain \
             for the return expression {return_expression} to build a safe skip value"
        ))
    };
    let domain = return_expression
        .domain_of()
        .and_then(|domain| domain.resolve().ok())
        .ok_or_else(not_supported)?;
    let GroundDomain::Int(ranges, _) = domain.as_ref() else {
        return Err(not_supported());
    };
    let spanning = Range::spanning(ranges);
    Ok(Some(Literal::Int(
        *bound(&spanning).ok_or_else(not_supported)?,
    )))
}

/// Instantiates rewritten return expressions with quantified assignments.
///
/// `symbolic_guards` are the guards held back by [`split_symbolic_guards`]. They are instantiated
/// under the same assignment as the return expression: a guard that becomes false drops the
/// element, a guard that becomes true is discharged, and one that stays symbolic wraps the element
/// in `skip_operator`'s skip operation.
///
/// This does not mutate any parent symbol table.
pub(super) fn instantiate_return_expressions_from_values(
    values: Vec<HashMap<Name, Literal>>,
    return_expression_model: &Model,
    quantified_vars: &[Name],
    symbolic_guards: &[Expression],
    skip_operator: Option<ACOperatorKind>,
) -> Result<Vec<Expression>, SolverError> {
    let mut return_expressions = vec![];

    // As in the native expander, the safe value to substitute for a guarded-out min/max element
    // must come from the return expression's *general* domain, computed once before any quantified
    // variable is bound to a concrete value.
    let min_max_skip_value = if symbolic_guards.is_empty()
        || !matches!(
            skip_operator,
            Some(ACOperatorKind::Min | ACOperatorKind::Max)
        ) {
        None
    } else {
        let return_expression = return_expression_model.clone().into_single_expression();
        min_max_skip_value(&return_expression, skip_operator)?
    };

    for value in values {
        let return_expression_model = return_expression_model.clone();
        let child_symtab = return_expression_model.symbols().clone();
        let mut return_expression = return_expression_model.into_single_expression();

        // We only bind quantified variables.
        let value: HashMap<_, _> = value
            .into_iter()
            .filter(|(name, _)| quantified_vars.contains(name))
            .collect();

        // Bind quantified references by updating declaration targets, then simplify. The held-back
        // guards are bound alongside the return expression: they quantify over the same variables.
        let mut binding_targets = Vec::with_capacity(symbolic_guards.len() + 1);
        binding_targets.push(return_expression.clone());
        binding_targets.extend(symbolic_guards.iter().cloned());
        let _temp_value_bindings =
            temporarily_bind_quantified_vars_to_values(&child_symtab, &binding_targets, &value);

        let Some(guards) = instantiate_symbolic_guards(&child_symtab, symbolic_guards)? else {
            // A guard is false under this assignment: the element is skipped entirely.
            continue;
        };

        return_expression = instantiate_expression(return_expression, &child_symtab);
        return_expression = expand_nested_comprehensions(return_expression)?;
        let Some(mut return_expression) = strip_guarded_safe_index_conditions(return_expression)
        else {
            continue;
        };
        return_expression = simplify_expression(return_expression);

        for guard in guards {
            let Some(ac_operator) = skip_operator else {
                return Err(SolverError::ModelInvalid(format!(
                    "comprehension has symbolic guard but no AC operator context for \
                     solver-backed expansion: {guard}"
                )));
            };
            return_expression = match (ac_operator, &min_max_skip_value) {
                (ACOperatorKind::Min | ACOperatorKind::Max, Some(skip_value)) => ac_operator
                    .make_min_max_skip_operation(guard, return_expression, skip_value.clone()),
                (ACOperatorKind::Min | ACOperatorKind::Max, None) => {
                    bug!("min/max comprehension expansion is missing its precomputed skip value")
                }
                _ => ac_operator.make_skip_operation(guard, return_expression),
            };
        }

        return_expressions.push(return_expression);
    }

    Ok(return_expressions)
}

/// Expands the comprehensions nested inside an instantiated return expression.
///
/// A comprehension is a leaf of `Expression`'s traversal, so a nested one keeps a scope of its own
/// -- including generator domains that depend on the variables quantified by the comprehension
/// being expanded here, as in `sum pos : int(start..start + n) . ...` inside a `forAll start`.
/// Such a domain only resolves while the bindings for this assignment are in force, so the nested
/// comprehension has to be expanded now instead of being left to a later pass, by which time
/// `start` is a quantified variable again with no value.
///
/// Comprehensions this expander cannot handle are left alone for the rules that can.
fn expand_nested_comprehensions(expr: Expression) -> Result<Expression, SolverError> {
    let children = expr
        .children()
        .into_iter()
        .map(expand_nested_comprehensions)
        .collect::<Result<_, _>>()?;
    let expr = expr.with_children(children);

    let Expression::Comprehension(_, comprehension) = &expr else {
        return Ok(expr);
    };
    let comprehension = comprehension.as_ref().clone();

    let has_expression_generator = comprehension.qualifiers.iter().any(|qualifier| {
        matches!(
            qualifier,
            ComprehensionQualifier::ExpressionGenerator { .. }
        )
    });
    let (_, symbolic_guards) = split_symbolic_guards(&comprehension);
    if has_expression_generator
        || (comprehension.skip_operator.is_none() && !symbolic_guards.is_empty())
    {
        return Ok(expr);
    }

    let expanded =
        super::expanded_collection(&comprehension, expand_via_solver(comprehension.clone())?)?;
    let expanded = super::guard_extremum_presence(&comprehension, expanded);
    if matches!(expanded, Expression::Bubble(..)) {
        expand_nested_comprehensions(expanded)
    } else {
        Ok(expanded)
    }
}

/// Instantiates the held-back guards under the bindings currently in force.
///
/// Returns `Ok(None)` when a guard is false (the element is skipped), otherwise the guards that
/// are still symbolic and so have to be attached to the element.
fn instantiate_symbolic_guards(
    symbols: &SymbolTable,
    symbolic_guards: &[Expression],
) -> Result<Option<Vec<Expression>>, SolverError> {
    let mut remaining = vec![];

    for guard in symbolic_guards {
        let guard = simplify_expression(instantiate_expression(guard.clone(), symbols));
        match eval_constant(&guard) {
            Some(Literal::Bool(true)) => {}
            Some(Literal::Bool(false)) => return Ok(None),
            Some(other) => {
                return Err(SolverError::ModelInvalid(format!(
                    "comprehension guard must evaluate to Bool, got {other}: {guard}"
                )));
            }
            None => remaining.push(guard),
        }
    }

    Ok(Some(remaining))
}

/// Keeps only the quantified assignments of a solver solution, discarding auxiliaries and locals.
///
/// A quantified variable with an abstract domain is branched on through its representation, so the
/// solver reports its representation variables rather than the variable itself. Those are lifted
/// back into one abstract value with [`try_up`], giving a value that can be substituted into the
/// return expression.
pub(super) fn retain_quantified_solution_values(
    values: HashMap<Name, Literal>,
    quantified_vars: &[Name],
    symbols: &SymbolTable,
) -> HashMap<Name, Literal> {
    let mut quantified_values = HashMap::new();

    for name in quantified_vars {
        // `try_up` reads a directly assigned value when there is one, and otherwise goes up
        // through the declaration's representation.
        let Some(decl) = symbols.lookup(name) else {
            continue;
        };
        let Ok(value) = try_up(decl, &values) else {
            continue;
        };
        quantified_values.insert(name.clone(), value);
    }

    quantified_values
}

/// Simplifies an instantiated comprehension element before it enters the rewriter worklist.
///
/// Applies constant folding and deep partial evaluation (including boolean `x = true` lowering in
/// the `Eq` arm), and lowers constant in-bounds `MatrixComponents` [`Expression::UnsafeIndex`] nodes
/// using the same oracle as `unsafe_const_index_matrix_components`, so ground tautologies and ground
/// indexing from expansion do not each pay a per-site rewriter worklist update.
pub(super) fn simplify_expression(mut expr: Expression) -> Expression {
    // Keep applying evaluators to a fixed point, or until no changes are made.
    for _ in 0..128 {
        let next = expr.clone().transform_bi(&|subexpr: Expression| {
            if let Some(lit) = eval_constant(&subexpr) {
                return Expression::Atomic(Metadata::new(), Atom::Literal(lit));
            }
            if let Some(lowered) = try_lower_const_unsafe_index_matrix_components(&subexpr) {
                return lowered;
            }
            if let Ok(reduction) = run_partial_evaluator(&subexpr) {
                return reduction.new_expression;
            }
            subexpr
        });

        if next == expr {
            break;
        }
        expr = next;
    }

    expr
}

/// Strips internal `InDomain` guards that were introduced by bubbling a boolean `SafeIndex`
/// inside a comprehension return expression.
///
/// When a source comprehension already has a guard that filters out dummy/out-of-domain values,
/// earlier rewrites can turn that filter into a conjunction like
/// `and([SafeIndex(...), __inDomain(index, domain)])`. If we instantiate that directly, a
/// false `__inDomain` becomes a literal `false` element, which changes the comprehension from
/// "skip this element" to "include false".
///
/// We recover the original filtering behaviour only for this narrow internal pattern:
/// a top-level conjunction with exactly one non-guard term and one or more `InDomain` guards
/// that constrain indices used by that term. If any such guard is false after instantiation,
/// the element is skipped entirely.
pub(super) fn strip_guarded_safe_index_conditions(expr: Expression) -> Option<Expression> {
    let mut conjuncts = Vec::new();
    collect_top_level_and_terms(expr.clone(), &mut conjuncts);

    if conjuncts.len() == 1 && conjuncts[0] == expr {
        return Some(expr);
    }

    let (guards, mut non_guards): (Vec<_>, Vec<_>) =
        conjuncts.into_iter().partition(is_indomain_guard);

    if guards.is_empty() || non_guards.len() != 1 {
        return Some(expr);
    }

    let guarded_term = non_guards.pop().expect("length checked above");

    if !guards
        .iter()
        .all(|guard| guard_targets_safe_index_index(guard, &guarded_term))
    {
        return Some(expr);
    }

    for guard in &guards {
        let simplified_guard = simplify_expression(guard.clone());
        match eval_constant(&simplified_guard) {
            Some(Literal::Bool(true)) => {}
            Some(Literal::Bool(false)) => return None,
            _ => return Some(expr),
        }
    }

    Some(guarded_term)
}

fn collect_top_level_and_terms(expr: Expression, out: &mut Vec<Expression>) {
    if let Expression::And(_, ref children) = expr
        && let Some(children) = children.as_ref().clone().into_list()
    {
        for child in children {
            collect_top_level_and_terms(child, out);
        }
    } else {
        out.push(expr);
    }
}

fn is_indomain_guard(expr: &Expression) -> bool {
    matches!(expr, Expression::InDomain(_, _, _))
}

fn guard_targets_safe_index_index(guard: &Expression, expr: &Expression) -> bool {
    let Expression::InDomain(_, guarded_index, _) = guard else {
        return false;
    };

    expr.any_expression(|subexpr| {
        let Expression::SafeIndex(_, _, indices) = subexpr else {
            return false;
        };

        indices.iter().any(|index| index == guarded_index.as_ref())
    })
}

/// Copies nested comprehension scopes before instantiating an enclosing assignment.
///
/// DeclarationPtr traversal reconstructs declarations in place. Without fresh local
/// declarations, concretising a nested collection generator changes the template used
/// for every subsequent outer assignment. Preserve aliases within this copy, while
/// retaining references to decisions and other declarations outside these scopes.
pub(super) fn detach_comprehension_scopes(expr: Expression) -> Expression {
    if !expr.any_expression(|expression| matches!(expression, Expression::Comprehension(_, _))) {
        return expr;
    }

    let mut tables: HashMap<ObjId, SymbolTablePtr> = HashMap::new();
    let mut declarations = HashMap::new();
    let mut original_declarations = Vec::new();
    // Allocate every local copy before rebinding references between nested scopes.
    let mut pending = Biplate::<Comprehension>::children_bi(&expr);
    while let Some(comprehension) = pending.pop_front() {
        pending.extend(Biplate::<Comprehension>::children_bi(
            &comprehension.return_expression,
        ));
        for qualifier in &comprehension.qualifiers {
            if let ComprehensionQualifier::Condition(condition) = qualifier {
                pending.extend(Biplate::<Comprehension>::children_bi(condition));
            }
        }
        let Entry::Vacant(entry) = tables.entry(comprehension.symbols.id()) else {
            continue;
        };
        entry.insert(comprehension.symbols.detach());
        for (_, original) in comprehension.symbols().iter_local() {
            if let Entry::Vacant(entry) = declarations.entry(original.id()) {
                entry.insert(original.clone().detach());
                if let DeclarationKind::QuantifiedExpr(source)
                | DeclarationKind::ValueLetting(source, _) = &*original.kind()
                {
                    pending.extend(Biplate::<Comprehension>::children_bi(source));
                }
                original_declarations.push(original.clone());
            }
        }
    }
    let rebind = |declaration: DeclarationPtr| {
        declarations
            .get(&declaration.id())
            .cloned()
            .unwrap_or(declaration)
    };
    for original in original_declarations {
        let kind = match original.kind().clone() {
            DeclarationKind::Quantified(q) => {
                let domain = if q.domain().as_ground().is_some() {
                    q.domain().clone()
                } else {
                    super::replace_declaration_ptrs_in_domain(
                        q.domain().clone(),
                        &declarations,
                        &HashMap::new(),
                    )
                };
                DeclarationKind::Quantified(conjure_cp::ast::declaration::Quantified::new(
                    domain,
                    q.generator().cloned().map(rebind),
                ))
            }
            DeclarationKind::ValueLetting(value, domain) => DeclarationKind::ValueLetting(
                rebind_comprehension_references(value, &tables, &declarations),
                domain,
            ),
            DeclarationKind::QuantifiedExpr(source) => DeclarationKind::QuantifiedExpr(
                rebind_comprehension_references(source, &tables, &declarations),
            ),
            kind => kind.descend_bi(&rebind),
        };
        let mut detached = declarations[&original.id()].clone();
        let _ = detached.replace_kind(kind);
    }
    for table in tables.values() {
        let mut table = table.write();
        for (_, declaration) in table.iter_local_mut() {
            *declaration = rebind(declaration.clone());
        }
        let parent = table.parent_mut_unchecked();
        if let Some(original) = parent
            && let Some(detached) = tables.get(&original.id())
        {
            *parent = Some(detached.clone());
        }
    }
    rebind_comprehension_references(expr, &tables, &declarations)
}

/// Expression's DeclarationPtr traversal treats a comprehension as opaque. Rebind
/// its body and qualifier pointers explicitly, including conditions that open scopes.
fn rebind_comprehension_references(
    expr: Expression,
    tables: &HashMap<ObjId, SymbolTablePtr>,
    declarations: &HashMap<ObjId, DeclarationPtr>,
) -> Expression {
    let rebind = |declaration: DeclarationPtr| {
        declarations
            .get(&declaration.id())
            .cloned()
            .unwrap_or(declaration)
    };
    let expr = expr.descend_bi(&|mut comprehension: Comprehension| {
        comprehension.symbols = tables[&comprehension.symbols.id()].clone();
        comprehension.return_expression =
            rebind_comprehension_references(comprehension.return_expression, tables, declarations);
        comprehension.qualifiers = comprehension
            .qualifiers
            .into_iter()
            .map(|qualifier| match qualifier {
                ComprehensionQualifier::Generator { ptr } => {
                    ComprehensionQualifier::Generator { ptr: rebind(ptr) }
                }
                ComprehensionQualifier::ExpressionGenerator { ptr } => {
                    ComprehensionQualifier::ExpressionGenerator { ptr: rebind(ptr) }
                }
                ComprehensionQualifier::Letting { ptr } => {
                    ComprehensionQualifier::Letting { ptr: rebind(ptr) }
                }
                ComprehensionQualifier::Condition(condition) => ComprehensionQualifier::Condition(
                    rebind_comprehension_references(condition, tables, declarations),
                ),
            })
            .collect();
        comprehension
    });
    expr.descend_bi(&rebind)
}

/// Capture only the bindings used by this element while its generators are bound.
/// A symbolic local value can still depend on decisions in the enclosing model.
pub(super) fn instantiate_expression(expr: Expression, symbols: &SymbolTable) -> Expression {
    let expr = detach_comprehension_scopes(expr);
    if !symbols
        .iter_local()
        .any(|(_, decl)| matches!(&*decl.kind(), DeclarationKind::ValueLetting(..)))
    {
        return expr.transform_bi(&|atom: Atom| match atom {
            Atom::Reference(reference) => reference
                .resolve_constant()
                .map_or_else(|| Atom::Reference(reference), Atom::Literal),
            other => other,
        });
    }
    expr.transform(&|expr| {
        let Expression::Atomic(_, Atom::Reference(reference)) = &expr else {
            return expr;
        };
        if let Some(value) = reference.resolve_constant() {
            return Expression::from(value);
        }
        if let Some(local) = symbols.lookup_local(&reference.name())
            && local.id() == reference.id()
            && let Some(value) = local.as_value_letting()
        {
            return instantiate_expression(value.clone(), symbols);
        }
        expr
    })
}

/// Lift solver auxiliaries only. A temporarily bound generator is still local
/// even when a tuple pattern gave it a machine-generated name.
pub(super) fn lift_machine_references_into_parent_scope(
    expr: Expression,
    child_symtab: &SymbolTable,
    parent_symtab: &mut SymbolTable,
) -> Expression {
    let mut machine_name_translations: HashMap<ObjId, DeclarationPtr> = HashMap::new();

    for (name, decl) in child_symtab.iter_local() {
        if matches!(
            &decl.kind() as &DeclarationKind,
            DeclarationKind::Quantified(_)
                | DeclarationKind::TemporaryValueLetting(_)
                | DeclarationKind::ValueLetting(..)
        ) {
            continue;
        }

        if !matches!(name, Name::Machine(_)) {
            continue;
        }

        let id = decl.id();
        let new_decl = parent_symtab.gen_find_auxiliary(&decl.domain().unwrap());
        machine_name_translations.insert(id, new_decl);
    }

    expr.transform_bi(&|atom: Atom| {
        if let Atom::Reference(ref decl) = atom
            && let id = decl.id()
            && let Some(new_decl) = machine_name_translations.get(&id)
        {
            Atom::Reference(Reference::new(new_decl.clone()))
        } else {
            atom
        }
    })
}

/// Guard that temporarily converts quantified declarations to temporary value-lettings.
struct TempQuantifiedValueLettingGuard {
    originals: Vec<(DeclarationPtr, DeclarationKind)>,
}

impl Drop for TempQuantifiedValueLettingGuard {
    fn drop(&mut self) {
        for (mut decl, kind) in self.originals.drain(..) {
            let _ = decl.replace_kind(kind);
        }
    }
}

fn maybe_bind_temp_value_letting(
    originals: &mut Vec<(DeclarationPtr, DeclarationKind)>,
    decl: &DeclarationPtr,
    lit: &Literal,
) {
    if originals
        .iter()
        .any(|(existing, _)| existing.id() == decl.id())
    {
        return;
    }

    let mut decl = decl.clone();
    let old_kind = decl.kind().clone();
    let temp_kind = DeclarationKind::TemporaryValueLetting(Expression::Atomic(
        Metadata::new(),
        Atom::Literal(lit.clone()),
    ));
    let _ = decl.replace_kind(temp_kind);
    originals.push((decl, old_kind));
}

fn temporarily_bind_quantified_vars_to_values(
    symbols: &SymbolTable,
    exprs: &[Expression],
    values: &HashMap<Name, Literal>,
) -> TempQuantifiedValueLettingGuard {
    let mut originals = Vec::new();

    for (name, lit) in values {
        let Some(decl) = symbols.lookup_local(name) else {
            continue;
        };

        maybe_bind_temp_value_letting(&mut originals, &decl, lit);

        let kind = decl.kind();
        if let DeclarationKind::Quantified(inner) = &*kind
            && let Some(generator) = inner.generator()
        {
            maybe_bind_temp_value_letting(&mut originals, generator, lit);
        }
    }

    // Some expressions can still reference quantified declarations from an earlier scope
    // (e.g. after comprehension rewrites that rebuild generator declarations). Bind those
    // declaration pointers directly as well.
    for decl in exprs
        .iter()
        .flat_map(uniplate::Biplate::<DeclarationPtr>::universe_bi)
    {
        // A spelling match is only a fallback for earlier quantified declarations.
        // Decisions and lettings can have the same name in an enclosing scope.
        if !matches!(
            &*decl.kind(),
            DeclarationKind::Quantified(_) | DeclarationKind::QuantifiedExpr(_)
        ) {
            continue;
        }
        let name = decl.name().clone();
        let Some(lit) = values.get(&name) else {
            continue;
        };

        maybe_bind_temp_value_letting(&mut originals, &decl, lit);

        let kind = decl.kind();
        if let DeclarationKind::Quantified(inner) = &*kind
            && let Some(generator) = inner.generator()
        {
            maybe_bind_temp_value_letting(&mut originals, generator, lit);
        }
    }

    TempQuantifiedValueLettingGuard { originals }
}

/// Guard that temporarily converts quantified declarations to find declarations.
pub(super) struct TempQuantifiedFindGuard {
    originals: Vec<(DeclarationPtr, DeclarationKind, ReprStore)>,
}

impl Drop for TempQuantifiedFindGuard {
    fn drop(&mut self) {
        for (mut decl, kind, reprs) in self.originals.drain(..) {
            let _ = decl.replace_kind(kind);
            *decl.reprs_mut() = reprs;
        }
    }
}

/// Converts quantified declarations in `model` to temporary find declarations.
///
/// Declarations are shared, so the guard also restores the representations they carried. Rewriting
/// the temporary model picks a representation for each of these finds and records it on the
/// declaration; left there, the next temporary model built from the same comprehension scope would
/// start from a variable already claiming to be represented, while its representation variables
/// belong to the previous model and constrain nothing here -- so the solver is free to assign them
/// anything, and every such assignment comes back as another copy of the same expanded element.
pub(super) fn temporarily_materialise_quantified_vars_as_finds(
    model: &Model,
    quantified_vars: &[Name],
) -> TempQuantifiedFindGuard {
    let symbols = model.symbols().clone();
    let mut originals = Vec::new();

    for name in quantified_vars {
        let Some(mut decl) = symbols.lookup_local(name) else {
            continue;
        };

        let old_kind = decl.kind().clone();
        let Some(domain) = decl.domain() else {
            continue;
        };
        let old_reprs = decl.reprs().clone();

        let new_kind = DeclarationKind::Find(DecisionVariable::new(domain));
        let _ = decl.replace_kind(new_kind);
        originals.push((decl, old_kind, old_reprs));
    }

    TempQuantifiedFindGuard { originals }
}
