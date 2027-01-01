//! Parameterised lettings. The definition owns a checked, open expression
//! or domain. An application only holds its declaration and its arguments.

mod instantiate;
pub use instantiate::{Substitution, replace_reference};
pub mod types;

use super::{
    Atom, DeclarationPtr, Domain, DomainPtr, Expression, Metadata, Moo, Name, Reference,
    ReturnType, SymbolTablePtr, Typeable, UnresolvedDomain,
    comprehension::Comprehension,
    serde::{AsId, PtrAsInner},
};
use serde::{Deserialize, Serialize};
use serde_with::serde_as;
use std::fmt::{self, Display, Formatter};
use types::{Kind, Position, Signature, Types};
use uniplate::Uniplate;

/// A formal is local to a definition, including its result annotation.
#[serde_as]
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct LettingParameter {
    #[serde_as(as = "AsId")]
    pub declaration: DeclarationPtr,
    /// An optional `::` on this parameter.
    pub annotation: Option<DomainPtr>,
    /// Used in a matrix axis, including through other applications.
    pub index_domain: bool,
    /// Used as the operand of `fromSolution`.
    pub variable: bool,
}

/// A supplied argument, or the body of a definition.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Uniplate)]
#[biplate(to=SymbolTablePtr)]
#[biplate(to=Comprehension)]
#[biplate(to=DomainPtr)]
#[biplate(to=Atom)]
#[biplate(to=Reference)]
#[biplate(to=DeclarationPtr)]
#[biplate(to=Name)]
pub enum LettingArgument {
    Value(Expression),
    Domain(DomainPtr),
}

impl LettingArgument {
    /// The declarations used by this argument, skipping ignored arguments
    /// of nested calls and local names bound inside comprehensions.
    pub fn dependencies(&self) -> Vec<Reference> {
        super::categories::letting_dependencies(self, None)
    }

    /// A tuple index supplied as an argument can determine the result type.
    pub fn position(&self) -> Position {
        match self {
            Self::Value(Expression::Atomic(_, Atom::Literal(super::Literal::Int(n)))) => {
                Position::Literal(*n)
            }
            _ => Position::Dynamic,
        }
    }

    /// Distinguish, for example, 3 and the domain int(3).
    pub fn kind(&self) -> Kind {
        match self {
            Self::Value(_) => Kind::Value,
            Self::Domain(_) => Kind::Domain,
        }
    }
}

impl Typeable for LettingArgument {
    fn return_type(&self) -> ReturnType {
        match self {
            Self::Value(e) => e.try_return_type().unwrap_or(ReturnType::Unknown),
            Self::Domain(d) => d.return_type(),
        }
    }
}

impl Display for LettingArgument {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Value(e) => e.fmt(f),
            Self::Domain(d) => d.fmt(f),
        }
    }
}

/// The constraints on the result of a value letting.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ResultAnnotation {
    /// A static type requirement.
    Type(DomainPtr),
    /// A domain membership condition on the value.
    Domain(DomainPtr),
}

/// A definition in the symbol table. Its body is not a rewrite surface.
#[serde_as]
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ParameterisedLetting {
    /// Owns the formals and is the outer scope of any local comprehension.
    #[serde_as(as = "PtrAsInner")]
    pub(crate) scope: SymbolTablePtr,
    pub parameters: Vec<LettingParameter>,
    pub signature: Signature,
    pub body: LettingArgument,
    pub annotation: Option<ResultAnnotation>,
    /// Does an occurrence require the context of a dominance relation?
    pub requires_dominance: bool,
    /// Free declarations and formals used after following nested applications.
    pub(crate) dependencies: Vec<Reference>,
}

impl ParameterisedLetting {
    /// Bind a checked template. Record dependencies before simplifying its body.
    pub fn new(
        scope: SymbolTablePtr,
        parameters: Vec<LettingParameter>,
        signature: Signature,
        body: LettingArgument,
        annotation: Option<ResultAnnotation>,
        requires_dominance: bool,
    ) -> Self {
        let dependencies = super::categories::letting_dependencies(&body, annotation.as_ref());
        Self {
            scope,
            parameters,
            signature,
            body,
            annotation,
            dependencies,
            requires_dominance,
        }
    }

    /// Does substitution retain this argument in the result or its annotation?
    pub fn uses_parameter(&self, index: usize) -> bool {
        self.dependencies
            .iter()
            .any(|dep| self.slot(dep) == Some(index))
    }

    fn capture<'a>(
        &self,
        captures: &'a [LettingArgument],
        r: &Reference,
    ) -> Option<&'a LettingArgument> {
        if captures.is_empty() {
            return None;
        }
        captures.get(self.free().position(|dep| dep.ptr() == r.ptr())?)
    }

    /// Whether applications are domains.
    pub fn is_domain(&self) -> bool {
        matches!(self.body, LettingArgument::Domain(_))
    }

    /// Free references in the stable order used for captured arguments.
    fn free(&self) -> impl Iterator<Item = &Reference> {
        self.dependencies.iter().filter(|r| self.slot(r).is_none())
    }

    /// The slot for this occurrence, using declaration identity even under shadowing.
    pub fn slot(&self, reference: &Reference) -> Option<usize> {
        self.parameters
            .iter()
            .position(|p| &p.declaration == reference.ptr())
    }
}

