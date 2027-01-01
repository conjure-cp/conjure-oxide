use std::fmt::{Display, Formatter};

use itertools::Itertools;

use conjure_cp_core::ast::Field;

use crate::typing::{constraint::TypeConstraint, table::TypeVariable};

#[derive(Debug, Clone)]
pub enum TyVarValue {
    Unresolved(TypeConstraint),
    Resolved(Type),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
#[allow(clippy::enum_variant_names)]
pub enum Type {
    Variable(TypeVariable),
    Bool,
    Int,
    Tuple(Vec<Type>),
    Record(Vec<Field<Type>>),
    Variant(Vec<Field<Type>>),
    Matrix {
        index_tys: Vec<Type>,
        inner_ty: Box<Type>,
    },
    Sequence(Box<Type>),
    Set(Box<Type>),
    MSet(Box<Type>),
    Function(Box<Type>, Box<Type>),
    Relation(Vec<Type>),
    Partition(Box<Type>),
    Permutation(Box<Type>),
    EnumeratedType,
    UnnamedType,
}

impl Display for Type {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Type::Variable(var) => write!(f, "?{var}"),
            Type::Bool => write!(f, "bool"),
            Type::Int => write!(f, "int"),
            Type::Tuple(types) => {
                let inners = types.iter().map(|t| format!("{}", t)).join(", ");
                write!(f, "tuple of ({inners})")
            }
            Type::Record(types) => {
                let inners = types
                    .iter()
                    .map(|t| format!("{}: {}", t.name, t.value))
                    .join(", ");
                write!(f, "record of {{{inners}}}")
            }
            Type::Variant(types) => {
                let inners = types
                    .iter()
                    .map(|t| format!("{}: {}", t.name, t.value))
                    .join(", ");

                write!(f, "variant {{{inners}}}")
            }
            Type::Matrix { inner_ty, .. } => write!(f, "matrix of {inner_ty}"),
            Type::Sequence(inner) => write!(f, "sequence of {inner}"),
            Type::Set(inner) => write!(f, "set of {inner}"),
            Type::MSet(inner) => write!(f, "mset of {inner}"),
            Type::Function(ty1, ty2) => {
                write!(f, "function of ({ty1} --> {ty2})")
            }
            Type::Relation(types) => {
                let inners = types.iter().map(|t| format!("{}", t)).join(", ");
                write!(f, "relation of ({inners})")
            }
            Type::Partition(inner) => write!(f, "partition of {inner}"),
            Type::EnumeratedType => write!(f, "enumerated type"),
            Type::UnnamedType => write!(f, "unnamed type"),
            Type::Permutation(inner) => write!(f, "permutation of {inner}"),
        }
    }
}

impl Type {
    pub(crate) fn contains_variable(&self, v: TypeVariable) -> bool {
        match self {
            Type::Variable(var) => *var == v,
            Type::Bool | Type::Int => false,
            Type::Sequence(ty)
            | Type::Set(ty)
            | Type::MSet(ty)
            | Type::Permutation(ty)
            | Type::Partition(ty) => ty.contains_variable(v),
            Type::Matrix {
                index_tys,
                inner_ty,
            } => {
                index_tys.iter().any(|ty| ty.contains_variable(v)) || inner_ty.contains_variable(v)
            }
            Type::Tuple(tys) | Type::Relation(tys) => tys.iter().any(|ty| ty.contains_variable(v)),
            Type::Record(fields) | Type::Variant(fields) => {
                fields.iter().any(|f| f.value.contains_variable(v))
            }
            Type::Function(domain, codomain) => {
                domain.contains_variable(v) || codomain.contains_variable(v)
            }
            Type::EnumeratedType => false,
            Type::UnnamedType => false,
        }
    }
}
