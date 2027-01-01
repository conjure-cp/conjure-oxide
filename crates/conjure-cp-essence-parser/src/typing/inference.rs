use std::collections::VecDeque;

use conjure_cp_core::ast::{
    AbstractLiteral, Atom, Domain, Expression, Field, GroundDomain, Literal, Moo, Name,
    UnresolvedDomain, literals::AbstractLiteralValue,
};
// use ena::unify::InPlaceUnificationTable;
use im::hashmap;

use crate::typing::{
    constraint::TypeConstraint,
    table::{TypeVariable, UnificationTable},
    types::{TyVarValue, Type},
};

#[derive(Debug, Clone, thiserror::Error)]
pub enum TypeError {
    #[error("Wrong arity {0} -> {1}")]
    WrongArity(u32, u32),
    #[error("Mismatched keys")]
    MismatchedKeys,
    #[error("type {1} is recursive, which is not permitted")]
    InfiniteType(TypeVariable, Type),
    #[error("constraint {1} defines a recursive type, which is not permitted")]
    InfiniteTypeConstraint(TypeVariable, TypeConstraint),
    #[error("type {0} is not the same as type {1}")]
    TypeNotEqual(Type, Type),
    #[error("type {1} is not satisfied by constraint {0:?}")]
    ConstraintNotSatisfied(TypeConstraint, Type),
    #[error("constraint {0:?} and {1:?} cannot be unified")]
    ConstraintsNotUnifiable(TypeConstraint, TypeConstraint),
    #[error("field {0:?} missing from type {1:?}")]
    MissingField(Name, Type),
    #[error("invalid reference")]
    InvalidReference(Name),
}

// #[derive(Debug, Clone)]
// pub enum Constraint {
//     TypeEqual(Type, Type),
//     Iterable {
//         ty: Type,
//         inner_ty: Type,
//     },
//     Ordered {
//         ty: Type,
//         inner_ty: Type,
//     },
//     OneOf {
//         ty: Type,
//         allowed_tys: Vec<Type>,
//     },
//     HasField {
//         ty: Type,
//         field: Name,
//         field_ty: Option<Type>,
//     },
// }

pub trait Infer<T> {
    fn infer(&mut self, env: im::HashMap<Name, Type>, value: &mut T) -> Result<Type, TypeError>;
}

#[derive(Debug, Clone)]
pub struct TypeInference {
    unification_table: UnificationTable,
    pub errors: Vec<TypeError>,
    pub pending: VecDeque<(Type, Type)>,
}

impl<T> Infer<Moo<T>> for TypeInference
where
    T: Clone,
    TypeInference: Infer<T>,
{
    fn infer(
        &mut self,
        env: im::HashMap<Name, Type>,
        expr: &mut Moo<T>,
    ) -> Result<Type, TypeError> {
        self.infer(env, &mut **expr)
    }
}

