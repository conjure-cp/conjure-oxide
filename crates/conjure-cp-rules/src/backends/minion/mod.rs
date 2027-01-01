mod gcc;
mod lex;
mod normalise;
mod set;
mod short_table;

/************************************************************************/
/*        Rules for translating to Minion-supported constraints         */
/************************************************************************/

use std::convert::TryInto;

use crate::types::matrix::MatrixComponents;
use conjure_cp::collections::{HashMap, HashMapExt, HashSet, HashSetExt};
use conjure_cp::representation::ReprRule;

use crate::extra_check;
use crate::shared::utils::{
    defer_aux_var, flatten_children_to_aux_vars, is_flat, rewrite_children, to_aux_var_in,
};
use crate::types::matrix::try_index_matrix_components;
use conjure_cp::ast::categories::{Category, CategoryOf};
use conjure_cp::ast::{Domain, DomainPtr, GroundDomain, HasDomain, Moo, eval_constant};
use conjure_cp::{
    ast::Metadata,
    ast::{
        AbstractLiteral, Atom, Expression as Expr, Literal as Lit, Name, Range, Reference,
        ReturnType, SymbolTable, Typeable, WeightedTerm,
    },
    into_matrix_expr, matrix_expr,
    rule_engine::{
        ApplicationError, ApplicationResult, RuleEffect, register_rule, register_rule_set,
    },
    settings::SolverFamily,
};

use ApplicationError::RuleNotApplicable;
use itertools::Itertools;
use uniplate::Uniplate;

register_rule_set!("Minion", ("Base"), |f: &SolverFamily| {
    matches!(f, SolverFamily::Minion)
});

/// Expose named Boolean formulae before Minion treats a reference as a variable.
/// `letting a be (x = 0); y = a ~~> y = (x = 0)` for Boolean equality.
/// `letting a be (x = 0); a -> b ~~> (x = 0) -> b`.
/// `letting a be m[i]; toInt(a) ~~> toInt(m[i])` for a Boolean matrix.
#[register_rule("Minion", 10050, [Eq, Neq, Iff, Imply, ToInt / Atomic])]
fn expose_boolean_operands(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let formula = |operand: &Expr| match operand {
        Expr::Atomic(_, Atom::Reference(reference)) => reference.boolean_formula_letting_body(),
        _ => None,
    };
    if let Expr::ToInt(meta, input) = expr {
        let body = formula(input).ok_or(RuleNotApplicable)?;
        return Ok(RuleEffect::pure(Expr::ToInt(meta.clone(), Moo::new(body))));
    }
    let (Expr::Eq(_, lhs, rhs)
    | Expr::Neq(_, lhs, rhs)
    | Expr::Iff(_, lhs, rhs)
    | Expr::Imply(_, lhs, rhs)) = expr
    else {
        return Err(RuleNotApplicable);
    };
    let left = formula(lhs);
    let right = formula(rhs);
    if left.is_none() && right.is_none() {
        return Err(RuleNotApplicable);
    }
    Ok(RuleEffect::pure(
        expr.with_children(
            [
                left.unwrap_or_else(|| lhs.as_ref().clone()),
                right.unwrap_or_else(|| rhs.as_ref().clone()),
            ]
            .into(),
        ),
    ))
}

/// Expose formulae before flattening the inputs of a global constraint.
/// `letting a be (x = 0); allDifferent([a,b]) ~~> allDifferent([x = 0,b])`.
/// Leave named conjunctions and disjunctions shared in ordinary constraints.
#[register_rule("Minion", 10050, [AllDifferent, AllDifferentExcept, GlobalCardinality, AtLeast, AtMost, Table, NegativeTable, ShortTable])]
fn expose_boolean_global_inputs(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let expanded = expr.transform(&|operand| {
        if let Expr::Atomic(_, Atom::Reference(reference)) = &operand
            && let Some(body) = reference.boolean_formula_letting_body()
        {
            return body;
        }
        operand
    });
    if expanded == *expr {
        return Err(RuleNotApplicable);
    }
    Ok(RuleEffect::pure(expanded))
}

/// Expose a decision integer expression so Minion can flatten it at its use site.
/// `letting c be freq(m,x); n = c ~~> n = freq(m,x)` when the expression is defined.
#[register_rule("Minion", 10050, [Atomic / Reference])]
fn inline_decision_integer_letting(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::Atomic(_, Atom::Reference(reference)) = expr else {
        return Err(RuleNotApplicable);
    };
    reference
        .with_alias_body(|value| {
            // A filtered aggregate has to expose its guard at the use site.
            // A decision can occur only in a generator bound, outside the
            // operands visited by category_of.
            if matches!(value, Expr::Sum(_, xs) | Expr::Product(_, xs)
                if matches!(xs.as_ref(), Expr::Comprehension(..)))
                && value.decision_dependency().is_some()
            {
                return Ok(RuleEffect::pure(value.clone()));
            }
            if matches!(value, Expr::Atomic(..))
                || value.try_return_type() != Some(ReturnType::Int)
                || value.category_of() != Category::Decision
                || (!value.is_safe_resolving_lettings()
                    && !matches!(value, Expr::Min(..) | Expr::Max(..)))
            {
                return Err(RuleNotApplicable);
            }
            Ok(RuleEffect::pure(value.clone()))
        })
        .ok_or(RuleNotApplicable)?
}

/// Expose computed collections behind lettings so their consumers can see the entries.
/// `letting s be {x+i | i : int(1..2)}; |s| ~~> |{x+i | i : int(1..2)}|`.
/// `letting ps be parts(p); s in ps ~~> s in parts(p)`.
/// `letting a be party(x,p); y in a ~~> y in party(x,p)`.
#[register_rule("Minion", 10050, [Atomic / Reference])]
fn inline_collection_expression(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::Atomic(_, Atom::Reference(reference)) = expr else {
        return Err(RuleNotApplicable);
    };
    reference
        .with_alias_body(|value| match value {
            Expr::Restrict(..)
            | Expr::ImageSet(..)
            | Expr::PreImage(..)
            | Expr::Parts(..)
            | Expr::Party(..) => Ok(RuleEffect::pure(value.clone())),
            Expr::Comprehension(_, c) if !c.kind.is_matrix() => Ok(RuleEffect::pure(value.clone())),
            // Baseline expansion can already have replaced the comprehension
            // in the letting when an aggregate reaches the reference.
            Expr::AbstractLiteral(
                _,
                AbstractLiteral::Set(_) | AbstractLiteral::Sequence(_) | AbstractLiteral::MSet(_),
            ) if value.category_of() == Category::Decision => Ok(RuleEffect::pure(value.clone())),
            _ => Err(RuleNotApplicable),
        })
        .ok_or(RuleNotApplicable)?
}

/// Expose a computed matrix behind a letting, including a matrix-valued image.
/// `letting m be f(k); m[i] ~~> f(k)[i]` when the image is a matrix.
#[register_rule("Minion", 10050, [Atomic / Reference])]
fn inline_matrix_expression(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::Atomic(_, Atom::Reference(reference)) = expr else {
        return Err(RuleNotApplicable);
    };
    reference
        .with_alias_body(|value| {
            match value {
                Expr::Image(..) | Expr::SafeIndex(..) => {}
                Expr::AbstractLiteral(_, AbstractLiteral::Matrix(..))
                    if value.category_of() == Category::Decision => {}
                _ => return Err(RuleNotApplicable),
            }
            if !matches!(value.return_type(), ReturnType::Matrix(_)) {
                return Err(RuleNotApplicable);
            }
            Ok(RuleEffect::pure(value.clone()))
        })
        .ok_or(RuleNotApplicable)?
}

/// Select one scalar per column when a variable index selects a whole matrix row.
/// `[[a,b],[c,d]][i] ~~> [[a,c][i],[b,d][i]]` for rows with the same index domain.
#[register_rule("Minion", 9100, [SafeIndex])]
fn select_matrix_row(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::SafeIndex(_, subject, indices) = expr else {
        return Err(RuleNotApplicable);
    };
    let [index] = indices.as_slice() else {
        return Err(RuleNotApplicable);
    };
    let (rows, outer) = subject
        .unwrap_matrix_unchecked_ref()
        .ok_or(RuleNotApplicable)?;
    let first = rows.first().ok_or(RuleNotApplicable)?;
    if !matches!(first.return_type(), ReturnType::Matrix(_)) || eval_constant(index).is_some() {
        return Err(RuleNotApplicable);
    }
    let (first_row, inner) = matrix_row_elements(first).ok_or(RuleNotApplicable)?;
    let mut columns: Vec<_> = first_row.into_iter().map(|item| vec![item]).collect();
    for row in &rows[1..] {
        let (items, domain) = matrix_row_elements(row).ok_or(RuleNotApplicable)?;
        if domain != inner || items.len() != columns.len() {
            return Err(RuleNotApplicable);
        }
        for (column, item) in columns.iter_mut().zip(items) {
            column.push(item);
        }
    }
    let selected = columns
        .into_iter()
        .map(|column| {
            let values = AbstractLiteral::Matrix(column, outer.clone()).into();
            Expr::SafeIndex(Metadata::new(), Moo::new(values), indices.clone())
        })
        .collect();
    Ok(RuleEffect::pure(
        AbstractLiteral::Matrix(selected, inner).into(),
    ))
}

/// Select a collection before applying its own operators.
/// `freq([a,b][i],x) ~~> freq(v,x)` with `i=2 -> v=b` and `i!=2 -> v=a`.
/// Bounds guards are already separate. Using the first entry for a missing
/// label keeps the auxiliary deterministic even when its value is ignored.
#[register_rule("Minion", 9050, [SafeIndex])]
fn select_collection_entry(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::SafeIndex(_, matrix, indices) = expr else {
        return Err(RuleNotApplicable);
    };
    let [index] = indices.as_slice() else {
        return Err(RuleNotApplicable);
    };
    let (entries, axis) = matrix
        .unwrap_matrix_unchecked_ref()
        .ok_or(RuleNotApplicable)?;
    let first = entries.first().ok_or(RuleNotApplicable)?;
    if !matches!(
        first.try_return_type(),
        Some(
            ReturnType::MSet(_)
                | ReturnType::Sequence(_)
                | ReturnType::Function(..)
                | ReturnType::Relation(_)
                | ReturnType::Partition(_)
                | ReturnType::Permutation(_)
        )
    ) || matches!(index, Expr::IndexOf(..))
        || eval_constant(index).is_some()
        || !index.is_safe_resolving_lettings()
    {
        return Err(RuleNotApplicable);
    }
    let domain = first.domain_of().ok_or(RuleNotApplicable)?;
    if !entries.iter().all(|entry| {
        matches!(entry, Expr::Atomic(_, Atom::Reference(_)))
            && entry.domain_of().as_ref() == Some(&domain)
    }) {
        return Err(RuleNotApplicable);
    }
    let labels = if matrix.is_list() {
        let n = i32::try_from(entries.len()).map_err(|_| RuleNotApplicable)?;
        (1..=n).map(Lit::Int).collect::<Vec<_>>()
    } else {
        axis.values()
            .map_err(|_| RuleNotApplicable)?
            .take(entries.len() + 1)
            .collect::<Vec<_>>()
    };
    if labels.len() != entries.len() {
        return Err(RuleNotApplicable);
    }
    let index = index.clone();
    let entries = entries.to_vec();
    Ok(RuleEffect::deferred(move |symbols| {
        use conjure_cp::essence_expr;
        let mut symbols = symbols.clone();
        let aux = Expr::from(Reference::new(symbols.gen_find_auxiliary(&domain)));
        let mut choices = Vec::new();
        let mut constraints = Vec::new();
        for (entry, label) in entries.iter().zip(&labels).skip(1) {
            let label = Expr::from(label.clone());
            let here = essence_expr!(&index = &label);
            constraints.push(essence_expr!(&here -> (&aux = &entry)));
            choices.push(here);
        }
        let first = &entries[0];
        choices.push(essence_expr!(&aux = &first));
        constraints.push(Expr::Or(
            Metadata::new(),
            Moo::new(into_matrix_expr![choices]),
        ));
        RuleEffect::new(aux, constraints, symbols)
    }))
}

/// Read a literal or component-represented row with its original index labels.
fn matrix_row_elements(row: &Expr) -> Option<(Vec<Expr>, DomainPtr)> {
    if let Expr::Atomic(_, Atom::Reference(reference)) = row {
        let components = reference.ptr().get_repr::<MatrixComponents>()?;
        let [index] = components.index_domains.as_slice() else {
            return None;
        };
        return Some((
            components.flat_elem_refs().map(Expr::from).collect(),
            index.into(),
        ));
    }
    row.clone().unwrap_matrix_unchecked()
}

/// Map a sparse integer, enum or unnamed label to its one-based position after bubbling.
/// `[a,b;Colour(Red,Blue)][i] ~~> [a,b][1 + toInt(i = Blue)]`.
/// `[a,b,c;int(-2,3,7)][i] ~~> [a,b,c][1 + toInt(i >= 3) + toInt(i >= 7)]`.
/// The position stays in bounds even when a guard masks an invalid label.
#[register_rule("Minion", 8900, [SafeIndex])]
fn index_sparse_literal(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::SafeIndex(_, subject, indices) = expr else {
        return Err(RuleNotApplicable);
    };
    let [index] = indices.as_slice() else {
        return Err(RuleNotApplicable);
    };
    let (len, domain) = match subject.as_ref() {
        Expr::AbstractLiteral(_, AbstractLiteral::Matrix(values, domain)) => {
            (values.len(), domain.as_ground())
        }
        Expr::Atomic(
            _,
            Atom::Literal(Lit::AbstractLiteral(AbstractLiteral::Matrix(values, domain))),
        ) => (values.len(), Some(domain.as_ref())),
        _ => return Err(RuleNotApplicable),
    };
    let domain = domain.ok_or(RuleNotApplicable)?;
    let nominal = match domain {
        GroundDomain::Int(ranges, _) if ranges.len() >= 2 => false,
        GroundDomain::EnumeratedType(..) | GroundDomain::UnnamedType(_) => true,
        _ => return Err(RuleNotApplicable),
    };
    if domain.len_usize().ok() != Some(len) || eval_constant(index).is_some() {
        return Err(RuleNotApplicable);
    }
    let mut terms = vec![Expr::from(1)];
    let index = Moo::new(index.clone());
    for (offset, label) in domain
        .values()
        .map_err(|_| RuleNotApplicable)?
        .enumerate()
        .skip(1)
    {
        let label = Moo::new(label.into());
        if nominal {
            // A restricted enum axis can skip members of the original type.
            let same = Expr::Eq(Metadata::new(), index.clone(), label);
            let offset = i32::try_from(offset).map_err(|_| RuleNotApplicable)?;
            terms.push(conjure_cp::essence_expr!(&offset * toInt(&same)));
        } else {
            let reached = Expr::Geq(Metadata::new(), index.clone(), label);
            terms.push(Expr::ToInt(Metadata::new(), Moo::new(reached)));
        }
    }
    let position = Expr::Sum(Metadata::new(), Moo::new(into_matrix_expr!(terms)));
    let (values, _) = subject
        .as_ref()
        .clone()
        .unwrap_matrix_unchecked()
        .ok_or(RuleNotApplicable)?;
    Ok(RuleEffect::pure(Expr::SafeIndex(
        Metadata::new(),
        Moo::new(into_matrix_expr!(values)),
        vec![position],
    )))
}

/// Inlines constant matrix references just for Minion so Base matrix rules can lower them
/// without affecting other backends.
#[register_rule("Minion", 9000, [SafeIndex])]
fn inline_constant_matrix_subject_for_minion(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::SafeIndex(_, subject, indices) = expr else {
        return Err(RuleNotApplicable);
    };

    let Expr::Atomic(_, Atom::Reference(reference)) = subject.as_ref() else {
        return Err(RuleNotApplicable);
    };

    // When all but the leading index are fixed, project those dimensions while the value letting
    // is still borrowed. The generic matrix rules would otherwise clone the complete matrix and
    // build one SafeIndex per outer element, only to evaluate every one of them independently.
    if let Some(projected) = reference
        .with_alias_body(|resolved| specialise_literal_matrix_index(resolved, indices.as_slice()))
        .flatten()
    {
        return Ok(RuleEffect::pure(projected));
    }

    let constant = reference.resolve_constant().ok_or(RuleNotApplicable)?;
    let Lit::AbstractLiteral(AbstractLiteral::Matrix(_, _)) = &constant else {
        return Err(RuleNotApplicable);
    };

    Ok(RuleEffect::pure(Expr::SafeIndex(
        Metadata::new(),
        Moo::new(Expr::Atomic(Metadata::new(), Atom::Literal(constant))),
        indices.clone(),
    )))
}

fn literal_matrix_offset(domain: &GroundDomain, index: i32) -> Option<usize> {
    let GroundDomain::Int(ranges, _) = domain else {
        return None;
    };
    let [range] = ranges.as_slice() else {
        return None;
    };
    usize::try_from(index.checked_sub(*range.low()?)?).ok()
}

fn literal_at_matrix_indices<'a>(mut value: &'a Lit, indices: &[i32]) -> Option<&'a Lit> {
    for &index in indices {
        let Lit::AbstractLiteral(AbstractLiteral::Matrix(elems, domain)) = value else {
            return None;
        };
        value = elems.get(literal_matrix_offset(domain, index)?)?;
    }
    Some(value)
}

/// Projects fixed trailing dimensions from a directly stored literal matrix.
///
/// For example, `m[i, 2]` becomes `[m[1,2], ..., m[n,2]][i]` in one rewrite, without cloning `m`
/// or constructing `n` intermediate SafeIndex expressions.
fn specialise_literal_matrix_index(resolved: &Expr, indices: &[Expr]) -> Option<Expr> {
    if indices.len() < 2 {
        return None;
    }

    let Expr::Atomic(
        _,
        Atom::Literal(Lit::AbstractLiteral(AbstractLiteral::Matrix(outer_elems, outer_domain))),
    ) = resolved
    else {
        return None;
    };

    let trailing_indices = indices[1..]
        .iter()
        .map(|index| match eval_constant(index)? {
            Lit::Int(value) => Some(value),
            _ => None,
        })
        .collect::<Option<Vec<_>>>()?;

    let projected = outer_elems
        .iter()
        .map(|row| literal_at_matrix_indices(row, &trailing_indices).cloned())
        .collect::<Option<Vec<_>>>()?;

    Some(Expr::SafeIndex(
        Metadata::new(),
        Moo::new(Expr::Atomic(
            Metadata::new(),
            Atom::Literal(Lit::AbstractLiteral(AbstractLiteral::Matrix(
                projected,
                outer_domain.clone(),
            ))),
        )),
        vec![indices[0].clone()],
    ))
}

