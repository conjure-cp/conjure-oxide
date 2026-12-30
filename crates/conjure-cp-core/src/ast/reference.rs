use crate::ast::serde::{AsId, HasId};
use crate::representation::types::ReprGetOrInitResult;
use crate::representation::{
    ReferenceReprError, ReprError, ReprRule, ReprRulePtr, ReprSelectError, ReprStateStored,
};
use crate::{ast::DeclarationPtr, bug};
use parking_lot::{MappedRwLockReadGuard, RwLockReadGuard};
use serde::{Deserialize, Serialize};
use serde_with::serde_as;
use std::borrow::Cow;
use std::fmt::{Display, Formatter};
use uniplate::Uniplate;

use super::{
    Atom, DeclarationKind, DomainPtr, Expression, GroundDomain, Literal, Metadata, Moo, Name,
    ReturnType, Typeable,
    categories::{Category, CategoryOf},
    domains::HasDomain,
};

/// A reference to a declaration (variable, parameter, etc.)
///
/// This is a thin wrapper around [`DeclarationPtr`] with two main purposes:
/// 1. Encapsulate the serde pragmas (e.g., serializing as IDs rather than full objects)
/// 2. Enable type-directed traversals of references via uniplate
#[serde_as]
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, Uniplate)]
#[uniplate()]
#[biplate(to=DeclarationPtr)]
#[biplate(to=Name)]
pub struct Reference {
    #[serde_as(as = "AsId")]
    pub ptr: DeclarationPtr,
    pub repr: Option<ReprRulePtr>,
}

/// Which representation can a rule use when this occurrence has no selection?
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReprLookup {
    /// Only an explicit selection on this occurrence permits storage-specific lowering.
    Selected,
    /// A generator may also use the requested representation on its declaration.
    SelectedOrStored,
}

