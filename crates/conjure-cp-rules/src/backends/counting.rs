//! Matrix operands and occurrence comparisons shared by SAT and Minion.
use conjure_cp::ast::ac_operators::ACOperatorKind;
use conjure_cp::ast::categories::{Category, CategoryOf};
use conjure_cp::ast::comprehension::Comprehension;
use conjure_cp::ast::eval::{
    function_literal_guards, function_mappings, global_cardinality_values, mapping_agreement,
    negative_occurrence_bound,
};
use conjure_cp::ast::{
    AbstractLiteral, Atom, Expression as Expr, GroundDomain, Metadata, Moo, PartialityAttr,
    ReturnType, SymbolTable, Typeable,
};
use conjure_cp::into_matrix_expr;
use conjure_cp::rule_engine::{
    ApplicationError::RuleNotApplicable, ApplicationResult, RuleEffect, register_rule,
};

/// Matrix entries in index order, ignoring the index domain and expanding `flatten(...)`.
pub(super) fn matrix_entries(expression: &Expr) -> Option<Vec<Expr>> {
    let expression = crate::shared::utils::table_operand(expression);
    if let Expr::Flatten(_, None, inner) = expression {
        fn leaves(expression: &Expr, output: &mut Vec<Expr>) -> Option<()> {
            let expression = crate::shared::utils::table_operand(expression);
            if let Some((entries, _)) = expression.clone().unwrap_matrix_unchecked() {
                for entry in entries {
                    leaves(&entry, output)?;
                }
            } else if matches!(expression.return_type(), ReturnType::Matrix(_)) {
                return None;
            } else {
                output.push(expression);
            }
            Some(())
        }
        let (entries, _) = crate::shared::utils::table_operand(&inner).unwrap_matrix_unchecked()?;
        let mut output = vec![];
        for entry in entries {
            leaves(&entry, &mut output)?;
        }
        Some(output)
    } else {
        expression
            .unwrap_matrix_unchecked()
            .map(|(entries, _)| entries)
    }
}

/// Use equality for keys or bounds outside Minion's native occurrence constraints.
/// `atLeast([x,y], function(v --> n)) ~~> sum([toInt(x=v), toInt(y=v)]) >= n`
/// for a decision bound, a non-integer key or a large span of input values.
#[register_rule("Minion", 4040, [AtMost, AtLeast, GlobalCardinality])]
fn decision_occurrence_bounds(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let (Expr::AtMost(_, xs, f) | Expr::AtLeast(_, xs, f) | Expr::GlobalCardinality(_, xs, f)) =
        expr
    else {
        return Err(RuleNotApplicable);
    };
    if !expr.is_safe_resolving_lettings() {
        return Err(RuleNotApplicable);
    }
    if let Some(entries) = function_mappings(f) {
        let integer_keys = entries
            .iter()
            .all(|(key, _)| key.try_return_type() == Some(ReturnType::Int));
        let native = if matches!(expr, Expr::GlobalCardinality(..)) {
            entries
                .iter()
                .all(|(key, _)| key.category_of() != Category::Decision)
        } else {
            f.category_of() != Category::Decision
        };
        if integer_keys
            && native
            && !matrix_entries(xs).is_some_and(|inputs| super::minion::matching_too_large(&inputs))
        {
            return Err(RuleNotApplicable);
        }
    }
    compare_occurrences(expr, None)
}

/// Read a comprehension through value lettings without holding the binding during expansion.
pub(super) fn as_comprehension(expr: &Expr) -> Option<Moo<Comprehension>> {
    expr.with_resolved(|source| match source {
        Expr::Comprehension(_, comp) => Some(comp.clone()),
        _ => None,
    })
    .flatten()
}

