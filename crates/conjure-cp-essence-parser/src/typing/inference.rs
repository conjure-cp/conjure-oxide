use std::ops::Deref;

use conjure_cp_core::ast::{
    AbstractLiteral, Atom, Domain, Expression, Field, GroundDomain, Literal, Moo, Name,
    UnresolvedDomain, literals::AbstractLiteralValue,
};
use ena::unify::InPlaceUnificationTable;

use crate::typing::types::{TyVarValue, Type, TypeVariable};

#[derive(Debug, Clone, thiserror::Error)]
pub enum TypeError {
    #[error("Wrong arity {0} -> {1}")]
    WrongArity(u32, u32),
    #[error("Mismatched keys")]
    MismatchedKeys,
    #[error("type {1} contains is recursive, which is not permitted")]
    InfiniteType(TypeVariable, Type),
    #[error("type {0} is not the same as type {1}")]
    TypeNotEqual(Type, Type),
    #[error("invalid reference")]
    InvalidReference(!),
}

#[derive(Debug, Clone)]
pub enum Constraint {
    TypeEqual(Type, Type),
    Iterable { ty: Type, inner_ty: Type },
    Ordered { ty: Type, inner_ty: Type },
    OneOf { ty: Type, allowed_tys: Vec<Type> },
}

pub trait Infer<T> {
    fn infer(&mut self, env: im::HashMap<Name, Type>, value: &mut T) -> Result<Type, TypeError>;
    fn check(
        &mut self,
        env: im::HashMap<Name, Type>,
        value: &mut T,
        ty: Type,
    ) -> Result<(), TypeError>;
}

