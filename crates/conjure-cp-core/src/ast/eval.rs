#![allow(dead_code)]
mod solution;
pub use solution::eval_solution;
pub(super) use solution::with_solution_evaluation;

use crate::ast::EssenceValueMap;
use crate::ast::categories::{Category, CategoryOf};
use crate::ast::enumerated::EnumVariant;
use crate::ast::{
    AbstractLiteral, Atom, DeclarationKind, Expression as Expr, Field, Literal as Lit, Metadata,
    Moo,
    ac_operators::ACOperatorKind,
    comprehension::{Comprehension, ComprehensionQualifier},
    matrix,
};
use crate::ast::{EssenceValue, EssenceValueSet, ReturnType};
use crate::bug_assert;
use crate::rule_engine::RewriteError;
use itertools::Itertools as _;
use std::cmp::Ordering as CmpOrdering;

use super::partial_eval::{run_partial_evaluator, run_partial_evaluator_local};

/// List a constant graph, numbering sequence positions from one.
fn constant_graph(expr: &Expr) -> Option<Vec<(Lit, Lit)>> {
    literal_graph(eval_constant(expr)?)
}

fn literal_graph(value: Lit) -> Option<Vec<(Lit, Lit)>> {
    match value {
        Lit::AbstractLiteral(AbstractLiteral::Function(entries)) => Some(entries),
        Lit::AbstractLiteral(AbstractLiteral::Sequence(values)) => values
            .into_iter()
            .enumerate()
            .map(|(i, v)| Some((Lit::Int(i32::try_from(i + 1).ok()?), v)))
            .collect(),
        _ => None,
    }
}

/// Read the mappings through aliases. The images need not be constant.
pub fn function_mappings(function: &Expr) -> Option<Vec<(Expr, Expr)>> {
    function.with_resolved(|body| match body {
        Expr::TypeAnnotation(_, inner, _) | Expr::DomainAnnotation(_, inner, _) => {
            function_mappings(inner)
        }
        Expr::AbstractLiteral(_, AbstractLiteral::Function(entries)) => Some(entries.clone()),
        Expr::Atomic(
            _,
            Atom::Literal(Lit::AbstractLiteral(AbstractLiteral::Function(entries))),
        ) => Some(
            entries
                .iter()
                .map(|(k, v)| (k.clone().into(), v.clone().into()))
                .collect(),
        ),
        _ => None,
    })?
}

/// Check distinctness before using the listed values to bound the sum of counts.
pub fn global_cardinality_values(
    pairs: &[(Expr, Expr)],
) -> Result<Option<EssenceValueSet<'static>>, RewriteError> {
    let mut seen = EssenceValueSet::new();
    let mut known = true;
    for (key, _) in pairs {
        let Some(value) = eval_constant(key) else {
            known = false;
            continue;
        };
        let value = EssenceValue::from(value);
        if seen.contains(&value) {
            return Err(RewriteError::RepeatedGlobalCardinalityValue(
                value.as_ref().to_string(),
            ));
        }
        seen.insert(value);
    }
    Ok(known.then_some(seen))
}

/// Counts must be non-negative even when a lower bound would otherwise be vacuous.
pub fn negative_occurrence_bound(entries: &[(Expr, Expr)]) -> Option<i32> {
    entries
        .iter()
        .find_map(|(_, image)| match eval_constant(image) {
            Some(Lit::Int(n)) if n < 0 => Some(n),
            _ => None,
        })
}

/// Check operands that may become constant after parameter binding or comprehension expansion.
pub(crate) fn check_constant_operands(expr: &Expr) -> Result<(), RewriteError> {
    let mut result = Ok(());
    expr.any_instantiated_expression(|node| {
        result = match node {
            Expr::Factorial(_, arg)
                if let Some(Lit::Int(n)) = eval_constant(arg)
                    && n >= 0
                    && factorial_i32(n).is_none() =>
            {
                Err(RewriteError::FactorialOverflow(n))
            }
            Expr::GlobalCardinality(_, _, f) | Expr::AtLeast(_, _, f) | Expr::AtMost(_, _, f)
                if let Some(entries) = function_mappings(f) =>
            {
                if let Some(n) = negative_occurrence_bound(&entries) {
                    Err(RewriteError::NegativeOccurrenceBound(n))
                } else if matches!(node, Expr::GlobalCardinality(..)) {
                    global_cardinality_values(&entries).map(|_| ())
                } else {
                    Ok(())
                }
            }
            _ => Ok(()),
        };
        result.is_err()
    });
    result
}

/// Compare the occurrence of each listed value with its bound, also in `where` clauses.
fn compare_occurrences(
    inputs: &Expr,
    function: &Expr,
    compare: fn(i32, i32) -> bool,
) -> Option<Lit> {
    let inputs = eval_list_items::<Lit>(inputs)?;
    let Lit::AbstractLiteral(AbstractLiteral::Function(entries)) = eval_constant(function)? else {
        return None;
    };
    let mut occurrences = EssenceValueMap::new();
    for input in &inputs {
        let count = occurrences.entry(input.into()).or_insert(0_i32);
        *count = count.checked_add(1)?;
    }
    for (value, bound) in &entries {
        let Lit::Int(bound) = bound else { return None };
        let actual = occurrences
            .get(&EssenceValue::from(value))
            .copied()
            .unwrap_or(0);
        if *bound < 0 || !compare(actual, *bound) {
            return Some(Lit::Bool(false));
        }
    }
    Some(Lit::Bool(true))
}

/// Compute a factorial if defined and representable.
pub(crate) fn factorial_i32(n: i32) -> Option<i32> {
    if n < 0 {
        return None;
    }

    (1..=n).try_fold(1_i32, i32::checked_mul)
}

/// Compare fully evaluated arguments by Essence value. An unknown argument
/// may still be undefined, even if two earlier arguments are equal.
fn all_different<'a>(values: impl Iterator<Item = Option<&'a Lit>>) -> Option<bool> {
    let mut seen = EssenceValueSet::new();
    let mut distinct = true;
    for value in values {
        distinct &= seen.insert(value?.into());
    }
    Some(distinct)
}

/// Share constant allDifferent semantics between full and partial evaluation.
pub(super) fn all_different_literals(values: &[Expr]) -> Option<bool> {
    all_different(values.iter().map(|expr| match expr {
        Expr::Atomic(_, Atom::Literal(value)) => Some(value),
        _ => None,
    }))
}

fn inverse_permutation(value: Lit) -> Option<Lit> {
    let Lit::AbstractLiteral(AbstractLiteral::Permutation(mut cycles)) = value else {
        return None;
    };
    for cycle in &mut cycles {
        cycle.reverse();
    }
    Some(AbstractLiteral::Permutation(cycles).into())
}

fn constant_partition(p: &Expr) -> Option<Vec<Vec<Lit>>> {
    let Lit::AbstractLiteral(AbstractLiteral::Partition(parts)) = eval_constant(p)? else {
        return None;
    };
    validate_disjoint_parts(&parts).ok()?;
    Some(parts)
}

/// Evaluate a constant set and return its members.
fn eval_constant_set(expr: &Expr) -> Option<Vec<Lit>> {
    let Lit::AbstractLiteral(AbstractLiteral::Set(values)) = eval_constant(expr)? else {
        return None;
    };

    Some(values)
}

/// Compare literals only when their outer Essence literal kinds agree.
///
/// Inner types are guaranteed by expression type checking; keeping this guard here also makes
/// direct evaluator calls on unlike primitive or abstract literal kinds safely unevaluable.
fn equal_constant_literals(lhs: &Lit, rhs: &Lit) -> Option<bool> {
    match (lhs, rhs) {
        (Lit::EnumVariant(lhs), Lit::EnumVariant(rhs)) if lhs.ty == rhs.ty => {
            Some(lhs.variant == rhs.variant)
        }
        (Lit::Unnamed(lhs), Lit::Unnamed(rhs)) if lhs.ty == rhs.ty => Some(lhs.value == rhs.value),
        (Lit::Int(_), Lit::Int(_)) | (Lit::Bool(_), Lit::Bool(_)) => Some(lhs.essence_eq(rhs)),
        (Lit::AbstractLiteral(lhs_abstract), Lit::AbstractLiteral(rhs_abstract))
            if std::mem::discriminant(lhs_abstract) == std::mem::discriminant(rhs_abstract) =>
        {
            Some(lhs.essence_eq(rhs))
        }
        _ => None,
    }
}

/// Check inclusion of the distinct members, including the strict size condition.
fn constant_set_is_subset(lhs: &[Lit], rhs: &[Lit], strict: bool) -> bool {
    let lhs: EssenceValueSet = lhs.iter().map(EssenceValue::from).collect();
    let rhs: EssenceValueSet = rhs.iter().map(EssenceValue::from).collect();
    (!strict || lhs.len() < rhs.len()) && lhs.is_subset(&rhs)
}

/// Simplify an expression to a constant using only constants already present at this node.
///
/// This is intended for the rewriter: child expressions should have been simplified by the
/// scheduler before their parent is considered. Use [`eval_constant`] when a caller explicitly
/// wants recursive evaluation of an arbitrary expression.
pub fn eval_constant_local(expr: &Expr) -> Option<Lit> {
    if !has_only_locally_evaluable_operands(expr) {
        return None;
    }

    eval_constant(expr)
}

/// Applies the evaluator normalisation hook to a focused expression.
///
/// Evaluators are privileged simplifications, not ordinary rewrite rules. The rewriter invokes
/// this hook before normal rule scheduling and immediately after a successful ordinary rule,
/// walking upward while evaluation keeps simplifying parents. This exploits the semantic property
/// that local constant and partial evaluation is always preferable to trying lower-priority rules,
/// while avoiding millions of failed universal `constant_evaluator` rule attempts.
///
/// Away from [`Expr::Root`], the hook is pure and local: it does not create auxiliaries, mutate
/// the symbol table, or recursively inspect arbitrary descendants. Children are expected to have
/// been normalised by the scheduler before their parent is evaluated.
///
/// At [`Expr::Root`], a selective deep pass runs over top-level constraints (skipping solver-flat
/// forms). Callers that know which root child changed should prefer
/// [`normalise_root_selective_deep_expr`] with `only_constraint` so sibling constraints are not
/// re-traversed. Local root-list reshaping (flatten top-level `and`) is intentionally deferred to
/// [`finish_root_evaluator_normalisation`]: doing it mid-loop materialises huge root lists and
/// explodes worklist rule attempts.
pub fn normalise_evaluator_local(expr: &Expr) -> Option<Expr> {
    match expr {
        Expr::Root(_, exprs) => normalise_root_constraints_selective_deep(exprs, None),
        // Focused `AbstractLiteral` literals must not repeatedly refold to themselves; parents
        // still see the `Atomic(Literal(...))` form when the hook walks upward.
        Expr::Atomic(_, Atom::Literal(Lit::AbstractLiteral(_))) => None,
        _ => fold_constant_expression_local(expr).or_else(|| {
            run_partial_evaluator_local(expr)
                .ok()
                .map(|reduction| reduction.new_expression)
        }),
    }
    .filter(|new_expr| new_expr != expr)
}

/// Applies local root-list partial evaluation (strip `true`, propagate `false`, flatten `and`s).
pub fn normalise_root_constraints_local(exprs: &[Expr]) -> Option<Expr> {
    if exprs.is_empty() {
        return Some(Expr::Root(Metadata::new(), vec![true.into()]));
    }

    let root = Expr::Root(Metadata::new(), exprs.to_vec());
    run_partial_evaluator_local(&root)
        .ok()
        .map(|reduction| reduction.new_expression)
        .filter(|new_root| new_root != &root)
}

/// Deep-normalises selected non-flat top-level constraints in `root`.
pub fn normalise_root_selective_deep_expr(
    root: &Expr,
    only_constraint: Option<usize>,
) -> Option<Expr> {
    let Expr::Root(_, exprs) = root else {
        return None;
    };

    normalise_root_constraints_selective_deep(exprs, only_constraint)
}

pub fn normalise_root_constraints_deep(root: &Expr) -> Option<Expr> {
    normalise_root_selective_deep_expr(root, None)
}

