//! Selection and flattening when the rows have a common symbolic width.

use super::{FilteredMatrix, filtered_matrix, matrix_generator_items, protect};
use conjure_cp::{
    ast::{
        DeclarationPtr, Domain, Expression as Expr, Literal, Metadata, Moo, Range, Reference,
        ReturnType, SymbolTable, SymbolTablePtr, comprehension::ComprehensionBuilder,
        eval_constant, matrix,
    },
    essence_expr, into_matrix_expr,
    rule_engine::{
        ApplicationError::RuleNotApplicable, ApplicationResult, RuleEffect, register_rule,
    },
};

fn filtered(row: &Expr) -> bool {
    filtered_matrix(row, &mut Vec::new()).is_some()
}

/// Split a selection at the row boundary. With a fixed outer axis and
/// filtered rows, `[r,s][2,j] ~~> s[j]` and `[r,s][..,j] ~~> [r[j],s[j]]`.
/// `flatten([r,s])` takes the surviving cells in row order.
#[register_rule("Base", 8901, [UnsafeIndex, UnsafeSlice, SafeSlice, Flatten])]
fn select_filtered_rows(expr: &Expr, symbols: &SymbolTable) -> ApplicationResult {
    let (source, row, column) = match expr {
        Expr::UnsafeIndex(_, source, indices) => {
            let [r, c] = indices.as_slice() else {
                return Err(RuleNotApplicable);
            };
            (source, Some(r), Some(c))
        }
        Expr::UnsafeSlice(_, source, selectors) => {
            let [r, c] = selectors.as_slice() else {
                return Err(RuleNotApplicable);
            };
            (source, r.index(), c.index())
        }
        Expr::SafeSlice(_, source, indices) => {
            let [r, c] = indices.as_slice() else {
                return Err(RuleNotApplicable);
            };
            (source, r.as_ref(), c.as_ref())
        }
        Expr::Flatten(..) => {
            let cells = flattened(expr, symbols).ok_or(RuleNotApplicable)?;
            return as_list(cells);
        }
        _ => return Err(RuleNotApplicable),
    };
    let restrict = |value: Expr| {
        if let Expr::UnsafeSlice(_, _, selectors) = expr
            && let Some(range) = selectors.iter().find(|s| s.is_limited())
        {
            Expr::UnsafeSlice(Metadata::new(), Moo::new(value), vec![range.clone()])
        } else {
            value
        }
    };
    source
        .with_resolved(|source| {
            let (rows, axis) = source
                .unwrap_matrix_unchecked_ref()
                .ok_or(RuleNotApplicable)?;
            if rows.is_empty() || !rows.iter().all(filtered) {
                return Err(RuleNotApplicable);
            }
            if let Some(c) = column
                && row.and_then(eval_constant).is_none()
            {
                // One defined column label works for every row.
                let cells = rows
                    .iter()
                    .map(|r| {
                        Expr::UnsafeIndex(Metadata::new(), Moo::new(r.clone()), vec![c.clone()])
                    })
                    .collect::<Vec<_>>();
                let column = into_matrix_expr![cells;axis.clone()];
                return Ok(RuleEffect::pure(match row {
                    Some(r) => {
                        Expr::UnsafeIndex(Metadata::new(), Moo::new(column), vec![r.clone()])
                    }
                    None => restrict(column),
                }));
            }
            let key = row.ok_or(RuleNotApplicable)?;
            let labels = matrix::bound_index_domain_from_length(
                axis.resolve().map_err(|_| RuleNotApplicable)?,
                rows.len(),
            );
            let mut values = labels.values().map_err(|_| RuleNotApplicable)?;
            if let Some(value) = eval_constant(key) {
                let i = values.position(|label| label.essence_eq(&value));
                let mut checks = Vec::new();
                let result = if let Some(row) = i.and_then(|i| rows.get(i)) {
                    for (j, other) in rows.iter().enumerate() {
                        if Some(j) != i {
                            other.require_value(&mut checks);
                        }
                    }
                    row.clone()
                } else {
                    checks.push(false.into());
                    rows[0].clone()
                };
                let result = match column {
                    Some(c) => {
                        Expr::UnsafeIndex(Metadata::new(), Moo::new(result), vec![c.clone()])
                    }
                    None => restrict(result),
                };
                Ok(RuleEffect::pure(protect(result, &checks)))
            } else {
                let mut cells = empty_cells(symbols);
                cells.checks.push(Expr::InDomain(
                    Metadata::new(),
                    Moo::new(key.clone()),
                    labels.clone().into(),
                ));
                for (row, label) in rows.iter().zip(values) {
                    let label = Expr::from(label);
                    let selected = essence_expr!(&key = &label);
                    append_row(&mut cells, row, None, Some(&selected)).ok_or(RuleNotApplicable)?;
                }
                let mut effect = as_list(cells)?;
                effect.new_expression = restrict(effect.new_expression);
                Ok(effect)
            }
        })
        .ok_or(RuleNotApplicable)?
}