/// Numeric cells can go directly into a native Minion table.
fn scalar_table_input(input: &Expr) -> bool {
    matches!(
        input.try_return_type(),
        Some(ReturnType::Int | ReturnType::Bool)
    )
}

/// Compare rows by Essence equality when Minion cannot store the cells.
/// `table([x,y],[[y,1]]) ~~> (x = y) /\ (y = 1)` for total operands.
/// The negative form negates the whole disjunction, including for empty tables.
fn table_by_equality(
    inputs: &[Expr],
    rows: &[Expr],
    negative: bool,
    sparse: bool,
) -> ApplicationResult {
    use crate::shared::utils::{checked_short_table_row, table_ordered_entries};
    if !inputs
        .iter()
        .chain(rows)
        .all(Expr::is_safe_resolving_lettings)
    {
        return Err(RuleNotApplicable);
    }
    let equal = |i: usize, value: Expr| {
        Expr::Eq(
            Metadata::new(),
            Moo::new(inputs[i].clone()),
            Moo::new(value),
        )
    };
    let mut matches = Vec::with_capacity(rows.len());
    for row in rows {
        let checks: Vec<_> = if sparse {
            checked_short_table_row(row, inputs.len())
                .ok_or(RuleNotApplicable)?
                .into_iter()
                .map(|(i, v)| equal(i, v))
                .collect()
        } else {
            let cells = table_ordered_entries(row).ok_or(RuleNotApplicable)?;
            if cells.len() != inputs.len() {
                return Err(RuleNotApplicable);
            }
            cells
                .into_iter()
                .enumerate()
                .map(|(i, v)| equal(i, v))
                .collect()
        };
        matches.push(Expr::And(
            Metadata::new(),
            Moo::new(into_matrix_expr![checks]),
        ));
    }
    let any = Expr::Or(Metadata::new(), Moo::new(into_matrix_expr![matches]));
    Ok(RuleEffect::pure(if negative {
        Expr::Not(Metadata::new(), Moo::new(any))
    } else {
        any
    }))
}

/// `z = M[i,j] ~~> table([i,j,z], allowed)` for a total constant lookup.
#[register_rule("Minion", 9150, [Eq / UnsafeIndex, Eq / SafeIndex])]
fn constant_matrix_lookup_to_table(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let lookup = super::matrix_table::constant_lookup(expr).ok_or(RuleNotApplicable)?;
    if lookup.rows.is_empty() {
        return Ok(RuleEffect::pure(false.into()));
    }
    let inputs = lookup.inputs.map(|r| Atom::Reference(r.clone()));
    Ok(RuleEffect::pure(Expr::FlatTable(
        Metadata::new(),
        inputs.into(),
        lookup.rows,
        false,
    )))
}

/// Lower modelling collections to Minion's scalar table relation.
#[register_rule("Minion", 4050, [Table, NegativeTable])]
fn flatten_table(expr: &Expr, symbols: &SymbolTable) -> ApplicationResult {
    let (inputs, rows, negative) = match expr {
        Expr::Table(_, inputs, rows) => (inputs, rows, false),
        Expr::NegativeTable(_, inputs, rows) => (inputs, rows, true),
        _ => return Err(RuleNotApplicable),
    };
    let inputs = crate::shared::utils::table_ordered_entries(inputs).ok_or(RuleNotApplicable)?;
    let rows = crate::shared::utils::table_rows(rows).ok_or(RuleNotApplicable)?;
    if !inputs.iter().all(scalar_table_input) {
        return table_by_equality(&inputs, &rows, negative, false);
    }
    let Some(rows) = rows
        .iter()
        .map(|row| {
            let row = crate::shared::utils::table_ordered_entries(row)?;
            if row.len() != inputs.len() {
                return None;
            }
            row.iter()
                .map(|value| match eval_constant(value)? {
                    Lit::Int(value) => Some(value),
                    Lit::Bool(value) => Some(i32::from(value)),
                    _ => None,
                })
                .collect::<Option<Vec<_>>>()
        })
        .collect::<Option<Vec<_>>>()
    else {
        return table_by_equality(&inputs, &rows, negative, false);
    };
    let mut symbols = symbols.clone();
    let mut top = vec![];
    let inputs = inputs
        .into_iter()
        .map(|input| flatten_expression_to_atom(input, &mut symbols, &mut top))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(RuleEffect::new(
        Expr::FlatTable(Metadata::new(), inputs, rows, negative),
        top,
        symbols,
    ))
}

#[register_rule("Minion", 4200, [Eq / Product, AuxDeclaration / Product])]
fn introduce_producteq(expr: &Expr, symbols: &SymbolTable) -> ApplicationResult {
    // product = val
    let val: Atom;
    let product: Moo<Expr>;

    match expr.clone() {
        Expr::Eq(_m, a, b) => {
            let a_atom: Option<&Atom> = (&a).try_into().ok();
            let b_atom: Option<&Atom> = (&b).try_into().ok();

            if let Some(f) = a_atom {
                // val = product
                val = f.clone();
                product = b;
            } else if let Some(f) = b_atom {
                // product = val
                val = f.clone();
                product = a;
            } else {
                return Err(RuleNotApplicable);
            }
        }
        Expr::AuxDeclaration(_m, reference, e) => {
            val = Atom::Reference(reference);
            product = e;
        }
        _ => {
            return Err(RuleNotApplicable);
        }
    }

    if !(matches!(&*product, Expr::Product(_, _,))) {
        return Err(RuleNotApplicable);
    }

    let Expr::Product(_, factors) = &*product else {
        return Err(RuleNotApplicable);
    };

    let mut factors_vec = (**factors).clone().into_list().ok_or(RuleNotApplicable)?;
    if factors_vec.len() < 2 {
        return Err(RuleNotApplicable);
    }

    // Product is a vecop, but FlatProductEq a binop.
    // Introduce auxvars until it is a binop

    // the expression returned will be x*y=val.
    // if factors is > 2 arguments, y will be an auxiliary variable

    #[allow(clippy::unwrap_used)] // should never panic - length is checked above
    let x: Atom = factors_vec
        .pop()
        .unwrap()
        .try_into()
        .or(Err(RuleNotApplicable))?;

    #[allow(clippy::unwrap_used)] // should never panic - length is checked above
    let mut y: Atom = factors_vec
        .pop()
        .unwrap()
        .try_into()
        .or(Err(RuleNotApplicable))?;

    let mut symbols = symbols.clone();
    let mut new_tops: Vec<Expr> = vec![];

    // FIXME: add a test for this
    while let Some(next_factor) = factors_vec.pop() {
        // Despite adding auxvars, I still require all atoms as factors, making this rule act
        // similar to other introduction rules.
        let next_factor_atom: Atom = next_factor.clone().try_into().or(Err(RuleNotApplicable))?;

        // TODO: find this domain without having to make unnecessary Expr and Metadata objects
        // Just using the domain of expr doesn't work
        let aux_domain = Expr::Product(
            Metadata::new(),
            Moo::new(matrix_expr![y.clone().into(), next_factor]),
        )
        .domain_of()
        // Essence domain_of rejects bool arithmetic; Minion treats BOOL as 0/1.
        .or_else(|| minion_product_aux_domain_from_atoms(&y, &next_factor_atom))
        .ok_or(ApplicationError::DomainError)?;

        let aux_decl = symbols.gen_find_auxiliary(&aux_domain);
        let aux_var = Atom::Reference(Reference::new(aux_decl));

        let new_top_expr = Expr::FlatProductEq(
            Metadata::new(),
            Moo::new(y),
            Moo::new(next_factor_atom),
            Moo::new(aux_var.clone()),
        );

        new_tops.push(new_top_expr);
        y = aux_var;
    }

    Ok(RuleEffect::new(
        Expr::FlatProductEq(Metadata::new(), Moo::new(x), Moo::new(y), Moo::new(val)),
        new_tops,
        symbols,
    ))
}

/// Flatten each summand separately to keep its coefficient.
/// `a + 2*b + 3*c*d <= 30 ~~> FlatWeightedSumLeq([(1,a), (2,b), (3,__0)],30)`
/// with `__0 =aux c*d`. Use an ordinary sum if all remaining coefficients are one.
/// `2*x <= 5 ~~> FlatWeightedSumLeq([(2,x)],5)` for an unbounded integer x.
#[register_rule("Minion", 4600, [Leq / Sum, Geq / Sum, Eq / Sum, AuxDeclaration / Sum, Leq / Product, Geq / Product, Eq / Product])]
fn introduce_weighted_sumleq_sumgeq(expr: &Expr, symtab: &SymbolTable) -> ApplicationResult {
    // Keep track of which type of (in)equality was in the input, and use this to decide what
    // constraints to make at the end

    // We handle Eq directly in this rule instead of letting it be decomposed to <= and >=
    // elsewhere, as this caused cyclic rule application:
    //
    // ```
    // 2*a + b = c
    //
    //   ~~> sumeq_to_inequalities
    //
    // 2*a + b <=c /\ 2*a + b >= c
    //
    // --
    //
    // 2*a + b <= c
    //
    //   ~~> flatten_generic
    // __1 <=c
    //
    // with new top level constraint
    //
    // 2*a + b =aux __1
    //
    // --
    //
    // 2*a + b =aux __1
    //
    //   ~~> sumeq_to_inequalities
    //
    // LOOP!
    // ```
    enum EqualityKind {
        Eq,
        Leq,
        Geq,
    }

    // An unbounded product cannot be put in a finite auxiliary. Keep its
    // coefficient so Minion can propagate the comparison directly onto x.
    fn scaled_unbounded(term: &Expr) -> bool {
        let Expr::Product(_, factors) = term else {
            return false;
        };
        let Some(
            [
                Expr::Atomic(_, Atom::Literal(Lit::Int(_))),
                Expr::Atomic(_, Atom::Reference(x)),
            ],
        ) = factors.unwrap_list_ref()
        else {
            return false;
        };
        x.resolved_domain().is_some_and(|d| !d.is_finite())
    }

    // Given the LHS, RHS, and the type of inequality, return the sum, total, and new inequality.
    //
    // The inequality returned is the one that puts the sum is on the left hand side and the total
    // on the right hand side.
    //
    // For example, `1 <= a + b` will result in ([a,b],1,Geq).
    fn match_sum_total(
        a: Moo<Expr>,
        b: Moo<Expr>,
        equality_kind: EqualityKind,
    ) -> Result<(Vec<Expr>, Atom, EqualityKind), ApplicationError> {
        match (
            Moo::unwrap_or_clone(a),
            Moo::unwrap_or_clone(b),
            equality_kind,
        ) {
            (term, Expr::Atomic(_, total), kind) if scaled_unbounded(&term) => {
                Ok((vec![term], total, kind))
            }
            (Expr::Atomic(_, total), term, kind) if scaled_unbounded(&term) => {
                let reversed = match kind {
                    EqualityKind::Eq => EqualityKind::Eq,
                    EqualityKind::Leq => EqualityKind::Geq,
                    EqualityKind::Geq => EqualityKind::Leq,
                };
                Ok((vec![term], total, reversed))
            }
            (Expr::Sum(_, sum_terms), Expr::Atomic(_, total), EqualityKind::Leq) => {
                let sum_terms = Moo::unwrap_or_clone(sum_terms)
                    .into_list()
                    .ok_or(RuleNotApplicable)?;
                Ok((sum_terms, total, EqualityKind::Leq))
            }
            (Expr::Atomic(_, total), Expr::Sum(_, sum_terms), EqualityKind::Leq) => {
                let sum_terms = Moo::unwrap_or_clone(sum_terms)
                    .into_list()
                    .ok_or(RuleNotApplicable)?;
                Ok((sum_terms, total, EqualityKind::Geq))
            }
            (Expr::Sum(_, sum_terms), Expr::Atomic(_, total), EqualityKind::Geq) => {
                let sum_terms = Moo::unwrap_or_clone(sum_terms)
                    .into_list()
                    .ok_or(RuleNotApplicable)?;
                Ok((sum_terms, total, EqualityKind::Geq))
            }
            (Expr::Atomic(_, total), Expr::Sum(_, sum_terms), EqualityKind::Geq) => {
                let sum_terms = Moo::unwrap_or_clone(sum_terms)
                    .into_list()
                    .ok_or(RuleNotApplicable)?;
                Ok((sum_terms, total, EqualityKind::Leq))
            }
            (Expr::Sum(_, sum_terms), Expr::Atomic(_, total), EqualityKind::Eq) => {
                let sum_terms = Moo::unwrap_or_clone(sum_terms)
                    .into_list()
                    .ok_or(RuleNotApplicable)?;
                Ok((sum_terms, total, EqualityKind::Eq))
            }
            (Expr::Atomic(_, total), Expr::Sum(_, sum_terms), EqualityKind::Eq) => {
                let sum_terms = Moo::unwrap_or_clone(sum_terms)
                    .into_list()
                    .ok_or(RuleNotApplicable)?;
                Ok((sum_terms, total, EqualityKind::Eq))
            }
            _ => Err(RuleNotApplicable),
        }
    }

    let (sum_exprs, total, equality_kind) = match expr.clone() {
        Expr::Leq(_, a, b) => Ok(match_sum_total(a, b, EqualityKind::Leq)?),
        Expr::Geq(_, a, b) => Ok(match_sum_total(a, b, EqualityKind::Geq)?),
        Expr::Eq(_, a, b) => Ok(match_sum_total(a, b, EqualityKind::Eq)?),
        Expr::AuxDeclaration(_, reference, a) => {
            let total: Atom = Atom::Reference(reference);
            if let Expr::Sum(_, sum_terms) = Moo::unwrap_or_clone(a) {
                let sum_terms = Moo::unwrap_or_clone(sum_terms)
                    .into_list()
                    .ok_or(RuleNotApplicable)?;
                Ok((sum_terms, total, EqualityKind::Eq))
            } else {
                Err(RuleNotApplicable)
            }
        }
        _ => Err(RuleNotApplicable),
    }?;

    let mut new_top_exprs: Vec<Expr> = vec![];
    let mut symtab = symtab.auxiliary_bindings();

    #[allow(clippy::mutable_key_type)]
    let mut coefficients_and_vars: HashMap<Atom, i32> = HashMap::new();

    // Every summand must stand for a single term. An unexpanded comprehension stands for many, and
    // flattening it here mints an auxiliary holding the whole matrix, which no solver can take.
    // Leave it for comprehension expansion. (A comprehension's return type is its element type, so
    // this has to match the variant rather than ask for the type.)
    if sum_exprs
        .iter()
        .any(|term| matches!(term, Expr::Comprehension(_, _)))
    {
        return Err(RuleNotApplicable);
    }

    // for each sub-term, get the coefficient and the variable, flattening if necessary.
    //
    for expr in sum_exprs {
        let (coeff, var) = flatten_weighted_sum_term(expr, &mut symtab, &mut new_top_exprs)?;

        if coeff == 0 {
            continue;
        }

        // collect coefficients for like terms, so 2*x + -1*x ~~> 1*x
        coefficients_and_vars
            .entry(var)
            .and_modify(|x| *x += coeff)
            .or_insert(coeff);
    }

    let mut terms: Vec<_> = coefficients_and_vars
        .into_iter()
        .filter(|(_, coefficient)| *coefficient != 0)
        .map(|(atom, coefficient)| WeightedTerm { coefficient, atom })
        .collect();
    // Atoms have no total order. Keep the order in traces and solver input deterministic.
    terms.sort_by_cached_key(|term| term.atom.to_string());

    let new_expr = if terms.iter().all(|term| term.coefficient == 1) {
        let vars: Vec<_> = terms.into_iter().map(|term| term.atom).collect();
        match equality_kind {
            EqualityKind::Eq => Expr::And(
                Metadata::new(),
                Moo::new(matrix_expr![
                    Expr::FlatSumLeq(Metadata::new(), vars.clone(), total.clone()),
                    Expr::FlatSumGeq(Metadata::new(), vars, total),
                ]),
            ),
            EqualityKind::Leq => Expr::FlatSumLeq(Metadata::new(), vars, total),
            EqualityKind::Geq => Expr::FlatSumGeq(Metadata::new(), vars, total),
        }
    } else {
        let total = Moo::new(total);
        match equality_kind {
            EqualityKind::Eq => Expr::And(
                Metadata::new(),
                Moo::new(matrix_expr![
                    Expr::FlatWeightedSumLeq(Metadata::new(), terms.clone(), total.clone()),
                    Expr::FlatWeightedSumGeq(Metadata::new(), terms, total),
                ]),
            ),
            EqualityKind::Leq => Expr::FlatWeightedSumLeq(Metadata::new(), terms, total),
            EqualityKind::Geq => Expr::FlatWeightedSumGeq(Metadata::new(), terms, total),
        }
    };

    Ok(RuleEffect::new(new_expr, new_top_exprs, symtab))
}

/// For a term inside a weighted sum, return coefficient*variable.
///
///
/// If the term is in the form <coefficient> * <non flat expression>, the expression is flattened
/// to a new auxvar, which is returned as the variable for this term.
///
/// New auxvars are added to `symtab`, and their top level constraints to `top_level_exprs`.
///
/// # Errors
///
/// + Returns [`ApplicationError::RuleNotApplicable`] if a non-flat expression cannot be turned
///   into an atom. See [`flatten_expression_to_atom`].
///
/// + Returns [`ApplicationError::RuleNotApplicable`] if the term is a product containing a matrix
///   literal, and that matrix literal is not a list.
///
///
fn try_eval_i32_coeff(expr: &Expr) -> Option<i32> {
    if let Expr::Atomic(_, Atom::Literal(Lit::Int(coeff))) = expr {
        return Some(*coeff);
    }
    eval_constant(expr).and_then(|lit| match lit {
        Lit::Int(coeff) => Some(coeff),
        _ => None,
    })
}

fn flatten_weighted_sum_product_factor(
    expr: Expr,
    symtab: &mut SymbolTable,
    top_level_exprs: &mut Vec<Expr>,
) -> Result<Atom, ApplicationError> {
    if let Expr::Atomic(_, atom) = &expr {
        return Ok(atom.clone());
    }

    // Parameter or constant matrix lookups can appear as coefficients inside sums.
    if let Expr::SafeIndex(_, subject, indices) = &expr {
        let indices_are_atomic = indices
            .iter()
            .all(|index| matches!(index, Expr::Atomic(_, _)));
        if indices_are_atomic
            && let Expr::Atomic(_, Atom::Reference(reference)) = subject.as_ref()
            && matches!(
                reference.category_of(),
                Category::Parameter | Category::Constant
            )
        {
            let domain = expr.domain_of().ok_or(RuleNotApplicable)?;
            let decl = symtab.gen_find_auxiliary(&domain);
            top_level_exprs.push(Expr::AuxDeclaration(
                Metadata::new(),
                Reference::new(decl.clone()),
                Moo::new(expr),
            ));
            return Ok(Atom::Reference(Reference::new(decl)));
        }
    }

    flatten_expression_to_atom(expr, symtab, top_level_exprs)
}