/// Finishes evaluator normalisation on the model root after rewriting completes.
///
/// Applies local root-list partial evaluation to a fixpoint (strip `true`, propagate `false`,
/// flatten top-level `and`). Deep evaluation of individual constraints already runs during
/// rewriting via [`normalise_evaluator_local`] / [`normalise_root_selective_deep_expr`]; this
/// finish pass must not be inlined into the mid-loop Root hook because flattening `and` early
/// explodes worklist size on large expansions.
pub fn finish_root_evaluator_normalisation(root: &Expr) -> Option<Expr> {
    let Expr::Root(_, exprs) = root else {
        return None;
    };

    let mut current = Expr::Root(Metadata::new(), exprs.clone());
    let mut changed = false;
    while let Expr::Root(_, current_exprs) = &current {
        let Some(next) = normalise_root_constraints_local(current_exprs) else {
            break;
        };
        current = next;
        changed = true;
    }
    changed.then_some(current)
}

/// Deep-normalises a single top-level constraint, or returns `None` if it is already normal.
///
/// Callers that know which root child changed should prefer this over rebuilding the whole root:
/// the root hook runs after every rewrite, so touching siblings there costs O(model size) per
/// rewrite.
pub fn normalise_root_constraint_deep(constraint: &Expr) -> Option<Expr> {
    if constraint_skips_deep_root_normalisation(constraint) {
        return None;
    }

    normalise_constraint_deep_to_fixpoint(constraint)
}

fn normalise_root_constraints_selective_deep(
    exprs: &[Expr],
    only_constraint: Option<usize>,
) -> Option<Expr> {
    if exprs.is_empty() {
        return Some(Expr::Root(Metadata::new(), vec![true.into()]));
    }

    // Normalise first and only rebuild the root list once something has actually changed. Building
    // the replacement eagerly clones every sibling constraint on each call, which dominates the
    // post-rewrite root hook on models with many top-level constraints.
    let mut normalised: Vec<(usize, Expr)> = Vec::new();
    for (index, constraint) in exprs.iter().enumerate() {
        if only_constraint.is_some_and(|only| only != index) {
            continue;
        }

        if let Some(replacement) = normalise_root_constraint_deep(constraint) {
            normalised.push((index, replacement));
        }
    }

    if normalised.is_empty() {
        return None;
    }

    let mut constraints = exprs.to_vec();
    for (index, replacement) in normalised {
        constraints[index] = replacement;
    }

    Some(Expr::Root(Metadata::new(), constraints))
}

/// Whether a top-level constraint has already been lowered to solver-flat form.
///
/// Deep root normalisation must not rewrite these: doing so can disturb auxiliaries introduced
/// for Minion (for example chained `FlatProductEq` constraints) or repeat expensive work.
fn constraint_skips_deep_root_normalisation(expr: &Expr) -> bool {
    match expr {
        Expr::FlatProductEq(_, _, _, _)
        | Expr::FlatSumLeq(_, _, _)
        | Expr::FlatSumGeq(_, _, _)
        | Expr::FlatMinEq(_, _, _)
        | Expr::FlatIneq(_, _, _, _)
        | Expr::FlatMinusEq(_, _, _)
        | Expr::FlatAbsEq(_, _, _)
        | Expr::FlatAllDifferent(_, _)
        | Expr::FlatTable(..)
        | Expr::FlatShortTable(..)
        | Expr::SmtDistinct(_, _)
        | Expr::FlatWeightedSumLeq(_, _, _)
        | Expr::FlatWeightedSumGeq(_, _, _)
        | Expr::FlatWatchedLiteral(_, _, _)
        | Expr::MinionDivEqUndefZero(_, _, _, _)
        | Expr::MinionModuloEqUndefZero(_, _, _, _)
        | Expr::MinionPow(_, _, _, _)
        | Expr::MinionReify(_, _, _)
        | Expr::MinionReifyImply(_, _, _)
        | Expr::MinionWInIntervalSet(_, _, _)
        | Expr::MinionWInSet(_, _, _)
        | Expr::MinionElementOne(_, _, _, _) => true,
        Expr::AuxDeclaration(_, _, inner) => matches!(
            inner.as_ref(),
            Expr::Product(_, _) | Expr::FlatProductEq(_, _, _, _)
        ),
        _ => false,
    }
}

fn fold_constant_expression_deep(expr: &Expr) -> Option<Expr> {
    let constant = eval_constant(expr)?;
    fold_constant_expression(expr, constant).filter(|folded| folded != expr)
}

fn normalise_constraint_deep_to_fixpoint(constraint: &Expr) -> Option<Expr> {
    if matches!(constraint, Expr::Atomic(_, Atom::Literal(_))) {
        return None;
    }

    let mut current = constraint.clone();
    let mut changed = false;

    while let Some(step) = fold_constant_expression_deep(&current)
        .or_else(|| partial_evaluator_deep_step(&current))
        .filter(|step| step != &current)
    {
        current = step;
        changed = true;
    }

    changed
        .then_some(current)
        .filter(|current| current != constraint)
}

fn partial_evaluator_deep_step(expr: &Expr) -> Option<Expr> {
    run_partial_evaluator(expr)
        .ok()
        .map(|reduction| reduction.new_expression)
        .filter(|new_expr| new_expr != expr)
}

/// Constant-folds `expr` locally unless doing so would inline a referenced matrix literal.
fn fold_constant_expression_local(expr: &Expr) -> Option<Expr> {
    let constant = match expr {
        // Comprehensions are atomic in arena traversal; evaluate them in one step here rather than
        // via operand checks that would repeat the same work for every parent.
        Expr::Comprehension(_, comp) => {
            // Leave existential matrix generators for exists_quantified_to_finds.
            // Folding here would enumerate every matrix before Minion can search.
            if matches!(comp.skip_operator, Some(ACOperatorKind::Or))
                && comp.qualifiers.iter().any(|q| match q {
                    ComprehensionQualifier::Generator { ptr } => {
                        ptr.domain().is_some_and(|d| d.as_matrix().is_some())
                    }
                    _ => false,
                })
            {
                return None;
            }
            eval_constant(expr)?
        }
        _ => eval_constant_local(expr)?,
    };
    fold_constant_expression(expr, constant).filter(|folded| folded != expr)
}

/// Keep the domain when a folded matrix has no entries to witness its shape.
fn fold_constant_expression(expr: &Expr, constant: Lit) -> Option<Expr> {
    if let Expr::Atomic(_, Atom::Literal(existing)) = expr
        && existing == &constant
    {
        return None;
    }

    if matches!(
        (expr, &constant),
        (
            Expr::Atomic(_, Atom::Reference(_)),
            Lit::AbstractLiteral(AbstractLiteral::Matrix(_, _))
        )
    ) {
        return None;
    }

    // Let the source comprehension supply its hidden axes before
    // replacing a slice of it by an empty literal.
    if matches!(expr, Expr::UnsafeSlice(..) | Expr::SafeSlice(..))
        && constant.has_empty_matrix_axis()
        && matrix::bound_index_domains_of_expr(expr).is_none()
    {
        return None;
    }

    Some(materialise_constant(expr, constant))
}

/// Keep the element type and any axes hidden by an empty matrix when
/// substituting a constant, including a parameter in a comprehension.
pub fn materialise_constant(expr: &Expr, constant: Lit) -> Expr {
    let empty = constant.has_empty_matrix_axis();
    if empty && let Expr::LettingApplication(_, call) = expr {
        // Only the original annotation or comprehension can tell us
        // how many axes lie beyond the first empty one.
        return materialise_constant(&call.expand_value(), constant);
    }
    let mut meta = Metadata::new();
    // A constant carries only the active alternative. A later projection
    // may need the type of an inactive field, even inside a collection.
    if matches!(&constant, Lit::AbstractLiteral(_))
        && let Some(ty) = expr.try_return_type()
        && ty
            .named_types()
            .iter()
            .any(|t| matches!(t, ReturnType::Variant(_)))
    {
        meta.etype = Some(Moo::new(ty));
    }
    let folded = Expr::Atomic(meta, Atom::Literal(constant));
    if empty {
        let domain = match expr {
            Expr::TypeAnnotation(_, _, domain) => {
                return Expr::TypeAnnotation(Metadata::new(), Moo::new(folded), domain.clone());
            }
            Expr::DomainAnnotation(_, _, domain) => Some(domain.clone()),
            Expr::Comprehension(_, comprehension) if folded.is_empty_matrix_literal() => {
                matrix::empty_comprehension_domain(comprehension)
            }
            Expr::Comprehension(_, comprehension) => comprehension.domain_of(),
            // Folding a list of empty rows removes the annotations on
            // individual rows. Keep both their labels and their cell type.
            Expr::AbstractLiteral(_, AbstractLiteral::Matrix(..)) => {
                matrix::bound_index_domains_of_expr(expr).and_then(|axes| {
                    let (cell, _) = expr.domain_of()?.as_matrix()?;
                    Some(super::Domain::matrix(
                        cell,
                        axes.into_iter().map(Into::into).collect(),
                    ))
                })
            }
            Expr::Atomic(_, Atom::Reference(_))
            | Expr::UnsafeSlice(..)
            | Expr::SafeSlice(..)
            | Expr::Flatten(_, Some(_), _) => expr.domain_of(),
            _ => None,
        };
        if let Some(domain) = domain {
            return Expr::DomainAnnotation(Metadata::new(), Moo::new(folded), domain);
        }
    }

    folded
}

fn has_only_locally_evaluable_operands(expr: &Expr) -> bool {
    match expr {
        Expr::Atomic(_, Atom::Literal(_)) => true,
        // Whether a reference resolves to a constant is the evaluator's result, not an
        // applicability question. Resolving it here would clone/evaluate the value letting and
        // then make eval_constant do the same work again.
        Expr::Atomic(_, Atom::Reference(_)) => true,
        Expr::AbstractLiteral(_, lit) => abstract_literal_children_are_locally_evaluable(lit),
        Expr::TypeAnnotation(_, inner, _) | Expr::DomainAnnotation(_, inner, _) => {
            is_locally_evaluable_expr(inner.as_ref())
        }
        Expr::Comprehension(_, _) | Expr::Root(_, _) => false,
        // Visit children by reference. `Uniplate::children()` clones the whole child list, so on a
        // wide node (e.g. `or` over a large matrix) this test alone costs O(subtree); the evaluator
        // hook runs it on every ancestor after every rewrite, which makes rewriting quadratic.
        _ => {
            let mut all_constant = true;
            expr.for_each_expr_child(&mut |child| {
                all_constant = all_constant && is_locally_evaluable_expr(child);
            });
            all_constant
        }
    }
}

fn is_locally_evaluable_expr(expr: &Expr) -> bool {
    match expr {
        Expr::Atomic(_, Atom::Literal(_)) => true,
        Expr::Atomic(_, Atom::Reference(_)) => true,
        Expr::AbstractLiteral(_, lit) => abstract_literal_children_are_locally_evaluable(lit),
        Expr::TypeAnnotation(_, inner, _) | Expr::DomainAnnotation(_, inner, _) => {
            is_locally_evaluable_expr(inner.as_ref())
        }
        _ => false,
    }
}

fn abstract_literal_children_are_locally_evaluable(lit: &AbstractLiteral<Expr>) -> bool {
    match lit {
        AbstractLiteral::Set(items)
        | AbstractLiteral::MSet(items)
        | AbstractLiteral::Tuple(items)
        | AbstractLiteral::Matrix(items, _) => items.iter().all(is_locally_evaluable_expr),
        AbstractLiteral::Record(fields) => fields
            .iter()
            .all(|field| is_locally_evaluable_expr(&field.value)),
        AbstractLiteral::Sequence(items) => items.iter().all(is_locally_evaluable_expr),
        AbstractLiteral::Function(items) => items
            .iter()
            .all(|(from, to)| is_locally_evaluable_expr(from) && is_locally_evaluable_expr(to)),
        AbstractLiteral::Relation(items) => items
            .iter()
            .all(|tuple| tuple.iter().all(is_locally_evaluable_expr)),
        AbstractLiteral::Partition(parts) => parts
            .iter()
            .all(|part| part.iter().all(is_locally_evaluable_expr)),
        AbstractLiteral::Permutation(cycles) => cycles
            .iter()
            .all(|cycle| cycle.iter().all(is_locally_evaluable_expr)),
        AbstractLiteral::Variant(field) => is_locally_evaluable_expr(&field.value),
    }
}