/// Count selected inputs and enforce only the selected bounds.
/// `atLeast([x | x <- xs, g], function(v --> n)) ~~> sum([toInt(x=v) | x <- xs, g]) >= n`.
/// `atMost(xs, function(i --> n | i : int(1..2), g(i))) ~~> and([g(i) -> atMost(xs, function(i --> n)) | i : int(1..2)])`.
#[register_rule("Minion", 1997, [AtMost, AtLeast, GlobalCardinality])]
fn filtered_occurrences(expr: &Expr, symbols: &SymbolTable) -> ApplicationResult {
    use crate::passes::comprehensions::expansion::expand_guarded_entries;

    let (vars, bounds, make): (_, _, fn(_, _, _) -> _) = match expr {
        Expr::AtMost(_, vars, bounds) => (vars, bounds, Expr::AtMost),
        Expr::AtLeast(_, vars, bounds) => (vars, bounds, Expr::AtLeast),
        Expr::GlobalCardinality(_, vars, bounds) => (vars, bounds, Expr::GlobalCardinality),
        _ => return Err(RuleNotApplicable),
    };
    // A slice can be partial. The guarded entries carry its source checks.
    if let Some(comp) = as_comprehension(bounds) {
        // The checks below establish agreement between active mappings.
        if !comp.return_expression.is_safe_resolving_lettings()
            || !vars.is_safe_resolving_lettings()
        {
            return Err(RuleNotApplicable);
        }
        let mut symbols = symbols.clone();
        let entries = expand_guarded_entries(&comp, &mut symbols).ok_or(RuleNotApplicable)?;
        let mappings = entries
            .into_iter()
            .map(|[guard, pair]| {
                let [key, image] = pair.tuple_entries()?.try_into().ok()?;
                Some((guard, (key, image)))
            })
            .collect::<Option<Vec<_>>>()
            .ok_or(RuleNotApplicable)?;
        let mut checks = Vec::new();
        for (i, (guard, mapping)) in mappings.iter().enumerate() {
            // Distinct iterations may produce the same key. Check the function
            // condition only when both mappings are present.
            for (other_guard, other) in &mappings[..i] {
                if let Some(agree) = mapping_agreement(mapping, other) {
                    let both = Expr::And(
                        Metadata::new(),
                        Moo::new(conjure_cp::matrix_expr![guard.clone(), other_guard.clone()]),
                    );
                    checks.push(Expr::Imply(
                        Metadata::new(),
                        Moo::new(both),
                        Moo::new(agree),
                    ));
                }
            }
        }
        for (guard, mapping) in mappings {
            let bound = make(
                Metadata::new(),
                vars.clone(),
                Moo::new(AbstractLiteral::Function(vec![mapping]).into()),
            );
            checks.push(Expr::Imply(
                Metadata::new(),
                Moo::new(guard),
                Moo::new(bound),
            ));
        }
        return Ok(RuleEffect::with_symbols(
            Expr::And(Metadata::new(), Moo::new(into_matrix_expr![checks])),
            symbols,
        ));
    }
    if !bounds.is_safe_resolving_lettings() {
        return Err(RuleNotApplicable);
    }
    compare_occurrences(expr, Some(symbols))
}

/// `atMost([x,y], function(v --> n)) ~~> sum([toInt(x=v), toInt(y=v)]) <= n`.
/// SAT encodes the resulting sums as cardinality or pseudo-Boolean constraints.
#[register_rule("SAT", 18500, [AtMost, AtLeast, GlobalCardinality, MinionGccWeak])]
fn occurrence_counts(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    compare_occurrences(expr, None)
}