impl Infer<Expression> for TypeInference {
    fn infer(
        &mut self,
        mut env: im::HashMap<Name, Type>,
        expr: &mut Expression,
    ) -> Result<Type, TypeError> {
        let ty = match expr {
            Expression::AbstractLiteral(_, ablit) => self.infer(env, ablit)?,
            Expression::Root(_, _expressions) => todo!(),
            Expression::Bubble(_, _moo, _moo1) => todo!(),
            Expression::Comprehension(_, _moo) => todo!(),
            Expression::DominanceRelation(_, _moo) => todo!(),
            Expression::FromSolution(_, _moo) => todo!(),
            Expression::Metavar(_, _ustr) => todo!(),
            Expression::Atomic(_, atom) => match atom {
                Atom::Literal(literal) => self.infer(env, literal)?,
                Atom::Reference(reference) => {
                    let Some(mut domain) =
                        reference.with_resolved_expression(|e| e.meta_ref().etype.unwrap())
                    else {
                        return Err(TypeError::InvalidReference(reference.name().clone()));
                    };
                    self.infer(env, &mut domain)?
                }
            },
            Expression::TypeAnnotation(_, expr, domain)
            | Expression::DomainAnnotation(_, expr, domain) => {
                let ty = self.infer(env.clone(), domain)?;
                self.check(env, expr, ty.clone())?;
                ty
            }
            Expression::Active(_, expr, name) => {
                let field_ty = self.fresh_ty_var();
                let ty = self.fresh_constraint(TypeConstraint::HasFields(
                    hashmap! {name.clone() => field_ty},
                ));
                self.check(env, expr, ty)?;
                Type::Bool
            }
            Expression::RecordField(_, expr, name) => {
                let field_ty = self.fresh_ty_var();
                let ty = self.fresh_constraint(TypeConstraint::HasFields(
                    hashmap! {name.clone() => field_ty.clone()},
                ));
                self.check(env, expr, ty)?;
                field_ty
            }
            Expression::UnsafeIndex(_, expr, indices) | Expression::SafeIndex(_, expr, indices) => {
                todo!()
            }
            Expression::UnsafeSlice(_, expr, indices) | Expression::SafeSlice(_, expr, indices) => {
                todo!()
            }
            Expression::InDomain(_, expr, domain) => {
                let ty = self.infer(env.clone(), domain)?;
                self.check(env, expr, ty)?;
                Type::Bool
            }

            Expression::Not(_, expr) | Expression::Abs(_, expr) => {
                self.check(env, expr, Type::Int)?;
                Type::Int
            }

            Expression::Sum(_, collection)
            | Expression::Product(_, collection)
            | Expression::Min(_, collection)
            | Expression::Max(_, collection) => {
                let collection_ty = self.fresh_constraint(TypeConstraint::CollectionOf(Type::Int));
                self.check(env, collection, collection_ty)?;
                Type::Int
            }

            Expression::Or(_, collection) | Expression::And(_, collection) => {
                let collection_ty = self.fresh_constraint(TypeConstraint::CollectionOf(Type::Bool));
                self.check(env, collection, collection_ty)?;
                Type::Bool
            }

            Expression::Imply(_, a, b) | Expression::Iff(_, a, b) => {
                self.check(env.clone(), a, Type::Bool)?;
                self.check(env, b, Type::Bool)?;
                Type::Bool
            }

            Expression::In(_, a, b) => {
                let inner_ty = self.fresh_ty_var();
                let set_ty = Type::Set(Box::new(inner_ty.clone()));
                self.check(env.clone(), a, inner_ty)?;
                self.check(env, b, set_ty)?;
                Type::Bool
            }

            Expression::Union(_, a, b)
            | Expression::Intersect(_, a, b)
            | Expression::Difference(_, a, b) => {
                let inner_ty = self.fresh_ty_var();
                let set_ty = Type::Set(Box::new(inner_ty));
                self.check(env.clone(), a, set_ty.clone())?;
                self.check(env, b, set_ty.clone())?;
                set_ty
            }

            Expression::Supset(_, a, b)
            | Expression::SupsetEq(_, a, b)
            | Expression::Subset(_, a, b)
            | Expression::SubsetEq(_, a, b) => {
                let inner_ty = self.fresh_ty_var();
                let set_ty = Type::Set(Box::new(inner_ty));
                self.check(env.clone(), a, set_ty.clone())?;
                self.check(env, b, set_ty)?;
                Type::Bool
            }
            Expression::Eq(_, a, b) | Expression::Neq(_, a, b) => {
                let ty = self.infer(env.clone(), a)?;
                self.check(env, b, ty)?;
                Type::Bool
            }

            Expression::Geq(_, a, b)
            | Expression::Leq(_, a, b)
            | Expression::Gt(_, a, b)
            | Expression::Lt(_, a, b) => {
                let ty = self.fresh_constraint(TypeConstraint::Primitive);
                self.check(env.clone(), a, ty.clone())?;
                self.check(env, b, ty)?;
                Type::Bool
            }
            Expression::LexLt(_, a, b)
            | Expression::LexLeq(_, a, b)
            | Expression::LexGt(_, a, b)
            | Expression::LexGeq(_, a, b) => {
                let inner_ty = self.fresh_constraint(TypeConstraint::Primitive);
                let ty = self.fresh_constraint(TypeConstraint::CollectionOf(inner_ty));
                self.check(env.clone(), a, ty.clone())?;
                self.check(env, b, ty)?;
                Type::Bool
            }

            Expression::Pred(_, expr) | Expression::Succ(_, expr) => {
                self.check(env, expr, Type::EnumeratedType)?;
                Type::EnumeratedType
            }

            Expression::Subsequence(_, _, _) => todo!(),
            Expression::Substring(_, _, _) => todo!(),
            Expression::CatchUndef(_, expr, default) => {
                let ty = self.infer(env.clone(), expr)?;
                self.check(env, default, ty.clone())?;
                ty
            }
            // Expression::SafeMod(m, moo, moo1) => todo!(),
            Expression::Neg(_, expr) | Expression::Factorial(_, expr) => {
                self.check(env, expr, Type::Int)?;
                Type::Int
            }
            Expression::Minus(_, a, b)
            | Expression::UnsafeDiv(_, a, b)
            | Expression::UnsafePow(_, a, b)
            | Expression::UnsafeMod(_, a, b) => {
                self.check(env.clone(), a, Type::Int)?;
                self.check(env, b, Type::Int)?;
                Type::Int
            }
            Expression::Defined(_, fun) => {
                let in_ty = self.fresh_ty_var();
                let out_ty = self.fresh_ty_var();
                let fun_ty = Type::Function(Box::new(in_ty.clone()), Box::new(out_ty));
                self.check(env, fun, fun_ty)?;
                Type::Set(Box::new(in_ty))
            }
            Expression::Range(_, fun) => {
                let in_ty = self.fresh_ty_var();
                let out_ty = self.fresh_ty_var();
                let fun_ty = Type::Function(Box::new(in_ty), Box::new(out_ty.clone()));
                self.check(env, fun, fun_ty)?;
                Type::Set(Box::new(out_ty))
            }

            Expression::Together(_, elems, partition) => {
                let ty = self.fresh_ty_var();
                let partition_ty = Type::Partition(Box::new(ty.clone()));
                let set_ty = Type::Set(Box::new(ty));
                self.check(env.clone(), partition, partition_ty)?;
                self.check(env, elems, set_ty)?;
                Type::Bool
            }
            Expression::Apart(_, elems, partition) => {
                let ty = self.fresh_ty_var();
                let partition_ty = Type::Partition(Box::new(ty.clone()));
                let set_ty = Type::Set(Box::new(ty));
                self.check(env.clone(), partition, partition_ty)?;
                self.check(env, elems, set_ty)?;
                Type::Bool
            }
            Expression::Participants(_, partition) => {
                let ty = self.fresh_ty_var();
                let partition_ty = Type::Partition(Box::new(ty.clone()));
                let set_ty = Type::Set(Box::new(ty));
                self.check(env, partition, partition_ty)?;
                set_ty
            }
            Expression::Party(_, elem, partition) => {
                let ty = self.infer(env.clone(), elem)?;
                let partition_ty = Type::Partition(Box::new(ty.clone()));
                let set_ty = Type::Set(Box::new(ty));
                self.check(env, partition, partition_ty)?;
                set_ty
            }
            Expression::Parts(_, partition) => {
                let ty = self.fresh_ty_var();
                let partition_ty = Type::Partition(Box::new(ty.clone()));
                let set_of_sets_ty = Type::Set(Box::new(Type::Set(Box::new(ty))));
                self.check(env, partition, partition_ty)?;
                set_of_sets_ty
            }

            Expression::ToSet(_, expr) => {
                let inner_ty = self.fresh_ty_var();
                let ty = self.fresh_constraint(TypeConstraint::CollectionOf(inner_ty.clone()));
                self.check(env, expr, ty)?;
                Type::Set(Box::new(inner_ty))
            }
            Expression::ToMSet(_, expr) => {
                let inner_ty = self.fresh_ty_var();
                let ty = self.fresh_constraint(TypeConstraint::CollectionOf(inner_ty.clone()));
                self.check(env, expr, ty)?;
                Type::MSet(Box::new(inner_ty))
            }
            Expression::ToRelation(_, _expr) => {
                todo!("Variadic types");
                Type::Relation(todo!())
            }
            Expression::ToInt(_, expr) => {
                let ty = self.fresh_constraint(TypeConstraint::Primitive);
                self.check(env, expr, ty)?;
                Type::Int
            }

            Expression::Flatten(_, depth, expr) => {
                let inner_ty = self.fresh_ty_var();
                let ty = self.fresh_constraint(TypeConstraint::CollectionOf(inner_ty));
                self.check(env.clone(), expr, ty)?;

                if let Some(depth) = depth {
                    self.check(env, depth, Type::Int)?;
                }

                todo!("Variadic types");
                Type::Matrix {
                    index_tys: todo!(),
                    inner_ty: Box::new(inner_ty),
                }
            }
            Expression::AllDiff(_, collection) => {
                let inner_ty = self.fresh_ty_var();
                let ty = self.fresh_constraint(TypeConstraint::CollectionOf(inner_ty));
                self.check(env, collection, ty)?;
                Type::Bool
            }
            Expression::AllDifferentExcept(_, collection, except) => {
                let inner_ty = self.infer(env.clone(), except)?;
                let ty = self.fresh_constraint(TypeConstraint::CollectionOf(inner_ty));
                self.check(env, collection, ty)?;
                Type::Bool
            }
            Expression::ElementId(_, _, _) => todo!(),
            Expression::IndexOf(_, _, _) => todo!(),
            Expression::AtLeast(_, _, _, _) => todo!(),
            Expression::AtMost(_, _, _, _) => todo!(),
            Expression::Gcc(_, _, _, _) => todo!(),
            Expression::GccWeak(_, _, _, _) => todo!(),

            Expression::Image(_, fun, arg) => {
                let in_ty = self.fresh_ty_var();
                let out_ty = self.fresh_ty_var();
                let fun_ty = Type::Function(Box::new(in_ty.clone()), Box::new(out_ty.clone()));
                self.check(env.clone(), fun, fun_ty)?;
                self.check(env, arg, in_ty)?;
                out_ty
            }
            Expression::PreImage(_, fun, arg) => {
                let arg_ty = self.infer(env.clone(), arg)?;
                let return_ty = self.fresh_ty_var();
                let fn_ty = Type::Function(Box::new(return_ty.clone()), Box::new(arg_ty));
                self.check(env, fun, fn_ty)?;
                return_ty
            }
            Expression::ImageSet(_, _fun, _moo1) => todo!(),

            Expression::Inverse(_, fun1, fun2) => {
                let in_ty = self.fresh_ty_var();
                let out_ty = self.fresh_ty_var();
                let fun1_ty = Type::Function(Box::new(in_ty.clone()), Box::new(out_ty.clone()));
                let fun2_ty = Type::Function(Box::new(out_ty), Box::new(in_ty));
                self.check(env.clone(), fun1, fun1_ty)?;
                self.check(env, fun2, fun2_ty)?;
                Type::Bool
            }
            Expression::PermInverse(_, _moo) => todo!(),
            Expression::Compose(_m, _moo, _moo1) => todo!(),
            Expression::Restrict(_m, _moo, _moo1) => todo!(),
            Expression::RelationProj(_m, _moo, _expressions) => todo!(),
            Expression::Card(_m, _moo) => todo!(),
            _ => unreachable!(),
        };
        Ok(ty)
    }
}

