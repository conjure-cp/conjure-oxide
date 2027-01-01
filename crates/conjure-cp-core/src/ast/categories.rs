use std::fmt::Display;

use serde::{Deserialize, Serialize};

use super::{
    AbstractLiteral, Atom, DeclarationKind, DeclarationPtr, Domain, Expression, IntVal,
    LettingApplication, LettingArgument, Name, Range, Reference,
    letting::ResultAnnotation,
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
struct Dependencies {
    seen: crate::collections::HashSet<ObjId>,
    query: Query,
    conditional: bool,
}

#[derive(Default)]
enum Query {
    #[default]
    Decision,
    Auxiliary,
    Specific(ObjId),
    // Stop before looking inside a call or a formal.
    Application,
    // Defer any enclosing letting until its module value is needed.
    Module,
    // Record free declarations without following them to their values.
    Capture(Vec<Reference>),
}

impl Dependencies {
    fn declaration(&mut self, decl: &DeclarationPtr) -> Option<Name> {
        if !self.seen.insert(decl.id()) {
            return None;
        }
        if let Query::Capture(captures) = &mut self.query {
            captures.push(Reference::new(decl.clone()));
            return None;
        }
        self.binding(decl)
    }

    fn binding(&mut self, decl: &DeclarationPtr) -> Option<Name> {
        match &*decl.kind() {
            DeclarationKind::Find(var) | DeclarationKind::FindAuxiliary(var) => match self.query {
                Query::Application => self.domain(&var.domain),
                Query::Decision => Some(decl.name().clone()),
                Query::Specific(ref id) if *id == decl.id() => Some(decl.name().clone()),
                Query::Auxiliary if decl.is_find_auxiliary() => Some(decl.name().clone()),
                _ => None,
            },
            DeclarationKind::Given(domain) if matches!(self.query, Query::Application) => {
                self.domain(domain)
            }
            DeclarationKind::UnnamedType(IntVal::Expr(e)) => self.expression(e),
            DeclarationKind::LettingParameter(..) if matches!(self.query, Query::Application) => {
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

    fn argument(&mut self, arg: &LettingArgument) -> Option<Name> {
        match arg {
            LettingArgument::Value(e) => self.expression(e),
            LettingArgument::Domain(d) => self.domain(d),
        }
    }

    fn application(&mut self, call: &LettingApplication) -> Option<Name> {
        if matches!(self.query, Query::Application) {
            return Some(call.function.name().clone());
        }
        if call.module.is_some() {
            if matches!(self.query, Query::Module) {
                return Some(call.function.name().clone());
            }
            return call.arguments.iter().find_map(|arg| self.argument(arg));
        }
        let def = call.definition();
        if matches!(self.query, Query::Module)
            && self.seen.insert(call.function.id())
            && let Some(found) = self.argument(&def.body)
        {
            return Some(found);
        }
        def.dependencies
            .iter()
            .find_map(|dep| match call.actual(&def, dep) {
                Some(arg) => self.argument(arg),
                None => self.declaration(dep.ptr()),
            })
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
            D::LettingApplication(call) => self.application(call),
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
            D::EnumeratedType(_, ranges) => ranges.iter().find_map(|range| {
                range
                    .low()
                    .into_iter()
                    .chain(range.high())
                    .find_map(|e| self.declaration(e.0.ptr()))
            }),
        }
    }

    fn expression(&mut self, value: &Expression) -> Option<Name> {
        use super::comprehension::ComprehensionQualifier as Q;
        let mut found = None;
        value.any_expression(|node| {
            found = match node {
                Expression::Atomic(_, Atom::Reference(r)) => self.declaration(r.ptr()),
                Expression::FromSolution(_, atom) => match atom.as_ref() {
                    Atom::Reference(r) => self.declaration(r.ptr()),
                    _ => None,
                },
                Expression::LettingApplication(_, call) => self.application(call),
                Expression::IfThenElse(..) => {
                    self.conditional = true;
                    None
                }
                Expression::Match(_, _, arms) => {
                    self.conditional = true;
                    arms.iter().find_map(|arm| {
                        for (_, ptr) in arm.scope.read().iter_local() {
                            self.seen.insert(ptr.id());
                        }
                        arm.guard
                            .iter()
                            .chain([&arm.body])
                            .find_map(|e| self.expression(e))
                    })
                }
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
                        | Q::Letting { ptr } => {
                            self.seen.insert(ptr.id());
                            self.binding(ptr)
                        }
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

/// Compute free names once, excluding bound generators and unused arguments.
pub(super) fn letting_dependencies(
    body: &LettingArgument,
    annotation: Option<&ResultAnnotation>,
) -> Vec<Reference> {
    let mut visitor = Dependencies {
        query: Query::Capture(Vec::new()),
        ..Default::default()
    };
    visitor.argument(body);
    if let Some(ResultAnnotation::Type(d) | ResultAnnotation::Domain(d)) = annotation {
        visitor.domain(d);
    }
    let Query::Capture(captures) = visitor.query else {
        crate::bug!("expected a capture query after collecting letting dependencies")
    };
    captures
}

impl CategoryOf for LettingApplication {
    fn category_of(&self) -> Category {
        if self.module.is_some() {
            return self
                .arguments
                .iter()
                .map(|arg| match arg {
                    LettingArgument::Value(e) => e.category_of(),
                    LettingArgument::Domain(d) if d.decision_dependency().is_some() => {
                        Category::Decision
                    }
                    _ => Category::Constant,
                })
                .max()
                .unwrap_or(Category::Constant);
        }
        let def = self.definition();
        def.dependencies
            .iter()
            .map(|reference| match self.actual(&def, reference) {
                Some(arg) => match arg {
                    LettingArgument::Value(e) => e.category_of(),
                    LettingArgument::Domain(d) => {
                        if d.decision_dependency().is_some() {
                            Category::Decision
                        } else {
                            Category::Constant
                        }
                    }
                },
                None => reference.category_of(),
            })
            .max()
            .unwrap_or(Category::Constant)
    }
}

impl Expression {
    /// Whether inspecting values or domains would require a parameterised
    /// letting. Used by static checks which may not instantiate a call.
    pub fn depends_on_application(&self) -> bool {
        Dependencies {
            query: Query::Application,
            ..Default::default()
        }
        .expression(self)
        .is_some()
    }

    /// Lower a conditional with its consumer. For example a field
    /// projection can select the same field from each branch, even
    /// when there is no common representation for the two records.
    pub fn expand_at_use(&self) -> bool {
        if matches!(self, Self::Match(..) | Self::IfThenElse(..)) {
            return true;
        }
        let mut visitor = Dependencies {
            query: Query::Module,
            ..Default::default()
        };
        visitor.expression(self).is_some() || visitor.conditional
    }

    /// Does the value use a module, possibly through another letting?
    /// Inspect the definitions without opening applications. In particular
    /// an ignored argument does not make its enclosing letting deferred.
    pub fn depends_on_module(&self) -> bool {
        Dependencies {
            query: Query::Module,
            ..Default::default()
        }
        .expression(self)
        .is_some()
    }

    /// Follow aliases and applications to a particular decision declaration.
    pub fn uses_decision(&self, decision: &DeclarationPtr) -> bool {
        Dependencies {
            query: Query::Specific(decision.id()),
            ..Default::default()
        }
        .expression(self)
        .is_some()
    }

    /// Identify any auxiliary decision used in this expression.
    pub fn uses_auxiliary(&self) -> bool {
        Dependencies {
            query: Query::Auxiliary,
            ..Default::default()
        }
        .expression(self)
        .is_some()
    }

    /// Identify the decision responsible for a category error, including
    /// occurrences in annotations and through value or domain lettings.
    pub fn decision_dependency(&self) -> Option<Name> {
        Dependencies::default().expression(self)
    }
}

impl Domain {
    /// Whether a bound or attribute uses this particular decision.
    pub fn uses_decision(&self, decision: &DeclarationPtr) -> bool {
        Dependencies {
            query: Query::Specific(decision.id()),
            ..Default::default()
        }
        .domain(self)
        .is_some()
    }

    /// Whether inspecting bounds would require a parameterised letting.
    pub fn depends_on_application(&self) -> bool {
        Dependencies {
            query: Query::Application,
            ..Default::default()
        }
        .domain(self)
        .is_some()
    }

    /// Does resolving a bound or attribute require a module operation?
    pub(crate) fn depends_on_module(&self) -> bool {
        Dependencies {
            query: Query::Module,
            ..Default::default()
        }
        .domain(self)
        .is_some()
    }

    /// Identify a decision needed to evaluate this domain.
    pub fn decision_dependency(&self) -> Option<Name> {
        Dependencies::default().domain(self)
    }
}