/// Post a binary product, treating flattened Boolean factors as zero or one.
fn flatten_weighted_sum_binary_product(
    a: Expr,
    b: Expr,
    symtab: &mut SymbolTable,
    top_level_exprs: &mut Vec<Expr>,
) -> Result<Atom, ApplicationError> {
    let a_atom = flatten_weighted_sum_product_factor(a, symtab, top_level_exprs)?;
    let b_atom = flatten_weighted_sum_product_factor(b, symtab, top_level_exprs)?;

    let product = Expr::Product(
        Metadata::new(),
        Moo::new(matrix_expr![
            Expr::Atomic(Metadata::new(), a_atom.clone()),
            Expr::Atomic(Metadata::new(), b_atom.clone()),
        ]),
    );
    // Essence domain_of rejects bool arithmetic; after stripping toInt(bool) for
    // Minion we still need an int aux domain (BOOL is 0/1 in the solver).
    let domain = product
        .domain_of()
        .or_else(|| minion_product_aux_domain_from_atoms(&a_atom, &b_atom))
        .ok_or(RuleNotApplicable)?;
    let decl = symtab.gen_find_auxiliary(&domain);
    let aux = Atom::Reference(Reference::new(decl));

    top_level_exprs.push(Expr::FlatProductEq(
        Metadata::new(),
        Moo::new(a_atom),
        Moo::new(b_atom),
        Moo::new(aux.clone()),
    ));

    Ok(aux)
}

/// Minion treats BOOL as 0/1. Use that only when emitting solver constraints —
/// not for Essence typechecking / `domain_of`.
fn minion_atom_as_i32_bounds(atom: &Atom) -> Option<(i32, i32)> {
    let resolved = atom.domain_of().resolve().ok()?;
    match resolved.as_ref() {
        GroundDomain::Bool => Some((0, 1)),
        GroundDomain::Int(ranges, _) => {
            let mut lo = i32::MAX;
            let mut hi = i32::MIN;
            for range in ranges {
                match range {
                    Range::Single(x) => {
                        lo = lo.min(*x);
                        hi = hi.max(*x);
                    }
                    Range::Bounded(a, b) => {
                        lo = lo.min(*a);
                        hi = hi.max(*b);
                    }
                    _ => return None,
                }
            }
            (lo <= hi).then_some((lo, hi))
        }
        _ => None,
    }
}

fn minion_product_aux_domain_from_atoms(a: &Atom, b: &Atom) -> Option<DomainPtr> {
    let (a_lo, a_hi) = minion_atom_as_i32_bounds(a)?;
    let (b_lo, b_hi) = minion_atom_as_i32_bounds(b)?;
    let corners = [
        a_lo.checked_mul(b_lo)?,
        a_lo.checked_mul(b_hi)?,
        a_hi.checked_mul(b_lo)?,
        a_hi.checked_mul(b_hi)?,
    ];
    let lo = *corners.iter().min()?;
    let hi = *corners.iter().max()?;
    if lo == hi {
        Some(Domain::int(vec![Range::Single(lo)]))
    } else {
        Some(Domain::int(vec![Range::Bounded(lo, hi)]))
    }
}

/// Extract a scalar coefficient and flatten the remaining factors to a Minion atom.
fn flatten_weighted_sum_term(
    term: Expr,
    symtab: &mut SymbolTable,
    top_level_exprs: &mut Vec<Expr>,
) -> Result<(i32, Atom), ApplicationError> {
    match term {
        // we can only see check the product for coefficients it contains a matrix literal.
        //
        // e.g. the input expression `product([2,x])` returns (2,x), but `product(my_matrix)`
        // returns (1,product(my_matrix)).
        //
        // if the product contains a matrix literal but it is not a list, throw `RuleNotApplicable`
        // to allow it to be changed into a list by another rule.
        Expr::Product(_, factors) if factors.is_matrix_literal() => {
            // this fails if factors is not a matrix literal or that matrix literal is not a list.
            //
            // we already check for the first case above, so this should only error when we have a
            // non-list matrix literal.
            let factors = Moo::unwrap_or_clone(factors)
                .into_list()
                .ok_or(RuleNotApplicable)?;

            match factors.as_slice() {
                // product([]) ~~> (0,0)
                // coefficients of 0 should be ignored by the caller.
                [] => Ok((0, Atom::Literal(Lit::Int(0)))),

                // assume the coefficients have been placed at the front by normalisation rules

                // product[1,x,y,...] ~> return (coeff,product([x,y,...]))
                [
                    Expr::Atomic(_, Atom::Literal(Lit::Int(coeff))),
                    e,
                    rest @ ..,
                ] => {
                    // A lone remaining factor is the term itself. Wrapping it back up as
                    // `product([x])` would ask for an auxiliary holding a one-element product,
                    // which has no integer domain when `x` is a bool -- and a bool is exactly what
                    // `flatten_product` leaves behind, since Minion reads it as 0/1.
                    if rest.is_empty() {
                        return Ok((
                            *coeff,
                            flatten_expression_to_atom(e.clone(), symtab, top_level_exprs)?,
                        ));
                    }

                    let mut product_terms = Vec::from(rest);
                    product_terms.push(e.clone());
                    let product =
                        Expr::Product(Metadata::new(), Moo::new(into_matrix_expr!(product_terms)));
                    Ok((
                        *coeff,
                        flatten_expression_to_atom(product, symtab, top_level_exprs)?,
                    ))
                }

                // product([c,y]) or product([y,c]) when one factor is a constant coefficient
                [a, b] => {
                    if let Some(coeff) = try_eval_i32_coeff(a) {
                        Ok((
                            coeff,
                            flatten_expression_to_atom(b.clone(), symtab, top_level_exprs)?,
                        ))
                    } else if let Some(coeff) = try_eval_i32_coeff(b) {
                        Ok((
                            coeff,
                            flatten_expression_to_atom(a.clone(), symtab, top_level_exprs)?,
                        ))
                    } else {
                        Ok((
                            1,
                            flatten_weighted_sum_binary_product(
                                a.clone(),
                                b.clone(),
                                symtab,
                                top_level_exprs,
                            )?,
                        ))
                    }
                }

                // product([x,y,z,...]) ~~> (1,product([x,y,z,...]))
                _ => {
                    let product =
                        Expr::Product(Metadata::new(), Moo::new(into_matrix_expr!(factors)));
                    Ok((
                        1,
                        flatten_expression_to_atom(product, symtab, top_level_exprs)?,
                    ))
                }
            }
        }
        Expr::Neg(_, inner_term) => Ok((
            -1,
            flatten_expression_to_atom(Moo::unwrap_or_clone(inner_term), symtab, top_level_exprs)?,
        )),
        term => Ok((
            1,
            flatten_expression_to_atom(term, symtab, top_level_exprs)?,
        )),
    }
}

/// Converts the input expression to an atom, placing it into a new auxiliary variable if
/// necessary.
///
/// The auxiliary variable will be added to the symbol table and its top-level-constraint to
/// `top_level_exprs`.
///
/// If the expression is already atomic, no auxiliary variables are created, and the atom is
/// returned as-is.
///
/// # Errors
///
///  + Returns [`ApplicationError::RuleNotApplicable`] if the expression cannot be placed into an
///    auxiliary variable. For example, expressions that do not have domains.
///
///    This function supports the same expressions as [`to_aux_var_in`], except that this function
///    succeeds when the expression given is atomic.
///
///    See [`to_aux_var_in`] for more information.
///
fn flatten_expression_to_atom(
    expr: Expr,
    symtab: &mut SymbolTable,
    top_level_exprs: &mut Vec<Expr>,
) -> Result<Atom, ApplicationError> {
    if let Expr::Atomic(_, atom) = expr {
        return Ok(atom);
    }

    // Minion treats BOOL as 0/1, so `toInt(atom)` needs no aux variable.
    // SavileRow posts bools directly into sumleq/sumgeq; without this, every
    // `toInt(b)` becomes `__ =aux toInt(b)` and roughly doubles the variable count
    // on models like solitaire_battleship.
    if let Expr::ToInt(_, inner) = &expr
        && let Expr::Atomic(_, atom) = inner.as_ref()
    {
        // A literal still participates in integer constant folding after
        // flattening, e.g. the false guard in a filtered sum.
        return Ok(match atom {
            Atom::Literal(Lit::Bool(b)) => Atom::Literal(Lit::Int(i32::from(*b))),
            _ => atom.clone(),
        });
    }

    // Once toInt has been stripped, a product containing Boolean atoms has
    // no Essence integer domain. Derive the auxiliary domains one pair at a
    // time using Minion's zero-or-one interpretation.
    if let Expr::Product(_, factors) = &expr
        && let Some(factors) = factors.unwrap_list_cow()
        && let Some((first, rest)) = factors.split_first()
        && factors
            .iter()
            .any(|factor| factor.try_return_type() == Some(ReturnType::Bool))
    {
        let first = flatten_weighted_sum_product_factor(first.clone(), symtab, top_level_exprs)?;
        return rest.iter().try_fold(first, |acc, factor| {
            flatten_weighted_sum_binary_product(acc.into(), factor.clone(), symtab, top_level_exprs)
        });
    }

    let (reference, top) = to_aux_var_in(&expr, symtab).ok_or(RuleNotApplicable)?;
    top_level_exprs.push(top);

    Ok(Atom::Reference(reference))
}

#[register_rule("Minion", 4200, [Eq / SafeDiv, AuxDeclaration / SafeDiv])]
fn introduce_diveq(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    // div = val
    let val: Atom;
    let div: Moo<Expr>;
    let meta: Metadata;

    match expr.clone() {
        Expr::Eq(m, a, b) => {
            meta = m;

            let a_atom: Option<&Atom> = (&a).try_into().ok();
            let b_atom: Option<&Atom> = (&b).try_into().ok();

            if let Some(f) = a_atom {
                // val = div
                val = f.clone();
                div = b;
            } else if let Some(f) = b_atom {
                // div = val
                val = f.clone();
                div = a;
            } else {
                return Err(RuleNotApplicable);
            }
        }
        Expr::AuxDeclaration(m, reference, e) => {
            meta = m;
            val = Atom::Reference(reference);
            div = e;
        }
        _ => {
            return Err(RuleNotApplicable);
        }
    }

    if !(matches!(&*div, Expr::SafeDiv(_, _, _))) {
        return Err(RuleNotApplicable);
    }

    let Expr::SafeDiv(_, a, b) = div.as_ref() else {
        return Err(RuleNotApplicable);
    };
    let a: &Atom = a.as_ref().try_into().or(Err(RuleNotApplicable))?;
    let b: &Atom = b.as_ref().try_into().or(Err(RuleNotApplicable))?;

    Ok(RuleEffect::pure(Expr::MinionDivEqUndefZero(
        meta,
        Moo::new(a.clone()),
        Moo::new(b.clone()),
        Moo::new(val),
    )))
}

#[register_rule("Minion", 4200, [Eq / SafeMod, AuxDeclaration / SafeMod])]
fn introduce_modeq(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    // div = val
    let val: Atom;
    let div: Moo<Expr>;
    let meta: Metadata;

    match expr.clone() {
        Expr::Eq(m, a, b) => {
            meta = m;
            let a_atom: Option<&Atom> = (&a).try_into().ok();
            let b_atom: Option<&Atom> = (&b).try_into().ok();

            if let Some(f) = a_atom {
                // val = div
                val = f.clone();
                div = b;
            } else if let Some(f) = b_atom {
                // div = val
                val = f.clone();
                div = a;
            } else {
                return Err(RuleNotApplicable);
            }
        }
        Expr::AuxDeclaration(m, reference, e) => {
            meta = m;
            val = Atom::Reference(reference);
            div = e;
        }
        _ => {
            return Err(RuleNotApplicable);
        }
    }

    if !(matches!(&*div, Expr::SafeMod(_, _, _))) {
        return Err(RuleNotApplicable);
    }

    let Expr::SafeMod(_, a, b) = div.as_ref() else {
        return Err(RuleNotApplicable);
    };
    let a: &Atom = a.as_ref().try_into().or(Err(RuleNotApplicable))?;
    let b: &Atom = b.as_ref().try_into().or(Err(RuleNotApplicable))?;

    Ok(RuleEffect::pure(Expr::MinionModuloEqUndefZero(
        meta,
        Moo::new(a.clone()),
        Moo::new(b.clone()),
        Moo::new(val),
    )))
}

/// Lowers a Lee-metric atom `min([|e|, K - |e|])` to flat Minion constraints in one step.
///
/// The alphabet-size form `min([|x - y|, K - |x - y|])` otherwise pays a long micro-pipeline
/// (`minus_to_sum`, flatten, `introduce_abseq`, `introduce_mineq`, `matrix_to_list`) and, worse,
/// duplicates work on the two copies of `|e|`. This rule runs above `minus_to_sum` (8400) so the
/// shared absolute value is preserved, and emits:
///
/// - `diff` channelled from `e` (weighted sum when `e` is an atomic minus),
/// - `AbsEq(abs, diff)`,
/// - `abs + complement = K`,
/// - `FlatMinEq([abs, complement], result)`.
///
/// Also accepts the post-`minus_to_sum` complement shape `sum([K, -(|e|)])`.
#[register_rule("Minion", 8600, [Min])]
fn introduce_lee_distance_atom(expr: &Expr, symbols: &SymbolTable) -> ApplicationResult {
    let Some((inner, alphabet_size)) = match_lee_distance_min(expr) else {
        return Err(RuleNotApplicable);
    };

    let result_domain = expr.domain_of().ok_or(ApplicationError::DomainError)?;
    let abs_domain = Expr::Abs(Metadata::new(), Moo::new(inner.clone()))
        .domain_of()
        .ok_or(ApplicationError::DomainError)?;

    let mut symbols = symbols.clone();
    let mut new_tops: Vec<Expr> = Vec::new();

    let diff_atom = flatten_lee_diff_to_atom(inner, &mut symbols, &mut new_tops)?;

    let abs_atom = Atom::new_ref(symbols.gen_find_auxiliary(&abs_domain));
    new_tops.push(Expr::FlatAbsEq(
        Metadata::new(),
        Moo::new(abs_atom.clone()),
        Moo::new(diff_atom),
    ));

    let complement_domain = Domain::int(vec![Range::Bounded(0, alphabet_size)]);
    let complement_atom = Atom::new_ref(symbols.gen_find_auxiliary(&complement_domain));
    let alphabet_atom = Atom::Literal(Lit::Int(alphabet_size));
    new_tops.push(Expr::FlatSumLeq(
        Metadata::new(),
        vec![abs_atom.clone(), complement_atom.clone()],
        alphabet_atom.clone(),
    ));
    new_tops.push(Expr::FlatSumGeq(
        Metadata::new(),
        vec![abs_atom.clone(), complement_atom.clone()],
        alphabet_atom,
    ));

    let result_atom = Atom::new_ref(symbols.gen_find_auxiliary(&result_domain));
    new_tops.push(Expr::FlatMinEq(
        Metadata::new(),
        vec![abs_atom, complement_atom],
        result_atom.clone(),
    ));

    Ok(RuleEffect::new(
        Expr::Atomic(Metadata::new(), result_atom),
        new_tops,
        symbols,
    ))
}

/// Match `min([|e|, K - |e|])` / `min([|e|, sum([K, -(|e|)])])`, returning `(e, K)`.
fn match_lee_distance_min(expr: &Expr) -> Option<(Expr, i32)> {
    let Expr::Min(_, inside) = expr else {
        return None;
    };
    let (elems, _) = inside.as_ref().clone().unwrap_matrix_unchecked()?;
    if elems.len() != 2 {
        return None;
    }
    match_lee_distance_arms(&elems[0], &elems[1])
        .or_else(|| match_lee_distance_arms(&elems[1], &elems[0]))
}

fn match_lee_distance_arms(abs_arm: &Expr, complement_arm: &Expr) -> Option<(Expr, i32)> {
    let Expr::Abs(_, inner) = abs_arm else {
        return None;
    };
    let alphabet_size = match_lee_complement(complement_arm, inner.as_ref())?;
    if alphabet_size <= 0 {
        return None;
    }
    Some((Moo::unwrap_or_clone(inner.clone()), alphabet_size))
}

fn match_lee_complement(complement: &Expr, expected_inner: &Expr) -> Option<i32> {
    match complement {
        Expr::Minus(_, lhs, rhs) => {
            let alphabet_size = as_int_literal(lhs.as_ref())?;
            let Expr::Abs(_, inner) = rhs.as_ref() else {
                return None;
            };
            (inner.as_ref() == expected_inner).then_some(alphabet_size)
        }
        Expr::Sum(_, matrix) => {
            let matrix = matrix.as_ref().clone();
            let terms = if matrix.is_list() {
                matrix.into_list()
            } else {
                matrix
                    .unwrap_matrix_unchecked()
                    .map(|(elements, _)| elements)
            }?;
            if terms.len() != 2 {
                return None;
            }
            match_lee_sum_complement(&terms[0], &terms[1], expected_inner)
                .or_else(|| match_lee_sum_complement(&terms[1], &terms[0], expected_inner))
        }
        _ => None,
    }
}

fn match_lee_sum_complement(a: &Expr, b: &Expr, expected_inner: &Expr) -> Option<i32> {
    let alphabet_size = as_int_literal(a)?;
    let Expr::Neg(_, negand) = b else {
        return None;
    };
    let Expr::Abs(_, inner) = negand.as_ref() else {
        return None;
    };
    (inner.as_ref() == expected_inner).then_some(alphabet_size)
}

fn as_int_literal(expr: &Expr) -> Option<i32> {
    match expr {
        Expr::Atomic(_, Atom::Literal(Lit::Int(n))) => Some(*n),
        _ => None,
    }
}