impl Infer<Literal> for TypeInference {
    fn infer(
        &mut self,
        env: im::HashMap<Name, Type>,
        lit: &mut Literal,
    ) -> Result<Type, TypeError> {
        let ty = match lit {
            Literal::Int(_) => Type::Int,
            Literal::Bool(_) => Type::Bool,
            Literal::EnumVariant(_enum_variant) => todo!(),
            Literal::Unnamed(_unnamed_value) => todo!(),
            Literal::AbstractLiteral(ablit) => self.infer(env, ablit)?,
        };
        Ok(ty)
    }
}

impl<T> Infer<AbstractLiteral<T>> for TypeInference
where
    TypeInference: Infer<T>,
    TypeInference: Infer<T::Dom>,
    T: AbstractLiteralValue,
{
    fn infer(
        &mut self,
        env: im::HashMap<Name, Type>,
        lit: &mut AbstractLiteral<T>,
    ) -> Result<Type, TypeError> {
        let ty = match lit {
            AbstractLiteral::Set(members) => {
                let ty = self.infer_several(env, members)?;
                Type::Set(Box::new(ty))
            }
            AbstractLiteral::MSet(members) => {
                let ty = self.infer_several(env, members)?;
                Type::MSet(Box::new(ty))
            }
            AbstractLiteral::Matrix(members, domain) => {
                let index_ty = self.infer(env.clone(), domain)?;

                let ty = self.infer_several(env, members)?;
                Type::Matrix {
                    inner_ty: Box::new(ty),
                    index_tys: vec![index_ty],
                }
            }
            AbstractLiteral::Tuple(members) => {
                let tys = members
                    .iter_mut()
                    .map(|m| self.infer(env.clone(), m))
                    .collect::<Result<_, TypeError>>()?;
                Type::Tuple(tys)
            }
            AbstractLiteral::Record(fields) => {
                let tys = fields
                    .iter_mut()
                    .map(|f| {
                        Ok(Field {
                            name: f.name.clone(),
                            value: self.infer(env.clone(), &mut f.value)?,
                        })
                    })
                    .collect::<Result<_, TypeError>>()?;
                Type::Record(tys)
            }
            AbstractLiteral::Sequence(members) => {
                let ty = self.infer_several(env, members)?;
                Type::Sequence(Box::new(ty))
            }
            AbstractLiteral::Function(mapping) => {
                let (mut inputs, mut outputs): (Vec<T>, Vec<T>) = mapping.iter().cloned().unzip();
                let domain = self.infer_several(env.clone(), &mut inputs)?;
                let codomain = self.infer_several(env, &mut outputs)?;
                Type::Function(Box::new(domain), Box::new(codomain))
            }
            AbstractLiteral::Variant(_fields) => {
                todo!("Waiting for more constraints");
                // let tys = fields
                //     .into_iter()
                //     .map(|f| Field {
                //         name: f.name,
                //         value: self.infer_literal(env, &mut f.value),
                //     })
                //     .collect();
                // Type::Variant(tys)
            }
            AbstractLiteral::Partition(parts) => {
                let ty = self.infer_several(env, parts.iter_mut().flatten())?;
                Type::Partition(Box::new(ty))
            }
            AbstractLiteral::Relation(relations) => {
                let Some(len) = relations.first().map(|r| r.len()) else {
                    return Ok(Type::Relation(vec![]));
                };

                for relation in &mut *relations {
                    if !relation.len() == len {
                        self.errors
                            .push(TypeError::WrongArity(relation.len() as u32, len as u32));
                    }
                }

                let tys = (0..len)
                    .into_iter()
                    .map(|i| {
                        let elems = relations.iter_mut().map(|r| &mut r[i]);
                        self.infer_several(env.clone(), elems)
                    })
                    .collect::<Result<_, TypeError>>()?;

                Type::Relation(tys)
            }
            AbstractLiteral::Permutation(cycles) => {
                let ty = self.infer_several(env, cycles.iter_mut().flatten())?;
                Type::Permutation(Box::new(ty))
            }
        };
        Ok(ty)
    }
}

