//! Definedness evidence available to rewrite rules.

use super::{
    AbstractLiteral, Atom, Expression, Literal, Metadata, Moo, ReturnType,
    expressions::image_can_be_undefined, serde::ObjId,
};
use crate::collections::{HashMap, HashMapExt};
use crate::matrix_expr;

/// A failed lookup still needs a value of the right type for any enclosing
/// projection. Its false guard makes the choice of padding unobservable.
pub fn undefined_value(ty: &ReturnType) -> Option<Expression> {
    Some(Expression::Bubble(
        Metadata::new(),
        Moo::new(padding(ty)?.into()),
        Moo::new(false.into()),
    ))
}

/// A value of the underlying type, used only under a false guard. The
/// annotated domain is empty, so enumerating that domain cannot supply one.
fn padding(ty: &ReturnType) -> Option<Literal> {
    use super::{
        Field, GroundDomain, ReturnType as T, enumerated::EnumVariant, unnamed::UnnamedValue,
    };
    use AbstractLiteral as A;
    let field = |f: &Field<ReturnType>| {
        Some(Field {
            name: f.name.clone(),
            value: padding(&f.value)?,
        })
    };
    Some(Literal::AbstractLiteral(match ty {
        T::Bool => return Some(false.into()),
        T::Int => return Some(0.into()),
        T::Tuple(fields) => A::Tuple(fields.iter().map(padding).collect::<Option<_>>()?),
        T::Record(fields) => A::Record(fields.iter().map(field).collect::<Option<_>>()?),
        T::Variant(fields) => A::Variant(Moo::new(fields.iter().find_map(field)?)),
        T::Matrix(_) => A::Matrix(vec![], Moo::new(GroundDomain::Int(vec![], None))),
        T::Set(_) => A::Set(vec![]),
        T::MSet(_) => A::MSet(vec![]),
        T::Sequence(_) => A::Sequence(vec![]),
        T::Function(..) => A::Function(vec![]),
        T::Relation(_) => A::Relation(vec![]),
        T::Partition(_) => A::Partition(vec![]),
        T::Permutation(_) => A::Permutation(vec![]),
        T::EnumeratedType(t) if !t.is_empty() => {
            return Some(Literal::EnumVariant(EnumVariant::new(t.clone(), 0)));
        }
        T::UnnamedType(t) if t.size > 0 => {
            return Some(Literal::Unnamed(UnnamedValue {
                ty: t.clone(),
                value: 1,
            }));
        }
        _ => return None,
    }))
}

/// What rewriting has established about an expression's definedness.
#[derive(Clone, Debug)]
pub enum Definedness {
    /// The expression is defined for every assignment.
    Total,
    /// The value is defined exactly when the Boolean guard holds.
    Guarded {
        value: Moo<Expression>,
        guard: Moo<Expression>,
    },
    /// The expression is undefined for every assignment.
    Undefined,
    /// More rewriting is needed to establish definedness.
    Unknown,
}

/// A flattened guard is ready once all its operands are total.
fn guard_atoms<'a>(
    atoms: impl IntoIterator<Item = &'a Atom>,
    aliases: &mut HashMap<ObjId, Definedness>,
) -> Definedness {
    if atoms
        .into_iter()
        .all(|atom| matches!(atom_definedness(atom, aliases), Definedness::Total))
    {
        Definedness::Total
    } else {
        Definedness::Unknown
    }
}

