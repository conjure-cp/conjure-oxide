use std::borrow::Borrow;
use uniplate::Uniplate;

use crate::ast::enumerated::EnumVariant;

use super::{
    AbstractLiteral, DeclarationPtr, DomainPtr, Expression, Literal, Moo, Name, ReturnType,
    Typeable,
    categories::{Category, CategoryOf},
    domains::HasDomain,
    records::Field,
};
use parking_lot::MappedRwLockReadGuard;
use polyquine::Quine;
use serde::{Deserialize, Serialize};

/// An `Atom` is an indivisible expression, such as a literal or a reference.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Uniplate, Quine)]
#[uniplate()]
#[biplate(to=Literal)]
#[biplate(to=Expression)]
#[biplate(to=AbstractLiteral<Literal>)]
#[biplate(to=Field<Literal>)]
#[biplate(to=DeclarationPtr)]
#[biplate(to=Name)]
#[biplate(to=super::Reference)]
#[path_prefix(conjure_cp::ast)]
pub enum Atom {
    Literal(Literal),
    #[polyquine_skip]
    Reference(super::Reference),
}

impl Atom {
    pub fn new_ref(decl: DeclarationPtr) -> Atom {
        Atom::Reference(super::Reference::new(decl))
    }

    pub fn into_declaration(self) -> DeclarationPtr {
        match self {
            Atom::Reference(reference) => reference.into_ptr(),
            _ => crate::bug!("Called into_declaration on a non-reference Atom"),
        }
    }
}

impl CategoryOf for Atom {
    fn category_of(&self) -> Category {
        match self {
            Atom::Literal(_) => Category::Constant,
            Atom::Reference(reference) => reference.category_of(),
        }
    }
}

impl Typeable for Atom {
    fn return_type(&self) -> ReturnType {
        match self {
            Atom::Literal(value) => value.return_type(),
            Atom::Reference(reference) => reference.return_type(),
        }
    }
}

impl HasDomain for Atom {
    fn domain_of(&self) -> DomainPtr {
        match self {
            Atom::Literal(literal) => literal.domain_of(),
            Atom::Reference(reference) => reference.domain_of(),
        }
    }
}

impl std::fmt::Display for Atom {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Atom::Literal(x) => x.fmt(f),
            Atom::Reference(x) => x.fmt(f),
        }
    }
}

impl From<Literal> for Atom {
    fn from(value: Literal) -> Self {
        Atom::Literal(value)
    }
}

impl From<DeclarationPtr> for Atom {
    fn from(value: DeclarationPtr) -> Self {
        Atom::Reference(super::Reference::new(value))
    }
}

impl From<super::Reference> for Atom {
    fn from(value: super::Reference) -> Self {
        Atom::Reference(value)
    }
}

impl From<i32> for Atom {
    fn from(value: i32) -> Self {
        Atom::Literal(value.into())
    }
}

impl From<bool> for Atom {
    fn from(value: bool) -> Self {
        Atom::Literal(value.into())
    }
}

impl TryFrom<Expression> for Atom {
    type Error = &'static str;

    fn try_from(value: Expression) -> Result<Self, Self::Error> {
        match value {
            Expression::Atomic(_, atom) => Ok(atom),
            _ => Err("Cannot convert non-atomic expression to Atom"),
        }
    }
}

impl TryFrom<Box<Expression>> for Atom {
    type Error = &'static str;

    fn try_from(value: Box<Expression>) -> Result<Self, Self::Error> {
        TryFrom::try_from(*value)
    }
}

impl TryFrom<Moo<Expression>> for Atom {
    type Error = &'static str;

    fn try_from(value: Moo<Expression>) -> Result<Self, Self::Error> {
        TryFrom::try_from(Moo::unwrap_or_clone(value))
    }
}
impl<'a> TryFrom<&'a Expression> for &'a Atom {
    type Error = &'static str;

    fn try_from(value: &'a Expression) -> Result<Self, Self::Error> {
        match value {
            Expression::Atomic(_, atom) => Ok(atom),
            _ => Err("Cannot convert non-atomic expression to Atom"),
        }
    }
}

impl<'a> TryFrom<&'a Box<Expression>> for &'a Atom {
    type Error = &'static str;

    fn try_from(value: &'a Box<Expression>) -> Result<Self, Self::Error> {
        let expr: &'a Expression = value.borrow();
        expr.try_into()
    }
}

impl<'a> TryFrom<&'a Moo<Expression>> for &'a Atom {
    type Error = &'static str;

    fn try_from(value: &'a Moo<Expression>) -> Result<Self, Self::Error> {
        let expr: &'a Expression = value.borrow();
        expr.try_into()
    }
}

