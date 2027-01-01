//! A pattern has the same shape as a literal, with holes for local names.
//! Arm scopes keep their guards and bodies out of ordinary rewriting until
//! matching has supplied values for those names.

use super::{
    AbstractLiteral as A, Atom, DeclarationPtr, DomainPtr, Expression as E, Field, Literal, Name,
    Reference, ReturnType, SymbolTablePtr, comprehension::Comprehension,
    literals::AbstractLiteralValue, serde::PtrAsInner,
};
use itertools::Itertools;
use serde::{Deserialize, Serialize};
use serde_with::serde_as;
use std::fmt::{self, Display, Formatter};
use uniplate::Uniplate;

/// A scalar literal, a compound literal, or a hole.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Uniplate)]
#[biplate(to=Field<Pattern>)]
#[biplate(to=A<Pattern>)]
#[biplate(to=SymbolTablePtr)]
#[biplate(to=Comprehension)]
#[biplate(to=DomainPtr)]
#[biplate(to=Atom)]
#[biplate(to=Reference)]
#[biplate(to=DeclarationPtr)]
#[biplate(to=Name)]
pub enum Pattern {
    Wildcard,
    Bind(Name),
    Literal(Literal),
    /// No axis was written. An open pattern binds entries by position.
    List(Vec<Pattern>),
    Compound(A<Pattern>),
}

impl AbstractLiteralValue for Pattern {
    type Dom = DomainPtr;

    fn implied_list_domain(len: usize) -> DomainPtr {
        E::implied_list_domain(len)
    }

    fn has_implied_list_domain(domain: &DomainPtr, len: usize) -> bool {
        E::has_implied_list_domain(domain, len)
    }

    fn is_empty_tuple(&self) -> bool {
        matches!(self, Self::Compound(A::Tuple(items)) if items.is_empty())
    }
}