impl super::LettingApplication {
    /// Prove totality once per shared definition without substituting its
    /// arguments. Partial operations still need their usual use-site checks.
    pub(crate) fn is_statically_total(&self) -> bool {
        use super::{
            LettingArgument as Arg,
            module::{Body, Kind, ResultBody},
        };
        use std::collections::BTreeSet;
        fn value(expr: &Expression, seen: &mut BTreeSet<ObjId>) -> bool {
            !expr.any_expression(|e| match e {
                Expression::Atomic(_, Atom::Reference(r)) => {
                    seen.insert(r.id())
                        && r.ptr().as_value_letting().is_some_and(|v| !value(&v, seen))
                }
                Expression::LettingApplication(_, call) => !total(call, seen),
                // These checks can depend on the arguments or on a local
                // generator. Leave them to the normal definedness pass.
                Expression::Comprehension(..)
                | Expression::RecordField(..)
                | Expression::DomainAnnotation(..)
                | Expression::Image(..)
                | Expression::Min(..)
                | Expression::Max(..)
                | Expression::AbstractLiteral(
                    _,
                    AbstractLiteral::Partition(_) | AbstractLiteral::Function(_),
                ) => true,
                _ => e.is_partial_operation(),
            })
        }
        fn total(call: &super::LettingApplication, seen: &mut BTreeSet<ObjId>) -> bool {
            let Some(op) = &call.module else {
                // A module can receive a parameterised letting as an input
                // or call one itself. Check live operands at each use and each
                // checked body only once, even for f(x) + f(x).
                let def = call.definition();
                if def.annotation.is_some()
                    || def.dependencies.iter().any(|r| {
                        call.actual(&def, r)
                            .is_some_and(|arg| !matches!(arg, Arg::Value(e) if value(e, seen)))
                    })
                {
                    return false;
                }
                return !seen.insert(call.function.id())
                    || matches!(&def.body, Arg::Value(e) if value(e, seen));
            };
            if op.kind.is_query() {
                return true;
            }
            if op.kind != Kind::Value
                || !call
                    .arguments
                    .iter()
                    .all(|a| matches!(a,Arg::Value(e) if value(e,seen)))
            {
                return false;
            }
            if !seen.insert(call.function.id()) {
                return true;
            }
            let body = Body::get(call.function.ptr());
            matches!(&body.result, ResultBody::Member(Arg::Value(e)) if value(e,seen))
        }
        total(self, &mut BTreeSet::new())
    }
}

impl Expression {
    /// An empty function or sequence has no image at any argument.
    pub(super) fn is_empty_function_image(&self) -> bool {
        let Self::Image(_, function, _) = self else {
            return false;
        };
        match function.as_ref() {
            Self::Atomic(
                _,
                Atom::Literal(Literal::AbstractLiteral(AbstractLiteral::Function(entries))),
            ) => entries.is_empty(),
            Self::Atomic(
                _,
                Atom::Literal(Literal::AbstractLiteral(AbstractLiteral::Sequence(entries))),
            ) => entries.is_empty(),
            _ => false,
        }
    }

    /// Whether a collection literal needs a check across entries.
    pub(super) fn has_collection_literal_guard(&self) -> bool {
        use super::comprehension::ComprehensionKind as Kind;
        matches!(self, Self::AbstractLiteral(_, AbstractLiteral::Function(entries))
            if super::eval::function_literal_guards(entries).next().is_some())
            || matches!(self, Self::AbstractLiteral(_, AbstractLiteral::Permutation(cycles))
                if cycles.iter().flatten().nth(1).is_some() && super::eval_constant(self).is_none())
            || matches!(self, Self::AbstractLiteral(_, AbstractLiteral::Partition(parts))
                if parts.len() > 1 && parts.iter().any(|p| p.len() > 1) && super::eval_constant(self).is_none())
            || matches!(self, Self::Comprehension(_, comp) if matches!(comp.kind,
                Kind::Function | Kind::Partition | Kind::Permutation))
    }

