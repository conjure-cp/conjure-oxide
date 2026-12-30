use crate::ast::Field;
use crate::ast::unnamed::UnnamedType;
use itertools::Itertools;
use polyquine::Quine;
use serde::{Deserialize, Serialize};
use std::fmt::{Display, Formatter};

use crate::ast::{Moo, enumerated::EnumeratedType};

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize, Hash, Quine)]
/// Variants use the project-wide type/domain ordering; keep broad matches in the same order.
pub enum ReturnType {
    /// A type which is not known locally, but can be inferred from context.
    ///
    /// Type unification will resolve this to the contextual type.
    Unknown,
    Bool,
    Int,
    Tuple(Vec<ReturnType>),
    Record(Vec<Field<ReturnType>>),
    Variant(Vec<Field<ReturnType>>),
    Matrix(Box<ReturnType>),
    Sequence(Box<ReturnType>),
    Set(Box<ReturnType>),
    MSet(Box<ReturnType>),
    Function(Box<ReturnType>, Box<ReturnType>),
    Relation(Vec<ReturnType>),
    Partition(Box<ReturnType>),
    EnumeratedType(Moo<EnumeratedType>),
    UnnamedType(Moo<UnnamedType>),
    Permutation(Box<ReturnType>),
}

impl ReturnType {
    /// Give a matrix one type constructor per axis, as for a nested literal.
    /// This also preserves the rank of matrices inside other types.
    pub(crate) fn with_matrix_axes(self, rank: usize) -> Self {
        (0..rank).fold(self, |inner, _| Self::Matrix(Box::new(inner)))
    }

    /// A fixed coordinate or a level of partial flattening removes one axis.
    pub(crate) fn without_matrix_axes(mut self, count: usize) -> Self {
        for _ in 0..count {
            let Self::Matrix(inner) = self else {
                return Self::Unknown;
            };
            self = *inner;
        }
        self
    }

    /// Strip all axes, preserving the complete type of each cell.
    pub(crate) fn matrix_leaf(mut self) -> Self {
        while let Self::Matrix(inner) = self {
            self = *inner;
        }
        self
    }

    /// Combine the types seen in one column or collection. Empty collections
    /// leave holes, and different variant alternatives add to the same type.
    pub fn merge_literal_type(self, other: Self) -> Option<Self> {
        use ReturnType::{
            Function, MSet, Matrix, Partition, Permutation, Record, Relation, Sequence, Set, Tuple,
            Unknown, Variant,
        };
        if self == other {
            return Some(self);
        }
        match (self, other) {
            (Unknown, t) | (t, Unknown) => Some(t),
            (Variant(mut left), Variant(right)) => {
                for field in right {
                    if let Some(other) = left.iter_mut().find(|f| f.name == field.name) {
                        other.value = other.value.clone().merge_literal_type(field.value)?;
                    } else {
                        left.push(field);
                    }
                }
                Some(Variant(left))
            }
            (Record(mut left), Record(right)) if left.len() == right.len() => {
                for field in right {
                    let other = left.iter_mut().find(|f| f.name == field.name)?;
                    other.value = other.value.clone().merge_literal_type(field.value)?;
                }
                Some(Record(left))
            }
            (Tuple(a), Tuple(b)) if a.len() == b.len() => Some(Tuple(
                a.into_iter()
                    .zip(b)
                    .map(|(x, y)| x.merge_literal_type(y))
                    .collect::<Option<_>>()?,
            )),
            (Relation(a), Relation(b)) if a.is_empty() || a == [Unknown] => Some(Relation(b)),
            (Relation(a), Relation(b)) if b.is_empty() || b == [Unknown] => Some(Relation(a)),
            (Relation(a), Relation(b)) if a.len() == b.len() => Some(Relation(
                a.into_iter()
                    .zip(b)
                    .map(|(x, y)| x.merge_literal_type(y))
                    .collect::<Option<_>>()?,
            )),
            (Matrix(a), Matrix(b)) => Some(Matrix(Box::new(a.merge_literal_type(*b)?))),
            (Sequence(a), Sequence(b)) => Some(Sequence(Box::new(a.merge_literal_type(*b)?))),
            (Set(a), Set(b)) => Some(Set(Box::new(a.merge_literal_type(*b)?))),
            (MSet(a), MSet(b)) => Some(MSet(Box::new(a.merge_literal_type(*b)?))),
            (Partition(a), Partition(b)) => Some(Partition(Box::new(a.merge_literal_type(*b)?))),
            (Permutation(a), Permutation(b)) => {
                Some(Permutation(Box::new(a.merge_literal_type(*b)?)))
            }
            (Function(a, b), Function(c, d)) => Some(Function(
                Box::new(a.merge_literal_type(*c)?),
                Box::new(b.merge_literal_type(*d)?),
            )),
            _ => None,
        }
    }