/// Multiply integer factors, allowing a zero after an overflowing intermediate product.
pub(super) fn checked_integer_product(factors: impl IntoIterator<Item = i32>) -> Option<i32> {
    let mut product = Some(1_i128);
    for factor in factors {
        if factor == 0 {
            return Some(0);
        }
        product = product.and_then(|product| product.checked_mul(i128::from(factor)));
    }
    i32::try_from(product?).ok()
}

/// Evaluate a mapping once both its key and image are known.
fn constant_mapping((key, image): &(Expr, Expr)) -> Option<(Lit, Lit)> {
    Some((eval_constant(key)?, eval_constant(image)?))
}

/// Equal keys must have equal images whenever both mappings are present.
pub fn mapping_agreement(
    (key, image): &(Expr, Expr),
    (other_key, other_image): &(Expr, Expr),
) -> Option<Expr> {
    // Channelling can replace equal constants with different bit
    // vectors. A singleton still has its original value.
    fn known(expr: &Expr) -> Option<Lit> {
        match expr {
            Expr::SATInt(_, _, _, (lo, hi)) if lo == hi => Some((*lo).into()),
            _ => eval_constant(expr),
        }
    }
    if image == other_image
        || known(image)
            .zip(known(other_image))
            .is_some_and(|(a, b)| a.essence_eq(&b))
        || known(key)
            .zip(known(other_key))
            .is_some_and(|(a, b)| !a.essence_eq(&b))
    {
        return None;
    }
    let equal =
        |a: &Expr, b: &Expr| Expr::Eq(Metadata::new(), Moo::new(a.clone()), Moo::new(b.clone()));
    Some(Expr::Imply(
        Metadata::new(),
        Moo::new(equal(key, other_key)),
        Moo::new(equal(image, other_image)),
    ))
}

/// Conditions under which mappings with possibly equal keys agree on their image.
pub fn function_literal_guards(entries: &[(Expr, Expr)]) -> impl Iterator<Item = Expr> {
    entries.iter().enumerate().flat_map(move |(i, mapping)| {
        entries[..i]
            .iter()
            .filter_map(move |other| mapping_agreement(mapping, other))
    })
}

/// Check that each known point occurs at most once across all permutation cycles.
pub fn validate_permutation_literal(cycles: &[Vec<Expr>]) -> anyhow::Result<()> {
    validate_points(cycles.iter().flatten().filter_map(eval_constant).collect())
}

/// Compare known points across all cycles in Essence order.
pub(super) fn validate_points(mut points: Vec<Lit>) -> anyhow::Result<()> {
    points.sort_unstable_by(Lit::essence_cmp);
    for pair in points.windows(2) {
        if pair[0].essence_eq(&pair[1]) {
            anyhow::bail!("permutation literal repeats point `{}`", pair[0]);
        }
    }
    Ok(())
}

/// Parts are sets. A repeated part is harmless, but distinct parts must be disjoint.
pub fn validate_partition_literal(parts: &[Vec<Expr>]) -> anyhow::Result<()> {
    validate_parts(
        parts
            .iter()
            .filter_map(|part| part.iter().map(eval_constant).collect())
            .collect(),
    )
}

/// Normalise before looking for a participant shared by two different parts.
pub(super) fn validate_parts(parts: Vec<Vec<Lit>>) -> anyhow::Result<()> {
    let Lit::AbstractLiteral(AbstractLiteral::Partition(parts)) =
        Lit::AbstractLiteral(AbstractLiteral::Partition(parts)).normalise_collection()
    else {
        crate::bug!("normalising a partition must produce a partition")
    };
    validate_disjoint_parts(&parts)
}

/// Check the parts once repeated values and repeated parts have been removed.
fn validate_disjoint_parts(parts: &[Vec<Lit>]) -> anyhow::Result<()> {
    if parts.iter().any(Vec::is_empty) {
        anyhow::bail!("partition literal contains an empty part");
    }
    let mut participants: Vec<_> = parts.iter().flatten().collect();
    participants.sort_unstable_by(|a, b| a.essence_cmp(b));
    for pair in participants.windows(2) {
        if pair[0].essence_eq(pair[1]) {
            anyhow::bail!("partition literal contains `{}` in distinct parts", pair[0]);
        }
    }
    Ok(())
}

/// Check that constant mappings with equal keys have equal images.
pub fn validate_function_literal(entries: &[(Expr, Expr)]) -> anyhow::Result<()> {
    if entries.len() < 2 {
        return Ok(());
    }
    validate_mappings(entries.iter().filter_map(constant_mapping).collect())
}

/// The same mapping may occur more than once.
pub(super) fn validate_mappings(mut known: Vec<(Lit, Lit)>) -> anyhow::Result<()> {
    known.sort_unstable_by(|a, b| a.0.essence_cmp(&b.0));
    for pair in known.windows(2) {
        let (key, image) = &pair[0];
        let (other_key, other_image) = &pair[1];
        if key.essence_eq(other_key) && !image.essence_eq(other_image) {
            anyhow::bail!("function literal maps key `{key}` to different images");
        }
    }
    Ok(())
}

/// Evaluate a constant expression when its result can be represented as a literal.
pub fn eval_constant(expr: &Expr) -> Option<Lit> {
    // Generators may consume the result directly, without an intervening reference.
    eval_constant_inner(expr)
        .map(Lit::normalise_collection)
        .or_else(|| match expr {
            // Rechecking a decision-valued index for failure here would recursively
            // evaluate each nested lookup twice. Its guard belongs to the rewriter.
            Expr::UnsafeIndex(..) | Expr::Image(..)
                if expr.any_expression(|node| {
                    matches!(node,
                        Expr::Atomic(_, Atom::Reference(r)) if r.category_of() == Category::Decision
                    )
                }) =>
            {
                None
            }
            Expr::UnsafeIndex(..)
            | Expr::Image(..)
            | Expr::Match(..)
            | Expr::IfThenElse(..)
            | Expr::Bubble(..)
            | Expr::DomainAnnotation(..)
                if constant_failure(expr) && expr.try_return_type() == Some(ReturnType::Bool) =>
            {
                Some(Lit::Bool(false))
            }
            Expr::Eq(_, a, b)
            | Expr::Neq(_, a, b)
            | Expr::Lt(_, a, b)
            | Expr::Gt(_, a, b)
            | Expr::Leq(_, a, b)
            | Expr::Geq(_, a, b)
            | Expr::In(_, a, b)
                if constant_undefined(a) || constant_undefined(b) =>
            {
                Some(Lit::Bool(false))
            }
            Expr::InDomain(_, item, _) if constant_undefined(item) => Some(Lit::Bool(false)),
            Expr::Min(..)
            | Expr::Eq(..)
            | Expr::Neq(..)
            | Expr::Lt(..)
            | Expr::Gt(..)
            | Expr::Leq(..)
            | Expr::Geq(..) => expr.constant_sum_use(),
            _ => None,
        })
}

/// A failed evaluation can also mean an unassigned decision or an unsupported operator.
/// Only use a fallback when the operands establish that the operation is undefined.
fn constant_undefined(expr: &Expr) -> bool {
    constant_failure(expr) && expr.try_return_type() != Some(ReturnType::Bool)
}

/// Check the operation itself, before applying relational semantics to its result.
fn constant_failure(expr: &Expr) -> bool {
    match expr {
        Expr::Atomic(_, Atom::Reference(reference)) => reference
            .with_alias_body(constant_undefined)
            .unwrap_or(false),
        Expr::TypeAnnotation(_, inner, _) => constant_undefined(inner),
        Expr::DomainAnnotation(_, inner, domain) => {
            constant_undefined(inner)
                || eval_constant(inner)
                    .is_some_and(|v| domain.resolve().and_then(|d| d.contains(&v)) == Ok(false))
        }
        Expr::AbstractLiteral(_, literal) => {
            let mut failed = match literal {
                AbstractLiteral::Function(entries) => validate_function_literal(entries).is_err(),
                AbstractLiteral::Partition(parts) => validate_partition_literal(parts).is_err(),
                AbstractLiteral::Permutation(cycles) => {
                    validate_permutation_literal(cycles).is_err()
                }
                _ => false,
            };
            expr.for_each_expr_child(&mut |child| failed |= constant_undefined(child));
            failed
        }
        Expr::Comprehension(_, comp) => comprehension_failure(comp, false),
        Expr::IfThenElse(_, c, yes, no) => match eval_constant(c) {
            Some(Lit::Bool(true)) => constant_undefined(yes),
            Some(Lit::Bool(false)) => constant_undefined(no),
            _ => false,
        },
        Expr::Match(_, subject, arms) => {
            constant_undefined(subject)
                || super::matching::select(subject, arms)
                    .is_some_and(|selected| selected.is_none_or(|body| constant_undefined(&body)))
        }
        Expr::LettingApplication(_, call) => constant_undefined(&call.expand_value()),
        Expr::Bubble(_, value, guard) => match eval_constant(guard) {
            Some(Lit::Bool(true)) => constant_undefined(value),
            Some(Lit::Bool(false)) => true,
            _ => false,
        },
        Expr::CatchUndefined(_, value, default) => {
            constant_undefined(value) && constant_undefined(default)
        }
        Expr::Neg(_, operand) | Expr::Abs(_, operand) => constant_undefined(operand),
        Expr::Minus(_, a, b) => constant_undefined(a) || constant_undefined(b),
        Expr::Sum(_, terms)
        | Expr::Product(_, terms)
        | Expr::Min(_, terms)
        | Expr::Max(_, terms) => {
            let needs_row = matches!(expr, Expr::Min(..) | Expr::Max(..));
            if let Expr::Comprehension(_, comp) = terms.as_ref() {
                return comprehension_failure(comp, needs_row);
            }
            constant_undefined(terms)
                || needs_row
                    && terms
                        .list_len()
                        .or_else(|| Some(constant_collection_items(eval_constant(terms)?)?.len()))
                        == Some(0)
        }
        Expr::UnsafeDiv(_, dividend, divisor) | Expr::UnsafeMod(_, dividend, divisor) => {
            matches!(eval_constant(divisor), Some(Lit::Int(0)))
                || constant_undefined(dividend)
                || constant_undefined(divisor)
        }
        Expr::UnsafePow(_, base, exponent) => {
            constant_undefined(base)
                || constant_undefined(exponent)
                || match eval_constant(exponent) {
                    Some(Lit::Int(0)) => matches!(eval_constant(base), Some(Lit::Int(0))),
                    Some(Lit::Int(n)) => n < 0,
                    _ => false,
                }
        }
        Expr::Factorial(_, operand) => {
            matches!(eval_constant(operand), Some(Lit::Int(n)) if n < 0)
                || constant_undefined(operand)
        }
        Expr::Pred(_, operand) => {
            unwrap_expr::<EnumVariant>(operand).is_some_and(|v| v.pred().is_none())
        }
        Expr::Succ(_, operand) => {
            unwrap_expr::<EnumVariant>(operand).is_some_and(|v| v.succ().is_none())
        }
        Expr::UnsafeIndex(_, subject, indices) => {
            if constant_undefined(subject) || indices.iter().any(constant_undefined) {
                return true;
            }
            // A variable subscript is not evidence of a failed lookup. Check
            // the constant coordinates against the borrowed axes when possible.
            let axes = subject
                .with_resolved(|body| match body {
                    Expr::Atomic(
                        _,
                        Atom::Literal(Lit::AbstractLiteral(m @ AbstractLiteral::Matrix(..))),
                    ) => matrix::literal_index_domains(m),
                    _ => match eval_constant(body)? {
                        Lit::AbstractLiteral(m @ AbstractLiteral::Matrix(..)) => {
                            matrix::literal_index_domains(&m)
                        }
                        _ => None,
                    },
                })
                .flatten();
            axes.is_some_and(|axes| {
                axes.len() == indices.len()
                    && axes.iter().zip(indices).any(|(axis, index)| {
                        eval_constant(index).is_some_and(|value| axis.contains(&value) == Ok(false))
                    })
            })
        }
        Expr::Image(_, subject, argument) => {
            if constant_undefined(subject) || constant_undefined(argument) {
                return true;
            }
            match (eval_constant(subject), eval_constant(argument)) {
                (Some(Lit::AbstractLiteral(AbstractLiteral::Function(entries))), Some(key)) => {
                    !entries
                        .iter()
                        .any(|(candidate, _)| candidate.essence_eq(&key))
                }
                (
                    Some(Lit::AbstractLiteral(AbstractLiteral::Sequence(entries))),
                    Some(Lit::Int(i)),
                ) => i < 1 || i as usize > entries.len(),
                _ => false,
            }
        }
        _ => false,
    }
}