/// Channel `e` into an atom for the Lee abs argument, preferring a flat weighted sum for `a - b`.
fn flatten_lee_diff_to_atom(
    inner: Expr,
    symbols: &mut SymbolTable,
    top_level_exprs: &mut Vec<Expr>,
) -> Result<Atom, ApplicationError> {
    if let Expr::Minus(_, lhs, rhs) = &inner {
        let lhs_atom: Result<&Atom, _> = lhs.as_ref().try_into();
        let rhs_atom: Result<&Atom, _> = rhs.as_ref().try_into();
        if let (Ok(a), Ok(b)) = (lhs_atom, rhs_atom) {
            let domain = inner.domain_of().ok_or(ApplicationError::DomainError)?;
            let diff = Atom::new_ref(symbols.gen_find_auxiliary(&domain));
            let terms = vec![
                WeightedTerm {
                    coefficient: 1,
                    atom: a.clone(),
                },
                WeightedTerm {
                    coefficient: -1,
                    atom: b.clone(),
                },
            ];
            let total = Moo::new(diff.clone());
            top_level_exprs.push(Expr::FlatWeightedSumLeq(
                Metadata::new(),
                terms.clone(),
                total.clone(),
            ));
            top_level_exprs.push(Expr::FlatWeightedSumGeq(Metadata::new(), terms, total));
            return Ok(diff);
        }
    }

    flatten_expression_to_atom(inner, symbols, top_level_exprs)
}

/// Lowers a bare `min([a, b, ...])` to an auxiliary bound by Minion's native `min` constraint.
///
/// Priority is above Base `min_to_var` so Minion keeps Savile Row's `min(vars, aux)` encoding
/// instead of expanding into leq/or/eq constraints that become watched-or.
#[register_rule("Minion", 6100, [Min])]
fn introduce_mineq_from_min(expr: &Expr, symbols: &SymbolTable) -> ApplicationResult {
    let Expr::Min(_, inside_min_expr) = expr else {
        return Err(RuleNotApplicable);
    };

    let Some(exprs) = inside_min_expr.as_ref().clone().into_list() else {
        return Err(RuleNotApplicable);
    };
    if exprs.is_empty() {
        return Err(RuleNotApplicable);
    }

    let domain = expr.domain_of().ok_or(ApplicationError::DomainError)?;
    let mut symbols = symbols.clone();
    let mut new_tops: Vec<Expr> = Vec::new();

    let mut atoms = Vec::with_capacity(exprs.len());
    for child in exprs {
        atoms.push(flatten_expression_to_atom(
            child,
            &mut symbols,
            &mut new_tops,
        )?);
    }

    let aux = Atom::new_ref(symbols.gen_find_auxiliary(&domain));
    new_tops.push(Expr::FlatMinEq(Metadata::new(), atoms, aux.clone()));

    Ok(RuleEffect::new(
        Expr::Atomic(Metadata::new(), aux),
        new_tops,
        symbols,
    ))
}

/// Lowers `x = min([a, b, ...])` / auxiliary declarations of `min` to [`Expr::FlatMinEq`].
#[register_rule("Minion", 6100, [Eq / Min, AuxDeclaration / Min])]
fn introduce_mineq(expr: &Expr, symbols: &SymbolTable) -> ApplicationResult {
    let (result, min_expr): (Atom, Expr) = match expr.clone() {
        Expr::Eq(_, a, b) => {
            let a = Moo::unwrap_or_clone(a);
            let b = Moo::unwrap_or_clone(b);
            let a_atom: Option<&Atom> = (&a).try_into().ok();
            let b_atom: Option<&Atom> = (&b).try_into().ok();

            if let Some(a_atom) = a_atom {
                Ok((a_atom.clone(), b))
            } else if let Some(b_atom) = b_atom {
                Ok((b_atom.clone(), a))
            } else {
                Err(RuleNotApplicable)
            }
        }
        Expr::AuxDeclaration(_, reference, inner) => {
            Ok((Atom::Reference(reference), Moo::unwrap_or_clone(inner)))
        }
        _ => Err(RuleNotApplicable),
    }?;

    let Expr::Min(_, inside_min_expr) = min_expr else {
        return Err(RuleNotApplicable);
    };
    let Some(exprs) = inside_min_expr.as_ref().clone().into_list() else {
        return Err(RuleNotApplicable);
    };
    if exprs.is_empty() {
        return Err(RuleNotApplicable);
    }

    let mut symbols = symbols.clone();
    let mut new_tops: Vec<Expr> = Vec::new();
    let mut atoms = Vec::with_capacity(exprs.len());
    for child in exprs {
        atoms.push(flatten_expression_to_atom(
            child,
            &mut symbols,
            &mut new_tops,
        )?);
    }

    let flat = Expr::FlatMinEq(Metadata::new(), atoms, result);
    if new_tops.is_empty() {
        Ok(RuleEffect::pure(flat))
    } else {
        Ok(RuleEffect::new(flat, new_tops, symbols))
    }
}

#[register_rule("Minion", 4400, [Eq / Abs, AuxDeclaration / Abs])]
fn introduce_abseq(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let (x, abs_y): (Atom, Expr) = match expr.clone() {
        Expr::Eq(_, a, b) => {
            let a: Expr = Moo::unwrap_or_clone(a);
            let b: Expr = Moo::unwrap_or_clone(b);
            let a_atom: Option<&Atom> = (&a).try_into().ok();
            let b_atom: Option<&Atom> = (&b).try_into().ok();

            if let Some(a_atom) = a_atom {
                Ok((a_atom.clone(), b))
            } else if let Some(b_atom) = b_atom {
                Ok((b_atom.clone(), a))
            } else {
                Err(RuleNotApplicable)
            }
        }

        Expr::AuxDeclaration(_, reference, expr) => {
            let a = Atom::Reference(reference);
            let expr = Moo::unwrap_or_clone(expr);
            Ok((a, expr))
        }

        _ => Err(RuleNotApplicable),
    }?;

    let Expr::Abs(_, y) = abs_y else {
        return Err(RuleNotApplicable);
    };

    let y = Moo::unwrap_or_clone(y);
    let y: Atom = y.try_into().or(Err(RuleNotApplicable))?;

    Ok(RuleEffect::pure(Expr::FlatAbsEq(
        Metadata::new(),
        Moo::new(x),
        Moo::new(y),
    )))
}

/// Introduces a `MinionPowEq` constraint from a `SafePow`
#[register_rule("Minion", 4200, [Eq / SafePow, AuxDeclaration / SafePow])]
fn introduce_poweq(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let (a, b, total) = match expr.clone() {
        Expr::Eq(_, e1, e2) => match (Moo::unwrap_or_clone(e1), Moo::unwrap_or_clone(e2)) {
            (Expr::Atomic(_, total), Expr::SafePow(_, a, b)) => Ok((a, b, total)),
            (Expr::SafePow(_, a, b), Expr::Atomic(_, total)) => Ok((a, b, total)),
            _ => Err(RuleNotApplicable),
        },

        Expr::AuxDeclaration(_, total_reference, e) => match Moo::unwrap_or_clone(e) {
            Expr::SafePow(_, a, b) => {
                let total_ref_atom = Atom::Reference(total_reference);
                Ok((a, b, total_ref_atom))
            }
            _ => Err(RuleNotApplicable),
        },
        _ => Err(RuleNotApplicable),
    }?;

    let a: Atom = Moo::unwrap_or_clone(a)
        .try_into()
        .or(Err(RuleNotApplicable))?;
    let b: Atom = Moo::unwrap_or_clone(b)
        .try_into()
        .or(Err(RuleNotApplicable))?;

    // `SafePow` leaves its value unconstrained where `a ** b` is undefined (negative exponents and
    // `0 ** 0`); definedness is enforced separately. Minion's `pow` instead fails on most negative
    // exponents and gives `0 ** 0 = 1`, so it only defines the result where the power is defined.
    let can_be_zero = |atom: &Atom| {
        atom.domain_of()
            .resolve()
            .ok()
            .is_none_or(|domain| domain.contains(&Lit::Int(0)).unwrap_or(true))
    };
    let mut defined = Vec::new();
    if can_be_zero(&a) && can_be_zero(&b) {
        defined.push(Expr::Or(
            Metadata::new(),
            Moo::new(matrix_expr![
                Expr::Neq(
                    Metadata::new(),
                    Moo::new(Expr::Atomic(Metadata::new(), a.clone())),
                    Moo::new(0.into()),
                ),
                Expr::Neq(
                    Metadata::new(),
                    Moo::new(Expr::Atomic(Metadata::new(), b.clone())),
                    Moo::new(0.into()),
                ),
            ]),
        ));
    }
    if minion_atom_as_i32_bounds(&b).is_none_or(|(low, _)| low < 0) {
        defined.push(Expr::Geq(
            Metadata::new(),
            Moo::new(Expr::Atomic(Metadata::new(), b.clone())),
            Moo::new(0.into()),
        ));
    }

    let pow = Expr::MinionPow(Metadata::new(), Moo::new(a), Moo::new(b), Moo::new(total));
    if defined.is_empty() {
        return Ok(RuleEffect::pure(pow));
    }
    let defined = if defined.len() == 1 {
        defined.pop().unwrap()
    } else {
        Expr::And(Metadata::new(), Moo::new(into_matrix_expr!(defined)))
    };
    Ok(RuleEffect::pure(Expr::Imply(
        Metadata::new(),
        Moo::new(defined),
        Moo::new(pow),
    )))
}

/// Compare only pairs present in a decision-filtered comprehension.
/// `allDifferent([x[i] | i : int(1..2), g[i]]) ~~> (g[1] /\ g[2]) -> x[1] != x[2]`.
/// With `allDifferentExcept`, an equal pair may also share the exempt value.
#[register_rule("Minion", 1997, [AllDifferent, AllDifferentExcept])]
fn filtered_all_different(expr: &Expr, symbols: &SymbolTable) -> ApplicationResult {
    use crate::passes::comprehensions::expansion::filtered_matrix_items;

    let (matrix, except) = match expr {
        Expr::AllDifferent(_, matrix) => (matrix, None),
        Expr::AllDifferentExcept(_, matrix, except) if except.is_safe_resolving_lettings() => {
            (matrix, Some(except))
        }
        _ => return Err(RuleNotApplicable),
    };
    let filtered = filtered_matrix_items(matrix, symbols).ok_or(RuleNotApplicable)?;
    let mut checks = filtered.checks;
    let symbols = filtered.symbols;
    let entries = filtered.items;
    for [[g, x], [h, y]] in entries.iter().array_combinations() {
        let both = Expr::And(
            Metadata::new(),
            Moo::new(matrix_expr![g.clone(), h.clone()]),
        );
        let distinct = distinct_pair(x, y, except);
        checks.push(Expr::Imply(
            Metadata::new(),
            Moo::new(both),
            Moo::new(distinct),
        ));
    }
    Ok(RuleEffect::with_symbols(
        Expr::And(Metadata::new(), Moo::new(into_matrix_expr![checks])),
        symbols,
    ))
}

/// Minion can use a scalar directly. A compound value needs comparisons
/// on its representation, even when it is already a reference.
fn is_compound_value(value: &Expr) -> bool {
    !matches!(
        value.try_return_type(),
        None | Some(
            ReturnType::Unknown
                | ReturnType::Int
                | ReturnType::Bool
                | ReturnType::EnumeratedType(_)
                | ReturnType::UnnamedType(_)
        )
    )
}

/// Compare whole values before the matrix or its entries are represented.
/// `allDifferent([a,b,c]) ~~> and([!(a=b), !(a=c), !(b=c)])` for structured entries.
#[register_rule("Minion", 8800, [AllDifferent])]
fn compound_all_diff(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::AllDifferent(_, matrix) = expr else {
        return Err(RuleNotApplicable);
    };
    let (entries, _) = matrix
        .unwrap_matrix_unchecked_ref()
        .ok_or(RuleNotApplicable)?;
    let Some(first) = entries.first() else {
        return Err(RuleNotApplicable);
    };
    if !is_compound_value(first) || !entries.iter().all(Expr::is_safe_resolving_lettings) {
        return Err(RuleNotApplicable);
    }
    let comparisons = entries
        .iter()
        .array_combinations()
        .map(|[a, b]| {
            let eq = Expr::Eq(Metadata::new(), Moo::new(a.clone()), Moo::new(b.clone()));
            Expr::Not(Metadata::new(), Moo::new(eq))
        })
        .collect_vec();
    Ok(RuleEffect::pure(Expr::And(
        Metadata::new(),
        Moo::new(into_matrix_expr![comparisons]),
    )))
}

/// Keep nominal values in the same order when passing their ranks to Minion.
/// `allDifferent([x,Red]) ~~> allDifferent([rank(x),0])` if Red is the first member.
#[register_rule("Minion", 4200, [AllDifferent])]
fn introduce_flat_alldiff(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::AllDifferent(_, es) = expr else {
        return Err(RuleNotApplicable);
    };

    let matrix_expr = match es.as_ref() {
        Expr::Flatten(_, None, m) => Moo::unwrap_or_clone(m.clone()),
        _ => Moo::unwrap_or_clone(es.clone()),
    };

    let es = if matrix_expr.is_list() {
        matrix_expr.into_list()
    } else {
        matrix_expr
            .unwrap_matrix_unchecked()
            .map(|(elements, _)| elements)
    }
    .ok_or(RuleNotApplicable)?;

    if let Some(ty @ (ReturnType::EnumeratedType(_) | ReturnType::UnnamedType(_))) =
        es.first().and_then(Expr::try_return_type)
    {
        let last = match &ty {
            ReturnType::EnumeratedType(t) => {
                Some(i32::try_from(t.len()).map_err(|_| RuleNotApplicable)? - 1)
            }
            _ => None,
        };
        let ranks = es
            .iter()
            .map(|entry| {
                if entry.try_return_type().as_ref() != Some(&ty) {
                    return None;
                }
                crate::types::enumerated::nominal_rank(entry, last)
            })
            .collect::<Option<Vec<_>>>()
            .ok_or(RuleNotApplicable)?;
        return Ok(RuleEffect::pure(Expr::AllDifferent(
            Metadata::new(),
            Moo::new(into_matrix_expr![ranks]),
        )));
    }

    let atoms = es
        .into_iter()
        .map(|e| match e {
            Expr::Atomic(_, atom) => Ok(atom),
            _ => Err(RuleNotApplicable),
        })
        .process_results(|iter| iter.collect_vec())?;

    Ok(RuleEffect::pure(Expr::FlatAllDifferent(
        Metadata::new(),
        atoms,
    )))
}

fn unwrap_flatten_operand(operand: &Moo<Expr>) -> Option<Moo<Expr>> {
    match operand.as_ref() {
        Expr::Flatten(_, None, inner) => Some(inner.clone()),
        _ => None,
    }
}

/// Unwraps `flatten(m)` operands in global cardinality constraints.
#[register_rule("Minion", 4050, [AtMost, AtLeast, MinionGcc, MinionGccWeak])]
fn unwrap_flatten_in_global_cardinality(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    match expr {
        Expr::AtMost(meta, vars, bounds) => {
            let Some(vars) = unwrap_flatten_operand(vars) else {
                return Err(RuleNotApplicable);
            };
            Ok(RuleEffect::pure(Expr::AtMost(
                meta.clone(),
                vars,
                bounds.clone(),
            )))
        }
        Expr::AtLeast(meta, vars, bounds) => {
            let Some(vars) = unwrap_flatten_operand(vars) else {
                return Err(RuleNotApplicable);
            };
            Ok(RuleEffect::pure(Expr::AtLeast(
                meta.clone(),
                vars,
                bounds.clone(),
            )))
        }
        Expr::MinionGcc(meta, vars, values, counts) => {
            let Some(vars) = unwrap_flatten_operand(vars) else {
                return Err(RuleNotApplicable);
            };
            Ok(RuleEffect::pure(Expr::MinionGcc(
                meta.clone(),
                vars,
                values.clone(),
                counts.clone(),
            )))
        }
        Expr::MinionGccWeak(meta, vars, values, counts) => {
            let Some(vars) = unwrap_flatten_operand(vars) else {
                return Err(RuleNotApplicable);
            };
            Ok(RuleEffect::pure(Expr::MinionGccWeak(
                meta.clone(),
                vars,
                values.clone(),
                counts.clone(),
            )))
        }
        _ => Err(RuleNotApplicable),
    }
}

/// Check the size of the value graph before selecting a matching propagator.
pub(super) fn matching_too_large(inputs: &[Expr]) -> bool {
    conjure_cp::solver::adaptors::minion::matching_too_large(
        inputs
            .iter()
            .filter_map(|input| input.with_resolved(Expr::domain_of).flatten()),
    )
}

/// `allDifferentExcept(xs, e) ~~> and([v = e \/ count[v] <= 1 | v <- values])`.
/// A separate gccweak defines each occurrence count, including beneath reification.
#[register_rule("Minion", 4100, [AllDifferentExcept])]
fn alldifferent_except_to_gccweak(expr: &Expr, symbols: &SymbolTable) -> ApplicationResult {
    let Expr::AllDifferentExcept(_, matrix, except) = expr else {
        return Err(RuleNotApplicable);
    };
    let inputs = super::counting::matrix_entries(matrix).ok_or(RuleNotApplicable)?;
    if !expr.is_safe_resolving_lettings() {
        return Err(RuleNotApplicable);
    }
    if inputs.len() < 2 {
        return Ok(RuleEffect::pure(true.into()));
    }
    if !except.domain_of().is_some_and(|domain| domain.is_int()) || matching_too_large(&inputs) {
        return Ok(RuleEffect::pure(pairwise_except(&inputs, except)));
    }
    let size = i32::try_from(inputs.len()).map_err(|_| RuleNotApplicable)?;
    let mut values = std::collections::BTreeSet::new();
    // Large domains use pairwise comparisons rather than enumerating every value.
    let limit = inputs.len().saturating_mul(inputs.len());
    for input in &inputs {
        // An integer letting may have a symbolic singleton domain such as int(x).
        // Use the possible values of its definition to choose the counters.
        let Some(domain) = input
            .with_resolved(Expr::domain_of)
            .flatten()
            .and_then(|d| d.resolve().ok())
        else {
            return Ok(RuleEffect::pure(pairwise_except(&inputs, except)));
        };
        if !matches!(domain.as_ref(), GroundDomain::Int(_, _)) {
            return Err(RuleNotApplicable);
        }
        for value in domain.values().map_err(|_| RuleNotApplicable)? {
            let Lit::Int(value) = value else {
                return Err(RuleNotApplicable);
            };
            values.insert(value);
            if values.len() > limit {
                return Ok(RuleEffect::pure(pairwise_except(&inputs, except)));
            }
        }
    }
    let mut symbols = symbols.clone();
    let mut counts = Vec::new();
    let mut bounds = Vec::new();
    let mut literals = Vec::new();
    for value in values {
        let count: Expr =
            Reference::new(symbols.gen_find_auxiliary(&Domain::int(vec![Range::Bounded(0, size)])))
                .into();
        let value: Expr = value.into();
        bounds.push(Expr::Or(
            Metadata::new(),
            Moo::new(into_matrix_expr![vec![
                Expr::Eq(Metadata::new(), except.clone(), Moo::new(value.clone())),
                Expr::Leq(Metadata::new(), Moo::new(count.clone()), Moo::new(1.into())),
            ]]),
        ));
        counts.push(count);
        literals.push(value);
    }
    let definition = Expr::MinionGccWeak(
        Metadata::new(),
        Moo::new(into_matrix_expr![inputs]),
        Moo::new(into_matrix_expr![literals]),
        Moo::new(into_matrix_expr![counts]),
    );
    Ok(RuleEffect::new(
        Expr::And(Metadata::new(), Moo::new(into_matrix_expr![bounds])),
        vec![definition],
        symbols,
    ))
}

