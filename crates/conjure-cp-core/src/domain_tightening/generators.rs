//! Give quantifiers and comprehensions the same finite candidate domains.

use super::candidates::{IntegerBounds, integer_membership};
use crate::{
    ast::{
        DeclarationKind, Domain, DomainPtr, Expression as Expr, IntVal, Metadata, Moo, Range,
        Reference, SetAttr, UnresolvedDomain as D,
        categories::{Category, CategoryOf},
        comprehension::{ComprehensionQualifier as Q, scope::detach_comprehension_scopes},
        declaration::Quantified,
        matching::{self, Arm},
    },
    rule_engine::RewriteError,
};
use uniplate::Uniplate;

/// An undefined bound, e.g. `int(1..(6/0))`, also needs a membership
/// test. Leave ordinary dependencies on earlier generators to expansion.
pub(crate) fn needs_filter(domain: &Domain) -> bool {
    fn partial_bound(v: &IntVal) -> bool {
        let IntVal::Expr(e) = v else { return false };
        e.category_of() <= Category::Parameter
            && !e.is_safe_resolving_lettings()
            && v.resolve().is_err()
    }

    domain.as_unresolved().is_some()
        && (domain.decision_dependency().is_some()
            || domain.as_int().is_some_and(|ranges| {
                ranges.iter().any(|r| {
                    r.low().is_some_and(partial_bound) || r.high().is_some_and(partial_bound)
                })
            }))
}

/// `[f(i) | i : int(1..k)] ~~> [f(i) | i : int(1..h), i <= k]`
/// when `h` bounds `k` from above. Keep the test beside the generator.
/// A failed test skips that candidate, including when a bound is undefined.
pub(crate) fn prepare(expr: Expr) -> Result<Expr, RewriteError> {
    let mut expr = detach_comprehension_scopes(expr);
    expand_domains(&mut expr)?;
    Ok(expr)
}

/// In `V(x) --> sum i : int(1..x) . i` the generator domain depends
/// on a bound name. Check those bounds after substitution.
pub(super) fn has_arm_generators(arms: &[Arm]) -> bool {
    arms.iter()
        .flat_map(|a| a.guard.iter().chain([&a.body]))
        .any(|e| {
            e.any_instantiated_expression(|e| match e {
                Expr::Comprehension(..) => true,
                Expr::Match(_, _, nested) => has_arm_generators(nested),
                _ => false,
            })
        })
}

fn expand_domains(expr: &mut Expr) -> Result<(), RewriteError> {
    // Open a call only when its generators need guards. In particular,
    // unused arguments are not generators of the enclosing expression.
    if let Expr::LettingApplication(_, call) = expr {
        if call.module.is_some() {
            return Ok(());
        }
        let mut value = call.expand_value();
        if super::finite::check_generators(&value)? {
            expand_domains(&mut value)?;
            *expr = value;
        }
    } else if let Expr::Match(_, subject, arms) = expr {
        if has_arm_generators(arms)
            && let Some(value) = matching::lower(subject, arms)
            && super::finite::check_generators(&value)?
        {
            *expr = prepare(value)?;
        } else {
            expand_domains(subject)?;
        }
    } else if let Expr::Comprehension(_, body) = expr {
        for mut q in std::mem::take(&mut body.qualifiers) {
            let mut guard = None;
            match &mut q {
                Q::Generator { ptr } => {
                    if let Some(domain) = ptr.domain()
                        && needs_filter(&domain)
                    {
                        let value = Reference::new(ptr.clone()).into();
                        let (candidates, test) =
                            guarded_candidates(value, &domain).ok_or_else(|| {
                                RewriteError::UnboundedDomain {
                                    binding: format!("generator {}", ptr.name()),
                                    domain: domain.to_string(),
                                    reason: " has no known finite set of candidates",
                                }
                            })?;
                        guard = Some(test);
                        let generator = match &*ptr.kind() {
                            DeclarationKind::Quantified(q) => q.generator().cloned(),
                            _ => None,
                        };
                        let _ = ptr.replace_kind(DeclarationKind::Quantified(Quantified::new(
                            candidates, generator,
                        )));
                    }
                }
                Q::Condition(e) => expand_domains(e)?,
                Q::Letting { ptr } => {
                    if let Some(mut e) = ptr.as_value_letting_mut() {
                        expand_domains(&mut e)?;
                    }
                }
                Q::ExpressionGenerator { ptr } => {
                    if let Some(mut e) = ptr.as_quantified_expr_mut() {
                        expand_domains(&mut e)?;
                    }
                }
            }
            body.qualifiers.push(q);
            if let Some(test) = guard {
                body.qualifiers.push(Q::Condition(test));
            }
        }
        expand_domains(&mut body.return_expression)?;
        body.symbols.write().refresh_local_binding_hashes();
    } else {
        let mut children = expr.children();
        for child in &mut children {
            expand_domains(child)?;
        }
        *expr = expr.with_children(children);
    }
    Ok(())
}