fn empty_cells(symbols: &SymbolTable) -> FilteredMatrix {
    FilteredMatrix {
        items: Vec::new(),
        checks: Vec::new(),
        symbols: symbols.clone(),
    }
}

/// A filtered-out row has no definedness obligation. An unselected row
/// is still part of the matrix, so only its cells are skipped.
fn append_row(
    cells: &mut FilteredMatrix,
    row: &Expr,
    present: Option<&Expr>,
    selected: Option<&Expr>,
) -> Option<()> {
    let expanded = matrix_generator_items(row, &cells.symbols)?;
    cells.symbols = expanded.symbols;
    for check in expanded.checks {
        cells.checks.push(match present {
            Some(active) => essence_expr!(&active -> &check),
            None => check,
        });
    }
    for [guard, cell] in expanded.items {
        if matches!(cell.try_return_type()?, ReturnType::Matrix(_)) {
            return None;
        }
        let guard = match present.or(selected) {
            Some(condition) => essence_expr!(r"&condition /\ &guard"),
            None => guard,
        };
        cells.items.push([guard, cell]);
    }
    Some(())
}

/// Flatten to guarded entries for both direct use and iteration.
pub(super) fn flattened(source: &Expr, symbols: &SymbolTable) -> Option<FilteredMatrix> {
    let Expr::Flatten(_, depth, source) = source else {
        return None;
    };
    if depth
        .as_ref()
        .is_some_and(|d| eval_constant(d) != Some(Literal::Int(1)))
    {
        return None;
    }
    source.with_resolved(|matrix| {
        if let Expr::Comprehension(_, comp) = matrix
            && comp.kind.is_matrix()
            && filtered(&comp.return_expression)
        {
            let rows = matrix_generator_items(matrix, symbols)?;
            let mut cells = FilteredMatrix {
                items: Vec::new(),
                checks: rows.checks,
                symbols: rows.symbols,
            };
            for [guard, row] in rows.items {
                append_row(&mut cells, &row, Some(&guard), None)?;
            }
            return Some(cells);
        }
        let (rows, _) = matrix.unwrap_matrix_unchecked_ref()?;
        if rows.is_empty() || !rows.iter().all(filtered) {
            return None;
        }
        let mut cells = empty_cells(symbols);
        for row in rows {
            append_row(&mut cells, row, None, None)?;
        }
        Some(cells)
    })?
}

/// Reuse the one-dimensional consumers for a list of guarded cells.
/// `[values[i] | i : int(1..n), guards[i]]` also gives the right numbering
/// for a later index or slice.
fn as_list(mut cells: FilteredMatrix) -> ApplicationResult {
    let n = i32::try_from(cells.items.len()).map_err(|_| RuleNotApplicable)?;
    let indices = Domain::int_ground(vec![Range::Bounded(1, n)]);
    let name = cells.symbols.gen_sym();
    let mut builder = ComprehensionBuilder::new(SymbolTablePtr::new())
        .generator(DeclarationPtr::new_quantified(name.clone(), indices));
    let position: Expr = Reference::new(
        builder
            .return_expr_symboltable()
            .read()
            .lookup(&name)
            .ok_or(RuleNotApplicable)?,
    )
    .into();
    let (guards, values): (Vec<_>, Vec<_>) = cells.items.into_iter().map(|[g, v]| (g, v)).unzip();
    let retain = Expr::SafeIndex(
        Metadata::new(),
        Moo::new(into_matrix_expr![guards]),
        vec![position.clone()],
    );
    let value = Expr::SafeIndex(
        Metadata::new(),
        Moo::new(into_matrix_expr![values]),
        vec![position],
    );
    let list = builder.guard(retain).with_return_value(value);
    let result = protect(
        Expr::Comprehension(Metadata::new(), Moo::new(list)),
        &cells.checks,
    );
    Ok(RuleEffect::with_symbols(result, cells.symbols))
}