/// Permit equal entries only when they share the exception.
fn distinct_pair(left: &Expr, right: &Expr, except: Option<&Moo<Expr>>) -> Expr {
    let left = Moo::new(left.clone());
    let different = Expr::Neq(Metadata::new(), left.clone(), Moo::new(right.clone()));
    let Some(except) = except else {
        return different;
    };
    let exempt = Expr::Eq(Metadata::new(), left, except.clone());
    Expr::Or(Metadata::new(), Moo::new(matrix_expr![different, exempt]))
}

/// Compare whole values for non-integer exceptions and large integer domains.
fn pairwise_except(inputs: &[Expr], except: &Moo<Expr>) -> Expr {
    let pairs = inputs
        .iter()
        .array_combinations()
        .map(|[left, right]| distinct_pair(left, right, Some(except)))
        .collect_vec();
    Expr::And(Metadata::new(), Moo::new(into_matrix_expr![pairs]))
}

/// Native element requires a valid index; materialise identity entries across the finite bounds.
#[register_rule("Minion", 19500, [ElementId])]
fn total_identity_element(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::ElementId(_, matrix, index) = expr else {
        return Err(RuleNotApplicable);
    };
    let (entries, labels) = (**matrix)
        .clone()
        .unwrap_matrix_unchecked()
        .ok_or(RuleNotApplicable)?;
    if entries.is_empty() {
        let default = if index.return_type() == ReturnType::Bool {
            Expr::ToInt(Metadata::new(), index.clone())
        } else {
            (**index).clone()
        };
        return Ok(RuleEffect::pure(default));
    }
    if entries
        .iter()
        .any(|entry| !matches!(entry.return_type(), ReturnType::Int | ReturnType::Bool))
    {
        return Err(RuleNotApplicable);
    }
    let labels = if matrix.is_list() {
        (1..=entries.len())
            .map(|label| i32::try_from(label).ok())
            .collect::<Option<Vec<_>>>()
            .ok_or(RuleNotApplicable)?
    } else {
        labels
            .resolve()
            .map_err(|_| RuleNotApplicable)?
            .values()
            .map_err(|_| RuleNotApplicable)?
            .map(|label| match label {
                Lit::Int(value) => Some(value),
                Lit::Bool(value) => Some(i32::from(value)),
                _ => None,
            })
            .collect::<Option<Vec<_>>>()
            .ok_or(RuleNotApplicable)?
    };
    if labels.len() != entries.len() {
        return Err(RuleNotApplicable);
    }
    let domain = index
        .domain_of()
        .ok_or(RuleNotApplicable)?
        .resolve()
        .map_err(|_| RuleNotApplicable)?;
    let (minimum, maximum, index) = match domain.as_ref() {
        GroundDomain::Bool => (0, 1, Expr::ToInt(Metadata::new(), index.clone())),
        GroundDomain::Int(ranges, _) => {
            let bounds = ranges
                .iter()
                .map(|range| match range {
                    Range::Single(value) => Some((*value, *value)),
                    Range::Bounded(lower, upper) => Some((*lower, *upper)),
                    _ => None,
                })
                .collect::<Option<Vec<_>>>()
                .ok_or(RuleNotApplicable)?;
            (
                bounds
                    .iter()
                    .map(|(lower, _)| *lower)
                    .min()
                    .ok_or(RuleNotApplicable)?,
                bounds
                    .iter()
                    .map(|(_, upper)| *upper)
                    .max()
                    .ok_or(RuleNotApplicable)?,
                (**index).clone(),
            )
        }
        _ => return Err(RuleNotApplicable),
    };
    let entries: HashMap<_, _> = labels.into_iter().zip(entries).collect();
    let total = (minimum..=maximum)
        .map(|label| {
            let entry = entries.get(&label).cloned().unwrap_or_else(|| label.into());
            if entry.return_type() == ReturnType::Bool {
                Expr::ToInt(Metadata::new(), Moo::new(entry))
            } else {
                entry
            }
        })
        .collect::<Vec<_>>();
    Ok(RuleEffect::pure(Expr::UnsafeIndex(
        Metadata::new(),
        Moo::new(into_matrix_expr![total; Domain::int(vec![Range::Bounded(minimum, maximum)])]),
        vec![index],
    )))
}

/// Introduces `MinionElementOne` from an auxiliary variable bound to `indexOf`.
#[register_rule("Minion", 4400, [AuxDeclaration])]
fn introduce_index_of_from_aux_decl(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::AuxDeclaration(_, reference, inner) = expr else {
        return Err(RuleNotApplicable);
    };

    let Expr::IndexOf(_, matrix, value) = inner.as_ref() else {
        return Err(RuleNotApplicable);
    };

    let value_expr = value.as_ref();
    let matrix_elems = (**matrix)
        .clone()
        .unwrap_matrix_unchecked()
        .map(|(elements, _)| elements);

    if let Some(elems) = matrix_elems {
        let mut atom_list = vec![];
        for elem in elems {
            let Expr::Atomic(_, elem) = elem else {
                return Err(RuleNotApplicable);
            };
            atom_list.push(elem);
        }

        // Compound keys need ordinary Essence equalities, even when the argument
        // itself is a tuple expression rather than a single variable.
        if let Some(lookup) = compound_index_of_lookup(&atom_list, value_expr, reference) {
            return Ok(RuleEffect::pure(lookup));
        }
        let Expr::Atomic(_, value_atom) = value_expr else {
            // The key may itself be an image, as in f(f(x)).
            // indexOf(keys, a[i]) ~~> indexOf(keys, v), v =aux a[i].
            let reference = reference.clone();
            let matrix = matrix.clone();
            return defer_aux_var(value_expr, move |aux| {
                let lookup =
                    Expr::IndexOf(Metadata::new(), matrix.clone(), Moo::new(aux.as_expr()));
                RuleEffect::new(
                    Expr::AuxDeclaration(Metadata::new(), reference.clone(), Moo::new(lookup)),
                    vec![aux.top_level_expr()],
                    aux.symbols(),
                )
            })
            .ok_or(RuleNotApplicable);
        };

        if let Some(search_values) = literal_matrix_int_values(&atom_list)
            && index_of_value_may_be_outside_matrix(value_expr, &search_values)
        {
            let rows = index_of_table_rows(value_expr, &search_values)?;
            let tuple = into_matrix_expr![vec![
                value_expr.clone(),
                Expr::Atomic(Metadata::new(), Atom::Reference(reference.clone()),),
            ]];

            return Ok(RuleEffect::pure(Expr::Table(
                Metadata::new(),
                Moo::new(tuple),
                Moo::new(rows),
            )));
        }

        let atom_list = pad_indexed_index_of_list(matrix.as_ref(), atom_list.clone(), reference)
            .or_else(|| pad_represented_index_of_list(atom_list.clone(), reference))
            .unwrap_or(atom_list);

        return Ok(RuleEffect::pure(Expr::MinionElementOne(
            Metadata::new(),
            atom_list,
            Moo::new(Atom::Reference(reference.clone())),
            Moo::new(value_atom.clone()),
        )));
    }

    let Expr::Atomic(_, value_atom) = value_expr else {
        return Err(RuleNotApplicable);
    };
    let atom_list = indexed_index_of_inverse_lookup(matrix.as_ref(), value_expr)?;

    Ok(RuleEffect::pure(Expr::MinionElementOne(
        Metadata::new(),
        atom_list,
        Moo::new(value_atom.clone()),
        Moo::new(Atom::Reference(reference.clone())),
    )))
}

/// Compare compound keys by equality. The image guard tests membership, so position
/// one can stand for both the first key and an absent argument.
/// `indexOf([a,b], x) = p ~~> (x = b /\ p = 2) \/ (x != b /\ p = 1)`.
fn compound_index_of_lookup(
    atom_list: &[Atom],
    value_expr: &Expr,
    reference: &Reference,
) -> Option<Expr> {
    if literal_matrix_int_values(atom_list).is_some() {
        return None;
    }
    let literals: Vec<&Lit> = atom_list
        .iter()
        .map(|atom| match atom {
            Atom::Literal(lit) => Some(lit),
            Atom::Reference(_) => None,
        })
        .collect::<Option<_>>()?;

    let reference_expr = Expr::Atomic(Metadata::new(), Atom::Reference(reference.clone()));
    let mut choices = Vec::with_capacity(literals.len());
    let mut matches = Vec::new();
    for (index, lit) in literals.into_iter().enumerate().skip(1) {
        let candidate = Expr::Eq(
            Metadata::new(),
            Moo::new(value_expr.clone()),
            Moo::new(Expr::from(lit.clone())),
        );
        matches.push(candidate.clone());
        let position = Expr::Eq(
            Metadata::new(),
            Moo::new(reference_expr.clone()),
            Moo::new(Expr::from(i32::try_from(index + 1).ok()?)),
        );
        choices.push(Expr::And(
            Metadata::new(),
            Moo::new(matrix_expr![candidate, position]),
        ));
    }
    let first = Expr::Eq(
        Metadata::new(),
        Moo::new(reference_expr),
        Moo::new(Expr::from(1)),
    );
    let other = Expr::Or(Metadata::new(), Moo::new(into_matrix_expr![matches]));
    let absent = Expr::Not(Metadata::new(), Moo::new(other));
    choices.push(Expr::And(
        Metadata::new(),
        Moo::new(matrix_expr![absent, first]),
    ));

    Some(Expr::Or(
        Metadata::new(),
        Moo::new(into_matrix_expr![choices]),
    ))
}

fn indexed_index_of_inverse_lookup(
    matrix_expr: &Expr,
    value_expr: &Expr,
) -> Result<Vec<Atom>, ApplicationError> {
    let (elems, index_domain) =
        indexed_index_of_literal_parts(matrix_expr).ok_or(RuleNotApplicable)?;
    let GroundDomain::Int(index_ranges, _) = index_domain.as_ref() else {
        return Err(RuleNotApplicable);
    };
    let index_values = Range::values(index_ranges)
        .ok_or(RuleNotApplicable)?
        .collect_vec();

    if index_values.len() != elems.len() {
        return Err(RuleNotApplicable);
    }

    let value_domain = value_expr.domain_of().ok_or(RuleNotApplicable)?;
    let value_domain = value_domain.resolve().map_err(|_| RuleNotApplicable)?;
    let GroundDomain::Int(value_ranges, _) = value_domain.as_ref() else {
        return Err(RuleNotApplicable);
    };
    let value_values = Range::values(value_ranges)
        .ok_or(RuleNotApplicable)?
        .collect_vec();
    let max_value = value_values
        .iter()
        .copied()
        .max()
        .ok_or(RuleNotApplicable)?;
    if value_values.iter().any(|value| *value < 1) {
        return Err(RuleNotApplicable);
    }

    let mut lookup: Vec<i32> = (1..=max_value).collect();
    let mut seen_elements = HashSet::new();
    for (index, elem) in index_values.into_iter().zip(elems) {
        if elem < 1 || elem > max_value || !seen_elements.insert(elem) {
            return Err(RuleNotApplicable);
        }
        lookup[(elem - 1) as usize] = index;
    }

    Ok(lookup
        .into_iter()
        .map(|value| Atom::Literal(Lit::Int(value)))
        .collect())
}

fn pad_indexed_index_of_list(
    matrix_expr: &Expr,
    atom_list: Vec<Atom>,
    result: &Reference,
) -> Option<Vec<Atom>> {
    let index_domain = match matrix_expr {
        Expr::AbstractLiteral(_, AbstractLiteral::Matrix(_, index_domain)) => {
            index_domain.resolve().ok()?
        }
        Expr::Atomic(
            _,
            Atom::Literal(Lit::AbstractLiteral(AbstractLiteral::Matrix(_, index_domain))),
        ) => index_domain.clone(),
        _ => return None,
    };
    let GroundDomain::Int(index_ranges, _) = index_domain.as_ref() else {
        return None;
    };
    let index_values = Range::values(index_ranges)?.collect_vec();
    if index_values.len() != atom_list.len() {
        return None;
    }

    let result_domain = result.domain()?.resolve().ok()?;
    let GroundDomain::Int(result_ranges, _) = result_domain.as_ref() else {
        return None;
    };
    let max_result = Range::values(result_ranges)?.max()?;
    let mut padded: Vec<Atom> = (1..=max_result)
        .map(|value| Lit::Int(value).into())
        .collect();

    for (index, atom) in index_values.into_iter().zip(atom_list) {
        if !(1..=max_result).contains(&index) {
            return None;
        }
        padded[(index - 1) as usize] = atom;
    }

    Some(padded)
}

fn pad_represented_index_of_list(atom_list: Vec<Atom>, result: &Reference) -> Option<Vec<Atom>> {
    let result_domain = result.domain()?.resolve().ok()?;
    let GroundDomain::Int(result_ranges, _) = result_domain.as_ref() else {
        return None;
    };
    let result_values = Range::values(result_ranges)?.collect_vec();
    let max_result = result_values.iter().copied().max()?;
    if max_result <= atom_list.len() as i32 {
        return None;
    }

    let mut padded: Vec<Atom> = (1..=max_result)
        .map(|value| Lit::Int(value).into())
        .collect();
    let mut changed = false;
    for atom in atom_list {
        let position = represented_matrix_to_atom_index(&atom)?;
        if !(1..=max_result).contains(&position) {
            return None;
        }
        padded[(position - 1) as usize] = atom;
        changed = true;
    }

    changed.then_some(padded)
}

fn represented_matrix_to_atom_index(atom: &Atom) -> Option<i32> {
    let Atom::Reference(reference) = atom else {
        return None;
    };
    let name = reference.name();
    let Name::Represented(fields) = &*name else {
        return None;
    };
    let (_, rule, suffix) = fields.as_ref();
    if *rule != MatrixComponents::id() {
        return None;
    }
    suffix.as_str().parse().ok()
}

fn indexed_index_of_literal_parts(matrix_expr: &Expr) -> Option<(Vec<i32>, Moo<GroundDomain>)> {
    match matrix_expr {
        Expr::AbstractLiteral(_, AbstractLiteral::Matrix(elems, index_domain)) => Some((
            elems.iter().map(expr_int_literal).collect::<Option<_>>()?,
            index_domain.resolve().ok()?,
        )),
        Expr::Atomic(
            _,
            Atom::Literal(Lit::AbstractLiteral(AbstractLiteral::Matrix(elems, index_domain))),
        ) => Some((
            elems.iter().map(lit_int).collect::<Option<_>>()?,
            index_domain.clone(),
        )),
        _ => None,
    }
}

fn expr_int_literal(expr: &Expr) -> Option<i32> {
    match expr {
        Expr::Atomic(_, Atom::Literal(lit)) => lit_int(lit),
        _ => None,
    }
}

fn lit_int(lit: &Lit) -> Option<i32> {
    match lit {
        Lit::Int(value) => Some(*value),
        _ => None,
    }
}

fn literal_matrix_int_values(atoms: &[Atom]) -> Option<Vec<i32>> {
    atoms
        .iter()
        .map(|atom| match atom {
            Atom::Literal(lit) => lit_int(lit),
            _ => None,
        })
        .collect()
}

fn index_of_value_may_be_outside_matrix(value_expr: &Expr, search_values: &[i32]) -> bool {
    let Some(value_domain) = value_expr
        .domain_of()
        .and_then(|domain| domain.resolve().ok())
    else {
        return true;
    };
    let Ok(value_values) = value_domain.values_i32() else {
        return true;
    };

    value_values
        .iter()
        .any(|value| !search_values.contains(value))
}

/// Keep the position inside the values matrix for an absent key. The image rule
/// checks membership independently, so the first position is safe padding.
fn index_of_table_rows(value_expr: &Expr, search_values: &[i32]) -> Result<Expr, ApplicationError> {
    let value_domain = value_expr
        .domain_of()
        .ok_or(RuleNotApplicable)?
        .resolve()
        .map_err(|_| RuleNotApplicable)?;
    let value_values = value_domain.values_i32().map_err(|_| RuleNotApplicable)?;
    let value_to_index: HashMap<i32, i32> = search_values
        .iter()
        .enumerate()
        .map(|(index, value)| (*value, (index + 1) as i32))
        .collect();

    let rows = value_values
        .into_iter()
        .map(|value| {
            let index = value_to_index.get(&value).copied().unwrap_or(1);
            into_matrix_expr![vec![
                Expr::Atomic(Metadata::new(), Lit::Int(value).into()),
                Expr::Atomic(Metadata::new(), Lit::Int(index).into()),
            ]]
        })
        .collect_vec();

    Ok(into_matrix_expr![rows])
}

/// General (any-`Literal`) counterpart to [`indexed_index_of_literal_parts`], used when the
/// search target may itself be compound (e.g. a tuple), not just a plain int.
fn indexed_index_of_parts(matrix_expr: &Expr) -> Option<(Vec<Lit>, Moo<GroundDomain>)> {
    match matrix_expr {
        Expr::AbstractLiteral(_, AbstractLiteral::Matrix(elems, index_domain)) => Some((
            elems.iter().map(eval_constant).collect::<Option<_>>()?,
            index_domain.resolve().ok()?,
        )),
        Expr::Atomic(
            _,
            Atom::Literal(Lit::AbstractLiteral(AbstractLiteral::Matrix(elems, index_domain))),
        ) => Some((elems.clone(), index_domain.clone())),
        _ => None,
    }
}