impl Display for ParameterisedLetting {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        write!(f, "(")?;
        for (i, p) in self.parameters.iter().enumerate() {
            if i != 0 {
                write!(f, ", ")?;
            }
            write!(f, "{}", p.declaration.name())?;
            if let Some(ty) = &p.annotation {
                write!(f, " :: {ty}")?;
            }
        }
        write!(f, ")")?;
        match &self.annotation {
            Some(ResultAnnotation::Type(t)) => write!(f, " :: {t}")?,
            Some(ResultAnnotation::Domain(d)) => write!(f, " : {d}")?,
            None => {}
        }
        if self.is_domain() {
            write!(f, " be domain ")?;
        } else {
            write!(f, " be ")?;
        }
        self.body.fmt(f)
    }
}

/// A call with checked arguments. Follow substitutions of generator bindings,
/// keeping actuals out of the ordinary rewrite traversal. An unused
/// argument need not be defined.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Uniplate)]
#[biplate(to=SymbolTablePtr)]
#[biplate(to=Comprehension)]
#[biplate(to=DomainPtr)]
#[biplate(to=Atom)]
#[biplate(to=Reference)]
#[biplate(to=DeclarationPtr)]
#[biplate(to=Name)]
pub struct LettingApplication {
    /// The declaration resolved at the application site.
    pub function: Reference,
    /// For a module operation the callee is a checked open model or
    /// member body. The arguments supply its free variables.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub module: Option<super::module::Operation>,
    /// In formal parameter order.
    pub arguments: Vec<LettingArgument>,
    /// Captures rebound while moving a call into a different scope. The
    /// original definition stays shared, including any calls in its body.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub captures: Vec<LettingArgument>,
    /// The formal indices of named arguments, in source order.
    pub named: Vec<usize>,
    /// Specialised independently at this occurrence.
    pub result_type: ReturnType,
    /// Index types, from the outermost axis to the innermost.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub result_axes: Vec<ReturnType>,
}

impl LettingApplication {
    /// Inspect the declaration without walking any operands.
    pub(super) fn definition(&self) -> Moo<ParameterisedLetting> {
        self.function
            .ptr()
            .as_parameterised_letting()
            .expect("a letting application refers to a parameterised letting")
    }

    pub(super) fn actual(
        &self,
        def: &ParameterisedLetting,
        r: &Reference,
    ) -> Option<&LettingArgument> {
        if let Some(i) = def.slot(r) {
            return self.arguments.get(i);
        }
        def.capture(&self.captures, r)
    }

    /// Build the appropriate AST node, leaving the definition intact.
    pub fn into_argument(self) -> LettingArgument {
        if self
            .module
            .as_ref()
            .map_or_else(|| self.definition().is_domain(), |op| op.kind.is_domain())
        {
            LettingArgument::Domain(Moo::new(Domain::Unresolved(Moo::new(
                UnresolvedDomain::LettingApplication(Moo::new(self)),
            ))))
        } else {
            LettingArgument::Value(Expression::LettingApplication(
                Metadata::new(),
                Moo::new(self),
            ))
        }
    }

    /// Transform argument expressions without inspecting the definition.
    /// Used when a comprehension replaces a local name by its projection.
    pub fn map_values(&self, mut f: impl FnMut(Expression) -> Expression) -> Moo<Self> {
        let mut instance = self.clone();
        for arg in instance.arguments.iter_mut().chain(&mut instance.captures) {
            if let LettingArgument::Value(value) = arg {
                *value = f(value.clone());
            }
        }
        Moo::new(instance)
    }

    /// An inner call may have been checked with an as yet unknown outer parameter.
    fn specialise(&mut self) {
        // The module body was already checked at these input types.
        if self.module.is_some() {
            return;
        }
        let d = self.definition();
        let mut types = Types::default();
        let (params, result, mut operations) = d
            .signature
            .specialise(&mut types, |i| self.arguments[i].position());
        for (p, arg) in params.iter().zip(&self.arguments) {
            let actual = types.known(arg.return_type());
            types.unify(p.ty, actual);
        }
        if types.resolve_operations(&mut operations).is_ok() {
            self.result_type = types.get(result);
            self.result_axes = types.axes(result);
        }
    }
}

impl Display for LettingApplication {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        if let Some(op) = &self.module {
            return op.fmt(f);
        }
        let d = self.definition();
        write!(f, "{}(", self.function)?;
        let positional = self.arguments.len() - self.named.len();
        for (i, index) in (0..positional)
            .chain(self.named.iter().copied())
            .enumerate()
        {
            if i > 0 {
                write!(f, ", ")?;
            }
            if i >= positional {
                write!(f, "{} be ", d.parameters[index].declaration.name())?;
            }
            self.arguments[index].fmt(f)?;
        }
        write!(f, ")")
    }
}