impl Infer<GroundDomain> for TypeInference {
    fn infer(
        &mut self,
        env: im::HashMap<Name, Type>,
        domain: &mut GroundDomain,
    ) -> Result<Type, TypeError> {
        let ty = match domain {
            GroundDomain::Empty(_) => self.fresh_ty_var(),
            GroundDomain::Bool => Type::Bool,
            GroundDomain::Int(_, _) => Type::Int,
            GroundDomain::Tuple(domains, _) => {
                let tys = self.infer_map(env, domains)?;
                Type::Tuple(tys)
            }
            GroundDomain::Record(fields, _) => {
                let field_tys = self.infer_map_field(env, fields)?;
                Type::Record(field_tys)
            }
            GroundDomain::Variant(fields, _) => {
                let field_tys = self.infer_map_field(env, fields)?;
                Type::Variant(field_tys)
            }
            GroundDomain::Matrix(inner, index_domains, _) => {
                let index_tys = self.infer_map(env.clone(), index_domains)?;
                let inner_ty = self.infer(env, inner)?;
                Type::Matrix {
                    index_tys,
                    inner_ty: Box::new(inner_ty),
                }
            }
            GroundDomain::Sequence(_, domain) => {
                let inner_ty = self.infer(env, domain)?;
                Type::Sequence(Box::new(inner_ty))
            }
            GroundDomain::Set(_, domain) => {
                let inner_ty = self.infer(env, domain)?;
                Type::Set(Box::new(inner_ty))
            }
            GroundDomain::MSet(_, domain) => {
                let inner_ty = self.infer(env, domain)?;
                Type::MSet(Box::new(inner_ty))
            }
            GroundDomain::Function(_, domain, codomain) => {
                let domain_ty = self.infer(env.clone(), domain)?;
                let codomain_ty = self.infer(env, codomain)?;
                Type::Function(Box::new(domain_ty), Box::new(codomain_ty))
            }
            GroundDomain::Relation(_, domains) => {
                let tys = self.infer_map(env, domains)?;
                Type::Relation(tys)
            }
            GroundDomain::EnumeratedType(_, _) => Type::EnumeratedType,
            GroundDomain::UnnamedType(_) => Type::UnnamedType,
            GroundDomain::Partition(_, domain) => {
                let inner_ty = self.infer(env, domain)?;
                Type::Partition(Box::new(inner_ty))
            }
            GroundDomain::Permutation(_, domain) => {
                let inner_ty = self.infer(env, domain)?;
                Type::Permutation(Box::new(inner_ty))
            }
            _ => todo!(),
        };
        Ok(ty)
    }
}