/// Find the index of a constant value using the matrix's own labels.
fn fold_constant_index_of_to_index(index_of: &Expr) -> Option<Expr> {
    let Expr::IndexOf(_, matrix, value) = index_of else {
        return None;
    };
    let search_value = eval_constant(value.as_ref())?;
    let (elems, index_domain) = indexed_index_of_parts(matrix.as_ref())?;
    let GroundDomain::Int(index_ranges, _) = index_domain.as_ref() else {
        return None;
    };
    let index_values = Range::values(index_ranges)?.collect_vec();
    if elems.len() != index_values.len() {
        return None;
    }

    for (elem, index) in elems.into_iter().zip(index_values) {
        if elem.essence_eq(&search_value) {
            return Some(Expr::Atomic(
                Metadata::new(),
                Atom::Literal(Lit::Int(index)),
            ));
        }
    }

    // Match the identity-padding used by [`pad_indexed_index_of_list`] / Minion `element_one`
    // for partial permutations (e.g. `indexOf([j,i;int(i,j)], k)`): values absent from the
    // matrix map to themselves as indices. Without this, out-of-matrix lookups become unconstrained
    // auxiliaries and lex constraints are weakened. Only meaningful for a plain int value -- a
    // compound value has no "map to itself as an index" reading, so it's left unfolded (the
    // AuxDeclaration-based path, `compound_index_of_lookup`, still handles it structurally).
    if let Lit::Int(search_value) = search_value {
        return Some(Expr::Atomic(
            Metadata::new(),
            Atom::Literal(Lit::Int(search_value)),
        ));
    }
    None
}

/// A compound inverse lookup may be exposed by distributing an operation over a matrix.
/// `indexOf([{1,2},{3}], {2,1}) ~~> 1` for a constant lookup.
#[register_rule("Minion", 8800, [IndexOf])]
fn constant_compound_position(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::IndexOf(_, _, target) = expr else {
        return Err(RuleNotApplicable);
    };
    if !matches!(eval_constant(target), Some(Lit::AbstractLiteral(_))) {
        return Err(RuleNotApplicable);
    }
    fold_constant_index_of_to_index(expr)
        .map(RuleEffect::pure)
        .ok_or(RuleNotApplicable)
}

/// Introduces an auxiliary variable for `indexOf` used as a matrix index.
#[register_rule("Minion", 4300, [SafeIndex])]
fn flatten_index_of_index(expr: &Expr, _symbols: &SymbolTable) -> ApplicationResult {
    let Expr::SafeIndex(meta, subject, indices) = expr else {
        return Err(RuleNotApplicable);
    };

    if indices.len() != 1 {
        return Err(RuleNotApplicable);
    }

    let Expr::IndexOf(_, _, _) = indices[0].clone() else {
        return Err(RuleNotApplicable);
    };

    if let Some(index) = fold_constant_index_of_to_index(&indices[0]) {
        return Ok(RuleEffect::pure(Expr::SafeIndex(
            meta.clone(),
            subject.clone(),
            vec![index],
        )));
    }

    defer_aux_var(&indices[0], {
        let meta = meta.clone();
        let subject = subject.clone();
        move |aux_var_info| {
            RuleEffect::new(
                Expr::SafeIndex(meta.clone(), subject.clone(), vec![aux_var_info.as_expr()]),
                vec![aux_var_info.top_level_expr()],
                aux_var_info.symbols(),
            )
        }
    })
    .ok_or(RuleNotApplicable)
}

/// Introduces a Minion `MinusEq` constraint from `x = -y`, where x and y are atoms.
///
/// ```text
/// x = -y ~> MinusEq(x,y)
///
///   where x,y are atoms
/// ```
#[register_rule("Minion", 4400, [Eq])]
fn introduce_minuseq_from_eq(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::Eq(_, a, b) = expr else {
        return Err(RuleNotApplicable);
    };

    fn try_get_atoms(a: &Moo<Expr>, b: &Moo<Expr>) -> Option<(Atom, Atom)> {
        let a: &Atom = (&**a).try_into().ok()?;
        let Expr::Neg(_, b) = &**b else {
            return None;
        };

        let b: &Atom = b.try_into().ok()?;

        Some((a.clone(), b.clone()))
    }

    // x = - y. Find this symmetrically (a = - b or b = -a)
    let Some((x, y)) = try_get_atoms(a, b).or_else(|| try_get_atoms(b, a)) else {
        return Err(RuleNotApplicable);
    };

    Ok(RuleEffect::pure(Expr::FlatMinusEq(
        Metadata::new(),
        Moo::new(x),
        Moo::new(y),
    )))
}

/// Introduces a Minion `MinusEq` constraint from `x =aux -y`, where x and y are atoms.
///
/// ```text
/// x =aux -y ~> MinusEq(x,y)
///
///   where x,y are atoms
/// ```
#[register_rule("Minion", 4400, [AuxDeclaration])]
fn introduce_minuseq_from_aux_decl(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    // a =aux -b
    //
    let Expr::AuxDeclaration(_, reference, b) = expr else {
        return Err(RuleNotApplicable);
    };

    let a = Atom::Reference(reference.clone());

    let Expr::Neg(_, b) = (**b).clone() else {
        return Err(RuleNotApplicable);
    };

    let Ok(b) = b.try_into() else {
        return Err(RuleNotApplicable);
    };

    Ok(RuleEffect::pure(Expr::FlatMinusEq(
        Metadata::new(),
        Moo::new(a),
        Moo::new(b),
    )))
}

/// Converts an implication to either `ineq` or `reifyimply`
///
/// ```text
/// x -> y ~> ineq(x,y,0)
/// where x is atomic, y is atomic
///
/// x -> y ~> reifyimply(y,x)
/// where x is atomic, y is non-atomic
/// ```
#[register_rule("Minion", 4400, [Imply])]
fn introduce_reifyimply_ineq_from_imply(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::Imply(_, x, y) = expr else {
        return Err(RuleNotApplicable);
    };

    let x_atom: &Atom = x.as_ref().try_into().or(Err(RuleNotApplicable))?;

    // if both x and y are atoms,  x -> y ~> ineq(x,y,0)
    //
    // if only x is an atom, x -> y ~> reifyimply(y,x)
    if let Ok(y_atom) = TryInto::<&Atom>::try_into(y.as_ref()) {
        Ok(RuleEffect::pure(Expr::FlatIneq(
            Metadata::new(),
            Moo::new(x_atom.clone()),
            Moo::new(y_atom.clone()),
            Box::new(0.into()),
        )))
    } else {
        Ok(RuleEffect::pure(Expr::MinionReifyImply(
            Metadata::new(),
            y.clone(),
            x_atom.clone(),
        )))
    }
}

/// Constant-folds `indexOf(...) in domain` when the indexOf result domain is
/// already contained in `domain`.
#[register_rule("Minion", 4350, [InDomain])]
fn constant_fold_indomain_index_of(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::InDomain(_, e, domain) = expr else {
        return Err(RuleNotApplicable);
    };

    let Expr::IndexOf(..) = e.as_ref() else {
        return Err(RuleNotApplicable);
    };

    let expr_domain = e
        .domain_of()
        .ok_or(RuleNotApplicable)?
        .resolve()
        .map_err(|_| RuleNotApplicable)?;
    let domain = domain.resolve().map_err(|_| RuleNotApplicable)?;
    let intersection = expr_domain
        .intersect(&domain)
        .map_err(|_| RuleNotApplicable)?;

    let GroundDomain::Int(_, _) = expr_domain.as_ref() else {
        return Err(RuleNotApplicable);
    };
    let GroundDomain::Int(_, _) = &intersection else {
        return Err(RuleNotApplicable);
    };

    if normalise_int_domain(&intersection) == normalise_int_domain(expr_domain.as_ref()) {
        return Ok(RuleEffect::pure(true.into()));
    }

    if let Ok(values) = intersection.values_i32()
        && values.is_empty()
    {
        return Ok(RuleEffect::pure(false.into()));
    }

    Err(RuleNotApplicable)
}

fn normalise_int_domain(domain: &GroundDomain) -> GroundDomain {
    match domain {
        GroundDomain::Int(ranges, representation) => GroundDomain::Int(
            Range::squeeze(
                &ranges
                    .iter()
                    .map(|range| Range::new(range.low().copied(), range.high().copied()))
                    .collect_vec(),
            ),
            representation.clone(),
        ),
        _ => domain.clone(),
    }
}

/// Resolves `__n =aux matrix[index]` when `index` is a constant `indexOf` lookup.
#[register_rule("Minion", 4450, [AuxDeclaration])]
fn resolve_safeindex_index_of_aux(expr: &Expr, symbols: &SymbolTable) -> ApplicationResult {
    let Expr::AuxDeclaration(meta, reference, inner) = expr else {
        return Err(RuleNotApplicable);
    };

    let Expr::SafeIndex(index_meta, subject, indices) = inner.as_ref() else {
        return Err(RuleNotApplicable);
    };

    if indices.len() != 1 {
        return Err(RuleNotApplicable);
    }

    let index = fold_constant_index_of_to_index(&indices[0]).ok_or(RuleNotApplicable)?;
    let safeindex = Expr::SafeIndex(index_meta.clone(), subject.clone(), vec![index]);
    let RuleEffect { new_expression, .. } = try_index_matrix_components(&safeindex, symbols)?;

    Ok(RuleEffect::pure(Expr::Eq(
        meta.clone(),
        Moo::new(Expr::Atomic(
            Metadata::new(),
            Atom::Reference(reference.clone()),
        )),
        Moo::new(new_expression),
    )))
}

/// Rewrites `__n =aux matrix[indexOf(..., k)]` when constant `k` is absent from the matrix.
///
/// Uses the same identity-index fallback as [`fold_constant_index_of_to_index`]: the lookup
/// becomes `matrix[k]`. Previously this dropped the aux link entirely, leaving unconstrained
/// auxiliaries inside lex constraints.
#[register_rule("Minion", 4450, [AuxDeclaration])]
fn drop_invalid_constant_index_of_safeindex_aux(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::AuxDeclaration(meta, reference, inner) = expr else {
        return Err(RuleNotApplicable);
    };

    let Expr::SafeIndex(index_meta, subject, indices) = inner.as_ref() else {
        return Err(RuleNotApplicable);
    };

    if indices.len() != 1 {
        return Err(RuleNotApplicable);
    }

    let Expr::IndexOf(_, _, value) = &indices[0] else {
        return Err(RuleNotApplicable);
    };

    // Prefer the shared folder (including identity padding). If it succeeds, rewrite to a plain
    // SafeIndex with that constant index; flatten_index_of_index / resolve paths usually handle
    // this earlier, so this is a fallback.
    let Some(index) = fold_constant_index_of_to_index(&indices[0]) else {
        return Err(RuleNotApplicable);
    };

    if expr_int_literal(value.as_ref()).is_none() {
        return Err(RuleNotApplicable);
    }

    Ok(RuleEffect::pure(Expr::AuxDeclaration(
        meta.clone(),
        reference.clone(),
        Moo::new(Expr::SafeIndex(
            index_meta.clone(),
            subject.clone(),
            vec![index],
        )),
    )))
}

/// Convert integer domain checks to `w-inintervalset` and enum checks to membership.
/// `x in Colour(Red,Blue) ~~> x = Red \/ x = Blue`.
#[register_rule("Minion", 4400, [InDomain])]
fn introduce_wininterval_set_from_indomain(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::InDomain(_, e, domain) = expr else {
        return Err(RuleNotApplicable);
    };

    let domain = DomainPtr::from(domain.resolve().map_err(|_| RuleNotApplicable)?);
    if let Some(axis @ (GroundDomain::EnumeratedType(..) | GroundDomain::UnnamedType(_))) =
        domain.as_ground()
    {
        let matches = axis
            .values()
            .map_err(|_| RuleNotApplicable)?
            .map(|label| Expr::Eq(Metadata::new(), e.clone(), Moo::new(label.into())))
            .collect::<Vec<_>>();
        return Ok(RuleEffect::pure(Expr::Or(
            Metadata::new(),
            Moo::new(into_matrix_expr![matches]),
        )));
    }

    let Expr::Atomic(_, atom @ Atom::Reference(_)) = e.as_ref() else {
        return Err(RuleNotApplicable);
    };

    let Some(ranges) = domain.as_int_ground() else {
        return Err(RuleNotApplicable);
    };

    let mut out_ranges = vec![];

    for range in ranges {
        match range {
            Range::Single(x) => {
                out_ranges.push(*x);
                out_ranges.push(*x);
            }
            Range::Bounded(x, y) => {
                out_ranges.push(*x);
                out_ranges.push(*y);
            }
            Range::UnboundedR(_) | Range::UnboundedL(_) | Range::Unbounded => {
                return Err(RuleNotApplicable);
            }
        }
    }

    Ok(RuleEffect::pure(Expr::MinionWInIntervalSet(
        Metadata::new(),
        atom.clone(),
        out_ranges,
    )))
}

/// A constant matrix lookup can reduce to a represented value after
/// introducing the auxiliary. Compare the two values via their representations.
/// For sets, `s =aux t ~~> s = t`.
#[register_rule("Minion", 4400, [AuxDeclaration / Atomic])]
fn compound_aux_equality(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::AuxDeclaration(meta, reference, value) = expr else {
        return Err(RuleNotApplicable);
    };
    if !matches!(value.as_ref(), Expr::Atomic(..)) || !is_compound_value(value) {
        return Err(RuleNotApplicable);
    }
    Ok(RuleEffect::pure(Expr::Eq(
        meta.clone(),
        Moo::new(reference.clone().into()),
        value.clone(),
    )))
}

/// Converts `[....][i]` to `element_one` if:
///
/// 1. the subject is a list literal
/// 2. the subject is one dimensional
///
/// For compound elements use equality on the represented values instead.
/// `v = [a,b][i] ~~> (i = 1 -> v = a) /\ (i = 2 -> v = b)`
/// once the index has been mapped into range.
#[register_rule(
    "Minion",
    4400,
    [Eq / SafeIndex, AuxDeclaration / SafeIndex, SafeIndex]
)]
fn introduce_element_from_index(expr: &Expr, symtab: &SymbolTable) -> ApplicationResult {
    let (equalto, subject, indices) = match expr.clone() {
        Expr::Eq(_, e1, e2) => match (Moo::unwrap_or_clone(e1), Moo::unwrap_or_clone(e2)) {
            (Expr::Atomic(_, eq), Expr::SafeIndex(_, subject, indices)) => {
                Ok((eq, subject, indices))
            }
            (Expr::SafeIndex(_, subject, indices), Expr::Atomic(_, eq)) => {
                Ok((eq, subject, indices))
            }
            _ => Err(RuleNotApplicable),
        },
        Expr::AuxDeclaration(_, reference, expr) => match Moo::unwrap_or_clone(expr) {
            Expr::SafeIndex(_, subject, indices) => {
                Ok((Atom::Reference(reference), subject, indices))
            }
            _ => Err(RuleNotApplicable),
        },
        Expr::SafeIndex(_, subject, indices) if expr.return_type() == ReturnType::Bool => {
            Ok((Atom::Literal(Lit::Bool(true)), subject, indices))
        }
        _ => Err(RuleNotApplicable),
    }?;

    if indices.len() != 1 {
        return Err(RuleNotApplicable);
    }

    // Minion's `element` is 1-based. A list already is, so it needs no shift; any other contiguous
    // integer index domain does, which is why this rule used to decline for e.g.
    // `[10,20,30,40; int(0..3)][i]`.
    let subject = Moo::unwrap_or_clone(subject);
    let mut symtab = symtab.auxiliary_bindings();
    let mut top_level_exprs = vec![];

    let (list, index) = match subject.clone().into_list() {
        Some(list) => {
            let Expr::Atomic(_, index) = indices[0].clone() else {
                return Err(RuleNotApplicable);
            };
            (list, index)
        }
        None => {
            let Some((list, index_domain)) = subject.unwrap_matrix_unchecked() else {
                return Err(RuleNotApplicable);
            };
            let offset = offset_to_one_based(&index_domain, list.len()).ok_or(RuleNotApplicable)?;
            if offset == 0 {
                // Already 1-based; use the index as it stands rather than minting an auxiliary
                // for `index + 0`.
                let Expr::Atomic(_, index) = indices[0].clone() else {
                    return Err(RuleNotApplicable);
                };
                (list, index)
            } else {
                let index_expr = Expr::Sum(
                    Metadata::new(),
                    Moo::new(into_matrix_expr![vec![
                        indices[0].clone(),
                        Expr::Atomic(Metadata::new(), Atom::Literal(Lit::Int(offset))),
                    ]]),
                );
                let index =
                    flatten_expression_to_atom(index_expr, &mut symtab, &mut top_level_exprs)?;
                (list, index)
            }
        }
    };

    // A bare Boolean lookup is already a predicate: element evaluates to false
    // outside the axis. A value definition must still admit an auxiliary value.
    let index = if matches!(expr, Expr::SafeIndex(..)) {
        index
    } else {
        // A safe lookup must admit a value even outside the axis. The surrounding
        // bubble decides whether that value is observed (e.g. under catchUndefined).
        let last = i32::try_from(list.len()).map_err(|_| RuleNotApplicable)?;
        if last == 0 {
            return Err(RuleNotApplicable);
        }
        let mut position: Expr = index.into();
        let domain = position
            .domain_of()
            .and_then(|domain| domain.resolve().ok());
        let (low, high) = match domain.as_deref() {
            Some(GroundDomain::Int(ranges, _)) => (
                Range::low_of(ranges).copied(),
                Range::high_of(ranges).copied(),
            ),
            Some(GroundDomain::Bool) => (Some(0), Some(1)),
            _ => (None, None),
        };
        if low.is_none_or(|low| low < 1) {
            position = Expr::Max(Metadata::new(), Moo::new(matrix_expr![position, 1.into()]));
        }
        if high.is_none_or(|high| high > last) {
            position = Expr::Min(
                Metadata::new(),
                Moo::new(matrix_expr![position, last.into()]),
            );
        }
        flatten_expression_to_atom(position, &mut symtab, &mut top_level_exprs)?
    };

    if is_compound_value(&Expr::from(equalto.clone())) {
        let result = Moo::new(Expr::from(equalto));
        let position = Moo::new(Expr::from(index));
        let mut cases = Vec::with_capacity(list.len());
        for (i, entry) in (1_i32..).zip(list) {
            let selected = Expr::Eq(Metadata::new(), position.clone(), Moo::new(i.into()));
            let value = Expr::Eq(Metadata::new(), result.clone(), Moo::new(entry));
            cases.push(Expr::Imply(
                Metadata::new(),
                Moo::new(selected),
                Moo::new(value),
            ));
        }
        return Ok(RuleEffect::new(
            Expr::And(Metadata::new(), Moo::new(into_matrix_expr![cases])),
            top_level_exprs,
            symtab,
        ));
    }

    let mut atom_list = vec![];

    for elem in list {
        let Expr::Atomic(_, elem) = elem else {
            return Err(RuleNotApplicable);
        };

        atom_list.push(elem);
    }

    Ok(RuleEffect::new(
        Expr::MinionElementOne(
            Metadata::new(),
            atom_list,
            Moo::new(index),
            Moo::new(equalto),
        ),
        top_level_exprs,
        symtab,
    ))
}

