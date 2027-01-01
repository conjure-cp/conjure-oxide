//! Evaluate solution fields after binding the decisions. During rewriting
//! these operations have dedicated rules, including rules which can avoid
//! enumerating an existential generator altogether.

use super::{
    constant_graph, constant_partition, constant_set_is_subset, equal_constant_literals,
    eval_constant, eval_constant_set, eval_list_items, inverse_permutation, literal_graph,
};
use crate::ast::{
    AbstractLiteral, EssenceValue, EssenceValueMap, EssenceValueSet, Expression as Expr,
    Literal as Lit, distinct_mappings,
};
use itertools::Itertools as _;
use std::cell::Cell;

// Recursive evaluation goes through aliases, domains and comprehension
// bindings. Scope the extra operations to this synchronous evaluation,
// suspending them while a nested query runs its own rewriter.
thread_local! {
    static SOLUTION: Cell<bool> = const { Cell::new(false) };
}

pub(super) fn active() -> bool {
    SOLUTION.get()
}

pub(in crate::ast) fn with_solution_evaluation<T>(enabled: bool, f: impl FnOnce() -> T) -> T {
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            SOLUTION.set(self.0);
        }
    }
    let _guard = Restore(SOLUTION.replace(enabled));
    f()
}

/// Evaluate a solution field after substituting the reconstructed decisions.
pub fn eval_solution(expr: &Expr) -> Option<Lit> {
    with_solution_evaluation(true, || eval_constant(expr))
}

pub(super) fn evaluate(expr: &Expr) -> Option<Lit> {
    if !active() {
        return None;
    }
    match expr {
        Expr::Table(_, inputs, rows) | Expr::NegativeTable(_, inputs, rows) => {
            let found = constant_table(inputs, rows, false)?;
            Some(Lit::Bool(found != matches!(expr, Expr::NegativeTable(..))))
        }
        Expr::ShortTable(_, inputs, rows) => constant_table(inputs, rows, true).map(Lit::Bool),
        Expr::Inverse(_, f, g) => {
            let f = eval_constant(f)?;
            if matches!(f, Lit::AbstractLiteral(AbstractLiteral::Permutation(_))) {
                return equal_constant_literals(&inverse_permutation(f)?, &eval_constant(g)?)
                    .map(Lit::Bool);
            }
            let reversed = distinct_mappings(literal_graph(f)?)
                .ok()?
                .into_iter()
                .map(|(key, value)| (value, key))
                .collect();
            let other = distinct_mappings(constant_graph(g)?).ok()?;
            let reversed = Lit::from(AbstractLiteral::Function(reversed));
            Some(Lit::Bool(
                reversed.essence_eq(&AbstractLiteral::Function(other).into()),
            ))
        }
        Expr::Compose(_, g, h) => compose_permutations(eval_constant(g)?, eval_constant(h)?),
        Expr::Apart(_, elements, p) | Expr::Together(_, elements, p) => {
            let elements = eval_constant_set(elements)?;
            let parts = constant_partition(p)?;
            let same = parts
                .iter()
                .any(|part| constant_set_is_subset(&elements, part, false));
            if matches!(expr, Expr::Together(..)) {
                return Some(Lit::Bool(same));
            }
            // Missing participants make both predicates false.
            let participants = parts.into_iter().flatten().collect_vec();
            Some(Lit::Bool(
                !same && constant_set_is_subset(&elements, &participants, false),
            ))
        }
        Expr::Participants(_, p) => {
            let parts = constant_partition(p)?;
            Some(AbstractLiteral::Set(parts.into_iter().flatten().collect()).into())
        }
        _ => None,
    }
}

/// Table inputs and full rows are ordered. A short row constrains only
/// the one-based positions in the graph of its partial function.
fn constant_table(inputs: &Expr, rows: &Expr, short: bool) -> Option<bool> {
    fn ordered(row: Lit) -> Option<Vec<Lit>> {
        match row {
            Lit::AbstractLiteral(
                AbstractLiteral::Sequence(values) | AbstractLiteral::Matrix(values, _),
            ) => Some(values),
            _ => None,
        }
    }

    let inputs = ordered(eval_constant(inputs)?)?;
    let mut found = false;
    for row in eval_list_items::<Lit>(rows)? {
        if short {
            let Lit::AbstractLiteral(AbstractLiteral::Function(entries)) = row else {
                return None;
            };
            let mut matches = true;
            for (position, value) in distinct_mappings(entries).ok()? {
                let Lit::Int(position) = position else {
                    return None;
                };
                let index = usize::try_from(position.checked_sub(1)?).ok()?;
                matches &= inputs.get(index)?.essence_eq(&value);
            }
            found |= matches;
        } else {
            let row = ordered(row)?;
            if row.len() != inputs.len() {
                return None;
            }
            found |= Lit::slice_essence_eq(&inputs, &row);
        }
    }
    Some(found)
}

/// Apply h then g on the union of their supports. A point omitted
/// from one operand is fixed by that operand.
fn compose_permutations(g: Lit, h: Lit) -> Option<Lit> {
    fn successors(value: &Lit) -> Option<EssenceValueMap<'_, &Lit>> {
        let Lit::AbstractLiteral(AbstractLiteral::Permutation(cycles)) = value else {
            return None;
        };
        let mut map = EssenceValueMap::new();
        for cycle in cycles {
            for (key, next) in cycle.iter().zip(cycle.iter().cycle().skip(1)) {
                if map.insert(key.into(), next).is_some() {
                    return None;
                }
            }
        }
        Some(map)
    }

    let g = successors(&g)?;
    let h = successors(&h)?;
    let points: EssenceValueSet = g.keys().chain(h.keys()).cloned().collect();
    let domain = points.iter().map(|x| x.as_ref().clone()).collect_vec();
    let pairs = points.iter().map(|x| {
        let y = h.get(x).copied().unwrap_or(x.as_ref());
        let z = g.get(&EssenceValue::from(y)).copied().unwrap_or(y);
        (x.as_ref(), z)
    });
    Lit::permutation_from_mapping(&domain, pairs)
}