/// Evaluate one node. All children go through the same collection normalisation as the root.
fn eval_constant_inner(expr: &Expr) -> Option<Lit> {
    match expr {
        Expr::IfThenElse(_, c, yes, no) => match eval_constant(c)? {
            Lit::Bool(true) => eval_constant(yes),
            Lit::Bool(false) => eval_constant(no),
            _ => None,
        },
        Expr::Match(_, subject, arms) => eval_constant(&super::matching::select(subject, arms)??),
        Expr::LettingApplication(_, call) => eval_constant(&call.expand_value()),
        Expr::TypeAnnotation(_, expr, _) => eval_constant(expr),
        Expr::DomainAnnotation(_, inner, domain) => {
            let value = eval_constant(inner)?;
            domain
                .resolve()
                .ok()?
                .contains(&value)
                .ok()?
                .then_some(value)
        }
        Expr::Subset(_, a, b)
        | Expr::SubsetEq(_, a, b)
        | Expr::Supset(_, b, a)
        | Expr::SupsetEq(_, b, a) => {
            let strict = matches!(expr, Expr::Subset(..) | Expr::Supset(..));
            Some(Lit::Bool(constant_set_is_subset(
                &eval_constant_set(a)?,
                &eval_constant_set(b)?,
                strict,
            )))
        }
        Expr::Intersect(_, a, b) | Expr::Difference(_, a, b) | Expr::Union(_, a, b) => {
            let Lit::AbstractLiteral(left) = eval_constant(a)? else {
                return None;
            };
            let Lit::AbstractLiteral(right) = eval_constant(b)? else {
                return None;
            };
            let union = matches!(expr, Expr::Union(..));
            let intersect = matches!(expr, Expr::Intersect(..));
            match (left, right) {
                (AbstractLiteral::MSet(mut values), AbstractLiteral::MSet(extra)) => {
                    if union {
                        values.extend(extra);
                    } else {
                        // Consume at most one matching occurrence per element of the left operand.
                        let mut counts = super::EssenceValueMap::new();
                        for value in &extra {
                            let n = counts
                                .entry(EssenceValue::from(value))
                                .or_insert(std::cell::Cell::new(0usize));
                            n.set(n.get() + 1);
                        }
                        values.retain(|value| {
                            let matched = counts.get(&EssenceValue::from(value)).is_some_and(|n| {
                                let Some(remaining) = n.get().checked_sub(1) else {
                                    return false;
                                };
                                n.set(remaining);
                                true
                            });
                            matched == intersect
                        });
                    }
                    Some(AbstractLiteral::MSet(values).into())
                }
                (AbstractLiteral::Relation(mut rows), AbstractLiteral::Relation(extra)) => {
                    if union {
                        rows.extend(extra);
                    } else {
                        rows.retain(|row| {
                            extra
                                .iter()
                                .any(|other| super::literals::literal_slice_cmp(row, other).is_eq())
                                == intersect
                        });
                    }
                    Some(Lit::from(AbstractLiteral::Relation(rows)).normalise_collection())
                }
                (AbstractLiteral::Set(mut values), AbstractLiteral::Set(extra)) => {
                    if union {
                        values.extend(extra);
                    } else {
                        let members: EssenceValueSet =
                            extra.iter().map(EssenceValue::from).collect();
                        values.retain(|value| {
                            members.contains(&EssenceValue::from(value)) == intersect
                        });
                    }
                    Some(AbstractLiteral::Set(values).into())
                }
                _ => None,
            }
        }
        Expr::In(_, a, b) => {
            let member = eval_constant(a)?;
            let collection = eval_constant(b)?;
            if let Lit::AbstractLiteral(AbstractLiteral::Relation(rows)) = &collection {
                let Lit::AbstractLiteral(AbstractLiteral::Tuple(items)) = &member else {
                    return None;
                };
                return Some(Lit::Bool(
                    rows.iter()
                        .any(|row| super::literals::literal_slice_cmp(row, items).is_eq()),
                ));
            }
            let values = constant_collection_items(collection)?;
            Some(Lit::Bool(
                values.iter().any(|value| value.essence_eq(&member)),
            ))
        }
        Expr::FromSolution(_, _) => None,
        Expr::DominanceRelation(..) | Expr::Pareto(..) => None,
        Expr::InDomain(_, e, domain) => {
            let value = eval_constant(e)?;
            domain.resolve().ok()?.contains(&value).ok().map(Into::into)
        }
        Expr::Atomic(_, Atom::Literal(c)) => Some(c.clone()),
        Expr::Atomic(_, Atom::Reference(reference)) => reference.resolve_constant(),
        Expr::AbstractLiteral(_, literal) => Some(Lit::AbstractLiteral(
            literal
                .clone()
                .into_literals_with(|expr| eval_constant(&expr))?,
        )),
        Expr::Comprehension(_, comprehension) => {
            if comprehension.module_query {
                with_solution_evaluation(true, || eval_constant_comprehension(comprehension))
            } else {
                eval_constant_comprehension(comprehension)
            }
        }
        Expr::RecordField(_, rec, fld_name) => match eval_constant(rec.as_ref())? {
            Lit::AbstractLiteral(AbstractLiteral::Record(ents)) => {
                for Field { name, value } in ents {
                    if name.eq(fld_name) {
                        return Some(value);
                    }
                }
                None
            }
            Lit::AbstractLiteral(AbstractLiteral::Variant(field)) if field.name == *fld_name => {
                Some(field.value.clone())
            }
            _ => None,
        },
        Expr::UnsafeIndex(_, subject, indices) | Expr::SafeIndex(_, subject, indices) => {
            let indices: Vec<Lit> = indices
                .iter()
                .map(eval_constant)
                .collect::<Option<Vec<Lit>>>()?;

            // Borrow bound parameters, including through aliases. A missing cell or
            // a partial index is not a scalar constant.
            let cell = |matrix: &Lit| {
                let value = matrix::literal_cell(matrix, &indices)?;
                (!matches!(value, Lit::AbstractLiteral(AbstractLiteral::Matrix(..))))
                    .then(|| value.clone())
            };
            if let Some(result) = subject.with_resolved(|body| match body {
                Expr::Atomic(
                    _,
                    Atom::Literal(value @ Lit::AbstractLiteral(AbstractLiteral::Matrix(..))),
                ) => Some(cell(value)),
                _ => None,
            })? {
                return result;
            }
            match eval_constant(subject)? {
                matrix @ Lit::AbstractLiteral(AbstractLiteral::Matrix(..)) => cell(&matrix),
                Lit::AbstractLiteral(subject @ AbstractLiteral::Tuple(_)) => {
                    let AbstractLiteral::Tuple(elems) = subject else {
                        return None;
                    };

                    bug_assert!(indices.len() == 1, "nested tuples not supported yet");

                    let Lit::Int(index) = indices[0].clone() else {
                        return None;
                    };

                    if elems.len() < index as usize || index < 1 {
                        return None;
                    }

                    // -1 for 0-indexing vs 1-indexing
                    let item = elems[index as usize - 1].clone();

                    Some(item)
                }
                Lit::AbstractLiteral(subject @ AbstractLiteral::Record(_)) => {
                    let AbstractLiteral::Record(elems) = subject else {
                        return None;
                    };

                    bug_assert!(indices.len() == 1, "nested record not supported yet");

                    let Lit::Int(index) = indices[0].clone() else {
                        return None;
                    };

                    if elems.len() < index as usize || index < 1 {
                        return None;
                    }

                    // -1 for 0-indexing vs 1-indexing
                    let item = elems[index as usize - 1].clone();
                    Some(item.value)
                }
                _ => None,
            }
        }
        Expr::UnsafeSlice(_, subject, indices) => {
            let source = eval_constant(subject)?;
            // No row visits the fixed column in [][..,j]. Check the
            // labels in the original domain before folding the empty slice.
            if source.has_empty_matrix_axis()
                && indices.iter().any(|selector| selector.index().is_some())
            {
                let axes = matrix::bound_index_domains_of_expr(subject)?;
                for (i, selector) in indices.iter().enumerate() {
                    if let Some(index) = selector.index()
                        && !axes.get(i)?.contains(&eval_constant(index)?).ok()?
                    {
                        return None;
                    }
                }
            }
            let selectors = indices.iter().map(|idx| idx.index().cloned()).collect_vec();
            let selected = matrix::slice_literal(&source, &selectors)?;
            if !indices.iter().any(super::SliceIndex::is_limited) {
                return Some(selected);
            }
            let retained = indices
                .iter()
                .filter(|idx| idx.index().is_none())
                .collect_vec();
            matrix::restrict_literal(&selected, &retained)
        }
        Expr::SafeSlice(_, subject, indices) => {
            matrix::slice_literal(&eval_constant(subject)?, indices)
        }
        Expr::Abs(_, e) => unwrap_expr::<i32>(e)?.checked_abs().map(Lit::Int),
        Expr::Eq(_, a, b) => Some(Lit::Bool(equal_constant_literals(
            &eval_constant(a)?,
            &eval_constant(b)?,
        )?)),
        Expr::Neq(_, a, b) => Some(Lit::Bool(!equal_constant_literals(
            &eval_constant(a)?,
            &eval_constant(b)?,
        )?)),
        Expr::Lt(_, a, b) | Expr::LexLt(_, a, b) => {
            Some(Lit::Bool(compare_constants(a, b)?.is_lt()))
        }
        Expr::Gt(_, a, b) | Expr::LexGt(_, a, b) => {
            Some(Lit::Bool(compare_constants(a, b)?.is_gt()))
        }
        Expr::Leq(_, a, b) | Expr::LexLeq(_, a, b) => {
            Some(Lit::Bool(compare_constants(a, b)?.is_le()))
        }
        Expr::Geq(_, a, b) | Expr::LexGeq(_, a, b) => {
            Some(Lit::Bool(compare_constants(a, b)?.is_ge()))
        }
        Expr::Not(_, expr) => un_op::<bool, bool>(|e| !e, expr).map(Lit::Bool),
        Expr::And(_, e) => {
            vec_lit_op::<bool, bool>(|e| e.iter().all(|&e| e), e.as_ref()).map(Lit::Bool)
        }
        Expr::Table(..) | Expr::NegativeTable(..) | Expr::ShortTable(..) => {
            solution::evaluate(expr)
        }
        Expr::FlatTable(..) | Expr::FlatShortTable(..) => None,
        Expr::AtLeast(_, xs, function) => compare_occurrences(xs, function, |a, b| a >= b),
        Expr::AtMost(_, xs, function) => compare_occurrences(xs, function, |a, b| a <= b),
        Expr::GlobalCardinality(_, xs, function) => {
            compare_occurrences(xs, function, |a, b| a == b)
        }
        Expr::MinionGcc(..) | Expr::MinionGccWeak(..) => None,
        Expr::Root(_, _) => None,
        Expr::Or(_, es) => {
            // Leave ordinary existential generators to the rewriter. An
            // output letting can itself be an existential or an indexed
            // matrix of booleans, with no further rewriting to come.
            let list = es.unwrap_list_cow();
            if list.is_none()
                && !solution::active()
                && !matches!(es.as_ref(), Expr::Comprehension(_, c) if c.module_query)
            {
                return None;
            }
            if list.is_some_and(|items| {
                items
                    .iter()
                    .any(|e| matches!(e, Expr::Atomic(_, Atom::Literal(Lit::Bool(true)))))
            }) {
                return Some(Lit::Bool(true));
            }
            vec_lit_op::<bool, bool>(|e| e.iter().any(|&e| e), es.as_ref()).map(Lit::Bool)
        }
        Expr::CatchUndefined(_, value, default) => {
            if constant_undefined(value) {
                eval_constant(default)
            } else {
                eval_constant(value)
            }
        }
        Expr::Imply(_, a, b) => bin_op::<bool, bool>(|a, b| !a || b, a, b).map(Lit::Bool),
        Expr::Iff(_, a, b) => bin_op::<bool, bool>(|a, b| a == b, a, b).map(Lit::Bool),
        Expr::Sum(_, exprs) => opt_vec_lit_op::<i32, i32>(
            |values| i32::try_from(values.into_iter().map(i128::from).sum::<i128>()).ok(),
            exprs,
        )
        .map(Lit::Int),
        Expr::Product(_, exprs) => {
            opt_vec_lit_op::<i32, i32>(checked_integer_product, exprs).map(Lit::Int)
        }
        Expr::FlatIneq(_, a, b, c) => {
            let a: i32 = a.try_into().ok()?;
            let b: i32 = b.try_into().ok()?;
            let c: i32 = c.try_into().ok()?;

            Some(Lit::Bool(i64::from(a) <= i64::from(b) + i64::from(c)))
        }
        Expr::FlatSumGeq(_, exprs, a) => {
            let sum = exprs.iter().try_fold(0_i128, |acc, atom: &Atom| {
                let n = i32::try_from(atom).ok()?;
                Some(acc + i128::from(n))
            })?;

            Some(Lit::Bool(sum >= i128::from(i32::try_from(a).ok()?)))
        }
        Expr::FlatSumLeq(_, exprs, a) => {
            let sum = exprs.iter().try_fold(0_i128, |acc, atom: &Atom| {
                let n = i32::try_from(atom).ok()?;
                Some(acc + i128::from(n))
            })?;

            Some(Lit::Bool(sum <= i128::from(i32::try_from(a).ok()?)))
        }
        Expr::FlatMinEq(_, vars, result) => {
            let min = vars
                .iter()
                .try_fold(None, |acc: Option<i32>, atom: &Atom| {
                    let n: i32 = atom.try_into().ok()?;
                    Some(Some(acc.map_or(n, |m| m.min(n))))
                })??;
            let result: i32 = result.try_into().ok()?;
            Some(Lit::Bool(min == result))
        }
        Expr::Min(_, e) => {
            opt_vec_lit_op::<i32, i32>(|e| e.iter().min().copied(), e.as_ref()).map(Lit::Int)
        }
        Expr::Max(_, e) => {
            opt_vec_lit_op::<i32, i32>(|e| e.iter().max().copied(), e.as_ref()).map(Lit::Int)
        }
        Expr::UnsafeDiv(_, a, b) | Expr::SafeDiv(_, a, b) => {
            super::floor_div(unwrap_expr::<i32>(a)?, unwrap_expr::<i32>(b)?).map(Lit::Int)
        }
        Expr::UnsafeMod(_, a, b) | Expr::SafeMod(_, a, b) => {
            super::floor_mod(unwrap_expr::<i32>(a)?, unwrap_expr::<i32>(b)?).map(Lit::Int)
        }
        Expr::Substring(_, s, t) => match (s.as_ref(), t.as_ref()) {
            (
                Expr::Atomic(_, Atom::Literal(Lit::AbstractLiteral(AbstractLiteral::Sequence(s)))),
                Expr::Atomic(_, Atom::Literal(Lit::AbstractLiteral(AbstractLiteral::Sequence(t)))),
            ) => {
                if s.is_empty() {
                    return Some(Lit::Bool(true));
                }
                if s.len() > t.len() {
                    return Some(Lit::Bool(false));
                }

                let found = t
                    .windows(s.len())
                    .any(|window| super::literals::literal_slice_cmp(window, s).is_eq());
                Some(Lit::Bool(found))
            }
            _ => None,
        },
        Expr::Subsequence(_, s, t) => match (s.as_ref(), t.as_ref()) {
            (
                Expr::Atomic(_, Atom::Literal(Lit::AbstractLiteral(AbstractLiteral::Sequence(s)))),
                Expr::Atomic(_, Atom::Literal(Lit::AbstractLiteral(AbstractLiteral::Sequence(t)))),
            ) => {
                let mut i = 0;
                let mut j = 0;

                while i < s.len() && j < t.len() {
                    if s[i].essence_eq(&t[j]) {
                        i += 1;
                    }
                    j += 1;
                }

                Some(Lit::Bool(i == s.len()))
            }
            _ => None,
        },
        Expr::MinionDivEqUndefZero(_, a, b, c) => {
            // div always rounds down
            let a: i32 = a.try_into().ok()?;
            let b: i32 = b.try_into().ok()?;
            let c: i32 = c.try_into().ok()?;

            let div = super::floor_div(a, b)?;
            Some(Lit::Bool(div == c))
        }
        Expr::Bubble(_, value, guard) => match eval_constant(guard)? {
            Lit::Bool(true) => eval_constant(value),
            _ => None,
        },
        Expr::MinionReify(_, a, b) => {
            let result = eval_constant(a)?;

            let result: bool = result.try_into().ok()?;
            let b: bool = b.try_into().ok()?;

            Some(Lit::Bool(b == result))
        }
        Expr::MinionReifyImply(_, a, b) => {
            let result = eval_constant(a)?;

            let result: bool = result.try_into().ok()?;
            let b: bool = b.try_into().ok()?;

            if b {
                Some(Lit::Bool(result))
            } else {
                Some(Lit::Bool(true))
            }
        }
        Expr::MinionModuloEqUndefZero(_, a, b, c) => {
            // From Savile Row. Same semantics as division.
            //
            //   a - (b * floor(a/b))
            //
            // We don't use % as it has the same semantics as /. We don't use / as we want to round
            // down instead, not towards zero.

            let a: i32 = a.try_into().ok()?;
            let b: i32 = b.try_into().ok()?;
            let c: i32 = c.try_into().ok()?;

            if b == 0 {
                return None;
            }

            let modulo = super::floor_mod(a, b)?;
            Some(Lit::Bool(modulo == c))
        }
        Expr::MinionPow(_, a, b, c) => {
            // only available for positive a b c

            let a: i32 = a.try_into().ok()?;
            let b: i32 = b.try_into().ok()?;
            let c: i32 = c.try_into().ok()?;

            if a <= 0 {
                return None;
            }

            if b <= 0 {
                return None;
            }

            if c <= 0 {
                return None;
            }

            a.checked_pow(b as u32).map(|power| Lit::Bool(power == c))
        }
        Expr::MinionWInSet(_, _, _) => None,
        Expr::MinionWInIntervalSet(_, x, intervals) => {
            let x_lit: &Lit = x.try_into().ok()?;

            let x_lit = match x_lit.clone() {
                Lit::Int(i) => Some(i),
                Lit::Bool(true) => Some(1),
                Lit::Bool(false) => Some(0),
                _ => None,
            }?;

            let mut intervals = intervals.iter();
            while let Some(lower) = intervals.next() {
                let Some(upper) = intervals.next() else {
                    break;
                };
                if &x_lit >= lower && &x_lit <= upper {
                    return Some(Lit::Bool(true));
                }
            }

            Some(Lit::Bool(false))
        }
        Expr::Flatten(_, depth, source) => {
            let Lit::AbstractLiteral(matrix @ AbstractLiteral::Matrix(..)) = eval_constant(source)?
            else {
                return None;
            };
            let result = if let Some(depth) = depth {
                let Lit::Int(n) = eval_constant(depth)? else {
                    return None;
                };
                matrix::try_partial_flatten(usize::try_from(n).ok()?, matrix)?
            } else {
                AbstractLiteral::matrix_implied_indices(matrix::flatten_owned(matrix).collect())
            };
            Some(Lit::AbstractLiteral(result))
        }
        // Constant folding treats the SMT-native form exactly like the one it came from.
        Expr::AllDifferent(_, e) | Expr::SmtDistinct(_, e) => {
            let values = eval_list_items::<Lit>(e)?;
            all_different(values.iter().map(Some)).map(Lit::Bool)
        }
        Expr::AllDifferentExcept(_, entries, except) => {
            let values = eval_list_items::<Lit>(entries)?;
            let except = eval_constant(except)?;
            all_different(values.iter().filter(|v| !v.essence_eq(&except)).map(Some)).map(Lit::Bool)
        }
        Expr::FlatAllDifferent(_, es) => all_different(es.iter().map(|atom| match atom {
            Atom::Literal(value) => Some(value),
            _ => None,
        }))
        .map(Lit::Bool),
        Expr::FlatWatchedLiteral(_, _, _) => None,
        Expr::AuxDeclaration(_, _, _) => None,
        Expr::Neg(_, a) => match eval_constant(a.as_ref())? {
            Lit::Int(a) => a.checked_neg().map(Lit::Int),
            _ => None,
        },
        Expr::Factorial(_, a) => match eval_constant(a.as_ref())? {
            Lit::Int(a) => factorial_i32(a).map(Lit::Int),
            _ => None,
        },
        Expr::Minus(_, a, b) => unwrap_expr::<i32>(a)?
            .checked_sub(unwrap_expr::<i32>(b)?)
            .map(Lit::Int),
        Expr::FlatMinusEq(_, a, b) => {
            let a: i32 = a.try_into().ok()?;
            let b: i32 = b.try_into().ok()?;
            Some(Lit::Bool(i64::from(a) == -i64::from(b)))
        }
        Expr::FlatProductEq(_, a, b, c) => {
            let a: i32 = a.try_into().ok()?;
            let b: i32 = b.try_into().ok()?;
            let c: i32 = c.try_into().ok()?;
            Some(Lit::Bool(i64::from(a) * i64::from(b) == i64::from(c)))
        }
        Expr::FlatWeightedSumLeq(_, terms, total) | Expr::FlatWeightedSumGeq(_, terms, total) => {
            let total: i32 = total.try_into().ok()?;
            let sum = terms.iter().try_fold(0_i128, |sum, term| {
                let value = i32::try_from(&term.atom).ok()?;
                Some(sum + i128::from(term.coefficient) * i128::from(value))
            })?;
            Some(Lit::Bool(if matches!(expr, Expr::FlatWeightedSumLeq(..)) {
                sum <= i128::from(total)
            } else {
                sum >= i128::from(total)
            }))
        }
        Expr::FlatAbsEq(_, x, y) => {
            let x: i32 = x.try_into().ok()?;
            let y: i32 = y.try_into().ok()?;

            Some(Lit::Bool(i64::from(x) == i64::from(y).abs()))
        }
        Expr::UnsafePow(_, a, b) | Expr::SafePow(_, a, b) => {
            let a = unwrap_expr::<i32>(a)?;
            let b = unwrap_expr::<i32>(b)?;
            if (a != 0 || b != 0) && b >= 0 {
                a.checked_pow(b as u32).map(Lit::Int)
            } else {
                None
            }
        }
        Expr::Metavar(_, _) => None,
        Expr::MinionElementOne(_, _, _, _) => None,
        Expr::ToInt(_, expression) => {
            let lit = eval_constant(expression.as_ref())?;
            match lit {
                Lit::Int(_) => Some(lit),
                Lit::Bool(true) => Some(Lit::Int(1)),
                Lit::Bool(false) => Some(Lit::Int(0)),
                _ => None,
            }
        }
        Expr::SatObjective(..) => None,
        Expr::SATInt(_, _, _, _) => {
            // TODO: If this SATInt is composed of literals, we should evaluate it back to an
            // integer literal.
            //
            // This is important because `is_all_constant` currently returns true for SATInts
            // containing no references. If we don't evaluate them here, bubble rules will skip
            // them (thinking they'll be constant-folded later), but they'll actually reach
            // the solver adaptors as un-encoded unsafe operations, causing panics.
            None
        }
        Expr::PairwiseSum(_, a, b) => {
            match (eval_constant(a.as_ref())?, eval_constant(b.as_ref())?) {
                (Lit::Int(a_int), Lit::Int(b_int)) => a_int.checked_add(b_int).map(Lit::Int),
                _ => None,
            }
        }
        Expr::PairwiseProduct(_, a, b) => {
            match (eval_constant(a.as_ref())?, eval_constant(b.as_ref())?) {
                (Lit::Int(a_int), Lit::Int(b_int)) => a_int.checked_mul(b_int).map(Lit::Int),
                _ => None,
            }
        }
        Expr::Defined(_, f) => {
            let pairs = constant_graph(f)?;
            Some(Lit::AbstractLiteral(AbstractLiteral::Set(
                pairs.into_iter().map(|(key, _)| key).collect(),
            )))
        }
        Expr::Range(_, f) => {
            let pairs = constant_graph(f)?;
            Some(AbstractLiteral::Set(pairs.into_iter().map(|(_, image)| image).collect()).into())
        }
        Expr::Image(_, f, arg) => {
            let arg = eval_constant(arg)?;
            match eval_constant(f)? {
                Lit::AbstractLiteral(AbstractLiteral::Function(pairs)) => pairs
                    .into_iter()
                    .find(|(key, _)| key.essence_eq(&arg))
                    .map(|(_, value)| value),
                // A sequence is a function from int(1..n), so applying it reads the entry at
                // that one-based position. Out of range is undefined, so unevaluable.
                Lit::AbstractLiteral(AbstractLiteral::Sequence(values)) => {
                    let Lit::Int(index) = arg else {
                        return None;
                    };
                    usize::try_from(index)
                        .ok()
                        .filter(|index| *index >= 1)
                        .and_then(|index| values.get(index - 1).cloned())
                }
                // Cycle notation: find which cycle (if any) mentions `arg` and return the next
                // element in it (wrapping around); an element mentioned in no cycle is an
                // implicit fixed point, mapping to itself.
                Lit::AbstractLiteral(AbstractLiteral::Permutation(cycles)) => {
                    for cycle in &cycles {
                        if let Some(pos) = cycle.iter().position(|x| x.essence_eq(&arg)) {
                            return Some(cycle[(pos + 1) % cycle.len()].clone());
                        }
                    }
                    Some(arg)
                }
                _ => None,
            }
        }
        Expr::PreImage(_, f, img) => {
            let pairs = constant_graph(f)?;
            let img = eval_constant(img)?;
            let keys = pairs
                .into_iter()
                .filter_map(|(key, value)| value.essence_eq(&img).then_some(key))
                .collect();
            Some(AbstractLiteral::Set(keys).into())
        }
        Expr::ImageSet(_, f, argument) => {
            let pairs = constant_graph(f)?;
            let argument = eval_constant(argument)?;
            let image = pairs.into_iter().find(|(key, _)| key.essence_eq(&argument));
            Some(AbstractLiteral::Set(image.into_iter().map(|(_, value)| value).collect()).into())
        }
        Expr::Inverse(..) | Expr::Compose(..) => solution::evaluate(expr),
        Expr::PermInverse(_, operand) => inverse_permutation(eval_constant(operand)?),
        Expr::Restrict(_, function, domain) => {
            let domain = domain.resolve().ok()?;
            let mut retained = vec![];
            for (key, image) in constant_graph(function)? {
                if domain.contains(&key).ok()? {
                    retained.push((key, image));
                }
            }
            Some(AbstractLiteral::Function(retained).into())
        }
        Expr::ToSet(_, source) => {
            let literal = eval_constant(source)?;
            match &literal {
                Lit::AbstractLiteral(AbstractLiteral::Matrix(items, _))
                    if items.iter().any(|item| {
                        matches!(item, Lit::AbstractLiteral(AbstractLiteral::Matrix(..)))
                    }) =>
                {
                    return None;
                }
                Lit::AbstractLiteral(
                    AbstractLiteral::Matrix(..)
                    | AbstractLiteral::MSet(_)
                    | AbstractLiteral::Relation(_)
                    | AbstractLiteral::Function(_),
                ) => {}
                _ => return None,
            }
            let values = generator_values_from_literal(literal)?;
            Some(AbstractLiteral::Set(values).into())
        }
        Expr::ToMSet(_, source) => {
            let literal = eval_constant(source)?;
            if !matches!(
                literal,
                Lit::AbstractLiteral(
                    AbstractLiteral::Set(_)
                        | AbstractLiteral::Function(_)
                        | AbstractLiteral::Relation(_)
                )
            ) {
                return None;
            }
            Some(AbstractLiteral::MSet(generator_values_from_literal(literal)?).into())
        }
        Expr::ToRelation(_, source) => {
            let Lit::AbstractLiteral(AbstractLiteral::Function(entries)) = eval_constant(source)?
            else {
                return None;
            };
            let rows = super::distinct_mappings(entries)
                .ok()?
                .into_iter()
                .map(|(key, image)| vec![key, image])
                .collect();
            Some(AbstractLiteral::Relation(rows).into())
        }
        Expr::Active(_, variant, alternative) => {
            let Lit::AbstractLiteral(AbstractLiteral::Variant(field)) =
                eval_constant(variant.as_ref())?
            else {
                return None;
            };
            Some(Lit::Bool(field.name == *alternative))
        }
        Expr::RelationProj(_, relation, projections) => {
            let Lit::AbstractLiteral(AbstractLiteral::Relation(rows)) = eval_constant(relation)?
            else {
                return None;
            };
            let pattern = projections
                .iter()
                .map(|arg| match arg {
                    Some(arg) => Some(Some(eval_constant(arg)?)),
                    None => Some(None),
                })
                .collect::<Option<Vec<_>>>()?;
            if rows.iter().any(|row| row.len() != pattern.len()) {
                return None;
            }
            let mut matching = rows.into_iter().filter(|row| {
                row.iter()
                    .zip(&pattern)
                    .all(|(field, arg)| arg.as_ref().is_none_or(|value| field.essence_eq(value)))
            });
            if pattern.iter().all(Option::is_some) {
                return Some(Lit::Bool(matching.next().is_some()));
            }
            let mut projected: Vec<Vec<Lit>> = matching
                .map(|row| {
                    row.into_iter()
                        .zip(&pattern)
                        .filter_map(|(field, arg)| arg.is_none().then_some(field))
                        .collect()
                })
                .collect();
            super::literals::canonical_rows(&mut projected);
            Some(AbstractLiteral::Relation(projected).into())
        }
        // After substituting two solutions, a Pareto comparison can
        // still contain |parts(p)| on either side.
        Expr::Parts(_, p) => {
            let parts = constant_partition(p)?;
            let sets = parts
                .into_iter()
                .map(|part| AbstractLiteral::Set(part).into())
                .collect();
            Some(AbstractLiteral::Set(sets).into())
        }
        Expr::Apart(..) | Expr::Together(..) | Expr::Participants(..) => solution::evaluate(expr),
        Expr::Party(_, member, partition) => {
            let member = eval_constant(member)?;
            let parts = constant_partition(partition)?;
            let part = parts
                .into_iter()
                .find(|part| part.iter().any(|v| v.essence_eq(&member)))?;
            Some(AbstractLiteral::Set(part).into())
        }
        Expr::Freq(_, multiset, member) => {
            let Lit::AbstractLiteral(AbstractLiteral::MSet(values)) = eval_constant(multiset)?
            else {
                return None;
            };
            let member = eval_constant(member)?;
            let count = values.iter().filter(|v| v.essence_eq(&member)).count();
            i32::try_from(count).ok().map(Lit::Int)
        }
        Expr::Card(_, collection) => eval_constant(collection)?.cardinality().map(Lit::Int),
        Expr::FlatLexLt(_, a, b) => {
            let lt = atoms_pairs_op::<i32, _>(a, b, |pairs, (a_len, b_len)| {
                pairs
                    .iter()
                    .find_map(|(a, b)| match a.cmp(b) {
                        CmpOrdering::Less => Some(true),
                        CmpOrdering::Greater => Some(false),
                        CmpOrdering::Equal => None,
                    })
                    .unwrap_or(a_len < b_len)
            })?;
            Some(lt.into())
        }
        Expr::FlatLexLeq(_, a, b) => {
            let lt = atoms_pairs_op::<i32, _>(a, b, |pairs, (a_len, b_len)| {
                pairs
                    .iter()
                    .find_map(|(a, b)| match a.cmp(b) {
                        CmpOrdering::Less => Some(true),
                        CmpOrdering::Greater => Some(false),
                        CmpOrdering::Equal => None,
                    })
                    .unwrap_or(a_len <= b_len)
            })?;
            Some(lt.into())
        }
        Expr::Pred(_, expr) => {
            let ev = unwrap_expr::<EnumVariant>(expr)?;
            ev.pred().map(Lit::EnumVariant)
        }
        Expr::Succ(_, expr) => {
            let ev = unwrap_expr::<EnumVariant>(expr)?;
            ev.succ().map(Lit::EnumVariant)
        }
        Expr::ElementId(_, _, _) | Expr::IndexOf(_, _, _) => None,
        // Needs the target's domain to expand, which this function has no access to; the
        // fallback rewrite rule (passes::attribute_as_constraint) handles expansion instead.
        Expr::AttributeAsConstraint(..)
        | Expr::SatElement(_, _, _, _)
        | Expr::SatAllDifferentComparisons(_, _) => None,
    }
}

