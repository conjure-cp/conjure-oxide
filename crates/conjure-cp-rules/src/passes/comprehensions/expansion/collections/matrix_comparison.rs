//! Compare lists with a decision-dependent number of retained entries.
use super::{Entries, List, count, filtered_matrix, fold};
use conjure_cp::{
    ast::{
        Expression as Expr, GroundDomain, Metadata, Moo, Range, SymbolTable,
        ac_operators::ACOperatorKind as Op,
        comprehension::{Comprehension, ComprehensionKind as Kind},
        matrix,
    },
    essence_expr,
    rule_engine::{
        ApplicationError::RuleNotApplicable, ApplicationResult, RuleEffect, register_rule,
    },
};

impl List {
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
            let [axis, inner @ ..] = axes.as_slice() else {
                return None;
            };
            let values = if body.is_matrix_literal() {
                body.clone().unwrap_matrix_unchecked()?.0
            } else {
                let source = Moo::new(body.clone());
                axis.values()
                    .ok()?
                    .map(|label| {
                        if inner.is_empty() {
                            Expr::SafeIndex(Metadata::new(), source.clone(), vec![label.into()])
                        } else {
                            let mut selectors = vec![None; axes.len()];
                            selectors[0] = Some(label.into());
                            Expr::SafeSlice(Metadata::new(), source.clone(), selectors)
                        }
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
                if lex
                    && matches!(
                        x.try_return_type(),
                        Some(conjure_cp::ast::ReturnType::Matrix(_))
                    )
                {
                    // Lexicographic order ignores labels. Two rows can tie
                    // here even when their index domains make them unequal.
                    let x = Moo::new(x.clone());
                    let y = Moo::new(y.clone());
                    let lt = Expr::LexLt(Metadata::new(), x.clone(), y.clone());
                    let gt = Expr::LexLt(Metadata::new(), y, x);
                    different.push(essence_expr!(r"&paired /\ (&lt \/ &gt)"));
                    less.push(essence_expr!(r"&paired /\ &lt"));
                } else {
                    different.push(essence_expr!(r"&paired /\ (&x != &y)"));
                    if lex {
                        less.push(essence_expr!(r"&paired /\ (&x < &y)"));
                    }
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

/// Compare entries in order when a decision guard filters either side.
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
