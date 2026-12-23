//! Membership of a domain, including bounds that depend on decisions.

use conjure_cp::ast::{
    Atom, DomainPtr, Expression as Expr, GroundDomain, IntVal, Metadata, Moo, Name, Range,
    Reference, SymbolTable, SymbolTablePtr, ac_operators::ACOperatorKind,
    comprehension::ComprehensionBuilder, eval_constant,
};
use conjure_cp::rule_engine::{
    ApplicationError::RuleNotApplicable, ApplicationResult, RuleEffect, register_rule,
};
use conjure_cp::{bug, into_matrix_expr, matrix_expr};

/// `x in int(1..k, 7) ~~> (x >= 1 /\ x <= k) \/ x = 7`.
/// Use the same test for a find widened to a finite superset. An unbounded
/// range requires only definedness, even when x is a partial expression.
pub(super) fn integer_membership(value: Moo<Expr>, ranges: Vec<Range<IntVal>>) -> Expr {
    let bound =
        |v| Moo::new(Expr::try_from(v).unwrap_or_else(|e| bug!("invalid integer bound: {e}")));
    let lower = |v| Expr::Geq(Metadata::new(), value.clone(), bound(v));
    let upper = |v| Expr::Leq(Metadata::new(), value.clone(), bound(v));
    let mut alternatives = ranges
        .into_iter()
        .map(|range| match range {
            Range::Single(n) => Expr::Eq(Metadata::new(), value.clone(), bound(n)),
            Range::Bounded(lo, hi) => Expr::And(
                Metadata::new(),
                Moo::new(matrix_expr![lower(lo), upper(hi)]),
            ),
            Range::UnboundedR(lo) => lower(lo),
            Range::UnboundedL(hi) => upper(hi),
            Range::Unbounded => Expr::Eq(Metadata::new(), value.clone(), value.clone()),
        })
        .collect::<Vec<_>>();
    match alternatives.len() {
        0 => false.into(),
        1 => alternatives.remove(0),
        _ => Expr::Or(Metadata::new(), Moo::new(into_matrix_expr!(alternatives))),
    }
}

/// `s in set (size k) of D ~~> |s| = k /\ forAll x in s . x in D`.
/// Iterate over members, avoiding enumeration of the power set.
fn set_membership(value: &Moo<Expr>, size: Range<IntVal>, inner: DomainPtr) -> Expr {
    let name = Name::user("member");
    let mut builder = ComprehensionBuilder::new(SymbolTablePtr::new())
        .expression_generator(name.clone(), value.as_ref().clone());
    let member = builder
        .return_expr_symboltable()
        .read()
        .lookup(&name)
        .unwrap_or_else(|| bug!("missing quantified set member"));
    let check = Expr::InDomain(
        Metadata::new(),
        Moo::new(Reference::new(member).into()),
        inner,
    );
    let mut body = builder.with_return_value(check);
    body.skip_operator = Some(ACOperatorKind::And);
    let elements = Expr::And(
        Metadata::new(),
        Moo::new(Expr::Comprehension(Metadata::new(), Moo::new(body))),
    );
    if size == Range::Unbounded {
        return elements;
    }
    let card = Expr::Card(Metadata::new(), value.clone());
    let length = integer_membership(Moo::new(card), vec![size]);
    Expr::And(Metadata::new(), Moo::new(matrix_expr![length, elements]))
}

/// `e in int(1..) ~~> e >= 1`. Keep native tests for bounded integer
/// variables. Compound membership can use the smaller of two finite domains.
#[register_rule("Base", 18510, [InDomain])]
fn domain_membership(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::InDomain(_, value, domain) = expr else {
        return Err(RuleNotApplicable);
    };
    if let Some(literal) = eval_constant(value)
        && let Ok(inside) = domain.contains(&literal)
    {
        return Ok(RuleEffect::pure(inside.into()));
    }
    if let Some(ranges) = domain.as_int() {
        if matches!(value.as_ref(), Expr::Atomic(_, Atom::Reference(_)))
            && domain.resolve().is_ok()
            && ranges.iter().all(Range::is_finite)
        {
            return Err(RuleNotApplicable);
        }
        return Ok(RuleEffect::pure(integer_membership(value.clone(), ranges)));
    }
    // Projecting members can lose a guard on the whole value. For instance,
    // at x = 0 the set {1/x} is undefined, not an empty set of integers.
    if !value.is_safe_resolving_lettings() {
        return Err(RuleNotApplicable);
    }
    if let Some((attributes, inner)) = domain.as_set() {
        return Ok(RuleEffect::pure(set_membership(
            value,
            attributes.size,
            inner,
        )));
    }
    let target = domain.resolve().map_err(|_| RuleNotApplicable)?;
    let result = match target.as_ref() {
        GroundDomain::Bool => true.into(),
        GroundDomain::Empty(_) => false.into(),
        GroundDomain::Set(attributes, inner) => {
            set_membership(value, attributes.size.clone().into(), inner.clone().into())
        }
        GroundDomain::Int(..) => return Err(RuleNotApplicable),
        GroundDomain::Tuple(fields, _) => {
            let mut checks = Vec::with_capacity(fields.len());
            for (i, field) in fields.iter().enumerate() {
                let index = i32::try_from(i + 1).map_err(|_| RuleNotApplicable)?;
                let item = Expr::SafeIndex(Metadata::new(), value.clone(), vec![index.into()]);
                checks.push(Expr::InDomain(
                    Metadata::new(),
                    Moo::new(item),
                    field.clone().into(),
                ));
            }
            Expr::And(Metadata::new(), Moo::new(into_matrix_expr!(checks)))
        }
        GroundDomain::Record(fields, _) | GroundDomain::Variant(fields, _) => {
            let variant = matches!(target.as_ref(), GroundDomain::Variant(..));
            let checks: Vec<_> = fields
                .iter()
                .map(|f| {
                    let field = Expr::RecordField(Metadata::new(), value.clone(), f.name.clone());
                    let test =
                        Expr::InDomain(Metadata::new(), Moo::new(field), f.value.clone().into());
                    if variant {
                        let active = Expr::Active(Metadata::new(), value.clone(), f.name.clone());
                        Expr::Imply(Metadata::new(), Moo::new(active), Moo::new(test))
                    } else {
                        test
                    }
                })
                .collect();
            Expr::And(Metadata::new(), Moo::new(into_matrix_expr!(checks)))
        }
        _ => {
            let target_size = target.length().ok();
            let source = value
                .domain_of()
                .and_then(|d| d.resolve().ok())
                .filter(|s| s.length().is_ok_and(|n| target_size.is_none_or(|m| n < m)));
            let candidates = source.as_ref().unwrap_or(&target);
            let mut alternatives = Vec::new();
            for candidate in candidates.values().map_err(|_| RuleNotApplicable)? {
                if source.is_none() || target.contains(&candidate).map_err(|_| RuleNotApplicable)? {
                    alternatives.push(Expr::Eq(
                        Metadata::new(),
                        value.clone(),
                        Moo::new(candidate.into()),
                    ));
                }
            }
            Expr::Or(Metadata::new(), Moo::new(into_matrix_expr!(alternatives)))
        }
    };
    Ok(RuleEffect::pure(result))
}