pub fn un_op<T, A>(f: fn(T) -> A, a: &Expr) -> Option<A>
where
    T: TryFrom<Lit>,
{
    let a = unwrap_expr::<T>(a)?;
    Some(f(a))
}

pub fn bin_op<T, A>(f: fn(T, T) -> A, a: &Expr, b: &Expr) -> Option<A>
where
    T: TryFrom<Lit>,
{
    let a = unwrap_expr::<T>(a)?;
    let b = unwrap_expr::<T>(b)?;
    Some(f(a, b))
}

#[allow(dead_code)]
pub fn tern_op<T, A>(f: fn(T, T, T) -> A, a: &Expr, b: &Expr, c: &Expr) -> Option<A>
where
    T: TryFrom<Lit>,
{
    let a = unwrap_expr::<T>(a)?;
    let b = unwrap_expr::<T>(b)?;
    let c = unwrap_expr::<T>(c)?;
    Some(f(a, b, c))
}

pub fn vec_op<T, A>(f: fn(Vec<T>) -> A, a: &[Expr]) -> Option<A>
where
    T: TryFrom<Lit>,
{
    let a = a.iter().map(unwrap_expr).collect::<Option<Vec<T>>>()?;
    Some(f(a))
}

pub fn vec_lit_op<T, A>(f: fn(Vec<T>) -> A, a: &Expr) -> Option<A>
where
    T: TryFrom<Lit>,
{
    Some(f(eval_list_items(a)?))
}