    /// Add the conditions needed for a value declaration. Each referenced
    /// letting has its own check. Boolean expressions already absorb any
    /// conditions on their operands, so false is a perfectly good value.
    pub fn require_value(&self, checks: &mut Vec<Self>) {
        use super::{ReturnType, ac_operators::ACOperatorKind, comprehension::ComprehensionKind};
        if let Self::LettingApplication(_, call) = self {
            if call.is_statically_total() {
                return;
            }
            return call.expand_value().require_value(checks);
        }
        if self.is_safe()
            || self.try_return_type() == Some(ReturnType::Bool)
            || super::eval_constant(self).is_some()
        {
            return;
        }
        match self {
            Self::UnsafeDiv(_, a, b) | Self::UnsafeMod(_, a, b) => {
                a.require_value(checks);
                checks.push(Self::Neq(Metadata::new(), b.clone(), Moo::new(0.into())));
            }
            Self::DomainAnnotation(_, value, domain) => {
                checks.push(Self::InDomain(
                    Metadata::new(),
                    value.clone(),
                    domain.clone(),
                ));
            }
            Self::CatchUndefined(_, _, default) if default.is_safe() => {}
            Self::Comprehension(_, comp) if !self.has_collection_literal_guard() => {
                // forAll over precisely the contributing entries. In
                // particular there is no condition for a discarded row.
                let mut body = Vec::new();
                comp.return_expression.require_value(&mut body);
                if body.is_empty() {
                    return;
                }
                let mut all = comp.as_ref().clone();
                all.kind = ComprehensionKind::Matrix;
                all.skip_operator = Some(ACOperatorKind::And);
                all.return_expression =
                    Self::And(Metadata::new(), Moo::new(crate::into_matrix_expr![body]));
                checks.push(Self::And(
                    Metadata::new(),
                    Moo::new(Self::Comprehension(Metadata::new(), Moo::new(all))),
                ));
            }
            // Ordinary strict constructors only need their operands.
            // catchUndefined instead chooses which operand is required.
            _ if !self.is_partial_operation()
                && !matches!(self, Self::CatchUndefined(..) | Self::IfThenElse(..)) =>
            {
                self.for_each_expr_child(&mut |child| child.require_value(checks));
            }
            _ => {
                // As in a guarded collection entry, e = e holds exactly
                // when e has a value. Reuse the normal bubble rules.
                let value = Moo::new(self.clone());
                checks.push(Self::Eq(Metadata::new(), value.clone(), value));
            }
        }
    }

    /// Inspect definedness through value lettings. An unexpanded comprehension remains unknown.
    pub fn definedness(&self) -> Definedness {
        self.inspect_definedness(&mut HashMap::new())
    }