/// Where a reference chain ends. The target keeps its representation and
/// can be inspected without materialising the expression it names.
#[derive(Debug)]
pub enum ResolvedReference<'a> {
    /// A find, including an auxiliary find.
    Decision(Cow<'a, Reference>),
    /// A binding to a literal or a compound expression.
    Value(Cow<'a, Reference>),
    /// A declaration with no current value, e.g. an uninstantiated given.
    Unbound(Cow<'a, Reference>),
}

/// A reference-to-reference chain revisited a declaration.
#[derive(Debug, thiserror::Error)]
#[error("cyclic alias at `{0}`")]
pub struct AliasCycle(Name);

impl<'a> ResolvedReference<'a> {
    /// Keep the terminal declaration, including its selected representation.
    pub fn into_target(self) -> Cow<'a, Reference> {
        match self {
            Self::Decision(r) | Self::Value(r) | Self::Unbound(r) => r,
        }
    }

    /// Materialise the head of a named expression. Leave its operands alone.
    pub fn into_expression(self) -> Expression {
        if let Self::Value(r) = &self
            && let Some(body) = r.resolve_one_binding()
        {
            return body;
        }
        self.into_target().into_owned().into()
    }
}

impl Reference {
    pub fn new(ptr: DeclarationPtr) -> Self {
        Reference { ptr, repr: None }
    }

    pub fn ptr(&self) -> &DeclarationPtr {
        &self.ptr
    }

    pub fn into_ptr(self) -> DeclarationPtr {
        self.ptr
    }

    pub fn name(&self) -> MappedRwLockReadGuard<'_, Name> {
        self.ptr.name()
    }

    pub fn id(&self) -> crate::ast::serde::ObjId {
        self.ptr.id()
    }

    pub fn domain(&self) -> Option<DomainPtr> {
        self.ptr.domain()
    }

    /// Infer the domain from the declaration or its constant value, if available.
    pub fn try_domain_of(&self) -> Option<DomainPtr> {
        self.domain().or_else(|| {
            self.resolve_constant()
                .and_then(|literal| literal.try_domain_of())
        })
    }

    pub fn resolved_domain(&self) -> Option<Moo<GroundDomain>> {
        self.domain()?.resolve().ok()
    }

    /// Select the given representation for this reference, if it is currently unrepresented
    /// and the representation exists for the underlying variable.
    ///
    /// # Errors
    /// - [ReprSelectError::AlreadySelected] if a different representation is already selected for this reference
    /// - [ReprSelectError::DoesNotExist] if the representation does not exist for this variable
    ///
    /// # Returns
    /// State of the initialised representation
    pub fn select_repr<R: ReprRule + ?Sized>(
        &mut self,
    ) -> Result<MappedRwLockReadGuard<'_, R::DeclLevel>, ReprSelectError> {
        drop(self.select_repr_via(R::STORED)?);
        Ok(self.repr_state_as_unchecked::<R>())
    }

    /// Same as [Reference::select_repr], but type-erased
    pub fn select_repr_via(
        &mut self,
        rule: ReprRulePtr,
    ) -> Result<MappedRwLockReadGuard<'_, dyn ReprStateStored>, ReprSelectError> {
        if let Some(repr) = self.repr
            && repr != rule
        {
            return Err(ReprSelectError::AlreadySelected(repr));
        }
        if !self.ptr.reprs().has_repr(rule) {
            return Err(ReprSelectError::DoesNotExist(self.ptr.clone(), rule.name()));
        }
        self.repr = Some(rule);
        Ok(self.repr_state_unchecked())
    }

    /// Same as [Reference::select_or_init_repr], but type-erased
    pub fn select_or_init_repr_via(
        &mut self,
        rule: ReprRulePtr,
    ) -> ReprGetOrInitResult<'_, dyn ReprStateStored, ReferenceReprError> {
        if let Some(repr) = self.repr
            && repr != rule
        {
            return Err(ReprSelectError::AlreadySelected(repr).into());
        }
        self.update_or_init_repr_via(rule).map_err(Into::into)
    }

    /// Select the given representation for this reference, initialising it if necessary.
    /// Will fail if a different representation is already selected.
    ///
    /// # Errors
    /// - [ReprSelectError] if a different representation is already selected for this reference
    /// - [ReprInitError] | [ReprInstantiateError] if the representation could not be initialised
    ///
    /// # Returns
    ///
    /// `(state, symbols, constraints)`
    /// where:
    /// - `state` is an instance of the given representation
    /// - `symbols` are new variables created by the representation
    /// - `constraints` are new top-level constraints created by the representation
    pub fn select_or_init_repr<R: ReprRule + ?Sized>(
        &mut self,
    ) -> ReprGetOrInitResult<'_, R::DeclLevel, ReferenceReprError> {
        let (_, symbols, constraints) = self.select_or_init_repr_via(R::STORED)?;
        let state = self.repr_state_as_unchecked::<R>();
        Ok((state, symbols, constraints))
    }

    /// Select the given representation for this reference, initialising it if necessary.
    /// Will overwrite the existing selection.
    ///
    /// # Errors
    /// - [ReprInitError] | [ReprInstantiateError] if the representation could not be initialised
    ///
    /// # Returns
    ///
    /// `(state, symbols, constraints)`
    /// where:
    /// - `state` is an instance of the given representation
    /// - `symbols` are new variables created by the representation
    /// - `constraints` are new top-level constraints created by the representation
    pub fn update_or_init_repr<R: ReprRule + ?Sized>(
        &mut self,
    ) -> ReprGetOrInitResult<'_, R::DeclLevel, ReprError> {
        let (_, symbols, constraints) = self.update_or_init_repr_via(R::STORED)?;
        let state = self.repr_state_as_unchecked::<R>();
        Ok((state, symbols, constraints))
    }

    /// Same as [Reference::update_or_init_repr], but type-erased
    pub fn update_or_init_repr_via(
        &mut self,
        rule: ReprRulePtr,
    ) -> ReprGetOrInitResult<'_, dyn ReprStateStored, ReprError> {
        let (symbols, constraints) = rule.init_for_if_not_exists(&mut self.ptr)?;
        self.repr = Some(rule);
        let state = self.repr_state_unchecked();
        Ok((state, symbols, constraints))
    }

    /// If this reference has a representation selected, return `(rule, state)`
    /// where
    /// - `rule` is a pointer to the representation rule
    /// - `state` is an instance of that representation
    pub fn get_repr(
        &self,
    ) -> Option<(ReprRulePtr, MappedRwLockReadGuard<'_, dyn ReprStateStored>)> {
        let rule = self.repr?;
        Some((rule, self.repr_state_unchecked()))
    }

    /// If this reference has this specific representation selected, get its state as a concrete type
    pub fn get_repr_as<R: ReprRule + ?Sized>(
        &self,
    ) -> Option<MappedRwLockReadGuard<'_, R::DeclLevel>> {
        if let Some(rule) = self.repr
            && rule == R::STORED
        {
            return Some(self.repr_state_as_unchecked::<R>());
        }
        None
    }

    /// If this reference has a representation selected, return its state, otherwise crash
    fn repr_state_unchecked(&self) -> MappedRwLockReadGuard<'_, dyn ReprStateStored> {
        let rule = self
            .repr
            .unwrap_or_else(|| bug!("`{}` had no representation", self.name()));
        RwLockReadGuard::map(self.ptr.reprs(), |reprs| {
            reprs.get_by_rule(rule).unwrap_or_else(|| {
                bug!(
                    "Representation '{}' was selected for '{}' but its state was not stored!",
                    rule.name(),
                    self.name()
                )
            })
        })
    }

    /// If this reference has this specific representation selected, return its state
    /// as a concrete type, otherwise crash
    fn repr_state_as_unchecked<R: ReprRule + ?Sized>(
        &self,
    ) -> MappedRwLockReadGuard<'_, R::DeclLevel> {
        R::get_for(&self.ptr).unwrap_or_else(|| {
            bug!(
                "`{}` did not have the expected representation `{}`",
                self.name(),
                R::NAME
            )
        })
    }

    /// Follow reference-to-reference bindings, stopping before any computation.
    /// For `letting a be x + 1` and `letting b be a`, resolving b gives
    /// [ResolvedReference::Value] for a. Use [Self::with_alias_body] to inspect x + 1.
    ///
    /// Each step releases its read guard. Quantified bindings change between
    /// evaluations, so only this walk remembers visited declaration identities.
    ///
    /// # Errors
    /// Returns [AliasCycle] if the chain revisits a declaration.
    pub fn resolve(&self) -> Result<ResolvedReference<'_>, AliasCycle> {
        let mut current = Cow::Borrowed(self);
        let mut seen = crate::collections::HashSet::default();
        loop {
            let binding = current.with_one_binding(|body| match body {
                Expression::Atomic(_, Atom::Reference(next)) => Some(next.clone()),
                _ => None,
            });
            match binding {
                Some(Some(next)) => {
                    if !seen.insert(current.id()) {
                        return Err(AliasCycle(current.name().clone()));
                    }
                    current = Cow::Owned(next);
                }
                Some(None) => return Ok(ResolvedReference::Value(current)),
                None if current.ptr().as_find().is_some() => {
                    return Ok(ResolvedReference::Decision(current));
                }
                None => return Ok(ResolvedReference::Unbound(current)),
            }
        }
    }

    /// Inspect the final value binding. Use [Self::resolve] to distinguish a
    /// cycle, a decision variable and an unbound declaration.
    pub fn with_alias_body<T>(&self, inspect: impl FnOnce(&Expression) -> T) -> Option<T> {
        let ResolvedReference::Value(target) = self.resolve().ok()? else {
            return None;
        };
        target.with_one_binding(inspect)
    }

    /// Copy only the immediate binding, for visitors tracking each declaration.
    pub fn resolve_one_binding(&self) -> Option<Expression> {
        self.with_one_binding(Clone::clone)
    }

    /// Inspect a representation behind aliases. A different use-site selection
    /// always takes precedence over storage available on the declaration.
    pub fn with_repr<R: ReprRule, T>(
        &self,
        lookup: ReprLookup,
        inspect: impl FnOnce(&R::DeclLevel) -> T,
    ) -> Option<T> {
        let target = self.resolve().ok()?.into_target();
        let state = match (target.repr, lookup) {
            (None, ReprLookup::SelectedOrStored) => target.ptr().get_repr::<R>()?,
            _ => target.get_repr_as::<R>()?,
        };
        Some(inspect(&state))
    }

    /// Follow aliases to a Boolean formula. Constants and decision variables stay atomic.
    pub fn boolean_formula_letting_body(&self) -> Option<Expression> {
        self.with_alias_body(|body| boolean_formula_letting(body).then(|| body.clone()))
            .flatten()
    }

    /// Inspect one binding. Use [Self::with_alias_body] to follow a chain.
    ///
    /// The declaration is kept read-locked for the duration of `inspect`, allowing callers to ask
    /// questions about large value lettings without cloning them. Quantified declarations may
    /// delegate their value to an expression generator; those are handled here as well.
    pub fn with_one_binding<T>(&self, inspect: impl FnOnce(&Expression) -> T) -> Option<T> {
        if let Some(expr) = self.ptr().as_value_letting() {
            return Some(inspect(&expr));
        }

        let generator = {
            let kind = self.ptr.kind();
            if let DeclarationKind::Quantified(inner) = &*kind {
                inner.generator().cloned()
            } else {
                None
            }
        }?;
        let expr = generator.as_value_letting()?;
        Some(inspect(&expr))
    }

    /// Evaluates this reference to a literal if it resolves to a constant.
    pub fn resolve_constant(&self) -> Option<Literal> {
        self.with_alias_body(super::eval::eval_constant).flatten()
    }

    /// Resolve an alias to a literal or a terminal reference. A direct variable
    /// has no replacement, so that a caller can finish lowering it by name.
    pub fn resolve_atomic(&self) -> Option<Atom> {
        let target = self.resolve().ok()?.into_target();
        if let Some(atom) = target.with_one_binding(|body| match body {
            Expression::Atomic(_, atom) => Some(atom.clone()),
            _ => None,
        }) {
            return atom;
        }
        match target {
            Cow::Borrowed(_) => None,
            Cow::Owned(reference) => Some(Atom::Reference(reference)),
        }
    }
}

