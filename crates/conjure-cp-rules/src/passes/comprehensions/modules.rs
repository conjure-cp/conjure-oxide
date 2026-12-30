//! Refine a small positive lower bound using distinct witnesses. Only
//! a top-level conjunct can introduce these fresh auxiliary decisions.

use conjure_cp::{
    ast::{
        AbstractLiteral, Atom, Definedness, Expression as Expr, Literal, Metadata, Moo, Reference,
        SymbolTable, SymbolTablePtr,
        ac_operators::ACOperatorKind as Op,
        comprehension::{Comprehension, ComprehensionKind, ComprehensionQualifier as Q},
        letting::Substitution,
    },
    rule_engine::{
        ApplicationError::RuleNotApplicable, ApplicationResult, RuleEffect, register_rule,
    },
};
use uniplate::Uniplate;

/// `{s.x | s <- {record {x=i} | i : D, P(i)}} ~~> {i | i : D, P(i)}`.
/// Fuse an iteration over module solutions with the query. The inner
/// generators identify distinct records, both for a folded query and for
/// a table of answers. Retain all guards, even when projecting one field.
pub(crate) fn project_solutions(outer: &Comprehension) -> Option<Comprehension> {
    let [Q::ExpressionGenerator { ptr }, rest @ ..] = outer.qualifiers.as_slice() else {
        return None;
    };
    if rest.iter().any(|q| !matches!(q, Q::Condition(_))) {
        return None;
    }
    let source = ptr.as_quantified_expr()?;
    source.with_resolved(|source| {
        let Expr::Comprehension(_, inner) = source else {
            return None;
        };
        if inner.kind != ComprehensionKind::Set || !inner.module_query {
            return None;
        }
        let bindings = [(ptr.clone(), inner.return_expression.clone())];
        let subst = Substitution::new(inner.symbols.clone(), &bindings);
        let replace = |e: &Expr| {
            subst.expression(e).transform(&|e| {
                if let Expr::RecordField(_, record, key) = &e
                    && let Expr::AbstractLiteral(_, AbstractLiteral::Record(entries)) =
                        record.as_ref()
                    && let Some(f) = entries.iter().find(|f| f.name == *key)
                {
                    return f.value.clone();
                }
                e
            })
        };
        let mut result = inner.as_ref().clone();
        result.kind = outer.kind;
        result.module_query = outer.module_query;
        result.skip_operator = outer.skip_operator;
        result.return_expression = replace(&outer.return_expression);
        for q in rest {
            if let Q::Condition(guard) = q {
                result.qualifiers.push(Q::Condition(replace(guard)));
            }
        }
        Some(result)
    })?
}

// A partial projection must still be checked for every contributing row.
// The common path projection p[1] is total when 1 belongs to its index set.
fn total_projection(value: &Expr) -> bool {
    if value.depends_on_application() {
        return false;
    }
    if let Expr::UnsafeIndex(_, matrix, indices) = value {
        let Some((_, axes)) = matrix.domain_of().and_then(|d| d.as_matrix()) else {
            return false;
        };
        return matches!(matrix.definedness(), Definedness::Total)
            && axes.len() == indices.len()
            && axes.iter().zip(indices).all(|(axis, index)| {
                let Expr::Atomic(_, Atom::Literal(v)) = index else {
                    return false;
                };
                axis.resolve()
                    .is_ok_and(|domain| domain.contains(v) == Ok(true))
            });
    }
    matches!(value.definedness(), Definedness::Total)
}

struct Witnesses {
    rows: Comprehension,
    count: usize,
    projected: bool,
}