impl TryFrom<Atom> for Literal {
    type Error = &'static str;

    fn try_from(value: Atom) -> Result<Self, Self::Error> {
        match value {
            Atom::Literal(l) => Ok(l),
            _ => Err("Cannot convert non-literal atom to Literal"),
        }
    }
}

impl<'a> TryFrom<&'a Atom> for &'a Literal {
    type Error = &'static str;

    fn try_from(value: &'a Atom) -> Result<Self, Self::Error> {
        match value {
            Atom::Literal(l) => Ok(l),
            _ => Err("Cannot convert non-literal atom to Literal"),
        }
    }
}

impl TryFrom<Atom> for Name {
    type Error = &'static str;

    fn try_from(value: Atom) -> Result<Self, Self::Error> {
        match value {
            Atom::Reference(x) => Ok(x.ptr().name().clone()),
            _ => Err("Cannot convert non-reference atom to Name"),
        }
    }
}

impl<'a> TryFrom<&'a Atom> for MappedRwLockReadGuard<'a, Name> {
    type Error = &'static str;

    fn try_from(value: &'a Atom) -> Result<Self, Self::Error> {
        match value {
            Atom::Reference(x) => Ok(x.ptr().name()),
            _ => Err("Cannot convert non-reference atom to Name"),
        }
    }
}

impl TryFrom<Atom> for i32 {
    type Error = &'static str;

    fn try_from(value: Atom) -> Result<Self, Self::Error> {
        let lit: Literal = value.try_into()?;
        lit.try_into()
    }
}

impl TryFrom<&Box<Atom>> for i32 {
    type Error = &'static str;

    fn try_from(value: &Box<Atom>) -> Result<Self, Self::Error> {
        TryFrom::<&Atom>::try_from(value.as_ref())
    }
}

impl TryFrom<Box<Atom>> for i32 {
    type Error = &'static str;

    fn try_from(value: Box<Atom>) -> Result<Self, Self::Error> {
        let lit: Literal = (*value).try_into()?;
        lit.try_into()
    }
}

impl TryFrom<&Moo<Atom>> for i32 {
    type Error = &'static str;

    fn try_from(value: &Moo<Atom>) -> Result<Self, Self::Error> {
        TryFrom::<&Atom>::try_from(value.as_ref())
    }
}

impl TryFrom<Moo<Atom>> for i32 {
    type Error = &'static str;

    fn try_from(value: Moo<Atom>) -> Result<Self, Self::Error> {
        TryFrom::<&Atom>::try_from(value.as_ref())
    }
}

impl TryFrom<&Atom> for i32 {
    type Error = &'static str;

    fn try_from(value: &Atom) -> Result<Self, Self::Error> {
        match value {
            Atom::Literal(lit) => lit.try_into(),
            Atom::Reference(reference) => {
                let lit = reference
                    .resolve_constant()
                    .ok_or("Cannot convert non-constant reference atom to literal")?;
                lit.try_into()
                    .map_err(|_| "Cannot convert non-int reference atom to i32")
            }
        }
    }
}

impl TryFrom<Atom> for bool {
    type Error = &'static str;

    fn try_from(value: Atom) -> Result<Self, Self::Error> {
        let lit: Literal = value.try_into()?;
        lit.try_into()
    }
}

impl TryFrom<&Atom> for bool {
    type Error = &'static str;

    fn try_from(value: &Atom) -> Result<Self, Self::Error> {
        match value {
            Atom::Literal(lit) => lit.try_into(),
            Atom::Reference(reference) => {
                let lit = reference
                    .resolve_constant()
                    .ok_or("Cannot convert non-constant reference atom to literal")?;
                lit.try_into()
                    .map_err(|_| "Cannot convert non-bool reference atom to bool")
            }
        }
    }
}

impl TryFrom<Atom> for EnumVariant {
    type Error = &'static str;

    fn try_from(value: Atom) -> Result<Self, Self::Error> {
        let lit: Literal = value.try_into()?;
        lit.try_into()
    }
}

impl TryFrom<&Atom> for EnumVariant {
    type Error = &'static str;

    fn try_from(value: &Atom) -> Result<Self, Self::Error> {
        match value {
            Atom::Literal(lit) => lit.try_into(),
            Atom::Reference(reference) => {
                let lit = reference
                    .resolve_constant()
                    .ok_or("Cannot convert non-constant reference atom to literal")?;
                lit.try_into()
                    .map_err(|_| "Cannot convert non-bool reference atom to bool")
            }
        }
    }
}