/// True when a value-letting body should be read as a boolean formula rather than as an atom.
fn boolean_formula_letting(body: &Expression) -> bool {
    match body {
        Expression::Atomic(_, _) => false,
        other => {
            other.try_return_type() == Some(ReturnType::Bool)
                || matches!(
                    other,
                    Expression::Not(_, _)
                        | Expression::Or(_, _)
                        | Expression::And(_, _)
                        | Expression::Imply(_, _, _)
                        | Expression::Iff(_, _, _)
                        | Expression::Eq(_, _, _)
                        | Expression::Neq(_, _, _)
                        | Expression::Geq(_, _, _)
                        | Expression::Leq(_, _, _)
                        | Expression::Gt(_, _, _)
                        | Expression::Lt(_, _, _)
                        | Expression::FlatIneq(_, _, _, _)
                        | Expression::MinionReify(_, _, _)
                        | Expression::MinionReifyImply(_, _, _)
                )
        }
    }
}

impl From<Reference> for Expression {
    fn from(value: Reference) -> Self {
        Expression::Atomic(Metadata::new(), value.into())
    }
}

impl From<Reference> for Moo<Expression> {
    fn from(value: Reference) -> Self {
        Moo::new(value.into())
    }
}

impl From<DeclarationPtr> for Reference {
    fn from(ptr: DeclarationPtr) -> Self {
        Reference::new(ptr)
    }
}