/// How much to add to an Essence index to reach Minion's 1-based `element` position.
///
/// `None` when the index domain is not a contiguous integer range covering exactly the elements,
/// in which case the caller has no straightforward shift to apply.
fn offset_to_one_based(index_domain: &DomainPtr, elements: usize) -> Option<i32> {
    let resolved = index_domain.resolve().ok()?;
    let GroundDomain::Int(ranges, _) = resolved.as_ref() else {
        return None;
    };
    if !Range::is_contiguous(ranges) {
        return None;
    }
    let low = Range::low_of(ranges)?;
    let values = Range::values(ranges)?.count();
    (values == elements).then_some(1 - low)
}

/// Flattens an implication.
///
/// ```text
/// e -> y  (where e is non atomic)
///  ~~>
/// __0 -> y,
///
/// with new top level constraints
/// __0 =aux x
///
/// ```
///
/// Unlike other expressions, only the left hand side of implications are flattened. This is
/// because implications can be expressed as a `reifyimply` constraint, which takes a constraint as
/// an argument:
///
/// ``` text
/// r -> c ~> refifyimply(r,c)
///  where r is an atom, c is a constraint
/// ```
///
/// See [`introduce_reifyimply_ineq_from_imply`].
#[register_rule("Minion", 4200, [Imply])]
fn flatten_imply(expr: &Expr, _symbols: &SymbolTable) -> ApplicationResult {
    let Expr::Imply(meta, x, y) = expr else {
        return Err(RuleNotApplicable);
    };

    // flatten x
    defer_aux_var(x.as_ref(), {
        let meta = meta.clone();
        let y = y.clone();
        move |aux_var_info| {
            RuleEffect::new(
                Expr::Imply(meta.clone(), Moo::new(aux_var_info.as_expr()), y.clone()),
                vec![aux_var_info.top_level_expr()],
                aux_var_info.symbols(),
            )
        }
    })
    .ok_or(RuleNotApplicable)
}

/// Name non-atomic operands before lowering. For example, once indexing is safe,
/// `t[i][field] ~~> v[field]` with `v =aux t[i]`.
#[register_rule("Minion", 4200, [SafeDiv, Neq, SafeMod, SafePow, Leq, Geq, Abs, Neg, Not, SafeIndex, InDomain, ToInt, RecordField / SafeIndex, Active / SafeIndex])]
fn flatten_generic(expr: &Expr, symbols: &SymbolTable) -> ApplicationResult {
    let indexed_field = matches!(expr, Expr::RecordField(_, value, _) | Expr::Active(_, value, _)
        if matches!(value.as_ref(), Expr::SafeIndex(..)));
    if !indexed_field
        && !matches!(
            expr,
            Expr::SafeDiv(_, _, _)
                | Expr::Neq(_, _, _)
                | Expr::SafeMod(_, _, _)
                | Expr::SafePow(_, _, _)
                | Expr::Leq(_, _, _)
                | Expr::Geq(_, _, _)
                | Expr::Abs(_, _)
                | Expr::Neg(_, _)
                | Expr::Not(_, _)
                | Expr::SafeIndex(_, _, _)
                | Expr::InDomain(_, _, _)
                | Expr::ToInt(_, _)
        )
    {
        return Err(RuleNotApplicable);
    }

    // Decide applicability and derive each child domain in one pass.
    let (expr, new_tops, symbols) =
        flatten_children_to_aux_vars(expr, symbols, |needs_aux, _| needs_aux > 0)
            .ok_or(RuleNotApplicable)?;

    Ok(RuleEffect::new(expr, new_tops, symbols))
}

#[register_rule("Minion", 4200, [Eq])]
fn flatten_eq(expr: &Expr, symbols: &SymbolTable) -> ApplicationResult {
    if !matches!(expr, Expr::Eq(_, _, _)) {
        return Err(RuleNotApplicable);
    }

    // Both sides must need flattening.
    let (expr, new_tops, symbols) =
        flatten_children_to_aux_vars(expr, symbols, |needs_aux, num_children| {
            num_children == 2 && needs_aux == 2
        })
        .ok_or(RuleNotApplicable)?;

    Ok(RuleEffect::new(expr, new_tops, symbols))
}

/// Flattens products containing lists.
///
/// For example,
///
/// ```plain
/// product([|x|,y,z]) ~~> product([aux1,y,z]), aux1=|x|
/// ```
#[register_rule("Minion", 4200, [Product])]
fn flatten_product(expr: &Expr, symtab: &SymbolTable) -> ApplicationResult {
    // product cannot use flatten_generic as we don't want to put the immediate child in an aux
    // var, as that is the matrix literal. Instead we want to put the children of the matrix
    // literal in an aux var.
    //
    // e.g.
    //
    // flatten_generic would do
    //
    // product([|x|,y,z]) ~~> product(aux1), aux1=[x,y,z]
    //
    // we want to do
    //
    // product([|x|,y,z]) ~~> product([aux1,y,z]), aux1=|x|
    //
    // We only want to flatten products containing matrix literals that are lists but not child terms, e.g.
    //
    //  product(x[1,..]) ~~> product(aux1),aux1 = x[1,..].
    //
    //  Instead, we let the representation and vertical rules for matrices turn x[1,..] into a
    //  matrix literal.
    //
    //  product(x[1,..]) ~~ slice_matrix_components ~~> product([x11,x12,x13,x14])

    let Expr::Product(_, factors) = expr else {
        return Err(RuleNotApplicable);
    };

    let factors = (**factors).clone().into_list().ok_or(RuleNotApplicable)?;

    let mut new_factors = vec![];
    let mut top_level_exprs = vec![];
    let mut symtab = symtab.clone();
    let mut changed = false;

    for factor in factors {
        // Already-flat atoms are left alone. Non-atoms (including toInt(bool),
        // which Minion treats as the bool atom itself) must be rewritten.
        let was_atomic = matches!(&factor, Expr::Atomic(_, _));
        let atom = flatten_expression_to_atom(factor, &mut symtab, &mut top_level_exprs)?;
        if !was_atomic {
            changed = true;
        }
        new_factors.push(Expr::Atomic(Metadata::new(), atom));
    }

    // have we done anything?
    // Aux-vars add top-level declarations; stripping toInt(bool) → bool atom
    // rewrites factors without creating auxes, so also count that as progress.
    if !changed && top_level_exprs.is_empty() {
        return Err(RuleNotApplicable);
    }

    let new_expr = Expr::Product(Metadata::new(), Moo::new(into_matrix_expr![new_factors]));
    Ok(RuleEffect::new(new_expr, top_level_exprs, symtab))
}

/// Give Boolean products numeric auxiliaries before deriving the bounds of a matrix
/// entry. A guard can become a bare Boolean factor when Minion strips `toInt`.
fn flatten_matrix_products(
    entry: &mut Expr,
    symbols: &mut SymbolTable,
    top_level: &mut Vec<Expr>,
) -> bool {
    let terms = match entry {
        Expr::Sum(_, terms) => {
            let Expr::AbstractLiteral(_, AbstractLiteral::Matrix(items, _)) = Moo::make_mut(terms)
            else {
                return false;
            };
            items.as_mut_slice()
        }
        _ => std::slice::from_mut(entry),
    };
    let mut changed = false;
    for term in terms {
        let Expr::Product(_, factors) = term else {
            continue;
        };
        let Some(factors) = factors.unwrap_list_cow() else {
            continue;
        };
        if !factors
            .iter()
            .all(|factor| matches!(factor, Expr::Atomic(..)))
            || !factors
                .iter()
                .any(|factor| factor.try_return_type() == Some(ReturnType::Bool))
            || term.category_of() != Category::Decision
        {
            continue;
        }

        let mut staged = symbols.clone();
        let mut constraints = Vec::new();
        let Ok(atom) = flatten_expression_to_atom(term.clone(), &mut staged, &mut constraints)
        else {
            continue;
        };
        *symbols = staged;
        top_level.extend(constraints);
        *term = atom.into();
        changed = true;
    }
    changed
}

/// Flattens a matrix literal that contains expressions.
///
/// For example,
///
/// ```plain
/// [1,e/2,f*5] ~~> [1,__0,__1],
///
/// where
/// __0 =aux e/2,
/// __1 =aux f*5
/// ```
// Match parents of matrix values whether they appear as `AbstractLiteral`
// nodes or as `Atomic` literals wrapping a matrix.
#[register_rule("Minion", 1000, [* / AbstractLiteral, * / Atomic])] // lower than matrix_to_list
fn flatten_matrix_literal(expr: &Expr, symtab: &SymbolTable) -> ApplicationResult {
    // Aggregates do their own flattening. A comprehension must first
    // bind its generators, including those used through local lettings.
    if matches!(
        expr,
        Expr::And(..) | Expr::Or(..) | Expr::Sum(..) | Expr::Product(..) | Expr::Comprehension(..)
    ) {
        return Err(RuleNotApplicable);
    }

    let mut symbols = symtab.auxiliary_bindings();
    let mut top_level_exprs = vec![];

    // flatten any children that are matrix literals
    let (expr, num_changed) = rewrite_children(expr, |child| {
        // is this a matrix literal?
        //
        // as we arn't changing the number of arguments in the matrix, we can apply this to all
        // matrices, not just those that are lists.
        //
        // this also means that this rule works with n-d matrices -- the inner dimensions of n-d
        // matrices cant be turned into lists, as described the docstring for matrix_to_list.
        let Some((mut es, index_domain)) = child.clone().unwrap_matrix_unchecked() else {
            return (child, false);
        };

        let mut child_changed = false;

        // flatten expressions
        for e in es.iter_mut() {
            if let Some((reference, top)) = to_aux_var_in(e, &mut symbols) {
                *e = Expr::Atomic(Metadata::new(), Atom::Reference(reference));
                top_level_exprs.push(top);
                child_changed = true;
            } else if flatten_matrix_products(e, &mut symbols, &mut top_level_exprs) {
                child_changed = true;
            } else if let Expr::SafeIndex(_, subject, indices) = e {
                let index_has_index_of = indices
                    .iter()
                    .any(|index| matches!(index, Expr::IndexOf(..)));
                let subject_is_ref = matches!(**subject, Expr::Atomic(_, Atom::Reference(_)));
                if !index_has_index_of && subject_is_ref {
                    continue;
                }
                // we dont normally flatten indexing expressions, but we want to do it if they are
                // inside a matrix list.
                //
                // remove_dimension_from_matrix_indexing turns [[1,2,3],[4,5,6]][i,j]
                // into [[1,2,3][j],[4,5,6][j],[7,8,9][j]][i].
                //
                // we want to flatten this to
                // [__0,__1,__2][i]

                let Some(domain) = e.domain_of() else {
                    continue;
                };

                let categories = e.universe_categories();

                // must contain a decision variable
                if !categories.contains(&Category::Decision) {
                    continue;
                }

                // must not contain givens or quantified variables
                if categories.contains(&Category::Parameter)
                    || categories.contains(&Category::Quantified)
                {
                    continue;
                }

                let decl = symbols.gen_find_auxiliary(&domain);

                top_level_exprs.push(Expr::AuxDeclaration(
                    Metadata::new(),
                    Reference::new(decl.clone()),
                    Moo::new(e.clone()),
                ));

                *e = Expr::Atomic(Metadata::new(), Atom::Reference(Reference::new(decl)));

                child_changed = true;
            }
        }

        (into_matrix_expr!(es;index_domain), child_changed)
    });

    if num_changed != 0 {
        Ok(RuleEffect::new(expr, top_level_exprs, symbols))
    } else {
        Err(RuleNotApplicable)
    }
}

/// Converts a Geq to an Ineq
///
/// ```text
/// x >= y ~> y <= x + 0 ~> ineq(y,x,0)
/// ```
#[register_rule("Minion", 4100, [Geq])]
fn geq_to_ineq(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::Geq(meta, e1, e2) = expr.clone() else {
        return Err(RuleNotApplicable);
    };

    let Expr::Atomic(_, x) = Moo::unwrap_or_clone(e1) else {
        return Err(RuleNotApplicable);
    };

    let Expr::Atomic(_, y) = Moo::unwrap_or_clone(e2) else {
        return Err(RuleNotApplicable);
    };

    Ok(RuleEffect::pure(Expr::FlatIneq(
        meta,
        Moo::new(y),
        Moo::new(x),
        Box::new(Lit::Int(0)),
    )))
}

/// Converts a Leq to an Ineq
///
/// ```text
/// x <= y ~> x <= y + 0 ~> ineq(x,y,0)
/// ```
#[register_rule("Minion", 4100, [Leq])]
fn leq_to_ineq(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::Leq(meta, e1, e2) = expr.clone() else {
        return Err(RuleNotApplicable);
    };

    let Expr::Atomic(_, x) = Moo::unwrap_or_clone(e1) else {
        return Err(RuleNotApplicable);
    };

    let Expr::Atomic(_, y) = Moo::unwrap_or_clone(e2) else {
        return Err(RuleNotApplicable);
    };

    Ok(RuleEffect::pure(Expr::FlatIneq(
        meta,
        Moo::new(x),
        Moo::new(y),
        Box::new(Lit::Int(0)),
    )))
}

// TODO: add this rule for geq

/// ```text
/// x <= y + k ~> ineq(x,y,k)
/// ```
#[register_rule("Minion", 4500, [Leq])]
fn x_leq_y_plus_k_to_ineq(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::Leq(meta, e1, e2) = expr.clone() else {
        return Err(RuleNotApplicable);
    };

    let Expr::Atomic(_, x) = Moo::unwrap_or_clone(e1) else {
        return Err(RuleNotApplicable);
    };

    let Expr::Sum(_, sum_exprs) = Moo::unwrap_or_clone(e2) else {
        return Err(RuleNotApplicable);
    };

    let sum_exprs = (*sum_exprs).clone().into_list().ok_or(RuleNotApplicable)?;
    let (y, k) = match sum_exprs.as_slice() {
        [Expr::Atomic(_, y), Expr::Atomic(_, Atom::Literal(k))] => (y, k),
        [Expr::Atomic(_, Atom::Literal(k)), Expr::Atomic(_, y)] => (y, k),
        _ => {
            return Err(RuleNotApplicable);
        }
    };

    Ok(RuleEffect::pure(Expr::FlatIneq(
        meta,
        Moo::new(x),
        Moo::new(y.clone()),
        Box::new(k.clone()),
    )))
}

/// ```text
/// y + k >= x ~> ineq(x,y,k)
/// ```
#[register_rule("Minion", 4800, [Geq])]
fn y_plus_k_geq_x_to_ineq(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    // impl same as x_leq_y_plus_k but with lhs and rhs flipped
    let Expr::Geq(meta, e2, e1) = expr.clone() else {
        return Err(RuleNotApplicable);
    };

    let Expr::Atomic(_, x) = Moo::unwrap_or_clone(e1) else {
        return Err(RuleNotApplicable);
    };

    let Expr::Sum(_, sum_exprs) = Moo::unwrap_or_clone(e2) else {
        return Err(RuleNotApplicable);
    };

    let sum_exprs = Moo::unwrap_or_clone(sum_exprs)
        .into_list()
        .ok_or(RuleNotApplicable)?;
    let (y, k) = match sum_exprs.as_slice() {
        [Expr::Atomic(_, y), Expr::Atomic(_, Atom::Literal(k))] => (y, k),
        [Expr::Atomic(_, Atom::Literal(k)), Expr::Atomic(_, y)] => (y, k),
        _ => {
            return Err(RuleNotApplicable);
        }
    };

    Ok(RuleEffect::pure(Expr::FlatIneq(
        meta,
        Moo::new(x),
        Moo::new(y.clone()),
        Box::new(k.clone()),
    )))
}

/// Flattening rule for not(bool_lit)
///
/// For some boolean variable x:
/// ```text
///  not(x)      ~>  w-literal(x,0)
/// ```
///
/// ## Rationale
///
/// Minion's watched-and and watched-or constraints only takes other constraints as arguments.
///
/// This restates boolean variables as the equivalent constraint "SAT if x is true".
///
/// The regular bool_lit case is dealt with directly by the Minion solver interface (as it is a
/// trivial match).

#[register_rule("Minion", 4100, [Not])]
fn not_literal_to_wliteral(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    match expr {
        Expr::Not(m, expr) => {
            if let Expr::Atomic(_, Atom::Reference(reference)) = (**expr).clone()
                && reference.ptr().domain().is_some_and(|d| d.is_bool())
            {
                return Ok(RuleEffect::pure(Expr::FlatWatchedLiteral(
                    m.clone(),
                    reference,
                    Lit::Bool(false),
                )));
            }
            Err(RuleNotApplicable)
        }
        _ => Err(RuleNotApplicable),
    }
}

/// Flattening rule for not(X) in Minion, where X is a constraint.
///
/// ```text
/// not(X) ~> reify(X,0)
/// ```
///
/// This rule has lower priority than boolean_literal_to_wliteral so that we can assume that the
/// nested expressions are constraints not variables.

#[register_rule("Minion", 4090, [Not])]
fn not_constraint_to_reify(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    if !matches!(expr, Expr::Not(_,c) if !matches!(**c, Expr::Atomic(_,_))) {
        return Err(RuleNotApplicable);
    }

    let Expr::Not(m, e) = expr else {
        conjure_cp::bug!("expected a negated constraint");
    };

    extra_check! {
        if !is_flat(e) {
            return Err(RuleNotApplicable);
        }
    };

    Ok(RuleEffect::pure(Expr::MinionReify(
        m.clone(),
        e.clone(),
        Atom::Literal(Lit::Bool(false)),
    )))
}

