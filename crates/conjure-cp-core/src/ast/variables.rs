use std::fmt::Display;

use super::categories::{Category, CategoryOf};
use crate::representation::Representation;
use conjure_cp_core::ast::domains::HasDomain;
use conjure_cp_core::ast::{DomainPtr, ReturnType, Typeable};
use educe::Educe;
use serde::{Deserialize, Serialize};

/// Represents a decision variable within a computational model.
///
/// A `DecisionVariable` has a domain that defines the set of values it can take. The domain could be:
/// - A boolean domain, meaning the variable can only be `true` or `false`.
/// - An integer domain, meaning the variable can only take specific integer values or a range of integers.
///
/// # Fields
/// - `domain`:
///   - Type: `Domain`
///   - Represents the set of possible values that this decision variable can assume. The domain can be a range of integers
///     (IntDomain) or a boolean domain (BoolDomain).
///
/// # Example
///
/// use crate::ast::domains::{DecisionVariable, Domain, Range};
///
/// let bool_var = DecisionVariable::new(Domain::BoolDomain);
/// let int_var = DecisionVariable::new(Domain::IntDomain(vec![Range::Bounded(1, 10)]));
///
/// println!("Boolean Variable: {}", bool_var);
/// println!("Integer Variable: {}", int_var);

#[derive(Clone, Debug, Serialize, Deserialize, Educe)]
#[educe(Hash, PartialEq, Eq)]
pub struct DecisionVariable {
    pub domain: DomainPtr,

    /// Per-element domains for a matrix find, parallel to the flat elements of a components
    /// representation.
    ///
    /// When present, representation instantiation uses these instead of repeating the declared
    /// inner domain. Used by the pre-rewrite domain-tightening pass when a `forAll` over a matrix
    /// of sequences proves a different `|m[i]|` at each index.
    ///
    /// Re-inferred each rewrite, so it is not serialised.
    #[serde(skip)]
    pub element_domains: Option<Vec<DomainPtr>>,

    // use this through [`Declaration`] - in the future, this probably will be stored in
    // declaration / domain, not here.
    #[serde(skip)]
    #[educe(Hash(ignore), PartialEq(ignore))]
    pub(super) representations: Vec<Vec<Box<dyn Representation>>>,
}

impl DecisionVariable {
    pub fn new(domain: DomainPtr) -> DecisionVariable {
        DecisionVariable {
            domain,
            element_domains: None,
            representations: vec![],
        }
    }
}

impl CategoryOf for DecisionVariable {
    fn category_of(&self) -> Category {
        Category::Decision
    }
}

impl Typeable for DecisionVariable {
    fn return_type(&self) -> ReturnType {
        self.domain.return_type()
    }
}

impl HasDomain for DecisionVariable {
    fn domain_of(&self) -> DomainPtr {
        self.domain.clone()
    }
}

impl Display for DecisionVariable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.domain.fmt(f)
    }
}
