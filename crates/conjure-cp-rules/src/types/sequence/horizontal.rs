use crate::guard;
use crate::shared::utils::as_eq_or_neq;
use crate::types::sequence::{SequenceExplicit, SequencePacked};
use conjure_cp::ast::{
    AbstractLiteral, Atom, Expression as Expr, Literal, Metadata, Moo, SymbolTable,
};
use conjure_cp::rule_engine::ApplicationError::RuleNotApplicable;
use conjure_cp::rule_engine::{ApplicationResult, RuleEffect as Reduction, register_rule};
use conjure_cp::{into_matrix_expr, matrix_expr};
use itertools::Itertools;

/// A uniform, representation-independent view over a sequence-typed expression: a literal, or a
/// variable represented by [`SequenceExplicit`] or [`SequencePacked`].
///
/// Positions are one-based; `slot[i - 1]` is the value expression at position `i`, for every `i`
/// in `1..=max_size`. `length_expr` is the active length (a constant for a literal or fixed-size
/// representation, otherwise a reference to the length marker/digit).
struct SeqSide {
    max_size: i32,
    length_expr: Expr,
    slot: Vec<Expr>,
}

fn sequence_expr_entries(expr: &Expr) -> Option<Vec<Expr>> {
    match expr {
        Expr::AbstractLiteral(_, AbstractLiteral::Sequence(elems)) => Some(elems.clone()),
        Expr::Atomic(
            _,
            Atom::Literal(Literal::AbstractLiteral(AbstractLiteral::Sequence(elems))),
        ) => Some(elems.iter().cloned().map(Expr::from).collect()),
        _ => None,
    }
}

/// A sequence literal has one position per entry, including repetitions.
/// `image(sequence(a,b),i) ~~> [a,b;int(1..2)][i]`.
#[register_rule("Base", 8400, [Image])]
fn image_sequence_literal(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    use conjure_cp::ast::{Domain, Range};
    let Expr::Image(_, sequence, index) = expr else {
        return Err(RuleNotApplicable);
    };
    let entries = sequence
        .with_resolved(sequence_expr_entries)
        .flatten()
        .ok_or(RuleNotApplicable)?;
    let n = i32::try_from(entries.len()).map_err(|_| RuleNotApplicable)?;
    if n == 0 {
        return Err(RuleNotApplicable);
    }
    let axis = Domain::int(vec![Range::Bounded(1, n)]);
    Ok(Reduction::pure(Expr::UnsafeIndex(
        Metadata::new(),
        Moo::new(into_matrix_expr![entries;axis]),
        vec![index.as_ref().clone()],
    )))
}

/// Expose the active length and slots of a represented sequence or a defined literal.
fn sequence_side(expr: &Expr) -> Option<SeqSide> {
    if let Some(elems) = expr.with_resolved(sequence_expr_entries)? {
        if !elems.iter().all(Expr::is_safe_resolving_lettings) {
            return None;
        }
        let max_size = elems.len() as i32;
        return Some(SeqSide {
            max_size,
            length_expr: max_size.into(),
            slot: elems,
        });
    }
    let Expr::Atomic(_, Atom::Reference(re)) = expr else {
        return None;
    };
    if let Some(repr) = re.get_repr_as::<SequenceExplicit>() {
        let (_, max) = repr.size_bounds;
        return Some(SeqSide {
            max_size: max,
            length_expr: repr.length_expr(),
            slot: (1..=max).map(|i| repr.slot_expr(i)).collect(),
        });
    }
    if let Some(repr) = re.get_repr_as::<SequencePacked>() {
        let (_, max) = repr.size_bounds;
        return Some(SeqSide {
            max_size: max,
            length_expr: repr.length_expr(),
            slot: (1..=max).map(|i| repr.slot_expr(i)).collect(),
        });
    }
    None
}