type PairsCallback<T, A> = fn(Vec<(T, T)>, (usize, usize)) -> A;

/// Compare matrix entries in index order, including in `where` clauses evaluated
/// before the rewriter has introduced the lexicographic comparison operators.
fn compare_constants(a: &Expr, b: &Expr) -> Option<CmpOrdering> {
    match (eval_constant(a)?, eval_constant(b)?) {
        (Lit::Int(a), Lit::Int(b)) => Some(a.cmp(&b)),
        (Lit::Bool(a), Lit::Bool(b)) => Some(a.cmp(&b)),
        (
            Lit::AbstractLiteral(AbstractLiteral::Matrix(a, _)),
            Lit::AbstractLiteral(AbstractLiteral::Matrix(b, _)),
        ) => Some(super::literals::matrix_order(&a, &b)),
        _ => None,
    }
}

/// Apply a comparison to pairs of atoms and the lengths of both lists.
fn atoms_pairs_op<T, A>(a: &[Atom], b: &[Atom], f: PairsCallback<T, A>) -> Option<A>
where
    T: TryFrom<Atom>,
{
    let lit_pairs = Iterator::zip(a.iter(), b.iter())
        .map(|(a, b)| Some((a.clone().try_into().ok()?, b.clone().try_into().ok()?)))
        .collect::<Option<Vec<(T, T)>>>()?;
    Some(f(lit_pairs, (a.len(), b.len())))
}

pub fn opt_vec_op<T, A>(f: fn(Vec<T>) -> Option<A>, a: &[Expr]) -> Option<A>
where
    T: TryFrom<Lit>,
{
    let a = a.iter().map(unwrap_expr).collect::<Option<Vec<T>>>()?;
    f(a)
}

pub fn opt_vec_lit_op<T, A>(f: fn(Vec<T>) -> Option<A>, a: &Expr) -> Option<A>
where
    T: TryFrom<Lit>,
{
    f(eval_list_items(a)?)
}