    /// Cache each declaration for this query, treating recursive references as unknown.
    fn inspect_definedness(&self, aliases: &mut HashMap<ObjId, Definedness>) -> Definedness {
        match self {
            Self::LettingApplication(_, call) => call.expand_value().inspect_definedness(aliases),
            // The baseline rewriter can lower a guard inside a letting before
            // the enclosing catchUndefined sees it. Its operands still need checking.
            Self::FlatWatchedLiteral(_, reference, _) => {
                guard_definedness(reference_definedness(reference, aliases))
            }
            Self::MinionWInIntervalSet(_, atom, _) | Self::MinionWInSet(_, atom, _) => {
                guard_definedness(atom_definedness(atom, aliases))
            }
            // Guard comparisons may already have been lowered inside a letting.
            Self::MinionReify(_, constraint, truth)
            | Self::MinionReifyImply(_, constraint, truth) => {
                if matches!(constraint.inspect_definedness(aliases), Definedness::Total) {
                    guard_definedness(atom_definedness(truth, aliases))
                } else {
                    Definedness::Unknown
                }
            }
            Self::FlatTable(_, entries, ..)
            | Self::FlatShortTable(_, entries, _)
            | Self::FlatAllDifferent(_, entries) => guard_atoms(entries, aliases),
            Self::FlatProductEq(_, a, b, c)
            | Self::MinionDivEqUndefZero(_, a, b, c)
            | Self::MinionModuloEqUndefZero(_, a, b, c)
            | Self::MinionPow(_, a, b, c) => {
                guard_atoms([a.as_ref(), b.as_ref(), c.as_ref()], aliases)
            }
            Self::FlatMinEq(_, terms, rhs)
            | Self::FlatSumLeq(_, terms, rhs)
            | Self::FlatSumGeq(_, terms, rhs) => guard_atoms(terms.iter().chain([rhs]), aliases),
            Self::FlatWeightedSumLeq(_, terms, rhs) | Self::FlatWeightedSumGeq(_, terms, rhs) => {
                guard_atoms(
                    terms.iter().map(|term| &term.atom).chain([rhs.as_ref()]),
                    aliases,
                )
            }
            Self::MinionElementOne(_, entries, index, result) => guard_atoms(
                entries.iter().chain([index.as_ref(), result.as_ref()]),
                aliases,
            ),
            Self::FlatAbsEq(_, left, right)
            | Self::FlatMinusEq(_, left, right)
            | Self::FlatIneq(_, left, right, _) => {
                guard_atoms([left.as_ref(), right.as_ref()], aliases)
            }
            Self::Atomic(_, atom) => atom_definedness(atom, aliases),
            Self::Bubble(_, value, guard) => {
                if !matches!(guard.inspect_definedness(aliases), Definedness::Total) {
                    return Definedness::Unknown;
                }
                match value.inspect_definedness(aliases) {
                    Definedness::Total => Definedness::Guarded {
                        value: value.clone(),
                        guard: guard.clone(),
                    },
                    Definedness::Guarded {
                        value,
                        guard: inner,
                    } => Definedness::Guarded {
                        value,
                        guard: Moo::new(Self::And(
                            Metadata::new(),
                            Moo::new(matrix_expr![
                                Moo::unwrap_or_clone(inner),
                                guard.as_ref().clone()
                            ]),
                        )),
                    },
                    Definedness::Undefined => Definedness::Undefined,
                    Definedness::Unknown => Definedness::Unknown,
                }
            }
            Self::CatchUndefined(_, primary, fallback) => {
                match primary.inspect_definedness(aliases) {
                    Definedness::Total => Definedness::Total,
                    Definedness::Undefined => fallback.inspect_definedness(aliases),
                    Definedness::Guarded { .. }
                        if matches!(fallback.inspect_definedness(aliases), Definedness::Total) =>
                    {
                        Definedness::Total
                    }
                    _ => Definedness::Unknown,
                }
            }
            Self::Min(_, elements) | Self::Max(_, elements)
                if elements.list_len().is_none_or(|len| len == 0) =>
            {
                Definedness::Unknown
            }
            _ if self.has_collection_literal_guard() => Definedness::Unknown,
            _ if self.is_empty_function_image() => Definedness::Undefined,
            Self::Image(_, subject, argument) if image_can_be_undefined(subject, argument) => {
                Definedness::Unknown
            }
            // These operations are total once their operands are total. Leave other
            // forms for the rules that expose their value and definedness condition.
            Self::DomainAnnotation(..) if super::eval_constant(self).is_none() => {
                Definedness::Unknown
            }
            Self::AbstractLiteral(..)
            | Self::TypeAnnotation(..)
            | Self::DomainAnnotation(..)
            | Self::ToInt(..)
            | Self::Minus(..)
            | Self::Abs(..)
            | Self::Neg(..)
            | Self::Sum(..)
            | Self::Product(..)
            | Self::Min(..)
            | Self::Max(..)
            | Self::PairwiseSum(..)
            | Self::PairwiseProduct(..)
            | Self::SATInt(..)
            | Self::SafeDiv(..)
            | Self::SafeMod(..)
            | Self::SafePow(..)
            | Self::SafeIndex(..)
            | Self::SafeSlice(..)
            | Self::ElementId(..)
            | Self::IndexOf(..)
            | Self::Eq(..)
            | Self::Neq(..)
            | Self::Lt(..)
            | Self::Leq(..)
            | Self::Gt(..)
            | Self::Geq(..)
            | Self::And(..)
            | Self::Or(..)
            | Self::Not(..)
            | Self::Imply(..)
            | Self::Iff(..)
            | Self::In(..)
            | Self::InDomain(..)
            | Self::Union(..)
            | Self::Intersect(..)
            | Self::Difference(..)
            | Self::Subset(..)
            | Self::SubsetEq(..)
            | Self::Supset(..)
            | Self::SupsetEq(..)
            | Self::Image(..)
            | Self::Card(..)
            | Self::Defined(..)
            | Self::Range(..)
            | Self::ToSet(..)
            | Self::ToMSet(..)
            | Self::ToRelation(..)
            | Self::LexLt(..)
            | Self::LexLeq(..)
            | Self::LexGt(..)
            | Self::LexGeq(..)
            | Self::AllDifferent(..)
            | Self::AllDifferentExcept(..)
            | Self::Table(..)
            | Self::NegativeTable(..)
            | Self::ShortTable(..)
            | Self::AtLeast(..)
            | Self::AtMost(..)
            | Self::GlobalCardinality(..)
            | Self::MinionGcc(..)
            | Self::MinionGccWeak(..) => {
                let mut total = true;
                self.for_each_expr_child(&mut |child| {
                    total =
                        total && matches!(child.inspect_definedness(aliases), Definedness::Total);
                });
                if total {
                    Definedness::Total
                } else {
                    Definedness::Unknown
                }
            }
            _ => Definedness::Unknown,
        }
    }
}