/// Expose fixed-length decision sequence inputs through either sequence representation.
#[register_rule("Base", 25100, [Table, NegativeTable, ShortTable])]
fn fixed_sequence_table_inputs(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let (meta, inputs, rows) = match expr {
        Expr::Table(meta, inputs, rows)
        | Expr::NegativeTable(meta, inputs, rows)
        | Expr::ShortTable(meta, inputs, rows) => (meta, inputs, rows),
        _ => return Err(RuleNotApplicable),
    };
    if !is_reference(inputs) {
        return Err(RuleNotApplicable);
    }
    let side = sequence_side(inputs).ok_or(RuleNotApplicable)?;
    if conjure_cp::ast::eval_constant(&side.length_expr) != Some(Literal::Int(side.max_size)) {
        return Err(RuleNotApplicable);
    }
    let inputs = Moo::new(Expr::AbstractLiteral(
        Metadata::new(),
        AbstractLiteral::Sequence(side.slot),
    ));
    Ok(Reduction::pure(match expr {
        Expr::Table(..) => Expr::Table(meta.clone(), inputs, rows.clone()),
        Expr::NegativeTable(..) => Expr::NegativeTable(meta.clone(), inputs, rows.clone()),
        Expr::ShortTable(..) => Expr::ShortTable(meta.clone(), inputs, rows.clone()),
        _ => conjure_cp::bug!("expected a table constraint with sequence inputs"),
    }))
}

fn is_reference(expr: &Expr) -> bool {
    matches!(expr, Expr::Atomic(_, Atom::Reference(_)))
}

/// Compare the first differing active position, then the lengths for a shared prefix.
/// `x < y ~~> (|x| < |y|)` when either sequence is a prefix of the other.
/// A singleton lex comparison of sequences uses that same order.
#[register_rule("ReprGeneral", 9500, [Lt, Leq, Gt, Geq, LexLt, LexLeq])]
fn sequence_order(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    use conjure_cp::essence_expr;
    let pair = |a: &Expr, b: &Expr| Some((sequence_side(a)?, sequence_side(b)?));
    let (x, y) = match expr {
        Expr::Lt(_, x, y) | Expr::Leq(_, x, y) => pair(x, y),
        Expr::Gt(_, x, y) | Expr::Geq(_, x, y) => pair(y, x),
        Expr::LexLt(_, x, y) | Expr::LexLeq(_, x, y) => {
            let left = x.unwrap_list_cow().ok_or(RuleNotApplicable)?;
            let right = y.unwrap_list_cow().ok_or(RuleNotApplicable)?;
            let ([a], [b]) = (left.as_ref(), right.as_ref()) else {
                return Err(RuleNotApplicable);
            };
            pair(a, b)
        }
        _ => return Err(RuleNotApplicable),
    }
    .ok_or(RuleNotApplicable)?;
    let (m, n) = (x.length_expr, y.length_expr);
    let mut suffix = if matches!(expr, Expr::Lt(..) | Expr::Gt(..) | Expr::LexLt(..)) {
        essence_expr!(&m < &n)
    } else {
        essence_expr!(&m <= &n)
    };
    for (index, (a, b)) in x.slot.iter().zip(&y.slot).enumerate().rev() {
        let i = i32::try_from(index + 1).map_err(|_| RuleNotApplicable)?;
        let and = |a: Expr, b: Expr| Expr::And(Metadata::new(), Moo::new(matrix_expr![a, b]));
        let or = |a: Expr, b: Expr| Expr::Or(Metadata::new(), Moo::new(matrix_expr![a, b]));
        let active = and(essence_expr!(&i <= &m), essence_expr!(&i <= &n));
        let less = and(active.clone(), essence_expr!(&a < &b));
        let skip = or(essence_expr!(!&active), essence_expr!(&a = &b));
        suffix = or(less, and(skip, suffix));
    }
    Ok(Reduction::pure(suffix))
}