impl Infer<UnresolvedDomain> for TypeInference {
    fn infer(
        &mut self,
        env: im::HashMap<Name, Type>,
        domain: &mut UnresolvedDomain,
    ) -> Result<Type, TypeError> {
        let ty = match domain {
            UnresolvedDomain::Int(_, _) | UnresolvedDomain::IntFromValues(_) => Type::Int,
            UnresolvedDomain::Tuple(domains, _) => {
                let tys = self.infer_map(env, domains)?;
                Type::Tuple(tys)
            }
            UnresolvedDomain::Record(fields, _) => {
                let field_tys = self.infer_map_field(env, fields)?;
                Type::Record(field_tys)
            }
            UnresolvedDomain::Variant(fields, _) => {
                let field_tys = self.infer_map_field(env, fields)?;
                Type::Variant(field_tys)
            }
            UnresolvedDomain::Matrix(inner, index_domains, _) => {
                let index_tys = self.infer_map(env.clone(), index_domains)?;
                let inner_ty = self.infer(env, inner)?;
                Type::Matrix {
                    index_tys,
                    inner_ty: Box::new(inner_ty),
                }
            }
            UnresolvedDomain::Sequence(_, domain) => {
                let inner_ty = self.infer(env, domain)?;
                Type::Sequence(Box::new(inner_ty))
            }
            UnresolvedDomain::Set(_, domain) => {
                let inner_ty = self.infer(env, domain)?;
                Type::Set(Box::new(inner_ty))
            }
            UnresolvedDomain::MSet(_, domain) => {
                let inner_ty = self.infer(env, domain)?;
                Type::MSet(Box::new(inner_ty))
            }
            UnresolvedDomain::Function(_, domain, codomain) => {
                let domain_ty = self.infer(env.clone(), domain)?;
                let codomain_ty = self.infer(env, codomain)?;
                Type::Function(Box::new(domain_ty), Box::new(codomain_ty))
            }
            UnresolvedDomain::Relation(_, domains) => {
                let tys = self.infer_map(env, domains)?;
                Type::Relation(tys)
            }
            UnresolvedDomain::EnumeratedType(_, _) => Type::EnumeratedType,
            UnresolvedDomain::UnnamedType(_) => Type::UnnamedType,
            UnresolvedDomain::Partition(_, domain) => {
                let inner_ty = self.infer(env, domain)?;
                Type::Partition(Box::new(inner_ty))
            }
            UnresolvedDomain::Permutation(_, domain) => {
                let inner_ty = self.infer(env, domain)?;
                Type::Permutation(Box::new(inner_ty))
            }
            UnresolvedDomain::Reference(reference) => {
                let Some(mut domain) = reference.domain() else {
                    return Err(TypeError::InvalidReference(reference.name().clone()));
                };
                self.infer(env, &mut domain)?
            }
        };
        Ok(ty)
    }
}