impl Witnesses {
    fn recognise(constraint: &Expr) -> Option<Self> {
        let (lhs, rhs, strict) = match constraint {
            Expr::Geq(_, a, b) | Expr::Leq(_, b, a) => (a, b, false),
            Expr::Gt(_, a, b) | Expr::Lt(_, b, a) => (a, b, true),
            _ => return None,
        };
        let Expr::Atomic(_, Atom::Literal(Literal::Int(n))) = rhs.as_ref() else {
            return None;
        };
        let count = usize::try_from(n.checked_add(i32::from(strict))?).ok()?;
        // The number of pairwise disequalities grows quadratically.
        if !(1..=4).contains(&count) {
            return None;
        }
        let (rows, projected) = match lhs.as_ref() {
            Expr::Sum(_, operand) => {
                let Expr::Comprehension(_, c) = operand.as_ref() else {
                    return None;
                };
                if !c.module_query || c.skip_operator != Some(Op::Sum) {
                    return None;
                }
                let Expr::ToInt(_, valid) = &c.return_expression else {
                    return None;
                };
                let mut rows = c.as_ref().clone();
                rows.qualifiers.push(Q::Condition(valid.as_ref().clone()));
                (rows, false)
            }
            Expr::Card(_, operand) => {
                let Expr::Comprehension(_, c) = operand.as_ref() else {
                    return None;
                };
                if c.kind != ComprehensionKind::Set {
                    return None;
                }
                if c.module_query {
                    (c.as_ref().clone(), false)
                } else {
                    let [Q::ExpressionGenerator { ptr }] = c.qualifiers.as_slice() else {
                        return None;
                    };
                    if !ptr
                        .as_quantified_expr()?
                        .with_value_lettings(|source| match source {
                            Expr::LettingApplication(_, call) => call.module.is_some(),
                            Expr::Comprehension(_, inner) => inner.module_query,
                            _ => false,
                        })?
                    {
                        return None;
                    }
                    let rows = project_solutions(c)?;
                    if !total_projection(&rows.return_expression) {
                        return None;
                    }
                    (rows, true)
                }
            }
            _ => return None,
        };
        for q in &rows.qualifiers {
            match q {
                Q::Generator { ptr } if ptr.domain()?.decision_dependency().is_none() => {}
                Q::Condition(_) => {}
                _ => return None,
            }
        }
        Some(Self {
            rows,
            count,
            projected,
        })
    }

    fn constraints(&self, symbols: &mut SymbolTable, result: &mut Vec<Expr>) {
        let mut previous: Vec<Vec<Expr>> = Vec::new();
        for _ in 0..self.count {
            let scope = self
                .rows
                .symbols()
                .parent()
                .clone()
                .map(SymbolTablePtr::with_parent)
                .unwrap_or_default();
            let mut bindings = vec![];
            for q in &self.rows.qualifiers {
                if let Q::Generator { ptr } = q {
                    let domain = ptr.domain().expect("checked generator");
                    let local = symbols.gen_find_auxiliary(&domain);
                    scope.write().insert(local.clone());
                    bindings.push((ptr.clone(), Expr::from(Reference::new(local))));
                }
            }
            let subst = Substitution::new(scope, &bindings);
            for q in &self.rows.qualifiers {
                if let Q::Condition(guard) = q {
                    result.push(subst.expression(guard));
                }
            }
            // For a count the generators are precisely the visible decisions.
            // For a projected set compare only the values of the projection.
            let key = if self.projected {
                vec![subst.expression(&self.rows.return_expression)]
            } else {
                bindings.into_iter().map(|(_, value)| value).collect()
            };
            for other in &previous {
                let differences: Vec<_> = key
                    .iter()
                    .zip(other)
                    .map(|(a, b)| {
                        Expr::Neq(Metadata::new(), Moo::new(a.clone()), Moo::new(b.clone()))
                    })
                    .collect();
                result.push(Op::Or.as_expression(conjure_cp::into_matrix_expr![differences]));
            }
            previous.push(key);
        }
    }
}

/// For a folded query in a positive top-level constraint and a small
/// literal bound, introduce one optimal visible assignment per witness.
/// `solve(M,count) >= 2 ~~> valid(x1) /\ valid(x2) /\ x1 != x2`.
/// For `|{s.p[1] | s <- solve(M,all)}| >= 2`, compare the first edges.
#[register_rule("Base", 21090, [Root / Geq, Root / Gt, Root / Leq, Root / Lt])]
fn module_lower_bound(expr: &Expr, symbols: &SymbolTable) -> ApplicationResult {
    let Expr::Root(md, constraints) = expr else {
        return Err(RuleNotApplicable);
    };
    for (i, constraint) in constraints.iter().enumerate() {
        if let Some(witnesses) = Witnesses::recognise(constraint) {
            let mut additions = symbols.auxiliary_bindings();
            let mut result = constraints[..i].to_vec();
            witnesses.constraints(&mut additions, &mut result);
            result.extend_from_slice(&constraints[i + 1..]);
            return Ok(RuleEffect::with_symbols(
                Expr::Root(md.clone(), result),
                additions,
            ));
        }
    }
    Err(RuleNotApplicable)
}
