use std::collections::VecDeque;

use conjure_cp_core::ast::Name;
use im::HashMap;

use crate::typing::{TypeError, table::TypeVariable, types::Type};

#[derive(Debug, Clone)]
pub enum TypeConstraint {
    None,
    Primitive,
    CollectionOf(Type),
    HasFields(HashMap<Name, Type>),
}

impl std::fmt::Display for TypeConstraint {
    fn fmt(&self, _f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        todo!()
    }
}

impl TypeConstraint {
    pub fn contains_variable(&self, v: TypeVariable) -> bool {
        match self {
            TypeConstraint::None => false,
            TypeConstraint::Primitive => false,
            TypeConstraint::CollectionOf(inner_ty) => inner_ty.contains_variable(v),
            TypeConstraint::HasFields(fields) => fields.iter().any(|f| f.1.contains_variable(v)),
        }
    }

    pub fn unify_ty(
        &self,
        ty: &Type,
        pending: &mut VecDeque<(Type, Type)>,
    ) -> Result<(), TypeError> {
        match (self, ty) {
            (TypeConstraint::None, _) => Ok(()),
            (
                TypeConstraint::Primitive,
                Type::Bool | Type::Int | Type::EnumeratedType | Type::UnnamedType,
            ) => Ok(()),
            (
                TypeConstraint::CollectionOf(expt_ty),
                Type::Matrix { inner_ty, .. }
                | Type::Sequence(inner_ty)
                | Type::Set(inner_ty)
                | Type::MSet(inner_ty),
            ) => {
                pending.push_back((*inner_ty.clone(), expt_ty.clone()));
                Ok(())
            }
            (
                TypeConstraint::HasFields(expt_fields),
                Type::Record(fields) | Type::Variant(fields),
            ) => {
                let fields: HashMap<_, _> = fields.iter().map(|f| (&f.name, &f.value)).collect();
                expt_fields
                    .into_iter()
                    .filter_map(|(name, expt_ty)| {
                        let Some(field_ty) = fields.get(&name) else {
                            return Some(TypeError::MissingField(name.clone(), ty.clone()));
                        };
                        pending.push_back(((*field_ty).clone(), expt_ty.clone()));
                        None
                    })
                    .for_each(drop);
                // TODO: error here.
                Ok(())
            }
            _ => Err(TypeError::ConstraintNotSatisfied(self.clone(), ty.clone())),
        }
    }

    pub fn unify_constraint(
        self,
        other: TypeConstraint,
        pending: &mut VecDeque<(Type, Type)>,
    ) -> Result<TypeConstraint, TypeError> {
        match (self, other) {
            (TypeConstraint::CollectionOf(lhs), TypeConstraint::CollectionOf(rhs)) => {
                pending.push_back((lhs.clone(), rhs));
                Ok(TypeConstraint::CollectionOf(lhs))
            }
            (TypeConstraint::HasFields(lhs), TypeConstraint::HasFields(rhs)) => {
                let unifications = lhs
                    .clone()
                    .intersection_with(rhs.clone(), |l, r| (l, r))
                    .into_iter()
                    .map(|(_, v)| v);
                pending.extend(unifications);
                Ok(TypeConstraint::HasFields(lhs.union(rhs)))
            }
            (TypeConstraint::None, other) | (other, TypeConstraint::None) => Ok(other),
            (TypeConstraint::Primitive, TypeConstraint::Primitive) => Ok(TypeConstraint::Primitive),
            (l, r) => Err(TypeError::ConstraintsNotUnifiable(l, r)),
        }
    }
}
