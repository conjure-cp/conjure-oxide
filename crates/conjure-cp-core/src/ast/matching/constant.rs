//! Matching a known subject. Sorting here determines bindings only.
//! An entire literal (including one nested inside a pattern) uses Essence
//! equality, so the spelling of a closed set or cycle does not matter.

use super::{A, Arm, E, Literal, Name, Pattern as P};
use crate::ast::{
    eval_constant, letting::Substitution, literals::set_essence_cmp,
    matrix::bound_index_domain_from_length,
};

type Bindings = Vec<(Name, E)>;

fn row(ps: &[P], vs: &[Literal], bindings: &mut Bindings) -> bool {
    ps.len() == vs.len() && ps.iter().zip(vs).all(|(p, v)| p.accepts(v, bindings))
}

impl P {
    /// The subject has already been put in canonical order by the caller.
    pub(super) fn accepts(&self, value: &Literal, bindings: &mut Bindings) -> bool {
        match self {
            Self::Wildcard => return true,
            Self::Bind(name) => {
                bindings.push((name.clone(), value.clone().into()));
                return true;
            }
            _ => {}
        }
        if let Some(literal) = self.literal() {
            return literal.essence_eq(value);
        }
        if let (Self::List(items), Literal::AbstractLiteral(A::Matrix(vs, _))) = (self, value) {
            return row(items, vs, bindings);
        }
        let (Self::Compound(p), Literal::AbstractLiteral(v)) = (self, value) else {
            return false;
        };
        match (p, v) {
            (A::Variant(p), A::Variant(v)) => {
                p.name == v.name && p.value.accepts(&v.value, bindings)
            }
            (A::Record(ps), A::Record(vs)) => {
                ps.len() == vs.len()
                    && ps.iter().all(|p| {
                        vs.iter()
                            .find(|v| v.name == p.name)
                            .is_some_and(|v| p.value.accepts(&v.value, bindings))
                    })
            }
            (A::Tuple(ps), A::Tuple(vs))
            | (A::Sequence(ps), A::Sequence(vs))
            | (A::Set(ps), A::Set(vs))
            | (A::MSet(ps), A::MSet(vs)) => row(ps, vs, bindings),
            (A::Matrix(ps, domain), A::Matrix(vs, axis)) => {
                let axis = bound_index_domain_from_length(axis.clone(), vs.len());
                P::matches_axis(domain, ps.len(), &axis) == Some(true) && row(ps, vs, bindings)
            }
            (A::Function(ps), A::Function(vs)) => {
                ps.len() == vs.len()
                    && ps.iter().zip(vs).all(|((k, v), (key, value))| {
                        k.accepts(key, bindings) && v.accepts(value, bindings)
                    })
            }
            (A::Relation(ps), A::Relation(vs)) | (A::Permutation(ps), A::Permutation(vs)) => {
                ps.len() == vs.len() && ps.iter().zip(vs).all(|(p, v)| row(p, v, bindings))
            }
            (A::Partition(ps), A::Partition(vs)) => {
                // A partition is a set of sets. Set order compares occurrence
                // vectors, which is different from lexicographic row order.
                let mut parts: Vec<_> = vs.iter().collect();
                parts.sort_by(|x, y| set_essence_cmp(x, y));
                ps.len() == parts.len()
                    && ps.iter().zip(parts).all(|(p, v)| {
                        P::Compound(A::Set(p.clone())).accepts(&A::Set(v.clone()).into(), bindings)
                    })
            }
            _ => false,
        }
    }
}

impl Arm {
    pub(super) fn instantiate(&self, bindings: Bindings) -> Option<(Option<E>, E)> {
        if bindings.is_empty() {
            return Some((self.guard.clone(), self.body.clone()));
        }
        let bindings = bindings
            .into_iter()
            .map(|(name, value)| Some((self.scope.read().lookup_local(&name)?, value)))
            .collect::<Option<Vec<_>>>()?;
        let sub = Substitution::pattern(self.scope.clone(), &bindings);
        let guard = self.guard.as_ref().map(|g| sub.expression(g));
        Some((guard, sub.expression(&self.body)))
    }
}

/// Distinguish an undecided subject or guard from a known, missing case.
pub(crate) fn select(subject: &E, arms: &[Arm]) -> Option<Option<E>> {
    let value = eval_constant(subject)?.canonical_value();
    for arm in arms {
        let mut bindings = Vec::new();
        if !arm.pattern.accepts(&value, &mut bindings) {
            continue;
        }
        let (guard, body) = arm.instantiate(bindings)?;
        if let Some(guard) = guard {
            match eval_constant(&guard)? {
                Literal::Bool(false) => continue,
                Literal::Bool(true) => {}
                _ => return None,
            }
        }
        return Some(Some(body));
    }
    Some(None)
}