/// Converts an equality between a decision variable and a constant into `w-literal`.
///
/// ```text
/// x = k  ~>  w-literal(x, k)
/// k = x  ~>  w-literal(x, k)
/// ```
///
/// SavileRow posts forced assignments this way. Minion's `eq(x,k)` is valid, but
/// `w-literal` is the watched form used for domain assignments and propagates
/// more cleanly alongside other watched constraints.
#[register_rule("Minion", 4400, [Eq])]
fn eq_atom_literal_to_wliteral(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::Eq(m, a, b) = expr else {
        return Err(RuleNotApplicable);
    };

    let (reference, lit) = match (a.as_ref(), b.as_ref()) {
        (Expr::Atomic(_, Atom::Reference(reference)), Expr::Atomic(_, Atom::Literal(lit))) => {
            (reference, lit)
        }
        (Expr::Atomic(_, Atom::Literal(lit)), Expr::Atomic(_, Atom::Reference(reference))) => {
            (reference, lit)
        }
        _ => return Err(RuleNotApplicable),
    };

    // A named collection can still be waiting for expansion. A watched
    // literal only compares a scalar variable with a scalar value.
    if matches!(lit, Lit::AbstractLiteral(_)) {
        return Err(RuleNotApplicable);
    }

    Ok(RuleEffect::pure(Expr::FlatWatchedLiteral(
        m.clone(),
        reference.clone(),
        lit.clone(),
    )))
}

/// Converts an equality to a boolean constraint into a `reify` constraint.
///
/// ```text
/// x =aux c ~> reify(c,x)
/// x = c ~> reify(c,x)
///
/// where c is a non-atomic boolean constraint
/// ```
///
/// Atomic equalities such as `x = false` or `x = y` are left alone: Minion can emit `eq`
/// directly, and turning `x = false` into `reify(false, x)` embeds a posted constraint form
/// as a Boolean subexpression (for example as the LHS of `Imply`), which neither
/// [`flatten_imply`] nor [`introduce_reifyimply_ineq_from_imply`] can lower.
#[register_rule("Minion", 4400, [AuxDeclaration, Eq])]
fn bool_eq_to_reify(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let (atom, e): (Atom, Moo<Expr>) = match expr {
        Expr::AuxDeclaration(_, reference, e) => Ok((Atom::from(reference.clone()), e.clone())),
        Expr::Eq(_, a, b) => match (a.as_ref(), b.as_ref()) {
            (Expr::Atomic(_, atom), _) => Ok((atom.clone(), b.clone())),
            (_, Expr::Atomic(_, atom)) => Ok((atom.clone(), a.clone())),
            _ => Err(RuleNotApplicable),
        },

        _ => Err(RuleNotApplicable),
    }?;

    // Reify targets a constraint, not another atom. Atomic Bool equalities stay as `eq`.
    if matches!(e.as_ref(), Expr::Atomic(_, _)) {
        return Err(RuleNotApplicable);
    }

    // e does not have to be valid minion constraint yet, as long as we know it can turn into one
    // (i.e. it is boolean).
    if e.as_ref().return_type() != ReturnType::Bool {
        return Err(RuleNotApplicable);
    };

    Ok(RuleEffect::pure(Expr::MinionReify(
        Metadata::new(),
        e,
        atom,
    )))
}

/// Converts an iff into Minion form in one step.
///
/// ```text
/// Iff(x, c) ~> reify(c, x)     when x is atomic and c is a non-atomic Bool
/// Iff(a, b) ~> Eq(a, b)        otherwise (including atomic Bool equalities)
/// ```
///
/// Going via `Iff ~> Eq ~> reify` used two successful rewrites (and two dirty
/// cascades) for every ship-linkage constraint on models like
/// solitaire_battleship. Fusing the common case removes that intermediate pass.
#[register_rule("Minion", 4400, [Iff])]
fn iff_to_eq(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::Iff(_, x, y) = expr else {
        return Err(RuleNotApplicable);
    };

    match (x.as_ref(), y.as_ref()) {
        (Expr::Atomic(_, atom), other) if !matches!(other, Expr::Atomic(_, _)) => {
            if other.return_type() != ReturnType::Bool {
                return Err(RuleNotApplicable);
            }
            Ok(RuleEffect::pure(Expr::MinionReify(
                Metadata::new(),
                y.clone(),
                atom.clone(),
            )))
        }
        (other, Expr::Atomic(_, atom)) if !matches!(other, Expr::Atomic(_, _)) => {
            if other.return_type() != ReturnType::Bool {
                return Err(RuleNotApplicable);
            }
            Ok(RuleEffect::pure(Expr::MinionReify(
                Metadata::new(),
                x.clone(),
                atom.clone(),
            )))
        }
        _ => Ok(RuleEffect::pure(Expr::Eq(
            Metadata::new(),
            x.clone(),
            y.clone(),
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use conjure_cp::ast::{DeclarationPtr, Domain};
    use conjure_cp::matrix_expr;
    use conjure_cp::rule_engine::{ApplicationError, get_rule_by_name};

    /// Builds a boolean decision-variable atomic expression.
    fn bool_atom(name: &str) -> Expr {
        Expr::Atomic(
            Metadata::new(),
            Atom::Reference(Reference::new(DeclarationPtr::new_find(
                Name::user(name),
                Domain::bool(),
            ))),
        )
    }

    /// Builds an integer decision-variable atomic expression.
    fn int_atom(name: &str) -> Expr {
        Expr::Atomic(
            Metadata::new(),
            Atom::Reference(Reference::new(DeclarationPtr::new_find(
                Name::user(name),
                Domain::int(vec![Range::Bounded(1, 5)]),
            ))),
        )
    }

    /// Atomic Boolean literal.
    fn bool_lit(value: bool) -> Expr {
        Expr::Atomic(Metadata::new(), Atom::Literal(Lit::Bool(value)))
    }

    /// Both bounds must represent the same signed difference.
    #[test]
    fn introduce_lee_distance_atom_lowers_min_abs_complement() {
        let a = int_atom("a");
        let b = int_atom("b");
        let expected = [
            WeightedTerm {
                coefficient: 1,
                atom: a.clone().try_into().unwrap(),
            },
            WeightedTerm {
                coefficient: -1,
                atom: b.clone().try_into().unwrap(),
            },
        ];
        let diff = Expr::Minus(Metadata::new(), Moo::new(a), Moo::new(b));
        let abs_arm = Expr::Abs(Metadata::new(), Moo::new(diff.clone()));
        let complement = Expr::Minus(
            Metadata::new(),
            Moo::new(Expr::Atomic(Metadata::new(), Atom::Literal(Lit::Int(4)))),
            Moo::new(Expr::Abs(Metadata::new(), Moo::new(diff))),
        );
        let expr = Expr::Min(Metadata::new(), Moo::new(matrix_expr![abs_arm, complement]));

        let rule = get_rule_by_name("introduce_lee_distance_atom").expect("rule registered");
        let result = rule
            .apply(&expr, &SymbolTable::new())
            .expect("Lee atom should lower in one step");

        assert!(
            matches!(result.new_expression, Expr::Atomic(_, _)),
            "Lee min must become an auxiliary atom"
        );
        assert!(
            result
                .new_top
                .iter()
                .any(|c| matches!(c, Expr::FlatAbsEq(_, _, _))),
            "must post FlatAbsEq for the shared absolute value"
        );
        assert!(
            result
                .new_top
                .iter()
                .any(|c| matches!(c, Expr::FlatMinEq(_, vars, _) if vars.len() == 2)),
            "must post FlatMinEq over abs and complement"
        );
        assert!(
            result
                .new_top
                .iter()
                .filter(|c| matches!(c, Expr::FlatSumLeq(_, vars, _) if vars.len() == 2))
                .count()
                == 1
                && result
                    .new_top
                    .iter()
                    .filter(|c| matches!(c, Expr::FlatSumGeq(_, vars, _) if vars.len() == 2))
                    .count()
                    == 1,
            "must channel abs + complement = alphabet size"
        );
        assert!(
            result.new_top.iter().any(|c| {
                matches!(c, Expr::FlatWeightedSumLeq(_, terms, _) if terms == &expected)
            })
        );
        assert!(
            result.new_top.iter().any(|c| {
                matches!(c, Expr::FlatWeightedSumGeq(_, terms, _) if terms == &expected)
            })
        );
    }

    #[test]
    fn introduce_lee_distance_atom_accepts_sum_complement_form() {
        let a = int_atom("a");
        let b = int_atom("b");
        let diff = Expr::Minus(Metadata::new(), Moo::new(a), Moo::new(b));
        let abs_arm = Expr::Abs(Metadata::new(), Moo::new(diff.clone()));
        let complement = Expr::Sum(
            Metadata::new(),
            Moo::new(matrix_expr![
                Expr::Atomic(Metadata::new(), Atom::Literal(Lit::Int(4))),
                Expr::Neg(
                    Metadata::new(),
                    Moo::new(Expr::Abs(Metadata::new(), Moo::new(diff))),
                ),
            ]),
        );
        let expr = Expr::Min(Metadata::new(), Moo::new(matrix_expr![abs_arm, complement]));

        let rule = get_rule_by_name("introduce_lee_distance_atom").expect("rule registered");
        rule.apply(&expr, &SymbolTable::new())
            .expect("sum-form Lee complement should also match");
    }

    #[test]
    fn introduce_lee_distance_atom_rejects_unrelated_min() {
        let expr = Expr::Min(
            Metadata::new(),
            Moo::new(matrix_expr![int_atom("a"), int_atom("b")]),
        );
        let rule = get_rule_by_name("introduce_lee_distance_atom").expect("rule registered");
        let err = rule.apply(&expr, &SymbolTable::new()).unwrap_err();
        assert!(matches!(err, ApplicationError::RuleNotApplicable));
    }

    #[test]
    fn introduce_mineq_from_min_emits_flat_min_eq() {
        let expr = Expr::Min(
            Metadata::new(),
            Moo::new(matrix_expr![int_atom("a"), int_atom("b")]),
        );
        let rule = get_rule_by_name("introduce_mineq_from_min").expect("rule registered");
        let result = rule
            .apply(&expr, &SymbolTable::new())
            .expect("min of atoms should lower to FlatMinEq");
        assert!(
            matches!(result.new_expression, Expr::Atomic(_, _)),
            "bare min must become an auxiliary atom"
        );
        assert!(
            result
                .new_top
                .iter()
                .any(|c| matches!(c, Expr::FlatMinEq(_, vars, _) if vars.len() == 2)),
            "must post FlatMinEq over the two atoms"
        );
    }

    #[test]
    fn introduce_mineq_from_aux_declaration() {
        let result_decl =
            DeclarationPtr::new_find(Name::user("r"), Domain::int(vec![Range::Bounded(1, 5)]));
        let expr = Expr::AuxDeclaration(
            Metadata::new(),
            Reference::new(result_decl.clone()),
            Moo::new(Expr::Min(
                Metadata::new(),
                Moo::new(matrix_expr![int_atom("a"), int_atom("b")]),
            )),
        );
        let rule = get_rule_by_name("introduce_mineq").expect("rule registered");
        let result = rule
            .apply(&expr, &SymbolTable::new())
            .expect("aux = min([...]) should become FlatMinEq");
        assert!(
            matches!(result.new_expression, Expr::FlatMinEq(_, vars, _) if vars.len() == 2),
            "auxiliary min must lower to FlatMinEq"
        );
    }

    #[test]
    fn introduce_weighted_sum_uses_bool_atom_without_to_int_aux() {
        let bool_var = bool_atom("b");
        let to_int = Expr::ToInt(Metadata::new(), Moo::new(bool_var.clone()));
        let expr = Expr::Eq(
            Metadata::new(),
            Moo::new(Expr::Sum(Metadata::new(), Moo::new(matrix_expr![to_int]))),
            Moo::new(Expr::Atomic(Metadata::new(), Atom::Literal(Lit::Int(1)))),
        );

        let rule = get_rule_by_name("introduce_weighted_sumleq_sumgeq").expect("rule registered");
        let result = rule
            .apply(&expr, &SymbolTable::new())
            .expect("sum of toInt(bool) should lower");

        assert!(
            result.new_top.is_empty(),
            "toInt(bool atom) must not create aux vars; got {:?}",
            result.new_top
        );
        match &result.new_expression {
            Expr::And(_, matrix) => {
                let list = matrix.as_ref().clone().unwrap_list().expect("and list");
                assert!(
                    list.iter().any(|c| matches!(
                        c,
                        Expr::FlatSumLeq(_, vars, _) | Expr::FlatSumGeq(_, vars, _)
                        if vars.len() == 1
                    )),
                    "expected FlatSum over the bool atom, got {:?}",
                    result.new_expression
                );
            }
            other => conjure_cp::bug!("expected and of sumleq/sumgeq, got {other:?}"),
        }
    }

    #[test]
    fn introduce_weighted_sum_lowers_product_of_to_int_bools() {
        // bibd/opd: sum([product([toInt(a), toInt(b)]), ...]) <= k
        // Stripping toInt(bool) must not prevent FlatProductEq aux domain inference.
        let a = Expr::ToInt(Metadata::new(), Moo::new(bool_atom("a")));
        let b = Expr::ToInt(Metadata::new(), Moo::new(bool_atom("b")));
        let product = Expr::Product(Metadata::new(), Moo::new(matrix_expr![a, b]));
        let expr = Expr::Leq(
            Metadata::new(),
            Moo::new(Expr::Sum(Metadata::new(), Moo::new(matrix_expr![product]))),
            Moo::new(Expr::Atomic(Metadata::new(), Atom::Literal(Lit::Int(1)))),
        );

        let rule = get_rule_by_name("introduce_weighted_sumleq_sumgeq").expect("rule registered");
        let result = rule
            .apply(&expr, &SymbolTable::new())
            .expect("sum of product(toInt(bool), toInt(bool)) should lower");

        assert!(
            matches!(result.new_expression, Expr::FlatSumLeq(_, ref vars, _) if vars.len() == 1),
            "expected FlatSumLeq over product aux, got {:?}",
            result.new_expression
        );
        assert!(
            result
                .new_top
                .iter()
                .any(|c| matches!(c, Expr::FlatProductEq(_, _, _, _))),
            "must post FlatProductEq over the bool atoms; got {:?}",
            result.new_top
        );
        assert!(
            !result
                .new_top
                .iter()
                .any(|c| matches!(c, Expr::AuxDeclaration(_, _, e) if matches!(e.as_ref(), Expr::ToInt(_, _)))),
            "toInt(bool) factors must not create toInt aux vars; got {:?}",
            result.new_top
        );
    }

    #[test]
    fn eq_atom_literal_to_wliteral_lowers_forced_assignment() {
        let expr = Expr::Eq(
            Metadata::new(),
            Moo::new(bool_atom("x")),
            Moo::new(bool_lit(false)),
        );
        let rule = get_rule_by_name("eq_atom_literal_to_wliteral").expect("rule registered");
        let result = rule
            .apply(&expr, &SymbolTable::new())
            .expect("x = false should become w-literal");
        assert!(
            matches!(
                result.new_expression,
                Expr::FlatWatchedLiteral(_, _, Lit::Bool(false))
            ),
            "expected FlatWatchedLiteral(x, false), got {:?}",
            result.new_expression
        );
    }

    #[test]
    fn bool_eq_to_reify_refuses_atomic_false_equality() {
        let expr = Expr::Eq(
            Metadata::new(),
            Moo::new(bool_atom("x")),
            Moo::new(bool_lit(false)),
        );
        let rule = get_rule_by_name("bool_eq_to_reify").expect("rule registered");
        let err = rule.apply(&expr, &SymbolTable::new()).unwrap_err();
        assert!(
            matches!(err, ApplicationError::RuleNotApplicable),
            "x = false must not become reify(false, x)"
        );
    }

    #[test]
    fn bool_eq_to_reify_refuses_atomic_variable_equality() {
        let expr = Expr::Eq(
            Metadata::new(),
            Moo::new(bool_atom("x")),
            Moo::new(bool_atom("y")),
        );
        let rule = get_rule_by_name("bool_eq_to_reify").expect("rule registered");
        let err = rule.apply(&expr, &SymbolTable::new()).unwrap_err();
        assert!(
            matches!(err, ApplicationError::RuleNotApplicable),
            "x = y must stay as eq, not reify"
        );
    }

    #[test]
    fn bool_eq_to_reify_still_applies_to_constraint_equality() {
        let constraint = Expr::And(
            Metadata::new(),
            Moo::new(matrix_expr![bool_atom("a"), bool_atom("b")]),
        );
        let expr = Expr::Eq(
            Metadata::new(),
            Moo::new(bool_atom("r")),
            Moo::new(constraint),
        );
        let rule = get_rule_by_name("bool_eq_to_reify").expect("rule registered");
        let result = rule
            .apply(&expr, &SymbolTable::new())
            .expect("r = and(a,b) should reify");
        assert!(
            matches!(result.new_expression, Expr::MinionReify(_, _, _)),
            "non-atomic Boolean equality must still become MinionReify"
        );
    }

    /// Builds a tuple literal expression `(a, b)`.
    fn tuple_lit(a: i32, b: bool) -> Expr {
        Expr::Atomic(
            Metadata::new(),
            Atom::Literal(Lit::AbstractLiteral(AbstractLiteral::Tuple(vec![
                Lit::Int(a),
                Lit::Bool(b),
            ]))),
        )
    }

    /// Builds `[e1,...,en; int(1..n)]` as an `Expr`, matching the shape
    /// `FunctionAsRelation`/`FunctionExplicit`'s own `image()` rules build for
    /// `domain_values_matrix`.
    fn one_based_matrix(elems: Vec<Expr>) -> Expr {
        let n = elems.len() as i32;
        into_matrix_expr![elems; Domain::int(vec![Range::Bounded(1, n)])]
    }

    #[test]
    fn fold_constant_index_of_to_index_finds_a_compound_literal() {
        // Regression: indexOf([(7,false),(7,true),(8,false),(8,true)], (8,true)) used to only
        // resolve for a plain int search value (`expr_int_literal` failing outright for a
        // compound one), leaving the IndexOf node -- and eventually the raw tuple literal --
        // unresolved all the way to Minion.
        let matrix = one_based_matrix(vec![
            tuple_lit(7, false),
            tuple_lit(7, true),
            tuple_lit(8, false),
            tuple_lit(8, true),
        ]);
        let index_of = Expr::IndexOf(
            Metadata::new(),
            Moo::new(matrix),
            Moo::new(tuple_lit(8, true)),
        );

        let folded = fold_constant_index_of_to_index(&index_of).expect("should fold");
        assert_eq!(folded, Expr::from(4));
    }

    #[test]
    fn fold_constant_index_of_to_index_still_finds_a_plain_int() {
        // The pre-existing scalar case must keep working once the lookup is generalised.
        let matrix = one_based_matrix(vec![Expr::from(10), Expr::from(20), Expr::from(30)]);
        let index_of = Expr::IndexOf(Metadata::new(), Moo::new(matrix), Moo::new(Expr::from(20)));

        let folded = fold_constant_index_of_to_index(&index_of).expect("should fold");
        assert_eq!(folded, Expr::from(2));
    }
}
