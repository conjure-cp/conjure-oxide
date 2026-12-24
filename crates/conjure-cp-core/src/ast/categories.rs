use std::fmt::Display;

use serde::{Deserialize, Serialize};

use super::{
    AbstractLiteral, Atom, DeclarationKind, DeclarationPtr, Domain, Expression, IntVal, Name,
    Range,
    serde::{HasId as _, ObjId},
};

/// The *category* of a term describes the kind of symbols it contains.
///
/// Categories have a strict order: constant < parameter < quantifying variable < decision
/// variable.
#[derive(Copy, Clone, Debug, PartialOrd, Ord, PartialEq, Eq, Serialize, Deserialize, Hash)]
pub enum Category {
    /// This term does not have a category in isolation - e.g. a record field declaration
    Bottom = 0,
    /// This term contains constants and lettings
    Constant = 1,
    /// This term contains parameters / givens
    Parameter = 2,
    /// This term contains quantified variables
    Quantified = 3,
    /// This term contains decision variables
    Decision = 4,
}

impl Display for Category {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Category::Bottom => write!(f, "_|_"),
            Category::Constant => write!(f, "constant"),
            Category::Parameter => write!(f, "parameter"),
            Category::Quantified => write!(f, "quantified"),
            Category::Decision => write!(f, "decision"),
        }
    }
}

/// A type with a [`Category`]
pub trait CategoryOf {
    /// Gets the [`Category`] of a term.
    fn category_of(&self) -> Category;
}

/// Find a decision on which a source expression depends, before
/// simplification can discard an operand. In a comprehension the bound
/// names themselves are local. Their sources and guards can still use
/// decisions from the enclosing model.
#[derive(Default)]
struct DecisionDependency {
    seen: crate::collections::HashSet<ObjId>,
}

impl DecisionDependency {
    fn declaration(&mut self, decl: &DeclarationPtr) -> Option<Name> {
        if !self.seen.insert(decl.id()) {
            return None;
        }
        match &*decl.kind() {
            DeclarationKind::Find(_) | DeclarationKind::FindAuxiliary(_) => {
                Some(decl.name().clone())
            }
            DeclarationKind::ValueLetting(value, _)
            | DeclarationKind::TemporaryValueLetting(value)
            | DeclarationKind::QuantifiedExpr(value) => self.expression(value),
            DeclarationKind::DomainLetting(domain) => self.domain(domain),
            DeclarationKind::Quantified(q) => self.domain(q.domain()),
            _ => None,
        }
    }

    fn range(&mut self, range: &Range<IntVal>) -> Option<Name> {
        range
            .low()
            .into_iter()
            .chain(range.high())
            .find_map(|v| match v {
                IntVal::Const(_) => None,
                IntVal::Reference(r) => self.declaration(r.ptr()),
                IntVal::Expr(e) => self.expression(e),
            })
    }

    fn domain(&mut self, domain: &Domain) -> Option<Name> {
        use super::UnresolvedDomain as D;
        // Bounds are stored in generic Range fields, outside the normal
        // expression traversal. Inspect them before attempting to resolve.
        match domain.as_unresolved()? {
            D::Reference(r) | D::UnnamedType(r) => self.declaration(r.ptr()),
            D::Int(ranges, _) => ranges.iter().find_map(|r| self.range(r)),
            D::IntFromValues(values) => self.expression(values),
            D::Tuple(ds, _) => ds.iter().find_map(|d| self.domain(d)),
            D::Record(fs, _) | D::Variant(fs, _) => fs.iter().find_map(|f| self.domain(&f.value)),
            D::Matrix(d, axes, _) => axes
                .iter()
                .find_map(|a| self.domain(a))
                .or_else(|| self.domain(d)),
            D::Set(a, d) => self.range(&a.size).or_else(|| self.domain(d)),
            D::Sequence(a, d) => self.range(&a.size).or_else(|| self.domain(d)),
            D::MSet(a, d) => self
                .range(&a.size)
                .or_else(|| self.range(&a.occurrence))
                .or_else(|| self.domain(d)),
            D::Function(a, from, to) => self
                .range(&a.size)
                .or_else(|| self.domain(from))
                .or_else(|| self.domain(to)),
            D::Relation(a, ds) => self
                .range(&a.size)
                .or_else(|| ds.iter().find_map(|d| self.domain(d))),
            D::Partition(a, d) => self
                .range(&a.num_parts)
                .or_else(|| self.range(&a.part_len))
                .or_else(|| self.domain(d)),
            D::Permutation(a, d) => self.range(&a.num_moved).or_else(|| self.domain(d)),
            D::EnumeratedType(..) => None,
        }
    }

    fn expression(&mut self, value: &Expression) -> Option<Name> {
        use super::comprehension::ComprehensionQualifier as Q;
        let mut found = None;
        value.any_expression(|node| {
            found = match node {
                Expression::Atomic(_, Atom::Reference(r)) => self.declaration(r.ptr()),
                Expression::InDomain(_, _, domain)
                | Expression::Restrict(_, _, domain)
                | Expression::TypeAnnotation(_, _, domain)
                | Expression::DomainAnnotation(_, _, domain)
                | Expression::AbstractLiteral(_, AbstractLiteral::Matrix(_, domain)) => {
                    self.domain(domain)
                }
                // Check exactly the qualifiers and body, never all visible names.
                Expression::Comprehension(_, c) => c
                    .qualifiers
                    .iter()
                    .find_map(|q| match q {
                        Q::Generator { ptr }
                        | Q::ExpressionGenerator { ptr }
                        | Q::Letting { ptr } => self.declaration(ptr),
                        Q::Condition(guard) => self.expression(guard),
                    })
                    .or_else(|| self.expression(&c.return_expression)),
                _ => None,
            };
            found.is_some()
        });
        found
    }
}

impl Expression {
    /// Identify the decision responsible for a category error, including
    /// occurrences in annotations and through value or domain lettings.
    pub fn decision_dependency(&self) -> Option<Name> {
        DecisionDependency::default().expression(self)
    }
}

impl Domain {
    /// Identify a decision needed to evaluate this domain.
    pub fn decision_dependency(&self) -> Option<Name> {
        DecisionDependency::default().domain(self)
    }
}