pub struct TypeInference {
    unification_table: InPlaceUnificationTable<TypeVariable>,
    pub constraints: Vec<Constraint>,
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
    fn check(
        &mut self,
        env: im::HashMap<Name, Type>,
        expr: &mut Moo<T>,
        ty: Type,
    ) -> Result<(), TypeError> {
        self.check(env, &mut **expr, ty)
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
                    let Some(mut domain) = reference.domain() else {
                        return Err(todo!());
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
            Expression::Active(_, _moo, _name) => todo!(),
            Expression::RecordField(_, _moo, _name) => todo!(),
            Expression::UnsafeIndex(_, _moo, _expressions) => todo!(),
            Expression::SafeIndex(_, _moo, _expressions) => todo!(),
            Expression::SatAllDifferentComparisons(_, _moo) => todo!(),
            Expression::UnsafeSlice(_, _moo, _expressions) => todo!(),
            Expression::SafeSlice(_, _moo, _expressions) => todo!(),
            Expression::InDomain(_, _moo, _moo1) => todo!(),

            Expression::Not(_, expr) | Expression::Abs(_, expr) => {
                self.check(env, expr, Type::Int)?;
                Type::Int
            }

            Expression::Sum(_, collection)
            | Expression::Product(_, collection)
            | Expression::Min(_, collection)
            | Expression::Max(_, collection) => {
                let collection_ty = self.infer(env, collection)?;
                // let collection_var = self.restricted_ty_var(vec![Type::Set()])
                self.constraints.push(Constraint::Iterable {
                    ty: collection_ty,
                    inner_ty: Type::Int,
                });
                Type::Int
            }

            Expression::Or(_, collection) | Expression::And(_, collection) => {
                let ty = self.infer(env, collection)?;
                self.constraints.push(Constraint::Iterable {
                    ty,
                    inner_ty: Type::Bool,
                });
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
                let ty = self.infer(env.clone(), a)?;
                self.constraints.push(Constraint::OneOf {
                    ty: ty.clone(),
                    allowed_tys: vec![Type::Int, Type::Bool],
                });
                self.check(env, b, ty)?;
                Type::Bool
            }
            Expression::LexLt(_, a, b)
            | Expression::LexLeq(_, a, b)
            | Expression::LexGt(_, a, b)
            | Expression::LexGeq(_, a, b) => {
                let ty = self.infer(env.clone(), a)?;
                self.check(env, b, ty.clone())?;
                let inner_ty = self.fresh_ty_var();
                self.constraints.push(Constraint::Ordered {
                    ty: ty.clone(),
                    inner_ty,
                });
                self.constraints.push(Constraint::OneOf {
                    ty,
                    allowed_tys: vec![Type::Int, Type::Bool],
                });
                Type::Bool
            }

            Expression::Pred(_, var) | Expression::Succ(_, var) => todo!(),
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
                let ty = self.infer(env, expr)?;
                self.constraints.push(Constraint::Iterable {
                    ty,
                    inner_ty: inner_ty.clone(),
                });
                Type::Set(Box::new(inner_ty))
            }
            Expression::ToMSet(_, expr) => {
                let inner_ty = self.fresh_ty_var();
                let ty = self.infer(env, expr)?;
                self.constraints.push(Constraint::Iterable {
                    ty,
                    inner_ty: inner_ty.clone(),
                });
                Type::MSet(Box::new(inner_ty))
            }
            Expression::ToRelation(_, _expr) => {
                todo!("Variadic types");
                Type::Relation(todo!())
            }
            Expression::ToInt(_, expr) => {
                let ty = self.infer(env, expr)?;
                self.constraints.push(Constraint::OneOf {
                    ty,
                    allowed_tys: vec![Type::Int, Type::Bool],
                });
                Type::Int
            }

            Expression::Flatten(_, depth, expr) => {
                let inner_ty = self.fresh_ty_var();
                let ty = self.infer(env.clone(), expr)?;
                self.constraints.push(Constraint::Iterable { ty, inner_ty });

                if let Some(depth) = depth {
                    self.check(env, depth, Type::Int)?;
                }

                todo!("Variadic types");
                Type::Matrix {
                    index_tys: todo!(),
                    inner_ty: Box::new(inner_ty),
                }
            }
            Expression::AllDiff(_, _) => todo!(),
            Expression::AllDifferentExcept(_, _, _) => todo!(),
            Expression::ElementId(_, _, _) => todo!(),
            Expression::IndexOf(_, _, _) => todo!(),
            Expression::AtLeast(_, _, _, _) => todo!(),
            Expression::AtMost(_, _, _, _) => todo!(),
            Expression::Gcc(_, _, _, _) => todo!(),
            Expression::GccWeak(_, _, _, _) => todo!(),

            Expression::Image(_, fun, arg) => {
                let inferred_fun_ty = self.infer(env.clone(), fun)?;
                let in_ty = self.fresh_ty_var();
                let out_ty = self.fresh_ty_var();
                let fun_ty = Type::Function(Box::new(in_ty.clone()), Box::new(out_ty.clone()));
                self.constraints
                    .push(Constraint::TypeEqual(inferred_fun_ty, fun_ty));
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
                self.check(env.clone(), fun1, fun1_ty);
                self.check(env.clone(), fun2, fun2_ty);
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

    fn check(
        &mut self,
        env: im::HashMap<Name, Type>,
        expr: &mut Expression,
        ty: Type,
    ) -> Result<(), TypeError> {
        match (expr, ty) {
            (Expression::Atomic(_, Atom::Literal(Literal::Int(_))), Type::Int) => Ok(()),
            (Expression::Atomic(_, Atom::Literal(Literal::Bool(_))), Type::Bool) => Ok(()),
            (
                Expression::Not(_, _)
                | Expression::And(_, _)
                | Expression::Or(_, _)
                | Expression::Imply(_, _, _)
                | Expression::Iff(_, _, _)
                | Expression::Active(_, _, _)
                | Expression::Eq(_, _, _)
                | Expression::Neq(_, _, _)
                | Expression::Geq(_, _, _)
                | Expression::Leq(_, _, _)
                | Expression::Gt(_, _, _)
                | Expression::Lt(_, _, _)
                | Expression::LexLt(_, _, _)
                | Expression::LexLeq(_, _, _)
                | Expression::LexGt(_, _, _)
                | Expression::LexGeq(_, _, _)
                | Expression::Subset(_, _, _)
                | Expression::SubsetEq(_, _, _)
                | Expression::Supset(_, _, _)
                | Expression::SupsetEq(_, _, _)
                | Expression::In(_, _, _)
                | Expression::InDomain(_, _, _),
                Type::Bool,
            ) => Ok(()),

            (
                Expression::Sum(_, _)
                | Expression::Minus(_, _, _)
                | Expression::Product(_, _)
                | Expression::UnsafeDiv(_, _, _)
                | Expression::UnsafePow(_, _, _)
                | Expression::UnsafeMod(_, _, _)
                | Expression::Abs(_, _),
                Type::Int,
            ) => Ok(()),

            (expr, expected_ty) => {
                let actual_ty = self.infer(env, expr)?;
                self.constraints
                    .push(Constraint::TypeEqual(expected_ty, actual_ty));
                Ok(())
            }
        }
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

    fn check(
        &mut self,
        env: im::HashMap<Name, Type>,
        lit: &mut Literal,
        ty: Type,
    ) -> Result<(), TypeError> {
        match (lit, ty) {
            (Literal::Int(_), Type::Int) => Ok(()),
            (Literal::Bool(_), Type::Bool) => Ok(()),
            (Literal::AbstractLiteral(ablit), ty) => self.check(env, ablit, ty),
            (lit, expected_ty) => {
                let actual_ty = self.infer(env, lit)?;
                self.constraints
                    .push(Constraint::TypeEqual(expected_ty, actual_ty));
                Ok(())
            }
        }
    }
}

impl<T> Infer<AbstractLiteral<T>> for TypeInference
where
    TypeInference: Infer<T>,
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
                let index_tys = members
                    .iter_mut()
                    .map(|m| self.infer(env.clone(), m))
                    .collect::<Result<_, TypeError>>()?;
                let ty = self.infer_several(env, members)?;
                Type::Matrix {
                    inner_ty: Box::new(ty),
                    index_tys,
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
                let ty = self.fresh_ty_var();
                for part in parts {
                    for member in part {
                        let member_ty = self.infer(env.clone(), member)?;
                        self.constraints
                            .push(Constraint::TypeEqual(ty.clone(), member_ty))
                    }
                }
                Type::Partition(Box::new(ty))
            }
            AbstractLiteral::Relation(relations) => {
                let Some(len) = relations.first().map(|r| r.len()) else {
                    return Ok(Type::Relation(vec![]));
                };

                for relation in &mut *relations {
                    if !relation.len() == len {
                        return Err(TypeError::WrongArity(relation.len() as u32, len as u32));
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
                let ty = self.fresh_ty_var();
                for cycle in cycles {
                    for member in cycle {
                        let member_ty = self.infer(env.clone(), member)?;
                        self.constraints
                            .push(Constraint::TypeEqual(ty.clone(), member_ty))
                    }
                }
                Type::Permutation(Box::new(ty))
            }
        };
        Ok(ty)
    }

    fn check(
        &mut self,
        env: im::HashMap<Name, Type>,
        lit: &mut AbstractLiteral<T>,
        ty: Type,
    ) -> Result<(), TypeError> {
        let actual_ty = Infer::<AbstractLiteral<T>>::infer(self, env, lit)?;
        self.constraints.push(Constraint::TypeEqual(ty, actual_ty));
        Ok(())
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
            // GroundDomain::EnumeratedType(moo, ranges) => todo!(),
            // GroundDomain::UnnamedType(moo) => todo!(),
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

    fn check(
        &mut self,
        env: im::HashMap<Name, Type>,
        domain: &mut GroundDomain,
        ty: Type,
    ) -> Result<(), TypeError> {
        match (domain, ty) {
            (GroundDomain::Bool, Type::Bool) => Ok(()),
            (GroundDomain::Int(_, _), Type::Int) => Ok(()),
            (domain, expected_ty) => {
                let actual_ty = self.infer(env, domain)?;
                self.constraints
                    .push(Constraint::TypeEqual(actual_ty, expected_ty));
                Ok(())
            }
        }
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
            // UnresolvedDomain::EnumeratedType(moo, ranges) => todo!(),
            // UnresolvedDomain::UnnamedType(moo) => todo!(),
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
                    return Err(TypeError::InvalidReference(todo!()));
                };
                self.infer(env, &mut domain)?
            }
            _ => todo!(),
        };
        Ok(ty)
    }