impl Infer<Domain> for TypeInference {
    fn infer(
        &mut self,
        env: im::HashMap<Name, Type>,
        domain: &mut Domain,
    ) -> Result<Type, TypeError> {
        match domain {
            Domain::Ground(domain) => self.infer(env, &mut **domain),
            Domain::Unresolved(domain) => self.infer(env, &mut **domain),
        }
    }
}

impl TypeInference {
    pub fn new() -> Self {
        Self {
            unification_table: UnificationTable::new(),
            errors: Vec::new(),
            pending: VecDeque::new(),
        }
    }

    fn fresh_ty_var(&mut self) -> Type {
        self.fresh_constraint(TypeConstraint::None)
    }

    fn fresh_constraint(&mut self, constraint: TypeConstraint) -> Type {
        Type::Variable(
            self.unification_table
                .new_key(TyVarValue::Unresolved(constraint)),
        )
    }

    fn infer_map<'a, T: 'a>(
        &mut self,
        env: im::HashMap<Name, Type>,
        members: impl IntoIterator<Item = &'a mut T>,
    ) -> Result<Vec<Type>, TypeError>
    where
        TypeInference: Infer<T>,
    {
        members
            .into_iter()
            .map(|m| self.infer(env.clone(), m))
            .collect::<Result<_, TypeError>>()
    }