impl CategoryOf for Reference {
    fn category_of(&self) -> Category {
        self.ptr.category_of()
    }
}

impl Typeable for Reference {
    fn return_type(&self) -> ReturnType {
        match &*self.ptr().kind() {
            DeclarationKind::LettingParameter(ty, _) => return ty.clone(),
            // A literal can tell us the element type even when it
            // has no common domain, e.g. two different alternatives.
            DeclarationKind::QuantifiedExpr(source) => {
                return source.return_type().generator_item();
            }
            _ => {}
        }
        // An inferred domain can lose the element type of an empty
        // collection or the inactive alternatives of a variant.
        // Keep the type supplied at the binding through aliases.
        if let Some(Some(ty)) = self.with_alias_body(|body| match body {
            Expression::TypeAnnotation(_, _, d) => Some(d.return_type()),
            Expression::LettingApplication(_, call) => Some(call.result_type.clone()),
            _ if body.depends_on_application() => Some(body.return_type()),
            _ => None,
        }) {
            return ty;
        }
        let inferred = self.try_domain_of().map(|d| d.return_type());
        if inferred
            .as_ref()
            .is_some_and(|t| !t.named_types().is_empty())
            && let Some(ty) = self.with_alias_body(Typeable::return_type)
        {
            return ty;
        }
        inferred
            .or_else(|| self.with_one_binding(Typeable::return_type))
            .unwrap_or(ReturnType::Unknown)
    }
}