#[allow(dead_code)]
pub fn flat_op<T, A>(f: fn(Vec<T>, T) -> A, a: &[Expr], b: &Expr) -> Option<A>
where
    T: TryFrom<Lit>,
{
    let a = a.iter().map(unwrap_expr).collect::<Option<Vec<T>>>()?;
    let b = unwrap_expr::<T>(b)?;
    Some(f(a, b))
}

pub fn unwrap_expr<T: TryFrom<Lit>>(expr: &Expr) -> Option<T> {
    let c = eval_constant(expr)?;
    TryInto::<T>::try_into(c).ok()
}

/// Evaluate the elements of a constant aggregate operand.
pub(super) fn eval_list_items<T>(expr: &Expr) -> Option<Vec<T>>
where
    T: TryFrom<Lit>,
{
    if let Some((items, _)) = expr.unwrap_matrix_unchecked_ref() {
        return items.iter().map(unwrap_expr).collect();
    }

    let collection = eval_constant(expr)?;
    constant_collection_items(collection)?
        .into_iter()
        .map(TryInto::try_into)
        .collect::<Result<Vec<_>, _>>()
        .ok()
}

/// Collect constant results in the same form as the selected expander.
fn eval_constant_comprehension(comprehension: &Comprehension) -> Option<Lit> {
    checked_comprehension(comprehension).ok().flatten()
}

/// Check constant mappings, parts and cycles before normalisation can hide a conflict.
/// A decision-valued result has to wait for rewriting.
pub(crate) fn checked_comprehension(comprehension: &Comprehension) -> anyhow::Result<Option<Lit>> {
    let mut values = Vec::new();
    if visit_comprehension_bindings(comprehension, 0, false, &mut |entry| {
        values.push(eval_constant(entry)?);
        Some(())
    })
    .is_none()
    {
        return Ok(None);
    }
    let Some(collection) = comprehension.kind.collect_literals(values) else {
        return Ok(None);
    };
    match &collection {
        AbstractLiteral::Function(entries) => validate_mappings(entries.clone())?,
        AbstractLiteral::Partition(parts) => validate_parts(parts.clone())?,
        AbstractLiteral::Permutation(cycles) => {
            validate_points(cycles.iter().flatten().cloned().collect())?
        }
        _ => {}
    }
    Ok(Some(Lit::AbstractLiteral(collection)))
}

/// Visit qualifiers in order with the current generator values in scope.
pub(super) fn visit_comprehension_bindings(
    comprehension: &Comprehension,
    qualifier_index: usize,
    include_possible_rows: bool,
    visit: &mut impl FnMut(&Expr) -> Option<()>,
) -> Option<()> {
    visit_qualifiers(
        comprehension,
        qualifier_index,
        include_possible_rows,
        &mut |value| match value {
            ComprehensionValue::Source(_) => Some(()),
            ComprehensionValue::Row(expr) => visit(expr),
        },
    )
}

