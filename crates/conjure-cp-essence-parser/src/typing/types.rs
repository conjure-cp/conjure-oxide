use conjure_cp_core::ast::{Domain, Field, GroundDomain, Moo};
use ena::unify::{UnifyKey, UnifyValue};
use im::HashSet;

use crate::typing::TypeError;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TypeVariable(u32);

impl UnifyKey for TypeVariable {
    type Value = TyVarValue;

    fn index(&self) -> u32 {
        self.0
    }

    fn from_index(id: u32) -> Self {
        TypeVariable(id)
    }

    fn tag() -> &'static str {
        "typevar"
    }
}

#[derive(Debug, Clone)]
pub enum TyVarValue {
    Unbound,
    Restricted(HashSet<Type>),
    Resolved(Type),
}

impl UnifyValue for TyVarValue {
    type Error = TypeError;

    fn unify_values(left: &Self, right: &Self) -> Result<Self, Self::Error> {
        let unified = match (left, right) {
            (Self::Unbound, Self::Unbound) => TyVarValue::Unbound,
            (Self::Unbound, v) | (v, Self::Unbound) => v.clone(),
            (Self::Restricted(left_opts), Self::Restricted(right_opts)) => {
                let both_opts = left_opts.clone().intersection(right_opts.clone());
                match both_opts.len() {
                    0 => return Err(todo!()),
                    1 => Self::Resolved(both_opts.into_iter().next().unwrap()),
                    _ => Self::Restricted(both_opts),
                }
            }
            (Self::Restricted(options), Self::Resolved(ty))
            | (Self::Resolved(ty), Self::Restricted(options)) => {
                if !options.contains(ty) {
                    return Err(todo!());
                }
                Self::Resolved(ty.clone())
            }
            (Self::Resolved(_), Self::Resolved(_)) => unreachable!(),
        };
        Ok(unified)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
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
    // EnumeratedType(Moo<EnumeratedType>),
    // UnnamedType(Moo<UnnamedType>),
    Permutation(Box<Type>),
}

impl std::fmt::Display for Type {
    fn fmt(&self, _f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        todo!()
    }
}

impl Type {
    pub(crate) fn contains_variable(&self, v: TypeVariable) -> bool {
        match self {
            Type::Variable(_) | Type::Bool | Type::Int => false,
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
        }
    }
}