/// Compare each occurrence count inside the original Boolean context.
fn compare_occurrences(expr: &Expr, filtered: Option<&SymbolTable>) -> ApplicationResult {
    use crate::passes::comprehensions::expansion::filtered_matrix_items;
    enum Inputs {
        Guarded(Vec<[Expr; 2]>),
        Entries(Vec<Expr>),
        Filtered(Moo<Comprehension>),
    }
    let entries = |expression: &Expr| matrix_entries(expression).ok_or(RuleNotApplicable);
    let mut conditions = Vec::new();
    let mut partial = None;
    let (vars, pairs) = match expr {
        Expr::AtMost(_, vars, f)
        | Expr::AtLeast(_, vars, f)
        | Expr::GlobalCardinality(_, vars, f) => {
            if let Some(pairs) = function_mappings(f) {
                if negative_occurrence_bound(&pairs).is_some() {
                    return Err(RuleNotApplicable);
                }
                if matches!(expr, Expr::GlobalCardinality(..)) {
                    global_cardinality_values(&pairs).map_err(|_| RuleNotApplicable)?;
                }
                conditions.extend(function_literal_guards(&pairs));
                (vars, pairs)
            } else {
                // Restriction narrows the candidate keys. Retain the definedness test
                // for partial functions even within that smaller domain.
                if !f
                    .with_resolved(|body| {
                        matches!(
                            body,
                            Expr::Atomic(_, Atom::Reference(_)) | Expr::Restrict(..)
                        )
                    })
                    .unwrap_or(false)
                {
                    return Err(RuleNotApplicable);
                }
                let (attrs, domain, _) = f
                    .domain_of()
                    .and_then(|d| d.as_function())
                    .ok_or(RuleNotApplicable)?;
                if attrs.partiality == PartialityAttr::Partial {
                    partial = Some(f);
                }
                let mappings = domain
                    .values()
                    .map_err(|_| RuleNotApplicable)?
                    .map(|value| {
                        let key = Expr::from(value);
                        let image = Expr::Image(Metadata::new(), f.clone(), Moo::new(key.clone()));
                        (key, image)
                    })
                    .collect();
                (vars, mappings)
            }
        }
        Expr::MinionGccWeak(_, vars, values, counts) => {
            let values = entries(values)?;
            let counts = entries(counts)?;
            if values.len() != counts.len() {
                return Err(RuleNotApplicable);
            }
            (vars, values.into_iter().zip(counts).collect())
        }
        _ => return Err(RuleNotApplicable),
    };
    let mut updated = None;
    let inputs = match filtered {
        Some(symbols) => {
            if let Some(comp) = as_comprehension(vars) {
                Inputs::Filtered(comp)
            } else {
                let matrix = filtered_matrix_items(vars, symbols).ok_or(RuleNotApplicable)?;
                conditions.extend(matrix.checks);
                updated = Some(matrix.symbols);
                Inputs::Guarded(matrix.items)
            }
        }
        None => Inputs::Entries(entries(vars)?),
    };
    let comparisons = pairs.into_iter().map(|(value, count)| {
        let value = Moo::new(value);
        let indicator = |var: Expr| {
            Expr::ToInt(
                Metadata::new(),
                Moo::new(Expr::Eq(Metadata::new(), Moo::new(var), value.clone())),
            )
        };
        let indicators = match &inputs {
            Inputs::Filtered(comp) => {
                let mut comp = comp.as_ref().clone();
                comp.return_expression = indicator(comp.return_expression);
                comp.skip_operator = Some(ACOperatorKind::Sum);
                Expr::Comprehension(Metadata::new(), Moo::new(comp))
            }
            Inputs::Guarded(items) => {
                let terms = items.iter().map(|[g, v]| {
                    ACOperatorKind::Sum.make_skip_operation(g.clone(), indicator(v.clone()))
                });
                into_matrix_expr!(terms.collect::<Vec<_>>())
            }
            Inputs::Entries(items) => {
                into_matrix_expr!(items.iter().cloned().map(indicator).collect::<Vec<_>>())
            }
        };
        let total = Moo::new(Expr::Sum(Metadata::new(), Moo::new(indicators)));
        let count = Moo::new(count);
        let comparison = match expr {
            Expr::AtMost(..) => Expr::Leq(Metadata::new(), total, count),
            Expr::AtLeast(..) => lower_bound(total, count),
            _ => Expr::Eq(Metadata::new(), total, count),
        };
        if let Some(function) = partial {
            let present = Expr::In(
                Metadata::new(),
                value,
                Moo::new(Expr::Defined(Metadata::new(), function.clone())),
            );
            Expr::Imply(Metadata::new(), Moo::new(present), Moo::new(comparison))
        } else {
            comparison
        }
    });
    conditions.extend(comparisons);
    if let Inputs::Filtered(comp) = inputs
        && let Some(defined) = entry_defined(&comp.return_expression)
    {
        // The Boolean comparison inside toInt turns an undefined entry into
        // a non-match. Require definedness under the same filters, even for
        // an empty list of values to count.
        let mut present = Moo::unwrap_or_clone(comp);
        present.return_expression = defined;
        present.skip_operator = Some(ACOperatorKind::And);
        conditions.push(Expr::And(
            Metadata::new(),
            Moo::new(Expr::Comprehension(Metadata::new(), Moo::new(present))),
        ));
    }
    let result = Expr::And(Metadata::new(), Moo::new(into_matrix_expr!(conditions)));
    Ok(match updated {
        Some(symbols) => RuleEffect::with_symbols(result, symbols),
        None => RuleEffect::pure(result),
    })
}

/// Only a lower bound could be satisfied by a negative count.
fn lower_bound(total: Moo<Expr>, count: Moo<Expr>) -> Expr {
    let lower = Expr::Geq(Metadata::new(), total, count.clone());
    if let Some(domain) = count.domain_of().and_then(|domain| domain.resolve().ok())
        && let GroundDomain::Int(ranges, _) = domain.as_ref()
        && ranges.iter().all(|r| r.int_bounds_with_defaults().0 >= 0)
    {
        return lower;
    }
    let valid = Expr::Geq(Metadata::new(), count, Moo::new(0.into()));
    Expr::And(
        Metadata::new(),
        Moo::new(conjure_cp::matrix_expr![valid, lower]),
    )
}

/// Under relational semantics, `x = x` tests definedness of a partial entry.
fn entry_defined(entry: &Expr) -> Option<Expr> {
    if entry.is_safe_resolving_lettings() {
        return None;
    }
    let value = Moo::new(entry.clone());
    Some(Expr::Eq(Metadata::new(), value.clone(), value))
}
