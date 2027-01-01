use super::errors::{ReprDownError, ReprError, ReprInitError, ReprInstantiateError, ReprUpError};
use super::stored::ReprRuleStored;
use crate::ast::{
    DeclarationPtr, DomainPtr, Expression, Literal, Metadata, Moo, Name, Reference, SymbolTable,
};
use crate::bug;
use crate::collections::HashMap;
use parking_lot::MappedRwLockReadGuard;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::fmt::Debug;

pub type ReprInstantiateResult<D> = Result<(D, SymbolTable, Vec<Expression>), ReprInstantiateError>;

pub trait ReprDomainLevel {
    type Assignment: ReprAssignment;
    type DeclLevel: ReprDeclLevel<DomainLevel = Self, Assignment = Self::Assignment>;
    const RULE: &'static dyn ReprRuleStored;

    /// Initialise this representation at the domain level.
    /// Returns `Err` if it is not applicable to the given domain.
    fn init(dom: DomainPtr) -> Result<Self, ReprInitError>
    where
        Self: Sized;

    /// Number of assignments admitted by the domains introduced by this representation.
    /// Multiple representation-variable domains are combined as a Cartesian product.
    fn compactness_score(&self) -> usize;

    /// Construct a concrete instance of this representation
    /// Returns:
    /// - The declaration-level representation
    /// - Representation variables to add to the symbol table
    /// - List of structural constraints
    fn instantiate(self, decl: DeclarationPtr) -> ReprInstantiateResult<Self::DeclLevel>;

    /// Given an instance of this representation for some domain, and a value in that domain,
    /// construct the corresponding assignment of representation variables.
    fn down(&self, value: Literal) -> Result<Self::Assignment, ReprDownError>;
}

pub type LookupFn<'a> = Box<dyn Fn(&DeclarationPtr) -> Option<Literal> + 'a>;