    /// Record and variant types occurring in this type, including those
    /// nested in collections or the payloads of alternatives.
    pub fn named_types(&self) -> Vec<&Self> {
        fn visit<'a>(ty: &'a ReturnType, out: &mut Vec<&'a ReturnType>) {
            use ReturnType as R;
            match ty {
                R::Unknown | R::Bool | R::Int | R::EnumeratedType(_) | R::UnnamedType(_) => {}
                R::Tuple(ts) | R::Relation(ts) => {
                    for t in ts {
                        visit(t, out);
                    }
                }
                R::Record(fields) | R::Variant(fields) => {
                    out.push(ty);
                    for field in fields {
                        visit(&field.value, out);
                    }
                }
                R::Matrix(t)
                | R::Sequence(t)
                | R::Set(t)
                | R::MSet(t)
                | R::Partition(t)
                | R::Permutation(t) => visit(t, out),
                R::Function(k, v) => {
                    visit(k, out);
                    visit(v, out);
                }
            }
        }
        let mut out = Vec::new();
        visit(self, &mut out);
        out
    }

    /// Type of one generator binding. Iterating over a sequence or a
    /// function gives both the position or key and the associated value.
    pub fn generator_item(self) -> Self {
        use ReturnType as T;
        match self {
            T::Matrix(t) | T::MSet(t) | T::Set(t) => *t,
            T::Function(k, v) => T::Tuple(vec![*k, *v]),
            T::Sequence(t) => T::Tuple(vec![T::Int, *t]),
            T::Partition(t) => T::Set(t),
            T::Relation(ts) => T::Tuple(ts),
            _ => T::Unknown,
        }
    }

    /// If this is a collection of elements of the same type (e.g. matrix / set),
    /// get the element type. Otherwise, returns None.
    pub fn elem_type(&self) -> Option<ReturnType> {
        match self {
            ReturnType::Matrix(e)
            | ReturnType::Sequence(e)
            | ReturnType::Set(e)
            | ReturnType::MSet(e) => Some(*e.clone()),
            _ => None,
        }
    }
}

/// Guaranteed to always typecheck
pub trait Typeable {
    fn return_type(&self) -> ReturnType;
}

impl Display for Field<ReturnType> {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.name, self.value)
    }
}

impl Display for ReturnType {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            ReturnType::Unknown => write!(f, "?"),
            ReturnType::Bool => write!(f, "bool"),
            ReturnType::Int => write!(f, "int"),
            ReturnType::Tuple(types) => {
                let inners = types.iter().map(|t| format!("{}", t)).join(", ");
                write!(f, "tuple of ({inners})")
            }
            ReturnType::Record(types) => {
                let inners = types.iter().map(|t| format!("{}", t)).join(", ");
                write!(f, "record of {{{inners}}}")
            }
            ReturnType::Variant(types) => {
                let inners = types.iter().map(|t| format!("{}", t)).join(", ");
                write!(f, "variant {{{inners}}}")
            }
            ReturnType::Matrix(inner) => write!(f, "matrix of {inner}"),
            ReturnType::Sequence(inner) => write!(f, "sequence of {inner}"),
            ReturnType::Set(inner) => write!(f, "set of {inner}"),
            ReturnType::MSet(inner) => write!(f, "mset of {inner}"),
            ReturnType::Function(ty1, ty2) => {
                write!(f, "function of ({ty1} --> {ty2})")
            }
            ReturnType::Relation(types) => {
                let inners = types.iter().map(|t| format!("{}", t)).join(", ");
                write!(f, "relation of ({inners})")
            }
            ReturnType::Partition(inner) => write!(f, "partition of {inner}"),
            ReturnType::EnumeratedType(et) => write!(f, "{}", et),
            ReturnType::UnnamedType(ty) => write!(f, "{}", ty.name),
            ReturnType::Permutation(inner) => write!(f, "permutation of {inner}"),
        }
    }
}