enum ComprehensionValue<'a> {
    Source(&'a Expr),
    Row(&'a Expr),
}

/// A generator source must have a value. Only evaluate the body of
/// rows that survive the pattern and all remaining guards. For min/max,
/// only a completed traversal can establish that no row matched.
fn comprehension_failure(comp: &Comprehension, needs_row: bool) -> bool {
    let mut empty = true;
    let mut failed = false;
    let complete = visit_qualifiers(comp, 0, false, &mut |value| {
        let expr = match value {
            ComprehensionValue::Source(expr) => expr,
            ComprehensionValue::Row(expr) => {
                empty = false;
                expr
            }
        };
        failed = constant_undefined(expr);
        (!failed).then_some(())
    });
    failed || (needs_row && complete.is_some() && empty)
}

fn visit_qualifiers(
    comprehension: &Comprehension,
    qualifier_index: usize,
    include_possible_rows: bool,
    visit: &mut impl FnMut(ComprehensionValue<'_>) -> Option<()>,
) -> Option<()> {
    if qualifier_index == comprehension.qualifiers.len() {
        return visit(ComprehensionValue::Row(&comprehension.return_expression));
    }

    let next = |visit: &mut _| {
        visit_qualifiers(
            comprehension,
            qualifier_index + 1,
            include_possible_rows,
            visit,
        )
    };
    match &comprehension.qualifiers[qualifier_index] {
        ComprehensionQualifier::Generator { ptr } => {
            let domain = ptr.domain()?;
            let generator_values = domain
                .resolve()
                .and_then(|x| x.values())
                .ok()?
                .collect_vec();

            for value in generator_values {
                with_temporary_quantified_binding(ptr, &value, || next(visit))?;
            }
        }
        ComprehensionQualifier::ExpressionGenerator { ptr } => {
            // clone immediately so the read lock guard is dropped
            let expr = ptr.as_quantified_expr()?.clone();
            visit(ComprehensionValue::Source(&expr))?;
            let generator_values = generator_values_from_expr(&expr)?;

            for value in generator_values {
                with_temporary_quantified_binding(ptr, &value, || next(visit))?;
            }
        }
        // References evaluate the local declaration lazily under the current bindings.
        ComprehensionQualifier::Letting { .. } => next(visit)?,
        ComprehensionQualifier::Condition(condition) => {
            // A later independent filter may discard this row. In particular
            // solve(Even(i),sat), i%2=0 must not run a solver on odd inputs.
            // Stop at the next binder, whose value we do not have yet.
            let rest = &comprehension.qualifiers[qualifier_index + 1..];
            if (matches!(rest.first(), Some(ComprehensionQualifier::Condition(_)))
                || matches!(condition, Expr::And(..)))
                && condition.depends_on_module()
            {
                let excludes =
                    |e: &Expr| !e.depends_on_module() && eval_constant(e) == Some(Lit::Bool(false));
                if let Expr::And(_, terms) = condition
                    && terms
                        .unwrap_list_ref()
                        .is_some_and(|xs| xs.iter().any(excludes))
                {
                    return Some(());
                }
                for q in rest {
                    let ComprehensionQualifier::Condition(other) = q else {
                        break;
                    };
                    if excludes(other) {
                        return Some(());
                    }
                }
            }
            match eval_constant(condition) {
                Some(Lit::Bool(false)) => {}
                None if !include_possible_rows => return None,
                Some(Lit::Bool(true)) | None => next(visit)?,
                _ => return None,
            }
        }
    }

    Some(())
}

/// Values for a constant collection expression used during constant folding.
///
/// This does not enumerate decision-variable domains; quantification over decisions is not
/// unrolled here.
pub fn generator_values_from_expr(expr: &Expr) -> Option<Vec<Lit>> {
    generator_values_from_literal(eval_constant(expr)?)
}

/// Use the same elements for constant generators and collection conversions.
fn generator_values_from_literal(literal: Lit) -> Option<Vec<Lit>> {
    match literal {
        Lit::AbstractLiteral(AbstractLiteral::Sequence(values)) => values
            .into_iter()
            .enumerate()
            .map(|(index, value)| {
                let position = i32::try_from(index.checked_add(1)?).ok()?;
                Some(Lit::AbstractLiteral(AbstractLiteral::Tuple(vec![
                    position.into(),
                    value,
                ])))
            })
            .collect(),
        Lit::AbstractLiteral(AbstractLiteral::Function(entries)) => Some(
            super::distinct_mappings(entries)
                .ok()?
                .into_iter()
                .map(|(key, value)| Lit::AbstractLiteral(AbstractLiteral::Tuple(vec![key, value])))
                .collect(),
        ),
        Lit::AbstractLiteral(AbstractLiteral::Partition(parts)) => {
            validate_disjoint_parts(&parts).ok()?;
            let mut values: Vec<_> = parts
                .into_iter()
                .map(|part| Lit::AbstractLiteral(AbstractLiteral::Set(part)))
                .collect();
            values.sort_by(Lit::essence_cmp);
            Some(values)
        }
        Lit::AbstractLiteral(AbstractLiteral::Relation(rows)) => {
            let mut values: Vec<_> = rows
                .into_iter()
                .map(|row| Lit::AbstractLiteral(AbstractLiteral::Tuple(row)))
                .collect();
            values.sort_by(Lit::essence_cmp);
            Some(values)
        }
        other => constant_collection_items(other),
    }
}

/// Take the elements of a set, multiset, tuple or matrix literal.
fn constant_collection_items(lit: Lit) -> Option<Vec<Lit>> {
    match lit {
        Lit::AbstractLiteral(
            AbstractLiteral::Set(values)
            | AbstractLiteral::MSet(values)
            | AbstractLiteral::Tuple(values)
            | AbstractLiteral::Matrix(values, _),
        ) => Some(values),
        _ => None,
    }
}

fn with_temporary_quantified_binding<T>(
    quantified: &crate::ast::DeclarationPtr,
    value: &Lit,
    f: impl FnOnce() -> Option<T>,
) -> Option<T> {
    let mut targets = vec![quantified.clone()];
    if let DeclarationKind::Quantified(inner) = &*quantified.kind()
        && let Some(generator) = inner.generator()
    {
        targets.push(generator.clone());
    }

    let mut originals = Vec::with_capacity(targets.len());
    for mut target in targets {
        let old_kind = target.replace_kind(DeclarationKind::TemporaryValueLetting(Expr::Atomic(
            Metadata::new(),
            Atom::Literal(value.clone()),
        )));
        originals.push((target, old_kind));
    }

    let result = f();

    for (mut target, old_kind) in originals.into_iter().rev() {
        let _ = target.replace_kind(old_kind);
    }

    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::matrix_expr;

    fn int_lit(value: i32) -> Expr {
        Expr::Atomic(Metadata::new(), Atom::Literal(Lit::Int(value)))
    }

    fn bool_lit(value: bool) -> Expr {
        Expr::Atomic(Metadata::new(), Atom::Literal(Lit::Bool(value)))
    }

    fn variant_lit(alternative: &str, value: Expr) -> Expr {
        Expr::AbstractLiteral(
            Metadata::new(),
            AbstractLiteral::Variant(Moo::new(Field {
                name: crate::ast::Name::user(alternative),
                value,
            })),
        )
    }

    fn root(exprs: Vec<Expr>) -> Expr {
        Expr::Root(Metadata::new(), exprs)
    }

    #[test]
    fn integer_aggregates_fold_only_representable_results() {
        let sum = |values| Expr::Sum(Metadata::new(), Moo::new(values));
        assert_eq!(
            eval_constant(&sum(matrix_expr![int_lit(i32::MAX), int_lit(1)])),
            None
        );
        assert_eq!(
            eval_constant(&sum(matrix_expr![
                int_lit(i32::MAX),
                int_lit(1),
                int_lit(-1)
            ])),
            Some(Lit::Int(i32::MAX))
        );
        assert_eq!(checked_integer_product([65536, 65536]), None);
        assert_eq!(
            checked_integer_product([i32::MAX; 6].into_iter().chain([0])),
            Some(0)
        );
    }

    #[test]
    fn flattened_integer_constraints_use_mathematical_arithmetic() {
        let atom = |value| Atom::Literal(Lit::Int(value));
        let leq = Expr::FlatSumLeq(
            Metadata::new(),
            vec![atom(i32::MAX), atom(1)],
            atom(i32::MAX),
        );
        assert_eq!(eval_constant(&leq), Some(Lit::Bool(false)));
        let pow = Expr::MinionPow(
            Metadata::new(),
            atom(2).into(),
            atom(3).into(),
            atom(8).into(),
        );
        assert_eq!(eval_constant(&pow), Some(Lit::Bool(true)));
    }

    /// Traversal must see the atoms in order and evaluation must keep their weights.
    #[test]
    fn weighted_sums_keep_coefficients_with_their_atoms() {
        use crate::ast::WeightedTerm;
        use uniplate::Biplate;

        let atom = |value| Atom::Literal(Lit::Int(value));
        let terms = vec![
            WeightedTerm {
                coefficient: i32::MAX,
                atom: atom(3),
            },
            WeightedTerm {
                coefficient: -2,
                atom: atom(-5),
            },
        ];
        let total = Moo::new(atom(0));
        let leq = Expr::FlatWeightedSumLeq(Metadata::new(), terms.clone(), total.clone());
        let geq = Expr::FlatWeightedSumGeq(Metadata::new(), terms, total);
        assert_eq!(
            Biplate::<Atom>::children_bi(&leq),
            [atom(3), atom(-5), atom(0)]
        );
        assert_eq!(eval_constant(&leq), Some(Lit::Bool(false)));
        assert_eq!(eval_constant(&geq), Some(Lit::Bool(true)));
    }

    #[test]
    fn evaluates_active_on_variant_literals() {
        let variant = Moo::new(variant_lit("value", int_lit(2)));
        let active = Expr::Active(
            Metadata::new(),
            variant.clone(),
            crate::ast::Name::user("value"),
        );
        let inactive = Expr::Active(Metadata::new(), variant, crate::ast::Name::user("flag"));

        assert_eq!(eval_constant(&active), Some(Lit::Bool(true)));
        assert_eq!(eval_constant(&inactive), Some(Lit::Bool(false)));
        assert!(run_partial_evaluator_local(&active).is_ok());

        let field = Expr::RecordField(
            Metadata::new(),
            Moo::new(variant_lit("value", int_lit(2))),
            crate::ast::Name::user("value"),
        );
        assert_eq!(eval_constant(&field), Some(Lit::Int(2)));
    }

    #[test]
    fn local_root_partial_eval_strips_true_constraints() {
        let expr = root(vec![bool_lit(true), int_lit(1)]);
        let Expr::Root(_, exprs) = &expr else {
            crate::bug!("expected root");
        };
        let normalised = normalise_root_constraints_local(exprs).unwrap();
        assert_eq!(normalised, root(vec![int_lit(1)]));
    }

    #[test]
    fn local_root_partial_eval_propagates_false() {
        let expr = root(vec![bool_lit(false), int_lit(1)]);
        let Expr::Root(_, exprs) = &expr else {
            crate::bug!("expected root");
        };
        let normalised = normalise_root_constraints_local(exprs).unwrap();
        assert_eq!(normalised, root(vec![bool_lit(false)]));
    }

    #[test]
    fn deep_root_normalisation_folds_ground_constraint() {
        let expr = root(vec![Expr::Sum(
            Metadata::new(),
            Moo::new(matrix_expr![int_lit(1), int_lit(2), int_lit(3)]),
        )]);
        let normalised = normalise_root_constraints_deep(&expr).unwrap();
        assert_eq!(normalised, root(vec![int_lit(6)]));
    }

    #[test]
    fn deep_root_normalisation_applies_partial_eval_steps() {
        let expr = root(vec![Expr::Or(
            Metadata::new(),
            Moo::new(matrix_expr![bool_lit(false), int_lit(1)]),
        )]);
        let normalised = normalise_root_constraints_deep(&expr).unwrap();
        assert_eq!(
            normalised,
            root(vec![Expr::Or(
                Metadata::new(),
                Moo::new(matrix_expr![int_lit(1)]),
            )])
        );
    }

    #[test]
    fn selective_deep_root_normalisation_skips_solver_flat_constraints() {
        let flat = Expr::FlatProductEq(
            Metadata::new(),
            Moo::new(Atom::Literal(Lit::Int(1))),
            Moo::new(Atom::Literal(Lit::Int(2))),
            Moo::new(Atom::Literal(Lit::Int(3))),
        );
        let expr = root(vec![bool_lit(true), flat]);
        assert!(normalise_root_constraints_deep(&expr).is_none());
    }

    #[test]
    fn deep_root_normalisation_terminates_on_already_folded_constraint() {
        let expr = root(vec![int_lit(5)]);
        assert!(normalise_root_constraints_deep(&expr).is_none());
    }

    #[test]
    fn local_evaluator_normalisation_terminates_on_already_folded_literal() {
        let expr = int_lit(5);
        assert!(normalise_evaluator_local(&expr).is_none());
    }

    #[test]
    fn constant_set_cardinality_is_folded() {
        let set = Expr::Atomic(
            Metadata::new(),
            Atom::Literal(Lit::AbstractLiteral(AbstractLiteral::Set(vec![
                Lit::Int(1),
                Lit::Int(2),
            ]))),
        );
        let cardinality = Expr::Card(Metadata::new(), Moo::new(set));

        assert_eq!(eval_constant(&cardinality), Some(Lit::Int(2)));
    }

    #[test]
    fn constant_set_duplicates_are_normalised_before_cardinality() {
        let literal = Lit::AbstractLiteral(AbstractLiteral::Set(vec![1.into(), 1.into()]));
        let atomic = Expr::from(literal);
        let expression = Expr::AbstractLiteral(
            Metadata::new(),
            AbstractLiteral::Set(vec![1.into(), 1.into()]),
        );
        for set in [atomic, expression] {
            let cardinality = Expr::Card(Metadata::new(), Moo::new(set));
            assert_eq!(eval_constant(&cardinality), Some(Lit::Int(1)));
        }
        let multiset = Expr::from(Lit::AbstractLiteral(AbstractLiteral::MSet(vec![
            1.into(),
            1.into(),
        ])));
        assert_eq!(
            eval_constant(&Expr::Card(Metadata::new(), Moo::new(multiset))),
            Some(Lit::Int(2))
        );
    }

    #[test]
    fn constant_set_minimum_and_maximum_are_folded() {
        let set = Expr::from(Lit::AbstractLiteral(AbstractLiteral::Set(vec![
            Lit::Int(4),
            Lit::Int(1),
            Lit::Int(3),
        ])));

        assert_eq!(
            eval_constant(&Expr::Min(Metadata::new(), Moo::new(set.clone()))),
            Some(Lit::Int(1))
        );
        assert_eq!(
            eval_constant(&Expr::Max(Metadata::new(), Moo::new(set))),
            Some(Lit::Int(4))
        );
    }

    #[test]
    fn constant_set_membership_supports_composite_values() {
        let member =
            Lit::AbstractLiteral(AbstractLiteral::Tuple(vec![Lit::Bool(true), Lit::Int(2)]));
        let set = Lit::AbstractLiteral(AbstractLiteral::Set(vec![member.clone()]));
        let membership = Expr::In(
            Metadata::new(),
            Moo::new(Expr::from(member)),
            Moo::new(Expr::from(set)),
        );

        assert_eq!(eval_constant(&membership), Some(Lit::Bool(true)));
    }

    /// A key with two different images has no constant function to iterate over.
    #[test]
    fn conflicting_function_generator_entries() {
        let function = Lit::AbstractLiteral(AbstractLiteral::Function(vec![
            (1.into(), 2.into()),
            (1.into(), 3.into()),
        ]));
        assert_eq!(generator_values_from_expr(&Expr::from(function)), None);
    }

    #[test]
    fn function_equality_and_relation_membership_ignore_mapping_order() {
        let function = |pairs: &[(i32, i32)]| {
            Lit::AbstractLiteral(AbstractLiteral::Function(
                pairs.iter().map(|&(k, v)| (k.into(), v.into())).collect(),
            ))
        };
        let original = function(&[(1, 2), (3, 4)]);
        let relation =
            Lit::AbstractLiteral(AbstractLiteral::Relation(vec![vec![original.clone()]]));
        for (candidate, expected) in [
            (function(&[(3, 4), (1, 2)]), true),
            (function(&[(3, 2), (1, 4)]), false),
            (function(&[(1, 2)]), false),
        ] {
            let eq = Expr::Eq(
                Metadata::new(),
                Moo::new(original.clone().into()),
                Moo::new(candidate.clone().into()),
            );
            let tuple = Lit::AbstractLiteral(AbstractLiteral::Tuple(vec![candidate]));
            let membership = Expr::In(
                Metadata::new(),
                Moo::new(tuple.into()),
                Moo::new(relation.clone().into()),
            );
            assert_eq!(eval_constant(&eq), Some(Lit::Bool(expected)));
            assert_eq!(eval_constant(&membership), Some(Lit::Bool(expected)));
        }
    }

    #[test]
    fn constant_equality_supports_composite_values() {
        let tuple = Lit::AbstractLiteral(AbstractLiteral::Tuple(vec![Lit::Int(1), Lit::Int(3)]));
        let equal = Expr::Eq(
            Metadata::new(),
            Moo::new(Expr::from(tuple.clone())),
            Moo::new(Expr::from(tuple)),
        );
        let unequal = Expr::Neq(
            Metadata::new(),
            Moo::new(Expr::from(Lit::AbstractLiteral(AbstractLiteral::Tuple(
                vec![Lit::Int(1), Lit::Int(3)],
            )))),
            Moo::new(Expr::from(Lit::AbstractLiteral(AbstractLiteral::Tuple(
                vec![Lit::Int(1), Lit::Int(4)],
            )))),
        );

        assert_eq!(eval_constant(&equal), Some(Lit::Bool(true)));
        assert_eq!(eval_constant(&unequal), Some(Lit::Bool(true)));

        let set_equality = Expr::Eq(
            Metadata::new(),
            Moo::new(Expr::from(Lit::AbstractLiteral(AbstractLiteral::Set(
                vec![Lit::Int(1), Lit::Int(2)],
            )))),
            Moo::new(Expr::from(Lit::AbstractLiteral(AbstractLiteral::Set(
                vec![Lit::Int(2), Lit::Int(1)],
            )))),
        );
        assert_eq!(eval_constant(&set_equality), Some(Lit::Bool(true)));
    }

    #[test]
    fn finish_root_normalisation_applies_local_root_rules() {
        let expr = root(vec![bool_lit(true), int_lit(1)]);
        let normalised = finish_root_evaluator_normalisation(&expr).unwrap();
        assert_eq!(normalised, root(vec![int_lit(1)]));
    }

    #[test]
    fn selective_deep_only_constraint_folds_target_index() {
        let ground = Expr::Sum(
            Metadata::new(),
            Moo::new(matrix_expr![int_lit(1), int_lit(2), int_lit(3)]),
        );
        let untouched = Expr::Sum(
            Metadata::new(),
            Moo::new(matrix_expr![int_lit(4), int_lit(5)]),
        );
        let expr = root(vec![ground, untouched.clone()]);
        let normalised = normalise_root_selective_deep_expr(&expr, Some(0)).unwrap();
        assert_eq!(normalised, root(vec![int_lit(6), untouched]));
    }

    #[test]
    fn finish_root_normalisation_flattens_top_level_and() {
        let expr = root(vec![Expr::And(
            Metadata::new(),
            Moo::new(matrix_expr![bool_lit(true), int_lit(1), int_lit(2)]),
        )]);
        let normalised = finish_root_evaluator_normalisation(&expr).unwrap();
        assert_eq!(normalised, root(vec![int_lit(1), int_lit(2)]));
    }

    fn permutation_lit(cycles: Vec<Vec<Expr>>) -> Expr {
        Expr::AbstractLiteral(Metadata::new(), AbstractLiteral::Permutation(cycles))
    }

    #[test]
    fn evaluates_image_on_a_permutation_literal_moved_point() {
        let p = Moo::new(permutation_lit(vec![
            vec![int_lit(1), int_lit(3), int_lit(5)],
            vec![int_lit(2), int_lit(4)],
        ]));
        let image_1 = Expr::Image(Metadata::new(), p.clone(), Moo::new(int_lit(1)));
        let image_3 = Expr::Image(Metadata::new(), p.clone(), Moo::new(int_lit(3)));
        let image_5 = Expr::Image(Metadata::new(), p.clone(), Moo::new(int_lit(5)));
        let image_2 = Expr::Image(Metadata::new(), p.clone(), Moo::new(int_lit(2)));
        let image_4 = Expr::Image(Metadata::new(), p, Moo::new(int_lit(4)));

        assert_eq!(eval_constant(&image_1), Some(Lit::Int(3)));
        assert_eq!(eval_constant(&image_3), Some(Lit::Int(5)));
        assert_eq!(eval_constant(&image_5), Some(Lit::Int(1)));
        assert_eq!(eval_constant(&image_2), Some(Lit::Int(4)));
        assert_eq!(eval_constant(&image_4), Some(Lit::Int(2)));
    }

    #[test]
    fn evaluates_image_on_a_permutation_literal_fixed_point() {
        let p = Moo::new(permutation_lit(vec![vec![int_lit(1), int_lit(2)]]));
        let image_3 = Expr::Image(Metadata::new(), p, Moo::new(int_lit(3)));

        // 3 is not mentioned in any cycle, so it is an implicit fixed point.
        assert_eq!(eval_constant(&image_3), Some(Lit::Int(3)));
    }
}