pub trait ReprDeclLevel:
    Sized + Clone + Send + Sync + Debug + Serialize + for<'de> Deserialize<'de> + 'static
{
    type Assignment: ReprAssignment;
    type DomainLevel: ReprDomainLevel<DeclLevel = Self, Assignment = Self::Assignment>;
    const RULE: &'static dyn ReprRuleStored;

    /// Convert an instance of this representation back to domain level
    fn to_domain_level(self) -> Self::DomainLevel;

    /// Look up the values of representation variables
    fn lookup_via(&self, lu: &LookupFn<'_>) -> Result<Self::Assignment, ReprUpError>;

    /// Get the list of representation variables, in an arbitrary order
    fn repr_vars(&self) -> VecDeque<DeclarationPtr>;

    /// Given an instance of this representation for some variable, and a value of the variable,
    /// construct the corresponding assignment of representation variables.
    fn down(&self, value: Literal) -> Result<Self::Assignment, ReprDownError> {
        self.clone().to_domain_level().down(value)
    }

    fn lookup(
        &self,
        raw_assignment: &HashMap<Name, Literal>,
    ) -> Result<Self::Assignment, ReprUpError> {
        let lu: LookupFn<'_> =
            Box::new(|decl: &DeclarationPtr| raw_assignment.get(&decl.name()).cloned());
        self.lookup_via(&lu)
    }
}

pub trait ReprAssignment {
    /// Given an assignment of representation variables, construct the corresponding
    /// value of the represented variable
    fn up(self) -> Literal;
}

pub type ReprResult = Result<(SymbolTable, Vec<Expression>), ReprError>;
pub type ReprGetOrInitResult<'a, D, E> =
    Result<(MappedRwLockReadGuard<'a, D>, SymbolTable, Vec<Expression>), E>;

pub trait ReprRule: Send + Sync {
    const NAME: &'static str;
    const SHORT_NAME: &'static str;

    /// This representation's identity.
    fn id() -> super::ReprId {
        super::ReprId::new(Self::NAME, Self::SHORT_NAME)
    }

    const STORED: &'static dyn ReprRuleStored;
    type Assignment: ReprAssignment;
    type DeclLevel: ReprDeclLevel<Assignment = Self::Assignment>;
    type DomainLevel: ReprDomainLevel<DeclLevel = Self::DeclLevel>;

    /// Whether this representation is available when targeting `family`.
    ///
    /// Solver-specific representations -- the SAT integer encodings, say, or the SMT integer
    /// theories -- are only candidates for their own backend. Representations of Essence's
    /// abstract types are solver-independent and keep the default.
    fn applies_to(_family: crate::settings::SolverFamily) -> bool {
        true
    }

    /// Integer encodings share a choice even when applied to a whole SMT matrix.
    fn is_integer_encoding() -> bool {
        false
    }

    fn compactness_score(dom: DomainPtr) -> Result<usize, ReprInitError> {
        Ok(Self::DomainLevel::init(dom)?.compactness_score())
    }

    /// A domain-only probe for representations whose state can be expensive to construct.
    /// Returning `None` retains the full instantiation check.
    fn probe_score(_dom: DomainPtr) -> Result<Option<usize>, ReprInitError> {
        Ok(None)
    }

    fn get_or_init_for(
        decl: &'_ mut DeclarationPtr,
    ) -> ReprGetOrInitResult<'_, Self::DeclLevel, ReprError> {
        let (symbols, constraints) = Self::init_for_if_not_exists(decl)?;
        let state = decl.get_repr::<Self>().unwrap_or_else(|| {
            bug!(
                "just initialised representation `{}` for `{}`, but it was not stored",
                Self::NAME,
                decl
            )
        });
        Ok((state, symbols, constraints))
    }

    fn get_for(decl: &DeclarationPtr) -> Option<MappedRwLockReadGuard<'_, Self::DeclLevel>> {
        decl.get_repr::<Self>()
    }

    /// Check declaration, backend and channelling requirements without allocating state.
    fn domain_for(decl: &DeclarationPtr) -> Result<DomainPtr, ReprError> {
        if let Some(family) = crate::settings::try_current_solver_family()
            && !Self::applies_to(family)
        {
            return Err(ReprInitError::WrongSolverFamily(Self::NAME, family).into());
        }

        if crate::settings::channelling() != crate::settings::Channelling::Yes {
            let existing_rule = decl.reprs().iter().next().map(|(_, state)| state.rule());
            if let Some(existing_rule) = existing_rule
                && existing_rule.id() != Self::id()
            {
                return Err(ReprInstantiateError::ConflictingRepresentation {
                    declaration: decl.clone(),
                    existing: existing_rule.name(),
                    requested: Self::NAME,
                }
                .into());
            }
        }

        let dom = decl
            .domain()
            .ok_or(ReprInstantiateError::NoDomain(decl.clone()))?;
        // Named domain lettings are represented by an unresolved reference in a
        // declaration.  Representation initialisers need the domain behind that
        // reference; preserve genuinely unresolved domains for rules which can
        // handle them directly.
        let dom = dom.resolve().map(Into::into).unwrap_or(dom);

        super::uniform::check_choice(&dom, Self::STORED)?;
        Ok(dom)
    }

    fn init_for(decl: &mut DeclarationPtr) -> ReprResult {
        let dom = Self::domain_for(decl)?;
        let dom_level = Self::DomainLevel::init(dom.clone())?;
        let (state, symbols, mut constraints) = dom_level.instantiate(decl.clone())?;

        // save a copy `decl` so we can acquire a lock on the original
        let decl2 = decl.clone();
        for (_, decl) in decl.reprs().iter() {
            let us = Reference {
                ptr: decl2.clone(),
                repr: Some(Self::STORED),
            };
            let them = Reference {
                ptr: decl2.clone(),
                repr: Some(decl.rule()),
            };
            let eq = Expression::Eq(Metadata::new(), Moo::new(us.into()), Moo::new(them.into()));
            constraints.push(eq);
        }

        // we acquire a write lock here so nothing else beyond this point should touch `decl`
        decl.reprs_mut().put::<Self>(state);
        super::uniform::record_choice(&dom, Self::STORED);
        Ok((symbols, constraints))
    }

    fn init_for_if_not_exists(decl: &mut DeclarationPtr) -> ReprResult {
        if decl.reprs().has::<Self>() {
            return Ok((SymbolTable::default(), Vec::new()));
        }
        Self::init_for(decl)
    }
}
