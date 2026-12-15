//! Compare lists with a decision-dependent number of retained entries.
use super::{Entries, View, count, expand_guarded_entries, filtered_matrix, fold, view_labels};
use conjure_cp::{
    ast::{
        DomainPtr, Expression as Expr, GroundDomain, Metadata, Moo, Range, ReturnType, SymbolTable,
        ac_operators::ACOperatorKind as Op,
        comprehension::{Comprehension, ComprehensionKind as Kind},
        matrix,
    },
    essence_expr,
    rule_engine::{
        ApplicationError::RuleNotApplicable, ApplicationResult, RuleEffect, register_rule,
    },
};

/// The labels of a filtered list are consecutive. A fixed operand can
/// also have a sparse or non-integer axis, which cannot match a nonempty list.
struct List {
    entries: Entries,
    first: Option<i32>,
    positions: Vec<Expr>,
}

impl List {
    /// A slice keeps a consecutive interval of the original prefix counts.
    /// Test its bounds before renumbering the surviving entries for comparison.
    fn filtered(comp: &Comprehension, views: Vec<View>, symbols: &mut SymbolTable) -> Option<Self> {
        if matches!(
            comp.return_expression.try_return_type()?,
            ReturnType::Matrix(_)
        ) {
            return None;
        }
        let items = expand_guarded_entries(comp, symbols)?;
        let mut entries = Entries::new(Kind::Sequence, items);
        let mut positions: Vec<_> = (0..entries.items.len())
            .map(|i| entries.position(i))
            .collect();
        let mut first = Some(1);
        if !views.is_empty() {
            let (axis, offset) = view_labels(entries.items.len(), views)?;
            let GroundDomain::Int(ranges, _) = axis.as_ref() else {
                return None;
            };
            first = Range::low_of(ranges).copied();
            let domain = DomainPtr::from(axis);
            let shift = Expr::from(offset);
            // The labels may start at 2, say, but comparison always starts at position 1.
            let skip = Expr::from(first.unwrap_or(1) - 1);
            for ([guard, _], position) in entries.items.iter_mut().zip(&mut positions) {
                let label = essence_expr!(&position - &shift);
                let keep = Expr::InDomain(Metadata::new(), Moo::new(label.clone()), domain.clone());
                *guard = essence_expr!(r"&guard /\ &keep");
                *position = essence_expr!(&label - &skip);
            }
        }
        Some(Self {
            entries,
            first,
            positions,
        })
    }

    /// Read fixed entries in their own label order.
    fn fixed(source: &Expr) -> Option<Self> {
        source.with_resolved(|body| {
            if body.is_empty_matrix_literal() {
                return Some(Self {
                    entries: Entries::literal(Kind::Sequence, std::iter::empty()),
                    first: None,
                    positions: Vec::new(),
                });
            }
            let axes = matrix::bound_index_domains_of_expr(body)?;
            let [axis] = axes.as_slice() else { return None };
            let values = if body.is_matrix_literal() {
                body.clone().unwrap_matrix_unchecked()?.0
            } else {
                let source = Moo::new(body.clone());
                axis.values()
                    .ok()?
                    .map(|label| {
                        Expr::SafeIndex(Metadata::new(), source.clone(), vec![label.into()])
                    })
                    .collect()
            };
            let first = match axis.as_ref() {
                GroundDomain::Int(ranges, _) if Range::is_contiguous(ranges) => {
                    Range::low_of(ranges).copied()
                }
                _ => None,
            };
            Some(Self {
                positions: (1..=i32::try_from(values.len()).ok()?)
                    .map(Expr::from)
                    .collect(),
                entries: Entries::literal(Kind::Sequence, values.into_iter()),
                first,
            })
        })?
    }

    /// Compare only pairs occupying the same retained position. If the common
    /// prefix agrees, lengths settle the ordering and labels settle equality.
    fn compare(&self, other: &Self, expr: &Expr) -> Expr {
        let a = &self.entries;
        let b = &other.entries;
        let size = count(a.items.iter().map(|[g, _]| g.clone()));
        let other_size = count(b.items.iter().map(|[g, _]| g.clone()));
        let lex = matches!(expr, Expr::LexLt(..) | Expr::LexLeq(..));
        let mut result = match expr {
            Expr::LexLt(..) => essence_expr!(&size < &other_size),
            Expr::LexLeq(..) => essence_expr!(&size <= &other_size),
            _ if self.first == other.first => essence_expr!(&size = &other_size),
            _ => essence_expr!(r"(&size = 0) /\ (&other_size = 0)"),
        };

        for ([active, x], rank) in a.items.iter().zip(&self.positions).rev() {
            let mut different = Vec::new();
            let mut less = Vec::new();
            for ([present, y], other_rank) in b.items.iter().zip(&other.positions) {
                let paired = essence_expr!(r"&present /\ (&rank = &other_rank)");
                different.push(essence_expr!(r"&paired /\ (&x != &y)"));
                if lex {
                    less.push(essence_expr!(r"&paired /\ (&x < &y)"));
                }
            }
            let differs = fold(Op::Or, different.into_iter());
            result = essence_expr!(r"(!(&active /\ &differs)) /\ &result");
            if lex {
                let smaller = fold(Op::Or, less.into_iter());
                result = essence_expr!(r"(&active /\ &smaller) \/ &result");
            }
        }
        if matches!(expr, Expr::Neq(..)) {
            result = essence_expr!(!&result);
        }
        a.protect(b.protect(result))
    }
}

/// Compare one-dimensional matrices when a decision guard filters either side.
/// For total scalar x and y, `[x | i : int(1), g] = [y] ~~> g /\ (x = y)`
/// and `[x | i : int(1), g] < [y] ~~> !g \/ (x < y)`.
#[register_rule("Minion", 8901, [Eq, Neq, LexLt, LexLeq])]
fn compare_filtered_matrices(expr: &Expr, symbols: &SymbolTable) -> ApplicationResult {
    let (lhs, rhs) = match expr {
        Expr::Eq(_, a, b) | Expr::Neq(_, a, b) | Expr::LexLt(_, a, b) | Expr::LexLeq(_, a, b) => {
            (a, b)
        }
        _ => return Err(RuleNotApplicable),
    };
    let mut left = Vec::new();
    let mut right = Vec::new();
    let a = filtered_matrix(lhs, &mut left);
    let b = filtered_matrix(rhs, &mut right);
    if a.is_none() && b.is_none() {
        return Err(RuleNotApplicable);
    }
    let mut symbols = symbols.clone();
    let mut operand = |source: &Expr, comp: Option<Moo<Comprehension>>, views| {
        match comp {
            Some(c) => List::filtered(&c, views, &mut symbols),
            None => List::fixed(source),
        }
        .ok_or(RuleNotApplicable)
    };
    let a = operand(lhs, a, left)?;
    let b = operand(rhs, b, right)?;
    Ok(RuleEffect::with_symbols(a.compare(&b, expr), symbols))
}