/// Leave constant comparisons to the evaluator.
fn needs_sequence_comparison(lhs: &Expr, rhs: &Expr) -> bool {
    !matches!(
        (lhs, rhs),
        (
            Expr::Atomic(_, Atom::Literal(_)),
            Expr::Atomic(_, Atom::Literal(_))
        )
    )
}

/// Equality between two sequences, including literals containing decision expressions.
///
/// Positions beyond the shorter side's own maximum size are unreachable once the lengths are
/// forced equal, so only the common prefix needs comparing.
/// ```plain
/// x = y
/// ~>
/// |x| = |y| /\ and([ i > |x| \/ x[i] = y[i] | i : int(1..min(xMaxSize, yMaxSize)) ])
/// ```
#[register_rule("ReprGeneral", 9500, [Eq, Neq])]
fn sequence_side_eq(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let (lhs, rhs, neq) = as_eq_or_neq(expr)?;

    guard!(
        let Some(lhs_side) = sequence_side(lhs) &&
        let Some(rhs_side) = sequence_side(rhs) &&
        needs_sequence_comparison(lhs, rhs)
        else {
            return Err(RuleNotApplicable);
        }
    );

    let eq_expr = sequence_eq_expr(&lhs_side, &rhs_side);
    let new_expr = if neq {
        Expr::Not(Metadata::new(), Moo::new(eq_expr))
    } else {
        eq_expr
    };
    Ok(Reduction::pure(new_expr))
}

fn sequence_eq_expr(lhs: &SeqSide, rhs: &SeqSide) -> Expr {
    let len_eq = Expr::Eq(
        Metadata::new(),
        Moo::new(lhs.length_expr.clone()),
        Moo::new(rhs.length_expr.clone()),
    );
    let common = lhs.max_size.min(rhs.max_size);
    let mut constraints = vec![len_eq];
    for idx in 1..=common {
        let inactive_guard = Expr::Gt(
            Metadata::new(),
            Moo::new(idx.into()),
            Moo::new(lhs.length_expr.clone()),
        );
        let value_match = Expr::Eq(
            Metadata::new(),
            Moo::new(lhs.slot[(idx - 1) as usize].clone()),
            Moo::new(rhs.slot[(idx - 1) as usize].clone()),
        );
        constraints.push(Expr::Or(
            Metadata::new(),
            Moo::new(matrix_expr![inactive_guard, value_match]),
        ));
    }
    Expr::And(Metadata::new(), Moo::new(into_matrix_expr![constraints]))
}

/// `a substring b`: does `a` occur as a contiguous run inside `b`?
///
/// `a substring b ~~> or([i + |a| <= |b| /\ prefixMatches(i) | i : int(0..bMax)])`,
/// where the prefix comparison checks the active positions of `a`.
#[register_rule("ReprGeneral", 9500, [Substring])]
fn sequence_substring(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    guard!(
        let Expr::Substring(_, a, b) = expr &&
        let Some(a_side) = sequence_side(a) &&
        let Some(b_side) = sequence_side(b) &&
        needs_sequence_comparison(a, b)
        else {
            return Err(RuleNotApplicable);
        }
    );

    Ok(Reduction::pure(sequence_substring_expr(&a_side, &b_side)))
}