    fn infer_map_field<'a, T: 'a>(
        &mut self,
        env: im::HashMap<Name, Type>,
        fields: impl IntoIterator<Item = &'a mut Field<T>>,
    ) -> Result<Vec<Field<Type>>, TypeError>
    where
        TypeInference: Infer<T>,
    {
        fields
            .into_iter()
            .map(|f| {
                Ok(Field {
                    name: f.name.clone(),
                    value: self.infer(env.clone(), &mut f.value)?,
                })
            })
            .collect::<Result<_, TypeError>>()
    }

    fn infer_several<'a, T: 'a>(
        &mut self,
        env: im::HashMap<Name, Type>,
        members: impl IntoIterator<Item = &'a mut T>,
    ) -> Result<Type, TypeError>
    where
        TypeInference: Infer<T>,
    {
        let mut members = members.into_iter();
        // Get the type of the first member, or a type variable if the collection is empty
        let ty = members
            .next()
            .map(|m| self.infer(env.clone(), m))
            .unwrap_or_else(|| Ok(self.fresh_ty_var()))?;

        for member in members {
            self.check(env.clone(), member, ty.clone())?;
        }

        Ok(ty)
    }

    fn check<T>(
        &mut self,
        env: im::HashMap<Name, Type>,
        value: &mut T,
        ty: Type,
    ) -> Result<(), TypeError>
    where
        Self: Infer<T>,
    {
        let actual_ty = self.infer(env, value)?;
        self.unify_ty_ty(&ty, &actual_ty)?;
        Ok(())
    }