    fn check(
        &mut self,
        env: im::HashMap<Name, Type>,
        domain: &mut UnresolvedDomain,
        ty: Type,
    ) -> Result<(), TypeError> {
        match (domain, ty) {
            (UnresolvedDomain::Int(_, _), Type::Int) => Ok(()),
            (UnresolvedDomain::IntFromValues(_), Type::Int) => Ok(()),
            (domain, expected_ty) => {
                let actual_ty = self.infer(env, domain)?;
                self.constraints
                    .push(Constraint::TypeEqual(actual_ty, expected_ty));
                Ok(())
            }
        }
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

    fn check(
        &mut self,
        env: im::HashMap<Name, Type>,
        domain: &mut Domain,
        ty: Type,
    ) -> Result<(), TypeError> {
        match domain {
            Domain::Ground(domain) => self.check(env, domain, ty),
            Domain::Unresolved(domain) => self.check(env, domain, ty),
        }
    }
}

impl TypeInference {
    pub fn new() -> Self {
        Self {
            unification_table: InPlaceUnificationTable::new(),
            constraints: Vec::new(),
        }
    }
    fn fresh_ty_var(&mut self) -> Type {
        Type::Variable(self.unification_table.new_key(TyVarValue::Unbound))
    }

    // fn restricted_ty_var(&mut self, allowed: Vec<Type>) -> Type {
    //     Type::TypeVariable {
    //         var: self.unification_table.new_key(None),
    //         allowed: Some(allowed),
    //     }
    // }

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