/// Match a contiguous run entirely within the active prefix of the target.
fn sequence_substring_expr(a: &SeqSide, b: &SeqSide) -> Expr {
    let last_start = Moo::new(Expr::Minus(
        Metadata::new(),
        Moo::new(b.length_expr.clone()),
        Moo::new(a.length_expr.clone()),
    ));
    let mut disjuncts = Vec::new();
    for i in 0..=b.max_size.saturating_sub(1).max(0) {
        let mut and_terms = vec![Expr::Leq(
            Metadata::new(),
            Moo::new(i.into()),
            last_start.clone(),
        )];
        for idx in 1..=a.max_size {
            let inactive_guard = Expr::Gt(
                Metadata::new(),
                Moo::new(idx.into()),
                Moo::new(a.length_expr.clone()),
            );
            let offset = i + idx;
            let value_match = if offset >= 1 && offset <= b.max_size {
                Expr::Eq(
                    Metadata::new(),
                    Moo::new(a.slot[(idx - 1) as usize].clone()),
                    Moo::new(b.slot[(offset - 1) as usize].clone()),
                )
            } else {
                Literal::Bool(false).into()
            };
            and_terms.push(Expr::Or(
                Metadata::new(),
                Moo::new(matrix_expr![inactive_guard, value_match]),
            ));
        }
        disjuncts.push(Expr::And(
            Metadata::new(),
            Moo::new(into_matrix_expr![and_terms]),
        ));
    }
    Expr::Or(Metadata::new(), Moo::new(into_matrix_expr![disjuncts]))
}

/// `a subsequence b`: does `a` occur as an order-preserving (not necessarily contiguous) run
/// inside `b`?
///
/// Enumerates every strictly increasing choice of up to `min(aMaxSize, bMaxSize)` positions in
/// `b`, for every possible active length of `a` up to that bound, rather than introducing an
/// auxiliary index-mapping variable (Conjure's general approach). This is only practical for the
/// small `maxSize` values exercised by the imported exhaustive cases; a bigger `bMaxSize` would
/// need the auxiliary-variable encoding instead.
/// ```plain
/// a subsequence b
/// ~>
/// or([ |a| <= k /\ and([ idx > |a| \/ (j[idx] <= |b| /\ a[idx] = b[j[idx]]) | idx : int(1..k) ])
///    | k : int(0..min(aMaxSize, bMaxSize))
///    , j <- strictly increasing k-combinations of int(1..bMaxSize)
///    ])
/// ```
#[register_rule("ReprGeneral", 9500, [Subsequence])]
fn sequence_subsequence(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    guard!(
        let Expr::Subsequence(_, a, b) = expr &&
        let Some(a_side) = sequence_side(a) &&
        let Some(b_side) = sequence_side(b) &&
        needs_sequence_comparison(a, b)
        else {
            return Err(RuleNotApplicable);
        }
    );

    Ok(Reduction::pure(sequence_subsequence_expr(&a_side, &b_side)))
}

fn sequence_subsequence_expr(a: &SeqSide, b: &SeqSide) -> Expr {
    let k_max = a.max_size.min(b.max_size);
    let mut disjuncts = Vec::new();
    for k in 0..=k_max {
        for combo in (1..=b.max_size).combinations(k as usize) {
            let mut and_terms = vec![Expr::Leq(
                Metadata::new(),
                Moo::new(a.length_expr.clone()),
                Moo::new(k.into()),
            )];
            for (position, j) in combo.into_iter().enumerate() {
                let idx = (position + 1) as i32;
                let inactive_guard = Expr::Gt(
                    Metadata::new(),
                    Moo::new(idx.into()),
                    Moo::new(a.length_expr.clone()),
                );
                let active_guard = Expr::Leq(
                    Metadata::new(),
                    Moo::new(j.into()),
                    Moo::new(b.length_expr.clone()),
                );
                let value_match = Expr::Eq(
                    Metadata::new(),
                    Moo::new(a.slot[position].clone()),
                    Moo::new(b.slot[(j - 1) as usize].clone()),
                );
                let matched = Expr::And(
                    Metadata::new(),
                    Moo::new(matrix_expr![active_guard, value_match]),
                );
                and_terms.push(Expr::Or(
                    Metadata::new(),
                    Moo::new(matrix_expr![inactive_guard, matched]),
                ));
            }
            disjuncts.push(Expr::And(
                Metadata::new(),
                Moo::new(into_matrix_expr![and_terms]),
            ));
        }
    }
    Expr::Or(Metadata::new(), Moo::new(into_matrix_expr![disjuncts]))
}