impl HasDomain for Reference {
    fn domain_of(&self) -> DomainPtr {
        self.try_domain_of().unwrap_or_else(|| {
            bug!(
                "reference ({name}) should have a domain",
                name = self.ptr.name()
            )
        })
    }
}

impl Display for Reference {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        self.ptr.name().fmt(f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::Domain;

    #[test]
    fn alias_walk_uses_declaration_identity_and_reads_the_current_binding() {
        let mut a = DeclarationPtr::new_value_letting(Name::user("a"), 1.into());
        let b =
            DeclarationPtr::new_value_letting(Name::user("a"), Reference::new(a.clone()).into());
        let reference = Reference::new(b);
        assert_eq!(reference.resolve_constant(), Some(Literal::Int(1)));
        *a.as_value_letting_mut().unwrap() = reference.clone().into();
        assert!(reference.resolve().is_err());
        assert!(reference.resolve_atomic().is_none());
        assert!(reference.resolve_constant().is_none());
        *a.as_value_letting_mut().unwrap() = 2.into();
        assert_eq!(reference.resolve_constant(), Some(Literal::Int(2)));
        assert_eq!(reference.resolve_atomic(), Some(Atom::Literal(2.into())));
    }

    /// One step observes the intermediate name. Full resolution finds the decision.
    #[test]
    fn resolution_distinguishes_references_from_values() {
        let x = DeclarationPtr::new_find(Name::user("x"), Domain::bool());
        let a =
            DeclarationPtr::new_value_letting(Name::user("a"), Reference::new(x.clone()).into());
        let b = Reference::new(DeclarationPtr::new_value_letting(
            Name::user("b"),
            Reference::new(a.clone()).into(),
        ));
        assert!(
            matches!(b.resolve_one_binding(), Some(Expression::Atomic(_, Atom::Reference(r))) if r.id() == a.id())
        );
        assert!(matches!(b.resolve(), Ok(ResolvedReference::Decision(r)) if r.id() == x.id()));
        assert!(b.with_alias_body(|_| ()).is_none());
        let q = Reference::new(DeclarationPtr::new_quantified(
            Name::user("x"),
            Domain::bool(),
        ));
        assert!(matches!(q.resolve(), Ok(ResolvedReference::Unbound(_))));
    }

    /// A quantified reference observes each new binding of its generator.
    #[test]
    fn resolution_follows_the_current_generator_binding() {
        let mut generator = DeclarationPtr::new_value_letting_with_domain(
            Name::user("i"),
            false.into(),
            Domain::bool(),
        );
        let q = Reference::new(DeclarationPtr::new_quantified_from_generator(&generator).unwrap());
        assert!(matches!(q.resolve(), Ok(ResolvedReference::Value(_))));
        for value in [false, true, false] {
            *generator.as_value_letting_mut().unwrap() = value.into();
            assert_eq!(q.resolve_constant(), Some(Literal::Bool(value)));
        }
    }
}