/// Only a total operand establishes that a lowered guard is total.
fn guard_definedness(operand: Definedness) -> Definedness {
    match operand {
        Definedness::Total => Definedness::Total,
        _ => Definedness::Unknown,
    }
}

/// Inspect the same bindings before and after flattening.
fn atom_definedness(atom: &Atom, aliases: &mut HashMap<ObjId, Definedness>) -> Definedness {
    match atom {
        Atom::Literal(_) => Definedness::Total,
        Atom::Reference(reference) => reference_definedness(reference, aliases),
    }
}

/// Remember each binding in this walk. A repeated visit before completion indicates a cycle.
fn reference_definedness(
    reference: &super::Reference,
    aliases: &mut HashMap<ObjId, Definedness>,
) -> Definedness {
    let id = reference.id();
    if let Some(known) = aliases.get(&id) {
        return known.clone();
    }
    aliases.insert(id.clone(), Definedness::Unknown);
    let known = reference
        .with_one_binding(|body| body.inspect_definedness(aliases))
        .unwrap_or(Definedness::Total);
    aliases.insert(id, known.clone());
    known
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::{DeclarationPtr, Reference};

    #[test]
    fn nested_bubbles_through_a_letting_keep_both_guards() {
        let value = Moo::new(Expression::from(7));
        let inner = Expression::Bubble(Metadata::new(), value.clone(), Moo::new(false.into()));
        let alias = DeclarationPtr::new_value_letting("x".into(), inner);
        let outer = Expression::Bubble(
            Metadata::new(),
            Moo::new(Reference::new(alias).into()),
            Moo::new(true.into()),
        );
        let Definedness::Guarded {
            value: actual,
            guard,
        } = outer.definedness()
        else {
            crate::bug!("expected a guarded value");
        };
        assert_eq!(actual, value);
        assert_eq!(
            guard.as_ref(),
            &Expression::And(
                Metadata::new(),
                Moo::new(matrix_expr![
                    Expression::from(false),
                    Expression::from(true)
                ])
            )
        );
    }

    #[test]
    fn a_total_primary_does_not_require_a_defined_fallback() {
        let pending =
            Expression::UnsafeDiv(Metadata::new(), Moo::new(1.into()), Moo::new(0.into()));
        assert!(matches!(pending.definedness(), Definedness::Unknown));
        let catch =
            Expression::CatchUndefined(Metadata::new(), Moo::new(7.into()), Moo::new(pending));
        assert!(matches!(catch.definedness(), Definedness::Total));
    }
}