impl Pattern {
    /// Check the known portions of a pattern with the ordinary literal
    /// rules. Unknown entries are bound by matching and need no guess.
    pub fn validate(&self) -> anyhow::Result<()> {
        use super::{eval, matrix};
        for p in self.universe() {
            match p {
                Self::Compound(A::Matrix(items, axis)) => {
                    matrix::validate_length(&axis, items.len())?;
                }
                Self::Compound(A::Permutation(rows)) => {
                    eval::validate_points(
                        rows.into_iter()
                            .flatten()
                            .filter_map(Self::into_literal)
                            .collect(),
                    )?;
                }
                Self::Compound(A::Partition(rows)) => {
                    eval::validate_parts(
                        rows.into_iter()
                            .filter_map(|row| row.into_iter().map(Self::into_literal).collect())
                            .collect(),
                    )?;
                }
                Self::Compound(A::Function(pairs)) => {
                    eval::validate_mappings(
                        pairs
                            .into_iter()
                            .filter_map(|(k, v)| Some((k.into_literal()?, v.into_literal()?)))
                            .collect(),
                    )?;
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// An explicit axis such as `int(0..)` takes its upper bound from
    /// the number of entries. Compare labels, not just lengths.
    fn matches_axis(
        pattern: &DomainPtr,
        len: usize,
        actual: &super::Moo<super::GroundDomain>,
    ) -> Option<bool> {
        use super::matrix::{bound_index_domain_from_length, same_index_domains};
        let expected = bound_index_domain_from_length(pattern.resolve().ok()?, len);
        Some(same_index_domains(
            &[expected],
            std::slice::from_ref(actual),
        ))
    }

    /// A closed pattern can still depend on an unresolved matrix axis.
    /// Determine whether there are holes without resolving or copying it.
    fn has_holes(&self) -> bool {
        match self {
            Self::Wildcard | Self::Bind(_) => true,
            Self::Literal(_) => false,
            Self::List(items)
            | Self::Compound(
                A::Tuple(items)
                | A::Matrix(items, _)
                | A::Set(items)
                | A::MSet(items)
                | A::Sequence(items),
            ) => items.iter().any(Self::has_holes),
            Self::Compound(A::Variant(field)) => field.value.has_holes(),
            Self::Compound(A::Record(fields)) => fields.iter().any(|f| f.value.has_holes()),
            Self::Compound(A::Function(pairs)) => {
                pairs.iter().any(|(k, v)| k.has_holes() || v.has_holes())
            }
            Self::Compound(A::Relation(rows) | A::Partition(rows) | A::Permutation(rows)) => {
                rows.iter().flatten().any(Self::has_holes)
            }
        }
    }

    /// A closed pattern tests equality, including for unordered collections.
    fn literal(&self) -> Option<Literal> {
        if self.has_holes() {
            return None;
        }
        self.clone().into_literal()
    }

    // A record pattern may omit fields, even when all the supplied
    // values are constants. In that case descend into the pattern
    // instead of comparing the whole subject for equality.
    fn literal_for(&self, ty: impl FnOnce() -> ReturnType) -> Option<Literal> {
        use super::Typeable;
        let literal = self.literal()?;
        let pattern = literal.return_type();
        if pattern
            .named_types()
            .iter()
            .any(|t| matches!(t, ReturnType::Record(_)))
        {
            pattern.merge_literal_type(ty())?;
        }
        Some(literal)
    }

    fn into_literal(self) -> Option<Literal> {
        match self {
            Self::Wildcard | Self::Bind(_) => None,
            Self::Literal(v) => Some(v),
            Self::List(items) => {
                let entries = items
                    .into_iter()
                    .map(Self::into_literal)
                    .collect::<Option<_>>()?;
                Some(A::<Literal>::matrix_implied_indices(entries).into())
            }
            Self::Compound(items) => Some(items.into_literals_with(Self::into_literal)?.into()),
        }
    }

    /// Does this pattern cover every value described by the later one?
    /// The caller only compares against earlier arms without a guard.
    pub fn covers(&self, later: &Self) -> bool {
        if matches!(self, Self::Wildcard | Self::Bind(_)) {
            return true;
        }
        if let Some(v) = later.literal() {
            return self.accepts(&v.canonical_value(), &mut Vec::new());
        }
        let row = |ps: &[Self], qs: &[Self]| {
            ps.len() == qs.len() && ps.iter().zip(qs).all(|(p, q)| p.covers(q))
        };
        if let (Self::List(ps), Self::List(qs) | Self::Compound(A::Matrix(qs, _))) = (self, later) {
            // Only an open list pattern ignores the actual indices. A
            // closed list requires one-based indices, which a symbolic
            // axis in a later arm may or may not supply.
            return self.has_holes() && row(ps, qs);
        }
        let (Self::Compound(p), Self::Compound(q)) = (self, later) else {
            return false;
        };
        match (p, q) {
            (A::Variant(x), A::Variant(y)) => {
                x.name == y.name && (x.value.is_empty_tuple() || x.value.covers(&y.value))
            }
            (A::Record(xs), A::Record(ys)) => xs.iter().all(|x| {
                ys.iter()
                    .any(|y| x.name == y.name && x.value.covers(&y.value))
            }),
            (A::Matrix(xs, a), A::Matrix(ys, b)) => {
                use super::matrix::bound_index_domain_from_length;
                let same = a == b
                    || b.resolve().is_ok_and(|axis| {
                        let bound = bound_index_domain_from_length(axis, ys.len());
                        Self::matches_axis(a, xs.len(), &bound) == Some(true)
                    });
                same && row(xs, ys)
            }
            (A::Tuple(xs), A::Tuple(ys))
            | (A::Set(xs), A::Set(ys))
            | (A::MSet(xs), A::MSet(ys))
            | (A::Sequence(xs), A::Sequence(ys)) => row(xs, ys),
            (A::Function(xs), A::Function(ys)) => {
                xs.len() == ys.len()
                    && xs
                        .iter()
                        .zip(ys)
                        .all(|((k, v), (l, w))| k.covers(l) && v.covers(w))
            }
            (A::Permutation(xs), A::Permutation(ys)) | (A::Relation(xs), A::Relation(ys)) => {
                xs.len() == ys.len() && xs.iter().zip(ys).all(|(x, y)| row(x, y))
            }
            (A::Partition(xs), A::Partition(ys)) => {
                xs.len() == ys.len()
                    && xs.iter().zip(ys).all(|(x, y)| {
                        Self::Compound(A::Set(x.clone())).covers(&Self::Compound(A::Set(y.clone())))
                    })
            }
            _ => false,
        }
    }
}

impl Display for Pattern {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Wildcard => f.write_str("_"),
            Self::Bind(name) => name.fmt(f),
            Self::Literal(value) => value.fmt(f),
            Self::List(items) => write!(f, "[{}]", items.iter().join(",")),
            Self::Compound(A::Variant(field)) if !field.value.is_empty_tuple() => {
                write!(f, "{}({})", field.name, field.value)
            }
            Self::Compound(value) => value.fmt(f),
        }
    }
}

/// One case in source order. Bindings are local to both the guard and body.
#[serde_as]
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Uniplate)]
#[biplate(to=SymbolTablePtr)]
#[biplate(to=Comprehension)]
#[biplate(to=DomainPtr)]
#[biplate(to=Atom)]
#[biplate(to=Reference)]
#[biplate(to=DeclarationPtr)]
#[biplate(to=Name)]
pub struct Arm {
    pub pattern: Pattern,
    /// Preserve `variant { Red }` when a bare `Red` names an enum member.
    pub bare_alternative: bool,
    #[serde_as(as = "PtrAsInner")]
    pub scope: SymbolTablePtr,
    pub guard: Option<E>,
    pub body: E,
}

impl Display for Arm {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match &self.pattern {
            Pattern::Compound(A::Variant(field)) if self.bare_alternative => field.name.fmt(f)?,
            pattern => pattern.fmt(f)?,
        }
        if let Some(guard) = &self.guard {
            write!(f, " where {guard}")?;
        }
        write!(f, " --> {}", self.body)
    }
}

/// Arms can supply different alternatives of a variant or fill an empty collection's type.
pub(super) fn result_type(arms: &[Arm]) -> ReturnType {
    arms.iter()
        .try_fold(ReturnType::Unknown, |ty, arm| {
            ty.merge_literal_type(arm.body.try_return_type()?)
        })
        .unwrap_or(ReturnType::Unknown)
}

mod constant;
pub(crate) use constant::select;

mod lower;
pub use lower::lower;