    pub fn unification(mut self) -> Result<(), TypeError> {
        let constraints = std::mem::take(&mut self.constraints);
        for constr in constraints {
            match constr {
                Constraint::TypeEqual(ref left, ref right) => self.unify_ty_ty(left, right)?,
                Constraint::Iterable { ty, inner_ty } => {
                    let inner_ty = self.normalize_ty(&inner_ty);
                    let ty = self.normalize_ty(&ty);
                    match ty {
                        Type::Variable(var) => {
                            let restriction = [
                                Type::Matrix {
                                    index_tys: vec![Type::Int],
                                    inner_ty: Box::new(inner_ty.clone()),
                                },
                                Type::Sequence(Box::new(inner_ty.clone())),
                                Type::Set(Box::new(inner_ty.clone())),
                                Type::MSet(Box::new(inner_ty)),
                            ];
                            self.unification_table.unify_var_value(
                                var,
                                TyVarValue::Restricted(im::HashSet::from(restriction.as_slice())),
                            )?
                        }

                        Type::Matrix {
                            inner_ty: actual_inner,
                            index_tys,
                        } if index_tys == [Type::Int] => {
                            self.unify_ty_ty(&inner_ty, &actual_inner)?;
                        }

                        Type::Sequence(actual_inner)
                        | Type::Set(actual_inner)
                        | Type::MSet(actual_inner) => {
                            self.unify_ty_ty(&inner_ty, &actual_inner)?;
                        }

                        _ => {
                            return Err(todo!());
                        }
                    }
                }
                // Constraint::Ordered { ty, inner_ty } => todo!(),
                // } => self
                //     .unify_ty_ty(&Type::Set(Box::new(*elem_ty)), &collection_ty)
                //     .or_else(|_| {
                //         self.unify_ty_ty(&Type::Sequence(Box::new(*elem_ty)), collection_ty)
                //     })
                //     .or_else(|_| {
                //         self.unify_ty_ty(&Type::Sequence(Box::new(*elem_ty)), collection_ty)
                //     })?,
                // Constraint::OneOf { ty, allowed_tys } => {
                //     let allowed_tys: im::HashSet<_> = allowed_tys
                //         .into_iter()
                //         .map(|ty| self.normalize_ty(&ty))
                //         .collect();
                //     let ty = self.normalize_ty(&ty);
                //
                //     match ty {
                //         Type::Variable(var) => self
                //             .unification_table
                //             .unify_var_var(var, TyVarValue::Restricted(allowed_tys))?,
                //     }
                // }
                _ => todo!(),
            }
        }
        Ok(())
    }