    fn unify_ty_ty(&mut self, unnorm_left: &Type, unnorm_right: &Type) -> Result<(), TypeError> {
        println!("unifying {} and {}", unnorm_left, unnorm_right);
        let left = self.normalize_ty(unnorm_left);
        let right = self.normalize_ty(unnorm_right);
        match (left, right) {
            (Type::Variable(v), ty) | (ty, Type::Variable(v)) => {
                match ty {
                    // unify 2 constraints
                    Type::Variable(v2) => {
                        self.unification_table
                            .unify_var_var(v, v2, &mut self.pending)?
                    }
                    // unify constraint and type
                    _ => self
                        .unification_table
                        .unify_var_ty(v, ty, &mut self.pending)?,
                }
            }

            (Type::Int, Type::Int) => {}
            (Type::Bool, Type::Bool) => {}
            (Type::Tuple(left), Type::Tuple(right))
            | (Type::Relation(left), Type::Relation(right)) => {
                if left.len() != right.len() {
                    return Err(TypeError::WrongArity(left.len() as u32, right.len() as u32));
                }
                for (l, r) in left.iter().zip(&right) {
                    self.unify_ty_ty(l, r)?;
                }
            }
            (Type::Record(left), Type::Record(right))
            | (Type::Variant(left), Type::Variant(right)) => {
                if left.len() != right.len() {
                    return Err(TypeError::WrongArity(left.len() as u32, right.len() as u32));
                }
                'outer: for l in &left {
                    for r in &right {
                        if l.name == r.name {
                            self.pending.push_back((l.value.clone(), r.value.clone()));
                            continue 'outer;
                        }
                    }
                    return Err(TypeError::MismatchedKeys);
                }
            }
            (
                Type::Matrix {
                    index_tys: left_index,
                    inner_ty: left_inner,
                },
                Type::Matrix {
                    index_tys: right_index,
                    inner_ty: right_inner,
                },
            ) => {
                if left_index.len() != right_index.len() {
                    return Err(TypeError::WrongArity(
                        left_index.len() as u32,
                        right_index.len() as u32,
                    ));
                }
                for (l, r) in left_index.into_iter().zip(right_index) {
                    self.pending.push_back((l, r));
                }

                self.pending.push_back((*left_inner, *right_inner));
            }
            (Type::Sequence(left), Type::Sequence(right))
            | (Type::Set(left), Type::Set(right))
            | (Type::MSet(left), Type::MSet(right))
            | (Type::Partition(left), Type::Partition(right))
            | (Type::Permutation(left), Type::Permutation(right)) => {
                self.pending.push_back((*left, *right));
            }
            (
                Type::Function(left_domain, left_codomain),
                Type::Function(right_domain, right_codomain),
            ) => {
                self.pending.push_back((*left_domain, *right_domain));
                self.pending.push_back((*left_codomain, *right_codomain));
            }
            (left, right) => {
                return Err(TypeError::TypeNotEqual(left, right));
            }
        };

        while let Some((l, r)) = self.pending.pop_front() {
            self.unify_ty_ty(&l, &r)?;
        }

        Ok(())
    }

    fn normalize_ty(&mut self, ty: &Type) -> Type {
        match ty {
            Type::Variable(v) => match self.unification_table.probe_value(*v) {
                TyVarValue::Resolved(ty) => self.normalize_ty(&ty),
                TyVarValue::Unresolved(_) => Type::Variable(self.unification_table.find(*v)),
            },
            Type::Bool => Type::Bool,
            Type::Int => Type::Int,
            Type::Tuple(tys) => Type::Tuple(self.normalize_tys(tys)),
            Type::Record(fields) => Type::Record(self.normalize_fields(fields)),
            Type::Variant(fields) => Type::Variant(self.normalize_fields(fields)),
            Type::Matrix {
                index_tys,
                inner_ty,
            } => Type::Matrix {
                index_tys: self.normalize_tys(index_tys),
                inner_ty: Box::new(self.normalize_ty(inner_ty)),
            },
            Type::Sequence(ty) => Type::Sequence(Box::new(self.normalize_ty(ty))),
            Type::Set(ty) => Type::Set(Box::new(self.normalize_ty(ty))),
            Type::MSet(ty) => Type::MSet(Box::new(self.normalize_ty(ty))),
            Type::Function(domain, codomain) => Type::Function(
                Box::new(self.normalize_ty(domain)),
                Box::new(self.normalize_ty(codomain)),
            ),
            Type::Relation(tys) => Type::Relation(self.normalize_tys(tys)),
            Type::Partition(ty) => Type::Partition(Box::new(self.normalize_ty(ty))),
            Type::EnumeratedType => Type::EnumeratedType,
            Type::UnnamedType => Type::UnnamedType,
            Type::Permutation(ty) => Type::Permutation(Box::new(self.normalize_ty(ty))),
        }
    }

    fn normalize_tys(&mut self, tys: &[Type]) -> Vec<Type> {
        tys.iter().map(|ty| self.normalize_ty(ty)).collect()
    }

    fn normalize_fields(&mut self, fields: &[Field<Type>]) -> Vec<Field<Type>> {
        fields
            .iter()
            .map(|f| Field {
                name: f.name.clone(),
                value: self.normalize_ty(&f.value),
            })
            .collect()
    }
}

impl Default for TypeInference {
    fn default() -> Self {
        Self::new()
    }
}