/// Widen the source and return the test for membership of the original
/// domain. Expand aliases here so the test also works in a solver submodel.
fn guarded_candidates(value: Moo<Expr>, domain: &Domain) -> Option<(DomainPtr, Expr)> {
    domain.with_domain_lettings(|domain| {
        if let Some(ranges) = domain.as_int() {
            let superset = IntegerBounds::default().candidates(domain)?;
            let guard = integer_membership(value, ranges);
            return Some((superset, crate::objective::expand_value_lettings(&guard)));
        }
        if let Some(D::IntFromValues(xs)) = domain.as_unresolved() {
            let element = xs.domain_of()?.element_domain()?;
            let superset = IntegerBounds::default().candidates(&element)?;
            return Some((superset, Expr::In(Metadata::new(), value, xs.clone())));
        }

        // When just the size varies, keep the other attributes and the
        // element domains. The cardinality is the only check left to make.
        let mut widened = domain.as_unresolved()?.clone();
        let size = match &mut widened {
            D::Sequence(a, _) => &mut a.size,
            D::Set(a, _) => &mut a.size,
            D::MSet(a, _) => &mut a.size,
            D::Relation(a, _) => &mut a.size,
            D::Function(a, ..) => &mut a.size,
            _ => return compound_candidates(value, domain),
        };
        if size.resolve().is_err() {
            let original = size.clone();
            let mut bounds = IntegerBounds::default();
            *size = match &original {
                Range::UnboundedR(_) => Range::Unbounded,
                Range::UnboundedL(v) => Range::UnboundedL((*bounds.value(v)?.high()?).into()),
                _ => bounds.range(&original)?.into(),
            };
            if let Ok(superset) = widened.resolve() {
                let length = Expr::Card(Metadata::new(), value);
                let test = integer_membership(Moo::new(length), vec![original]);
                return Some((
                    Moo::new(superset).into(),
                    crate::objective::expand_value_lettings(&test),
                ));
            }
        }
        compound_candidates(value, domain)
    })
}

/// Retain the structure and test individual fields or set members after
/// the generator has supplied a concrete candidate.
fn compound_candidates(value: Moo<Expr>, domain: &Domain) -> Option<(DomainPtr, Expr)> {
    fn widen(domain: &Domain) -> Option<DomainPtr> {
        if let Ok(ground) = domain.resolve() {
            return Some(ground.into());
        }
        domain.with_domain_lettings(|domain| {
            let mut candidate = domain.as_unresolved()?.clone();
            match &mut candidate {
                D::Int(..) => return IntegerBounds::default().candidates(domain),
                D::Set(attrs, inner) => {
                    return Some(Domain::set(
                        SetAttr::new(attrs.size.resolve().unwrap_or(Range::Unbounded)),
                        widen(inner)?,
                    ));
                }
                D::Tuple(fields, _) => {
                    for field in fields {
                        *field = widen(field)?;
                    }
                }
                D::Record(fields, _) | D::Variant(fields, _) => {
                    for field in fields {
                        field.value = widen(&field.value)?;
                    }
                }
                _ => return None,
            }
            Some(Moo::new(candidate.resolve().ok()?).into())
        })
    }
    let test = Expr::InDomain(Metadata::new(), value, Moo::new(domain.clone()));
    Some((widen(domain)?, test))
}