    fn unify_ty_ty(&mut self, unnorm_left: &Type, unnorm_right: &Type) -> Result<(), TypeError> {
        let left = self.normalize_ty(unnorm_left);
        let right = self.normalize_ty(unnorm_right);
        match (left, right) {
            (Type::Variable(v), ty) | (ty, Type::Variable(v)) => {
                if ty.contains_variable(v) {
                    return Err(TypeError::InfiniteType(v, ty));
                }
                self.unification_table
                    .unify_var_value(v, TyVarValue::Resolved(ty))?;
                Ok(())
            }

            (Type::Int, Type::Int) => Ok(()),
            (Type::Bool, Type::Bool) => Ok(()),
            (Type::Tuple(left), Type::Tuple(right))
            | (Type::Relation(left), Type::Relation(right)) => {
                if left.len() != right.len() {
                    return Err(TypeError::WrongArity(left.len() as u32, right.len() as u32));
                }
                for (l, r) in left.iter().zip(&right) {
                    self.unify_ty_ty(l, r)?;
                }
                Ok(())
            }
            (Type::Record(left), Type::Record(right))
            | (Type::Variant(left), Type::Variant(right)) => {
                if left.len() != right.len() {
                    return Err(TypeError::WrongArity(left.len() as u32, right.len() as u32));
                }
                'outer: for l in &left {
                    for r in &right {
                        if l.name == r.name {
                            self.unify_ty_ty(&l.value, &r.value)?;
                            continue 'outer;
                        }
                    }
                    return Err(TypeError::MismatchedKeys);
                }
                Ok(())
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
                for (l, r) in left_index.iter().zip(&right_index) {
                    self.unify_ty_ty(l, r)?;
                }
                self.unify_ty_ty(&left_inner, &right_inner);
                Ok(())
            }
            (Type::Sequence(left), Type::Sequence(right))
            | (Type::Set(left), Type::Set(right))
            | (Type::MSet(left), Type::MSet(right))
            | (Type::Partition(left), Type::Partition(right))
            | (Type::Permutation(left), Type::Permutation(right)) => {
                self.unify_ty_ty(&left, &right)
            }
            (
                Type::Function(left_domain, left_codomain),
                Type::Function(right_domain, right_codomain),
            ) => {
                self.unify_ty_ty(&left_domain, &right_domain)?;
                self.unify_ty_ty(&left_codomain, &right_codomain)?;
                Ok(())
            }
            (left, right) => Err(TypeError::TypeNotEqual(left, right)),
        }
    }

    fn normalize_ty(&mut self, ty: &Type) -> Type {
        match ty {
            Type::Variable(v) => match self.unification_table.probe_value(*v) {
                TyVarValue::Resolved(ty) => self.normalize_ty(&ty),
                _ => Type::Variable(self.unification_table.find(*v)),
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
            // Type::EnumeratedType(moo) => todo!(),
            // Type::UnnamedType(moo) => todo!(),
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
