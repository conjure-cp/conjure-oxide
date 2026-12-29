use crate::ast::domains::unresolved::EnumVariantVal;
use crate::ast::domains::{
    attrs::{MSetAttr, PartitionAttr, PermutationAttr, SetAttr},
    ground::{FieldGround, GroundDomain},
    int_val::IntVal,
    range::Range,
    unresolved::{FieldUnresolved, UnresolvedDomain},
};
use crate::ast::enumerated::EnumeratedType;
use crate::ast::{
    DeclarationPtr, DomainOpError, Expression, Field, FuncAttr, Literal, Moo, Reference, RelAttr,
    ReturnType, SequenceAttr, Typeable,
};
use crate::collections::{HashSet, HashSetExt};
use itertools::Itertools;
use polyquine::Quine;
use serde::{Deserialize, Serialize};
use std::fmt::{Display, Formatter};
use std::thread_local;
use uniplate::Uniplate;

/// The integer type used in all domain code (int ranges, set sizes, etc)
pub type Int = i32;

/// Default lower bound used when a finite solver needs bounds for an unbounded integer.
///
/// One greater than [`i32::MIN`] so the magnitude of `OXIDE_INT_MIN` is representable as a
/// positive [`i32`].
pub const OXIDE_INT_MIN: Int = Int::MIN + 1;

/// Default upper bound used when a finite solver needs bounds for an unbounded integer.
pub const OXIDE_INT_MAX: Int = Int::MAX;

pub type DomainPtr = Moo<Domain>;

impl DomainPtr {
    /// This domain with `representation` as its top-level representation preference.
    ///
    /// Domains that cannot carry a preference are returned unchanged.
    pub fn with_representation_preference(&self, representation: &str) -> DomainPtr {
        let mut domain = self.clone();
        Moo::make_mut(&mut domain).set_representation_preference(representation);
        domain
    }

    pub fn resolve(&self) -> Result<Moo<GroundDomain>, DomainOpError> {
        self.as_ref().resolve()
    }

    /// Convenience method to take [Domain::union] of the [Domain]s behind two [DomainPtr]s
    /// and wrap the result in a new [DomainPtr].
    pub fn union(&self, other: &DomainPtr) -> Result<DomainPtr, DomainOpError> {
        self.as_ref().union(other.as_ref()).map(DomainPtr::new)
    }

    /// Convenience method to take [Domain::intersect] of the [Domain]s behind two [DomainPtr]s
    /// and wrap the result in a new [DomainPtr].
    pub fn intersect(&self, other: &DomainPtr) -> Result<DomainPtr, DomainOpError> {
        self.as_ref().intersect(other.as_ref()).map(DomainPtr::new)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Quine, Uniplate)]
#[biplate(to=DomainPtr)]
#[biplate(to=GroundDomain)]
#[biplate(to=UnresolvedDomain)]
#[biplate(to=Expression)]
#[biplate(to=Reference)]
#[biplate(to=IntVal)]
#[path_prefix(conjure_cp::ast)]
/// Variants are ordered from fully resolved to unresolved; keep broad matches in this order.
pub enum Domain {
    /// A fully resolved domain
    Ground(Moo<GroundDomain>),
    /// A domain which may contain references
    Unresolved(Moo<UnresolvedDomain>),
}

/// Types that have a [`Domain`].
pub trait HasDomain {
    /// Gets the [`Domain`] of `self`.
    fn domain_of(&self) -> DomainPtr;
}

impl<T: HasDomain> Typeable for T {
    fn return_type(&self) -> ReturnType {
        self.domain_of().return_type()
    }
}

// Domain::Bool is completely static, so reuse the same chunk of memory
// for all bool domains to avoid many small memory allocations
thread_local! {
    static BOOL_DOMAIN: DomainPtr =
        Moo::new(Domain::Ground(Moo::new(GroundDomain::Bool)));
}

impl Domain {
    /// Whether a domain has finite bounds, even when its endpoints depend on parameters.
    pub fn has_finite_bounds(&self) -> bool {
        let converted;
        let domain = match self {
            Domain::Unresolved(domain) => domain.as_ref(),
            Domain::Ground(domain) => {
                if let GroundDomain::Int(ranges, _) = domain.as_ref() {
                    return ranges.iter().all(Range::is_finite);
                }
                let Some(value) = UnresolvedDomain::from_ground(domain) else {
                    return true; // Booleans, enums, unnamed types and empty domains.
                };
                converted = value;
                &converted
            }
        };
        let zero_max = |size: &Range<IntVal>| matches!(size.high(), Some(IntVal::Const(0)));
        let empty = |d: &DomainPtr| d.resolve().is_ok_and(|d| d.is_known_empty());
        let only_empty = || {
            self.resolve()
                .is_ok_and(|d| d.sole_empty_collection().is_some())
        };
        match domain {
            UnresolvedDomain::Int(ranges, _) => ranges.iter().all(Range::is_finite),
            UnresolvedDomain::IntFromValues(_)
            | UnresolvedDomain::EnumeratedType(_, _)
            | UnresolvedDomain::UnnamedType(_) => true,
            UnresolvedDomain::Tuple(fields, _) => {
                fields.iter().all(|d| d.has_finite_bounds()) || fields.iter().any(empty)
            }
            UnresolvedDomain::Record(fields, _) => {
                fields.iter().all(|field| field.value.has_finite_bounds())
                    || fields.iter().any(|field| empty(&field.value))
            }
            UnresolvedDomain::Variant(fields, _) => {
                fields.iter().all(|field| field.value.has_finite_bounds())
            }
            UnresolvedDomain::Matrix(inner, indices, _) => {
                indices.iter().all(|d| d.has_finite_bounds())
                    && (inner.has_finite_bounds() || indices.iter().any(empty))
            }
            UnresolvedDomain::Set(attrs, inner) => {
                zero_max(&attrs.size) || inner.has_finite_bounds()
            }
            UnresolvedDomain::MSet(attrs, inner) => {
                empty(inner)
                    || ((zero_max(&attrs.size) || zero_max(&attrs.occurrence)) && only_empty())
                    || ((attrs.size.high().is_some() || attrs.occurrence.high().is_some())
                        && inner.has_finite_bounds())
            }
            UnresolvedDomain::Sequence(attrs, inner) => {
                empty(inner)
                    || (zero_max(&attrs.size) && only_empty())
                    || ((attrs.size.high().is_some()
                        || matches!(
                            attrs.jectivity,
                            crate::ast::JectivityAttr::Injective
                                | crate::ast::JectivityAttr::Bijective
                        ))
                        && inner.has_finite_bounds())
            }
            UnresolvedDomain::Function(_, from, to) => {
                (from.has_finite_bounds() && to.has_finite_bounds()) || only_empty()
            }
            UnresolvedDomain::Relation(attrs, fields) => {
                (zero_max(&attrs.size) && attrs.binary.is_empty())
                    || fields.iter().all(|d| d.has_finite_bounds())
            }
            UnresolvedDomain::Partition(_, inner) | UnresolvedDomain::Permutation(_, inner) => {
                inner.has_finite_bounds()
            }
            UnresolvedDomain::LettingApplication(call) => call
                .try_expand_domain()
                .is_some_and(|d| d.has_finite_bounds()),
            UnresolvedDomain::Reference(reference) => reference
                .domain()
                .is_some_and(|domain| domain.has_finite_bounds()),
        }
    }

    /// Create a new boolean domain and return a pointer to it.
    /// Boolean domains are always ground (see [GroundDomain::Bool]).
    pub fn bool() -> DomainPtr {
        BOOL_DOMAIN.with(Clone::clone)
    }

    /// Create a new empty domain of the given type and return a pointer to it.
    /// Empty domains are always ground (see [GroundDomain::Empty]).
    pub fn empty(ty: ReturnType) -> DomainPtr {
        Moo::new(Domain::Ground(Moo::new(GroundDomain::Empty(ty))))
    }

    /// Create a new int domain with the given ranges.
    /// If the ranges are all ground, the variant will be [GroundDomain::Int].
    /// Otherwise, it will be [UnresolvedDomain::Int].
    pub fn int<T>(ranges: Vec<T>) -> DomainPtr
    where
        T: Into<Range<IntVal>> + TryInto<Range<Int>> + Clone,
    {
        if let Ok(int_rngs) = ranges
            .iter()
            .cloned()
            .map(TryInto::try_into)
            .collect::<Result<Vec<_>, _>>()
        {
            return Domain::int_ground(int_rngs);
        }
        let unresolved_rngs: Vec<Range<IntVal>> = ranges.into_iter().map(Into::into).collect();
        Moo::new(Domain::Unresolved(Moo::new(UnresolvedDomain::Int(
            unresolved_rngs,
            None,
        ))))
    }

    /// Creates an integer domain holding the values of a collection, as in `int([i | i <- nums])`.
    ///
    /// Resolves to the concrete values once the collection can be evaluated, which for a
    /// collection built from `given`s is after instantiation.
    pub fn int_from_values(values: Expression) -> DomainPtr {
        // Evaluate now when the collection is already constant. Leaving it as an expression means
        // re-evaluating it on every domain query during rewriting, which is ruinous: `domain_or_init`
        // runs per node per rule attempt.
        if let Some(ranges) = int_ranges_from_constant_collection(&values) {
            return Domain::int_ground(ranges);
        }

        Moo::new(Domain::Unresolved(Moo::new(
            UnresolvedDomain::IntFromValues(Moo::new(values)),
        )))
    }

    /// Create a new ground integer domain with the given ranges
    pub fn int_ground(ranges: Vec<Range<Int>>) -> DomainPtr {
        let rngs = Range::squeeze(&ranges);
        Moo::new(Domain::Ground(Moo::new(GroundDomain::Int(rngs, None))))
    }

    /// Create a new set domain with the given element domain and attributes.
    /// If the element domain and the attributes are ground, the variant
    /// will be [GroundDomain::Set]. Otherwise, it will be [UnresolvedDomain::Set].
    pub fn set<T>(attr: T, inner_dom: DomainPtr) -> DomainPtr
    where
        T: Into<SetAttr<IntVal>> + TryInto<SetAttr<Int>> + Clone,
    {
        if let Domain::Ground(gd) = inner_dom.as_ref()
            && let Ok(int_attr) = attr.clone().try_into()
        {
            return Moo::new(Domain::Ground(Moo::new(GroundDomain::Set(
                int_attr,
                gd.clone(),
            ))));
        }
        Moo::new(Domain::Unresolved(Moo::new(UnresolvedDomain::Set(
            attr.into(),
            inner_dom,
        ))))
    }

    /// Create a new multiset domain with the given element domain and attributes
    pub fn mset<T>(attr: T, inner_dom: DomainPtr) -> DomainPtr
    where
        T: Into<MSetAttr<IntVal>> + TryInto<MSetAttr<Int>> + Clone,
    {
        if let Domain::Ground(gd) = inner_dom.as_ref()
            && let Ok(int_attr) = attr.clone().try_into()
        {
            return Moo::new(Domain::Ground(Moo::new(GroundDomain::MSet(
                int_attr,
                gd.clone(),
            ))));
        }
        Moo::new(Domain::Unresolved(Moo::new(UnresolvedDomain::MSet(
            attr.into(),
            inner_dom,
        ))))
    }

    /// Create a new matrix domain with the given element domain and index domains.
    /// If the given domains are all ground, the variant will be [GroundDomain::Matrix].
    /// Otherwise, it will be [UnresolvedDomain::Matrix].
    pub fn matrix(inner_dom: DomainPtr, idx_doms: Vec<DomainPtr>) -> DomainPtr {
        if let Domain::Ground(gd) = inner_dom.as_ref()
            && let Some(idx_gds) = as_grounds(&idx_doms)
        {
            return Moo::new(Domain::Ground(Moo::new(GroundDomain::Matrix(
                gd.clone(),
                idx_gds,
                None,
            ))));
        }
        Moo::new(Domain::Unresolved(Moo::new(UnresolvedDomain::Matrix(
            inner_dom, idx_doms, None,
        ))))
    }

    /// Create a new tuple domain with the given element domains.
    /// If the given domains are all ground, the variant will be [GroundDomain::Tuple].
    /// Otherwise, it will be [UnresolvedDomain::Tuple].
    pub fn tuple(inner_doms: Vec<DomainPtr>) -> DomainPtr {
        if let Some(inner_gds) = as_grounds(&inner_doms) {
            return Moo::new(Domain::Ground(Moo::new(GroundDomain::Tuple(
                inner_gds, None,
            ))));
        }
        Moo::new(Domain::Unresolved(Moo::new(UnresolvedDomain::Tuple(
            inner_doms, None,
        ))))
    }

    /// Create a new tuple domain with the given entries.
    /// If the entries are all ground, the variant will be [GroundDomain::Record].
    /// Otherwise, it will be [UnresolvedDomain::Record].
    pub fn record(entries: Vec<Field<DomainPtr>>) -> DomainPtr {
        if let Ok(entries_gds) = entries.iter().cloned().map(TryInto::try_into).try_collect() {
            return Moo::new(Domain::Ground(Moo::new(GroundDomain::Record(
                entries_gds,
                None,
            ))));
        }
        Moo::new(Domain::Unresolved(Moo::new(UnresolvedDomain::Record(
            entries, None,
        ))))
    }

    /// Keep a domain letting or enum parameter linked to its declaration until instantiation.
    pub fn reference(ptr: DeclarationPtr) -> Option<DomainPtr> {
        if !matches!(
            &*ptr.kind(),
            crate::ast::DeclarationKind::DomainLetting(_)
                | crate::ast::DeclarationKind::EnumeratedType(_)
                | crate::ast::DeclarationKind::LettingParameter(..)
        ) {
            return None;
        }
        Some(Moo::new(Domain::Unresolved(Moo::new(
            UnresolvedDomain::Reference(Reference::new(ptr)),
        ))))
    }

    /// Create a new multiset domain with the given element domain and attributes
    pub fn partition<T>(attr: T, inner_dom: DomainPtr) -> DomainPtr
    where
        T: Into<PartitionAttr<IntVal>> + TryInto<PartitionAttr<Int>> + Clone,
    {
        if let Domain::Ground(gd) = inner_dom.as_ref()
            && let Ok(int_attr) = attr.clone().try_into()
        {
            return Moo::new(Domain::Ground(Moo::new(GroundDomain::Partition(
                int_attr,
                gd.clone(),
            ))));
        }
        Moo::new(Domain::Unresolved(Moo::new(UnresolvedDomain::Partition(
            attr.into(),
            inner_dom,
        ))))
    }

    /// Create a new permutation domain with the given element domain and attributes
    pub fn permutation<T>(attr: T, inner_dom: DomainPtr) -> DomainPtr
    where
        T: Into<PermutationAttr<IntVal>> + TryInto<PermutationAttr<Int>> + Clone,
    {
        if let Domain::Ground(gd) = inner_dom.as_ref()
            && let Ok(int_attr) = attr.clone().try_into()
        {
            return Moo::new(Domain::Ground(Moo::new(GroundDomain::Permutation(
                int_attr,
                gd.clone(),
            ))));
        }
        Moo::new(Domain::Unresolved(Moo::new(UnresolvedDomain::Permutation(
            attr.into(),
            inner_dom,
        ))))
    }

    /// Create a new function domain
    pub fn function<T>(attrs: T, dom: DomainPtr, cdom: DomainPtr) -> DomainPtr
    where
        T: Into<FuncAttr<IntVal>> + TryInto<FuncAttr<Int>> + Clone,
    {
        if let Ok(attrs_gd) = attrs.clone().try_into()
            && let Some(dom_gd) = dom.as_ground()
            && let Some(cdom_gd) = cdom.as_ground()
        {
            return Moo::new(Domain::Ground(Moo::new(GroundDomain::Function(
                attrs_gd,
                Moo::new(dom_gd.clone()),
                Moo::new(cdom_gd.clone()),
            ))));
        }

        Moo::new(Domain::Unresolved(Moo::new(UnresolvedDomain::Function(
            attrs.into(),
            dom,
            cdom,
        ))))
    }

    /// Create a new variant domain with the given entries.
    /// If the entries are all ground, the variant will be [GroundDomain::Variant].
    /// Otherwise, it will be [UnresolvedDomain::Variant].
    pub fn variant(entries: Vec<Field<DomainPtr>>) -> DomainPtr {
        if let Ok(entries_gds) = entries.iter().cloned().map(TryInto::try_into).try_collect() {
            return Moo::new(Domain::Ground(Moo::new(GroundDomain::Variant(
                entries_gds,
                None,
            ))));
        }
        Moo::new(Domain::Unresolved(Moo::new(UnresolvedDomain::Variant(
            entries, None,
        ))))
    }

    /// Create a new relation domain
    /// If the entries are all ground, the variant will be [GroundDomain::Relation].
    /// Otherwise, it will be [UnresolvedDomain::Relation].
    pub fn relation<T>(attrs: T, inner_doms: Vec<DomainPtr>) -> DomainPtr
    where
        T: Into<RelAttr<IntVal>> + TryInto<RelAttr<Int>> + Clone,
    {
        if let Ok(attrs_gd) = attrs.clone().try_into()
            && let Some(doms_gd) = as_grounds(&inner_doms)
        {
            return Moo::new(Domain::Ground(Moo::new(GroundDomain::Relation(
                attrs_gd, doms_gd,
            ))));
        }

        Moo::new(Domain::Unresolved(Moo::new(UnresolvedDomain::Relation(
            attrs.into(),
            inner_doms,
        ))))
    }

    /// Create a new Sequence domain
    pub fn sequence<T>(attr: T, inner_dom: DomainPtr) -> DomainPtr
    where
        T: Into<SequenceAttr<IntVal>> + TryInto<SequenceAttr<Int>> + Clone,
    {
        if let Domain::Ground(gd) = inner_dom.as_ref()
            && let Ok(int_attr) = attr.clone().try_into()
        {
            return Moo::new(Domain::Ground(Moo::new(GroundDomain::Sequence(
                int_attr,
                gd.clone(),
            ))));
        }
        Moo::new(Domain::Unresolved(Moo::new(UnresolvedDomain::Sequence(
            attr.into(),
            inner_dom,
        ))))
    }

    /// Create a new enumerated type domain
    pub fn enumerated_ground(ty: Moo<EnumeratedType>, ranges: Vec<Range<u32>>) -> DomainPtr {
        Moo::new(Domain::Ground(Moo::new(GroundDomain::EnumeratedType(
            ty, ranges,
        ))))
    }

    /// Create a new enumerated type domain
    pub fn enumerated(ty: Moo<EnumeratedType>, ranges: Vec<Range<EnumVariantVal>>) -> DomainPtr {
        Moo::new(Domain::Unresolved(Moo::new(
            UnresolvedDomain::EnumeratedType(ty, ranges),
        )))
    }

    /// If this domain is ground, return a [Moo] to the underlying [GroundDomain].
    /// Otherwise, try to resolve it; Return None if this is not yet possible.
    /// Domains which contain references to givens cannot be resolved until these
    /// givens are substituted for their concrete values.
    pub fn resolve(&self) -> Result<Moo<GroundDomain>, DomainOpError> {
        match self {
            Domain::Ground(gd) => Ok(gd.clone()),
            Domain::Unresolved(ud) => ud.resolve().map(Moo::new),
        }
    }

    /// If this domain is already ground, return a reference to the underlying [GroundDomain].
    /// Otherwise, return None. This method does NOT perform any resolution.
    /// See also: [Domain::resolve].
    pub fn as_ground(&self) -> Option<&GroundDomain> {
        match self {
            Domain::Ground(gd) => Some(gd.as_ref()),
            _ => None,
        }
    }

    /// If this domain is already ground, return a mutable reference to the underlying [GroundDomain].
    /// Otherwise, return None. This method does NOT perform any resolution.
    pub fn as_ground_mut(&mut self) -> Option<&mut GroundDomain> {
        match self {
            Domain::Ground(gd) => Some(Moo::<GroundDomain>::make_mut(gd)),
            _ => None,
        }
    }

    /// If this domain is unresolved, return a reference to the underlying [UnresolvedDomain].
    pub fn as_unresolved(&self) -> Option<&UnresolvedDomain> {
        match self {
            Domain::Unresolved(ud) => Some(ud.as_ref()),
            _ => None,
        }
    }

    /// If this domain is unresolved, return a mutable reference to the underlying [UnresolvedDomain].
    pub fn as_unresolved_mut(&mut self) -> Option<&mut UnresolvedDomain> {
        match self {
            Domain::Unresolved(ud) => Some(Moo::<UnresolvedDomain>::make_mut(ud)),
            _ => None,
        }
    }

    /// If this is [GroundDomain::Empty(ty)], get a reference to the return type `ty`
    pub fn as_dom_empty(&self) -> Option<&ReturnType> {
        if let Some(GroundDomain::Empty(ty)) = self.as_ground() {
            return Some(ty);
        }
        None
    }

    /// If this is [GroundDomain::Empty(ty)], get a mutable reference to the return type `ty`
    pub fn as_dom_empty_mut(&mut self) -> Option<&mut ReturnType> {
        if let Some(GroundDomain::Empty(ty)) = self.as_ground_mut() {
            return Some(ty);
        }
        None
    }

    /// True if this is [GroundDomain::Bool]
    pub fn is_bool(&self) -> bool {
        self.return_type() == ReturnType::Bool
    }

    /// True if this is a [GroundDomain::Int] or an [UnresolvedDomain::Int]
    pub fn is_int(&self) -> bool {
        self.return_type() == ReturnType::Int
    }

    /// Integer ranges, following domain lettings and preserving symbolic bounds.
    pub fn as_int(&self) -> Option<Vec<Range<IntVal>>> {
        self.with_domain_lettings(|domain| {
            if let Some(GroundDomain::Int(ranges, _)) = domain.as_ground() {
                return Some(ranges.iter().cloned().map(Into::into).collect());
            }
            let UnresolvedDomain::Int(ranges, _) = domain.as_unresolved()? else {
                return None;
            };
            Some(ranges.clone())
        })
    }

    /// If this is an int domain, get a mutable reference to its ranges.
    /// The domain always becomes [UnresolvedDomain::Int] after this operation.
    pub fn as_int_mut(&mut self) -> Option<&mut Vec<Range<IntVal>>> {
        // We're "upcasting" ground ranges (Range<Int>) to the more general
        // Range<IntVal>, which may contain references or expressions.
        // We know that for now they are still ground, but we're giving the user a mutable
        // reference, so they can overwrite the ranges with values that aren't ground.
        // So, the entire domain has to become non-ground as well.
        if let Some(GroundDomain::Int(rngs_gds, representation)) = self.as_ground() {
            let rngs: Vec<Range<IntVal>> = rngs_gds.iter().cloned().map(|r| r.into()).collect();
            *self = Domain::Unresolved(Moo::new(UnresolvedDomain::Int(
                rngs,
                representation.clone(),
            )))
        }

        if let Some(UnresolvedDomain::Int(rngs, _)) = self.as_unresolved_mut() {
            return Some(rngs);
        }
        None
    }

    /// If this is a [GroundDomain::Int(rngs)], get an immutable reference to rngs.
    pub fn as_int_ground(&self) -> Option<&Vec<Range<Int>>> {
        if let Some(GroundDomain::Int(rngs, _)) = self.as_ground() {
            return Some(rngs);
        }
        None
    }

    /// If this is a [GroundDomain::Int(rngs)], get an immutable reference to rngs.
    pub fn as_int_ground_mut(&mut self) -> Option<&mut Vec<Range<Int>>> {
        if let Some(GroundDomain::Int(rngs, _)) = self.as_ground_mut() {
            return Some(rngs);
        }
        None
    }

    /// Get a matrix's element and index domains, following domain lettings
    /// without requiring the sizes of the axes to be known.
    pub fn as_matrix(&self) -> Option<(DomainPtr, Vec<DomainPtr>)> {
        self.with_domain_lettings(|domain| {
            if let Some(GroundDomain::Matrix(inner, axes, _)) = domain.as_ground() {
                return Some((inner.into(), axes.iter().map(Into::into).collect()));
            }
            let UnresolvedDomain::Matrix(inner, axes, _) = domain.as_unresolved()? else {
                return None;
            };
            Some((inner.clone(), axes.clone()))
        })
    }

    /// If this is a matrix domain, get mutable references to its element
    /// domain and its vector of index domains.
    /// The domain always becomes [UnresolvedDomain::Matrix] after this operation.
    pub fn as_matrix_mut(&mut self) -> Option<(&mut DomainPtr, &mut Vec<DomainPtr>)> {
        // "upcast" the entire domain to UnresolvedDomain
        // See [Domain::as_dom_int_mut] for an explanation of why this is necessary
        if let Some(GroundDomain::Matrix(inner_dom_gd, idx_doms_gds, representation)) =
            self.as_ground()
        {
            let inner_dom: DomainPtr = inner_dom_gd.clone().into();
            let idx_doms: Vec<DomainPtr> = idx_doms_gds.iter().cloned().map(|d| d.into()).collect();
            *self = Domain::Unresolved(Moo::new(UnresolvedDomain::Matrix(
                inner_dom,
                idx_doms,
                representation.clone(),
            )));
        }

        if let Some(UnresolvedDomain::Matrix(inner_dom, idx_doms, _)) = self.as_unresolved_mut() {
            return Some((inner_dom, idx_doms));
        }
        None
    }

    /// If this is a [GroundDomain::Matrix], get immutable references to its element and index domains
    pub fn as_matrix_ground(&self) -> Option<(&Moo<GroundDomain>, &Vec<Moo<GroundDomain>>)> {
        if let Some(GroundDomain::Matrix(inner_dom, idx_doms, _)) = self.as_ground() {
            return Some((inner_dom, idx_doms));
        }
        None
    }

    /// If this is a [GroundDomain::Matrix], get mutable references to its element and index domains
    pub fn as_matrix_ground_mut(
        &mut self,
    ) -> Option<(&mut Moo<GroundDomain>, &mut Vec<Moo<GroundDomain>>)> {
        if let Some(GroundDomain::Matrix(inner_dom, idx_doms, _)) = self.as_ground_mut() {
            return Some((inner_dom, idx_doms));
        }
        None
    }

    /// If this is a set domain, get its attributes and a pointer to its element domain.
    pub fn as_set(&self) -> Option<(SetAttr<IntVal>, DomainPtr)> {
        if let Some(GroundDomain::Set(attr, inner_dom)) = self.as_ground() {
            return Some((attr.clone().into(), inner_dom.clone().into()));
        }
        if let Some(UnresolvedDomain::Set(attr, inner_dom)) = self.as_unresolved() {
            return Some((attr.clone(), inner_dom.clone()));
        }
        None
    }

    /// If this is a set domain, get mutable reference to its attributes and element domain.
    /// The domain always becomes [UnresolvedDomain::Set] after this operation.
    pub fn as_set_mut(&mut self) -> Option<(&mut SetAttr<IntVal>, &mut DomainPtr)> {
        if let Some(GroundDomain::Set(attr_gd, inner_dom_gd)) = self.as_ground() {
            let attr: SetAttr<IntVal> = attr_gd.clone().into();
            let inner_dom = inner_dom_gd.clone().into();
            *self = Domain::Unresolved(Moo::new(UnresolvedDomain::Set(attr, inner_dom)));
        }

        if let Some(UnresolvedDomain::Set(attr, inner_dom)) = self.as_unresolved_mut() {
            return Some((attr, inner_dom));
        }
        None
    }

    /// If this is a [GroundDomain::Set], get immutable references to its attributes and inner domain
    pub fn as_set_ground(&self) -> Option<(&SetAttr<Int>, &Moo<GroundDomain>)> {
        if let Some(GroundDomain::Set(attr, inner_dom)) = self.as_ground() {
            return Some((attr, inner_dom));
        }
        None
    }

    /// If this is a [GroundDomain::Set], get mutable references to its attributes and inner domain
    pub fn as_set_ground_mut(&mut self) -> Option<(&mut SetAttr<Int>, &mut Moo<GroundDomain>)> {
        if let Some(GroundDomain::Set(attr, inner_dom)) = self.as_ground_mut() {
            return Some((attr, inner_dom));
        }
        None
    }

    /// User-specified representation preference on this domain, if any (Essence short name).
    ///
    /// For set, multiset, and sequence domains this is the optional name in
    /// `set (representation packed) of …` / `mset (representation repetition) of …`. Nested
    /// preferences on element domains are not returned here; only the preference attached to
    /// this domain node.
    pub fn representation_preference(&self) -> Option<&str> {
        match self {
            Domain::Ground(gd) => match gd.as_ref() {
                GroundDomain::Int(_, representation)
                | GroundDomain::Tuple(_, representation)
                | GroundDomain::Record(_, representation)
                | GroundDomain::Variant(_, representation)
                | GroundDomain::Matrix(_, _, representation) => representation.as_deref(),
                GroundDomain::Set(attr, _) => attr.representation.as_deref(),
                GroundDomain::MSet(attr, _) => attr.representation.as_deref(),
                GroundDomain::Sequence(attr, _) => attr.representation.as_deref(),
                GroundDomain::Function(attr, _, _) => attr.representation.as_deref(),
                GroundDomain::Relation(attr, _) => attr.representation.as_deref(),
                GroundDomain::Partition(attr, _) => attr.representation.as_deref(),
                GroundDomain::Permutation(attr, _) => attr.representation.as_deref(),
                GroundDomain::Empty(_)
                | GroundDomain::Bool
                | GroundDomain::EnumeratedType(_, _)
                | GroundDomain::UnnamedType(_) => None,
            },
            Domain::Unresolved(ud) => match ud.as_ref() {
                UnresolvedDomain::Int(_, representation)
                | UnresolvedDomain::Tuple(_, representation)
                | UnresolvedDomain::Record(_, representation)
                | UnresolvedDomain::Variant(_, representation)
                | UnresolvedDomain::Matrix(_, _, representation) => representation.as_deref(),
                UnresolvedDomain::Set(attr, _) => attr.representation.as_deref(),
                UnresolvedDomain::MSet(attr, _) => attr.representation.as_deref(),
                UnresolvedDomain::Sequence(attr, _) => attr.representation.as_deref(),
                UnresolvedDomain::Function(attr, _, _) => attr.representation.as_deref(),
                UnresolvedDomain::Relation(attr, _) => attr.representation.as_deref(),
                UnresolvedDomain::Partition(attr, _) => attr.representation.as_deref(),
                UnresolvedDomain::Permutation(attr, _) => attr.representation.as_deref(),
                UnresolvedDomain::IntFromValues(_)
                | UnresolvedDomain::LettingApplication(_)
                | UnresolvedDomain::Reference(_)
                | UnresolvedDomain::EnumeratedType(_, _)
                | UnresolvedDomain::UnnamedType(_) => None,
            },
        }
    }

    /// Set the top-level representation preference of this domain, if its kind can carry one.
    pub fn set_representation_preference(&mut self, representation: &str) {
        let representation = Some(representation.to_owned());
        match self {
            Domain::Ground(gd) => match Moo::make_mut(gd) {
                GroundDomain::Int(_, preference)
                | GroundDomain::Tuple(_, preference)
                | GroundDomain::Record(_, preference)
                | GroundDomain::Variant(_, preference)
                | GroundDomain::Matrix(_, _, preference) => *preference = representation,
                GroundDomain::Set(attr, _) => attr.representation = representation,
                GroundDomain::MSet(attr, _) => attr.representation = representation,
                GroundDomain::Sequence(attr, _) => attr.representation = representation,
                GroundDomain::Function(attr, _, _) => attr.representation = representation,
                GroundDomain::Relation(attr, _) => attr.representation = representation,
                GroundDomain::Partition(attr, _) => attr.representation = representation,
                GroundDomain::Permutation(attr, _) => attr.representation = representation,
                GroundDomain::Empty(_)
                | GroundDomain::Bool
                | GroundDomain::EnumeratedType(_, _)
                | GroundDomain::UnnamedType(_) => {}
            },
            Domain::Unresolved(ud) => match Moo::make_mut(ud) {
                UnresolvedDomain::Int(_, preference)
                | UnresolvedDomain::Tuple(_, preference)
                | UnresolvedDomain::Record(_, preference)
                | UnresolvedDomain::Variant(_, preference)
                | UnresolvedDomain::Matrix(_, _, preference) => *preference = representation,
                UnresolvedDomain::Set(attr, _) => attr.representation = representation,
                UnresolvedDomain::MSet(attr, _) => attr.representation = representation,
                UnresolvedDomain::Sequence(attr, _) => attr.representation = representation,
                UnresolvedDomain::Function(attr, _, _) => attr.representation = representation,
                UnresolvedDomain::Relation(attr, _) => attr.representation = representation,
                UnresolvedDomain::Partition(attr, _) => attr.representation = representation,
                UnresolvedDomain::Permutation(attr, _) => attr.representation = representation,
                UnresolvedDomain::IntFromValues(_)
                | UnresolvedDomain::LettingApplication(_)
                | UnresolvedDomain::Reference(_)
                | UnresolvedDomain::EnumeratedType(_, _)
                | UnresolvedDomain::UnnamedType(_) => {}
            },
        }
    }

    /// Whether any representation preference appears anywhere in this domain tree.
    pub fn has_representation_preference(&self) -> bool {
        if self.representation_preference().is_some() {
            return true;
        }
        match self {
            Domain::Ground(gd) => gd.has_representation_preference(),
            Domain::Unresolved(ud) => ud.has_representation_preference(),
        }
    }

    /// Format this domain in Essence type style (`int`, `set (representation packed) of int`, …),
    /// omitting size attributes and integer ranges.
    pub fn as_type_string(&self) -> String {
        match self {
            Domain::Ground(gd) => gd.as_type_string(),
            Domain::Unresolved(ud) => ud.as_type_string(),
        }
    }

    /// If this is a mset domain, get its attributes and a pointer to its element domain.
    pub fn as_mset(&self) -> Option<(MSetAttr<IntVal>, DomainPtr)> {
        if let Some(GroundDomain::MSet(attr, inner_dom)) = self.as_ground() {
            return Some((attr.clone().into(), inner_dom.clone().into()));
        }
        if let Some(UnresolvedDomain::MSet(attr, inner_dom)) = self.as_unresolved() {
            return Some((attr.clone(), inner_dom.clone()));
        }
        None
    }

    /// If this is a set domain, get mutable reference to its attributes and element domain.
    /// The domain always becomes [UnresolvedDomain::MSet] after this operation.
    pub fn as_mset_mut(&mut self) -> Option<(&mut MSetAttr<IntVal>, &mut DomainPtr)> {
        if let Some(GroundDomain::MSet(attr_gd, inner_dom_gd)) = self.as_ground() {
            let attr: MSetAttr<IntVal> = attr_gd.clone().into();
            let inner_dom = inner_dom_gd.clone().into();
            *self = Domain::Unresolved(Moo::new(UnresolvedDomain::MSet(attr, inner_dom)));
        }

        if let Some(UnresolvedDomain::MSet(attr, inner_dom)) = self.as_unresolved_mut() {
            return Some((attr, inner_dom));
        }
        None
    }

    /// If this is a [GroundDomain::MSet], get immutable references to its attributes and inner domain
    pub fn as_mset_ground(&self) -> Option<(&MSetAttr<Int>, &Moo<GroundDomain>)> {
        if let Some(GroundDomain::MSet(attr, inner_dom)) = self.as_ground() {
            return Some((attr, inner_dom));
        }
        None
    }

    /// If this is a [GroundDomain::MSet], get mutable references to its attributes and inner domain
    pub fn as_mset_ground_mut(&mut self) -> Option<(&mut MSetAttr<Int>, &mut Moo<GroundDomain>)> {
        if let Some(GroundDomain::MSet(attr, inner_dom)) = self.as_ground_mut() {
            return Some((attr, inner_dom));
        }
        None
    }

    /// Inspect the domain at the end of a chain of domain lettings, preserving symbolic bounds.
    pub(crate) fn with_domain_lettings<T>(
        &self,
        inspect: impl FnOnce(&Domain) -> Option<T>,
    ) -> Option<T> {
        let mut seen = HashSet::new();
        let mut domain = self;
        let mut body;
        loop {
            body = match domain.as_unresolved() {
                Some(UnresolvedDomain::Reference(reference)) => {
                    if !seen.insert(reference.id()) {
                        return None;
                    }
                    reference.domain()?
                }
                Some(UnresolvedDomain::LettingApplication(call)) => call.try_expand_domain()?,
                _ => break,
            };
            domain = body.as_ref();
        }
        inspect(domain)
    }

    /// Get tuple component domains, following domain lettings without grounding their bounds.
    pub fn as_tuple(&self) -> Option<Vec<DomainPtr>> {
        self.with_domain_lettings(|domain| {
            if let Some(GroundDomain::Tuple(inner, _)) = domain.as_ground() {
                return Some(inner.iter().cloned().map(Into::into).collect());
            }
            let UnresolvedDomain::Tuple(inner, _) = domain.as_unresolved()? else {
                return None;
            };
            Some(inner.clone())
        })
    }

    /// If this is a tuple domain, get a mutable reference to its vector of element domains.
    /// The domain always becomes [UnresolvedDomain::Tuple] after this operation.
    pub fn as_tuple_mut(&mut self) -> Option<&mut Vec<DomainPtr>> {
        if let Some(GroundDomain::Tuple(inner_doms_gds, representation)) = self.as_ground() {
            let inner_doms: Vec<DomainPtr> =
                inner_doms_gds.iter().cloned().map(|d| d.into()).collect();
            *self = Domain::Unresolved(Moo::new(UnresolvedDomain::Tuple(
                inner_doms,
                representation.clone(),
            )));
        }

        if let Some(UnresolvedDomain::Tuple(inner_doms, _)) = self.as_unresolved_mut() {
            return Some(inner_doms);
        }
        None
    }

    /// If this is a [GroundDomain::Tuple], get immutable references to its element domains
    pub fn as_tuple_ground(&self) -> Option<&Vec<Moo<GroundDomain>>> {
        if let Some(GroundDomain::Tuple(inner_doms, _)) = self.as_ground() {
            return Some(inner_doms);
        }
        None
    }

    /// If this is a [GroundDomain::Tuple], get mutable reference to its element domains
    pub fn as_tuple_ground_mut(&mut self) -> Option<&mut Vec<Moo<GroundDomain>>> {
        if let Some(GroundDomain::Tuple(inner_doms, _)) = self.as_ground_mut() {
            return Some(inner_doms);
        }
        None
    }

    /// If this is a record domain, clone and return its entries.
    pub fn as_record(&self) -> Option<Vec<FieldUnresolved>> {
        if let Some(GroundDomain::Record(record_entries, _)) = self.as_ground() {
            return Some(record_entries.iter().cloned().map(|r| r.into()).collect());
        }
        if let Some(UnresolvedDomain::Record(record_entries, _)) = self.as_unresolved() {
            return Some(record_entries.clone());
        }
        None
    }

    /// If this is a [GroundDomain::Record], get a mutable reference to its entries
    pub fn as_record_ground(&self) -> Option<&Vec<FieldGround>> {
        if let Some(GroundDomain::Record(entries, _)) = self.as_ground() {
            return Some(entries);
        }
        None
    }

    /// If this is a record domain, get a mutable reference to its list of entries.
    /// The domain always becomes [UnresolvedDomain::Record] after this operation.
    pub fn as_record_mut(&mut self) -> Option<&mut Vec<FieldUnresolved>> {
        if let Some(GroundDomain::Record(entries_gds, representation)) = self.as_ground() {
            let entries: Vec<FieldUnresolved> =
                entries_gds.iter().cloned().map(|r| r.into()).collect();
            *self = Domain::Unresolved(Moo::new(UnresolvedDomain::Record(
                entries,
                representation.clone(),
            )));
        }

        if let Some(UnresolvedDomain::Record(entries_gds, _)) = self.as_unresolved_mut() {
            return Some(entries_gds);
        }
        None
    }

    /// If this is a [GroundDomain::Record], get a mutable reference to its entries
    pub fn as_record_ground_mut(&mut self) -> Option<&mut Vec<FieldGround>> {
        if let Some(GroundDomain::Record(entries, _)) = self.as_ground_mut() {
            return Some(entries);
        }
        None
    }

    /// If this is a sequence domain, get its (attributes, domain)
    pub fn as_sequence(&self) -> Option<(SequenceAttr<IntVal>, Moo<Domain>)> {
        if let Some(GroundDomain::Sequence(attrs, dom)) = self.as_ground() {
            return Some((attrs.clone().into(), dom.clone().into()));
        }
        if let Some(UnresolvedDomain::Sequence(attrs, dom)) = self.as_unresolved() {
            return Some((attrs.clone(), dom.clone()));
        }
        None
    }

    /// If this is a function domain, convert it to unresolved and get mutable references to
    /// its (attrs, domain, co-domain).
    /// The domain always becomes [UnresolvedDomain::Function] after this operation.
    pub fn as_sequence_mut(&mut self) -> Option<(&mut SequenceAttr<IntVal>, &mut Moo<Domain>)> {
        if let Some(GroundDomain::Sequence(attrs, dom)) = self.as_ground() {
            *self = Domain::Unresolved(Moo::new(UnresolvedDomain::Sequence(
                attrs.clone().into(),
                dom.clone().into(),
            )));
        }

        if let Some(UnresolvedDomain::Sequence(attrs, dom)) = self.as_unresolved_mut() {
            return Some((attrs, dom));
        }
        None
    }

    /// View a sequence as a partial function on one-based positions.
    /// Keep `as_function` for operations specific to function domains.
    pub fn as_mapping(&self) -> Option<(FuncAttr<IntVal>, DomainPtr, DomainPtr)> {
        if let Some(function) = self.as_function() {
            return Some(function);
        }
        let (attrs, codomain) = self.as_sequence()?;
        let positions = attrs.position_range(codomain.length().ok());
        let domain = match &positions {
            Range::Bounded(_, last) if last.resolve().is_ok_and(|n| n < 1) => {
                Domain::empty(ReturnType::Int)
            }
            _ => Domain::int(vec![positions]),
        };
        Some((
            FuncAttr {
                size: attrs.size,
                partiality: crate::ast::PartialityAttr::Partial,
                jectivity: attrs.jectivity,
                representation: None,
            },
            domain,
            codomain,
        ))
    }

    /// If this is a function domain, get its (attributes, domain, co-domain)
    pub fn as_function(&self) -> Option<(FuncAttr<IntVal>, Moo<Domain>, Moo<Domain>)> {
        if let Some(GroundDomain::Function(attrs, dom, codom)) = self.as_ground() {
            return Some((
                attrs.clone().into(),
                dom.clone().into(),
                codom.clone().into(),
            ));
        }
        if let Some(UnresolvedDomain::Function(attrs, dom, codom)) = self.as_unresolved() {
            return Some((attrs.clone(), dom.clone(), codom.clone()));
        }
        None
    }

    /// If this is a function domain, convert it to unresolved and get mutable references to
    /// its (attrs, domain, co-domain).
    /// The domain always becomes [UnresolvedDomain::Function] after this operation.
    pub fn as_function_mut(
        &mut self,
    ) -> Option<(&mut FuncAttr<IntVal>, &mut Moo<Domain>, &mut Moo<Domain>)> {
        if let Some(GroundDomain::Function(attrs, dom, codom)) = self.as_ground() {
            *self = Domain::Unresolved(Moo::new(UnresolvedDomain::Function(
                attrs.clone().into(),
                dom.clone().into(),
                codom.clone().into(),
            )));
        }

        if let Some(UnresolvedDomain::Function(attrs, dom, codom)) = self.as_unresolved_mut() {
            return Some((attrs, dom, codom));
        }
        None
    }

    /// If this is a [GroundDomain::Function], get its (attrs, domain, co-domain)
    pub fn as_function_ground(
        &self,
    ) -> Option<(&FuncAttr, &Moo<GroundDomain>, &Moo<GroundDomain>)> {
        if let Some(GroundDomain::Function(attrs, dom, codom)) = self.as_ground() {
            return Some((attrs, dom, codom));
        }
        None
    }

    /// If this is a [GroundDomain::Function], get mutable references to its (attrs, domain, co-domain)
    pub fn as_function_ground_mut(
        &mut self,
    ) -> Option<(
        &mut FuncAttr,
        &mut Moo<GroundDomain>,
        &mut Moo<GroundDomain>,
    )> {
        if let Some(GroundDomain::Function(attrs, dom, codom)) = self.as_ground_mut() {
            return Some((attrs, dom, codom));
        }
        None
    }

    /// If this is a partition domain, get its (attributes, domain)
    pub fn as_partition(&self) -> Option<(PartitionAttr<IntVal>, Moo<Domain>)> {
        if let Some(GroundDomain::Partition(attrs, doms)) = self.as_ground() {
            return Some((attrs.clone().into(), doms.clone().into()));
        }
        if let Some(UnresolvedDomain::Partition(attrs, doms)) = self.as_unresolved() {
            return Some((attrs.clone(), doms.clone()));
        }
        None
    }

    /// If this is a partition domain, get mutable reference to its attributes and element domain.
    /// The domain always becomes [UnresolvedDomain::Partition] after this operation.
    pub fn as_partition_mut(&mut self) -> Option<(&mut PartitionAttr<IntVal>, &mut DomainPtr)> {
        if let Some(GroundDomain::Partition(attr_gd, inner_dom_gd)) = self.as_ground() {
            let attr: PartitionAttr<IntVal> = attr_gd.clone().into();
            let inner_dom = inner_dom_gd.clone().into();
            *self = Domain::Unresolved(Moo::new(UnresolvedDomain::Partition(attr, inner_dom)));
        }

        if let Some(UnresolvedDomain::Partition(attr, inner_dom)) = self.as_unresolved_mut() {
            return Some((attr, inner_dom));
        }
        None
    }

    /// If this is a [GroundDomain::Partition], get immutable references to its attributes and inner domain
    pub fn as_partition_ground(&self) -> Option<(&PartitionAttr<Int>, &Moo<GroundDomain>)> {
        if let Some(GroundDomain::Partition(attr, inner_dom)) = self.as_ground() {
            return Some((attr, inner_dom));
        }
        None
    }

    /// If this is a [GroundDomain::Partition], get mutable references to its attributes and inner domain
    pub fn as_partition_ground_mut(
        &mut self,
    ) -> Option<(&mut PartitionAttr<Int>, &mut Moo<GroundDomain>)> {
        if let Some(GroundDomain::Partition(attr, inner_dom)) = self.as_ground_mut() {
            return Some((attr, inner_dom));
        }
        None
    }

    /// If this is a permutation domain, get its (attributes, domain)
    pub fn as_permutation(&self) -> Option<(PermutationAttr<IntVal>, Moo<Domain>)> {
        if let Some(GroundDomain::Permutation(attrs, doms)) = self.as_ground() {
            return Some((attrs.clone().into(), doms.clone().into()));
        }
        if let Some(UnresolvedDomain::Permutation(attrs, doms)) = self.as_unresolved() {
            return Some((attrs.clone(), doms.clone()));
        }
        None
    }

    /// If this is a permutation domain, get mutable reference to its attributes and element
    /// domain. The domain always becomes [UnresolvedDomain::Permutation] after this operation.
    pub fn as_permutation_mut(&mut self) -> Option<(&mut PermutationAttr<IntVal>, &mut DomainPtr)> {
        if let Some(GroundDomain::Permutation(attr_gd, inner_dom_gd)) = self.as_ground() {
            let attr: PermutationAttr<IntVal> = attr_gd.clone().into();
            let inner_dom = inner_dom_gd.clone().into();
            *self = Domain::Unresolved(Moo::new(UnresolvedDomain::Permutation(attr, inner_dom)));
        }

        if let Some(UnresolvedDomain::Permutation(attr, inner_dom)) = self.as_unresolved_mut() {
            return Some((attr, inner_dom));
        }
        None
    }

    /// If this is a [GroundDomain::Permutation], get immutable references to its attributes and inner domain
    pub fn as_permutation_ground(&self) -> Option<(&PermutationAttr<Int>, &Moo<GroundDomain>)> {
        if let Some(GroundDomain::Permutation(attr, inner_dom)) = self.as_ground() {
            return Some((attr, inner_dom));
        }
        None
    }

    /// If this is a [GroundDomain::Permutation], get mutable references to its attributes and inner domain
    pub fn as_permutation_ground_mut(
        &mut self,
    ) -> Option<(&mut PermutationAttr<Int>, &mut Moo<GroundDomain>)> {
        if let Some(GroundDomain::Permutation(attr, inner_dom)) = self.as_ground_mut() {
            return Some((attr, inner_dom));
        }
        None
    }

    /// If this is a variant domain, clone and return its entries.
    pub fn as_variant(&self) -> Option<Vec<FieldUnresolved>> {
        if let Some(GroundDomain::Variant(entries, _)) = self.as_ground() {
            return Some(entries.iter().cloned().map(|r| r.into()).collect());
        }
        if let Some(UnresolvedDomain::Variant(entries, _)) = self.as_unresolved() {
            return Some(entries.clone());
        }
        None
    }

    /// If this is a [GroundDomain::Variant], get a mutable reference to its entries
    pub fn as_variant_ground(&self) -> Option<&Vec<FieldGround>> {
        if let Some(GroundDomain::Variant(entries, _)) = self.as_ground() {
            return Some(entries);
        }
        None
    }

    /// If this is a variant domain, get a mutable reference to its list of entries.
    /// The domain always becomes [UnresolvedDomain::Variant] after this operation.
    pub fn as_variant_mut(&mut self) -> Option<&mut Vec<FieldUnresolved>> {
        if let Some(GroundDomain::Variant(entries_gds, representation)) = self.as_ground() {
            let entries: Vec<FieldUnresolved> =
                entries_gds.iter().cloned().map(|r| r.into()).collect();
            *self = Domain::Unresolved(Moo::new(UnresolvedDomain::Variant(
                entries,
                representation.clone(),
            )));
        }

        if let Some(UnresolvedDomain::Variant(entries_gds, _)) = self.as_unresolved_mut() {
            return Some(entries_gds);
        }
        None
    }

    /// If this is a [GroundDomain::Variant], get a mutable reference to its entries
    pub fn as_variant_ground_mut(&mut self) -> Option<&mut Vec<FieldGround>> {
        if let Some(GroundDomain::Variant(entries, _)) = self.as_ground_mut() {
            return Some(entries);
        }
        None
    }

    /// If this is a relation domain, get its (attributes, [domains])
    pub fn as_relation(&self) -> Option<(RelAttr<IntVal>, Vec<Moo<Domain>>)> {
        if let Some(GroundDomain::Relation(attrs, doms)) = self.as_ground() {
            return Some((
                attrs.clone().into(),
                doms.iter().cloned().map(|d| d.into()).collect(),
            ));
        }
        if let Some(UnresolvedDomain::Relation(attrs, doms)) = self.as_unresolved() {
            return Some((attrs.clone(), doms.clone()));
        }
        None
    }

    /// If this is a relation domain, convert it to unresolved and get mutable references to
    /// its (attrs, [domains]).
    /// The domain always becomes [UnresolvedDomain::Relation] after this operation.
    pub fn as_relation_mut(&mut self) -> Option<(&mut RelAttr<IntVal>, &mut Vec<Moo<Domain>>)> {
        if let Some(GroundDomain::Relation(attrs, doms)) = self.as_ground() {
            *self = Domain::Unresolved(Moo::new(UnresolvedDomain::Relation(
                attrs.clone().into(),
                doms.iter().cloned().map(|d| d.into()).collect(),
            )));
        }

        if let Some(UnresolvedDomain::Relation(attrs, doms)) = self.as_unresolved_mut() {
            return Some((attrs, doms));
        }
        None
    }

    /// If this is a [GroundDomain::Relation], get its (attrs, [domains])
    pub fn as_relation_ground(&self) -> Option<(&RelAttr, &Vec<Moo<GroundDomain>>)> {
        if let Some(GroundDomain::Relation(attrs, doms)) = self.as_ground() {
            return Some((attrs, doms));
        }
        None
    }

    /// If this is a [GroundDomain::Relation], get mutable references to its (attrs, [domains])
    pub fn as_relation_ground_mut(
        &mut self,
    ) -> Option<(&mut RelAttr, &mut Vec<Moo<GroundDomain>>)> {
        if let Some(GroundDomain::Relation(attrs, doms)) = self.as_ground_mut() {
            return Some((attrs, doms));
        }
        None
    }

    /// Compute the union of two domains.
    ///
    /// Domain-letting references are transparent here: the result may remain unresolved when the
    /// referenced domain has symbolic bounds.
    pub fn union(&self, other: &Domain) -> Result<Domain, DomainOpError> {
        if let Some(UnresolvedDomain::LettingApplication(call)) = self.as_unresolved() {
            return call
                .try_expand_domain()
                .ok_or(DomainOpError::NotGround)?
                .as_ref()
                .union(other);
        }
        if let Some(UnresolvedDomain::LettingApplication(call)) = other.as_unresolved() {
            return self.union(
                call.try_expand_domain()
                    .ok_or(DomainOpError::NotGround)?
                    .as_ref(),
            );
        }
        if let Domain::Unresolved(domain) = self
            && let UnresolvedDomain::Reference(reference) = domain.as_ref()
        {
            let referenced_domain = reference.domain().unwrap_or_else(|| {
                crate::bug!("domain reference should point to a domain letting: {reference}")
            });
            return referenced_domain.as_ref().union(other);
        }

        if let Domain::Unresolved(domain) = other
            && let UnresolvedDomain::Reference(reference) = domain.as_ref()
        {
            let referenced_domain = reference.domain().unwrap_or_else(|| {
                crate::bug!("domain reference should point to a domain letting: {reference}")
            });
            return self.union(referenced_domain.as_ref());
        }

        match (self, other) {
            (Domain::Ground(a), Domain::Ground(b)) => Ok(Domain::Ground(Moo::new(a.union(b)?))),
            (Domain::Unresolved(a), Domain::Unresolved(b)) => {
                Ok(Domain::Unresolved(Moo::new(a.union_unresolved(b)?)))
            }
            (Domain::Unresolved(u), Domain::Ground(g))
            | (Domain::Ground(g), Domain::Unresolved(u))
                if matches!(
                    (u.as_ref(), g.as_ref()),
                    (UnresolvedDomain::EnumeratedType(lhs, _), GroundDomain::EnumeratedType(rhs, _))
                        if lhs == rhs
                ) =>
            {
                Ok(Domain::Ground(Moo::new(u.resolve()?.union(g)?)))
            }
            (Domain::Unresolved(u), Domain::Ground(g))
            | (Domain::Ground(g), Domain::Unresolved(u)) => {
                if let GroundDomain::Empty(ty) = g.as_ref() {
                    return if *ty == u.return_type() {
                        Ok(Domain::Unresolved(u.clone()))
                    } else {
                        Err(DomainOpError::WrongType)
                    };
                }

                let ground_as_unresolved =
                    UnresolvedDomain::from_ground(g).ok_or(DomainOpError::WrongType)?;
                Ok(Domain::Unresolved(Moo::new(
                    u.union_unresolved(&ground_as_unresolved)?,
                )))
            }
        }
    }

    /// Compute the intersection of two ground domains
    pub fn intersect(&self, other: &Domain) -> Result<Domain, DomainOpError> {
        match (self, other) {
            (Domain::Ground(a), Domain::Ground(b)) => {
                a.intersect(b).map(|res| Domain::Ground(Moo::new(res)))
            }
            _ => Err(DomainOpError::NotGround),
        }
    }

    /// If the domain is ground, return an iterator over its values
    pub fn values(&self) -> Result<impl Iterator<Item = Literal>, DomainOpError> {
        if let Some(gd) = self.as_ground() {
            return gd.values();
        }
        Err(DomainOpError::NotGround)
    }

    /// If the domain is ground, return its size bound
    pub fn length(&self) -> Result<u64, DomainOpError> {
        if let Some(gd) = self.as_ground() {
            return gd.length();
        }
        Err(DomainOpError::NotGround)
    }
    /// Get the size of some domain
    ///
    /// As opposed to `Domain::length`, this function returns a signed integer (`i32`) rather than unsigned.
    /// * `DomainOpError::NotGround` - This function only applies to `ground` domains
    /// * `DomainOpError::TooLarge` - Converting to an integer my not be possible if the domain is too big
    pub fn length_signed(&self) -> Result<i32, DomainOpError> {
        let gd = self.as_ground().ok_or(DomainOpError::NotGround)?;
        let len = gd.length()?;
        len.try_into().map_err(|_| DomainOpError::TooLarge)
    }

    /// Construct a ground domain from a slice of values
    pub fn from_literal_vec(vals: &[Literal]) -> Result<DomainPtr, DomainOpError> {
        GroundDomain::from_literal_vec(vals).map(DomainPtr::from)
    }

    /// Returns true if `lit` is a valid value of this domain
    pub fn contains(&self, lit: &Literal) -> Result<bool, DomainOpError> {
        if let Some(gd) = self.as_ground() {
            return gd.contains(lit);
        }
        Err(DomainOpError::NotGround)
    }

    /// Get the iterator element domain, following domain lettings without grounding bounds.
    pub fn element_domain(&self) -> Option<DomainPtr> {
        self.with_domain_lettings(|domain| match domain {
            Domain::Ground(ground) => ground.element_domain().map(DomainPtr::from),
            Domain::Unresolved(unresolved) => unresolved.element_domain(),
        })
    }
}

impl Typeable for Domain {
    fn return_type(&self) -> ReturnType {
        match self {
            Domain::Ground(dom) => dom.return_type(),
            Domain::Unresolved(dom) => dom.return_type(),
        }
    }
}

impl Display for Domain {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match &self {
            Domain::Ground(gd) => gd.fmt(f),
            Domain::Unresolved(ud) => ud.fmt(f),
        }
    }
}

fn as_grounds(doms: &[DomainPtr]) -> Option<Vec<Moo<GroundDomain>>> {
    doms.iter()
        .map(|idx| match idx.as_ref() {
            Domain::Ground(idx_gd) => Some(idx_gd.clone()),
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::Name;
    use crate::{domain_int, range};

    #[test]
    fn unresolved_int_domain_resolve_squeezes_ranges() {
        let domain = UnresolvedDomain::Int(
            vec![
                Range::Single(IntVal::Const(5)),
                Range::Bounded(IntVal::Const(3), IntVal::Const(7)),
                Range::Bounded(IntVal::Const(5), IntVal::Const(3)),
                Range::Single(IntVal::Const(7)),
            ],
            None,
        );

        assert_eq!(
            domain.resolve(),
            Ok(GroundDomain::Int(vec![Range::Bounded(3, 7)], None))
        );
    }

    #[test]
    fn union_discards_empty_integer_ranges() {
        let empty = GroundDomain::Int(vec![Range::Bounded(10, 1)], None);
        let nonempty = GroundDomain::Int(vec![Range::Single(5)], None);

        assert_eq!(empty.union(&nonempty), Ok(nonempty.clone()));
        assert_eq!(nonempty.union(&empty), Ok(nonempty));
        assert_eq!(empty.union(&empty), Ok(GroundDomain::Int(vec![], None)));
    }

    #[test]
    fn union_dereferences_domain_lettings() {
        let declaration = DeclarationPtr::new_domain_letting(
            Name::user("Alias"),
            Domain::int(vec![Range::Bounded(1, 3)]),
        );
        let alias = Domain::reference(declaration).unwrap();

        assert_eq!(
            alias
                .union(&Domain::int(vec![Range::Bounded(5, 7)]))
                .unwrap()
                .resolve(),
            Ok(Moo::new(GroundDomain::Int(
                vec![Range::Bounded(1, 3), Range::Bounded(5, 7),],
                None
            )))
        );
    }

    #[test]
    fn union_preserves_symbolic_domain_bounds() {
        let upper_bound =
            DeclarationPtr::new_given(Name::user("n"), Domain::int(vec![Range::Bounded(1, 10)]));
        let symbolic_upper = IntVal::new_ref(&Reference::new(upper_bound)).unwrap();
        let symbolic_domain = Domain::int(vec![Range::Bounded(
            IntVal::Const(1),
            symbolic_upper.clone(),
        )]);
        let declaration = DeclarationPtr::new_domain_letting(Name::user("Alias"), symbolic_domain);
        let alias = Domain::reference(declaration).unwrap();

        let union = alias.union(&Domain::int(vec![Range::Single(20)])).unwrap();

        assert_eq!(
            union.as_int(),
            Some(vec![
                Range::Bounded(IntVal::Const(1), symbolic_upper),
                Range::Single(IntVal::Const(20)),
            ])
        );
        assert_eq!(union.resolve(), Err(DomainOpError::NotGround));
    }

    #[test]
    fn test_negative_product() {
        let d1 = Domain::int(vec![Range::Bounded(-2, 1)]);
        let d2 = Domain::int(vec![Range::Bounded(-2, 1)]);
        let res = d1
            .as_ground()
            .unwrap()
            .apply_i32(|a, b| Some(a * b), d2.as_ground().unwrap())
            .unwrap();

        assert!(matches!(res, GroundDomain::Int(_, _)));
        if let GroundDomain::Int(ranges, _) = res {
            assert!(!ranges.contains(&Range::Bounded(-4, 4)));
        }
    }

    #[test]
    fn test_negative_div() {
        let d1 = GroundDomain::Int(vec![Range::Bounded(-2, 1)], None);
        let d2 = GroundDomain::Int(vec![Range::Bounded(-2, 1)], None);
        let res = d1
            .apply_i32(|a, b| if b != 0 { Some(a / b) } else { None }, &d2)
            .unwrap();

        assert!(matches!(res, GroundDomain::Int(_, _)));
        if let GroundDomain::Int(ranges, _) = res {
            assert!(!ranges.contains(&Range::Bounded(-4, 4)));
        }
    }

    #[test]
    fn test_length_basic() {
        assert_eq!(Domain::empty(ReturnType::Int).length(), Ok(0));
        assert_eq!(Domain::bool().length(), Ok(2));
        assert_eq!(domain_int!(1..3, 5, 7..9).length(), Ok(7));
        assert_eq!(
            domain_int!(1..2, 5..).length(),
            Err(DomainOpError::Unbounded)
        );
    }
    #[test]
    fn test_length_set_basic() {
        // {∅, {1}, {2}, {3}, {1,2}, {1,3}, {2,3}, {1,2,3}}
        let s = Domain::set(SetAttr::<IntVal>::default(), domain_int!(1..3));
        assert_eq!(s.length(), Ok(8));

        // {{1,2}, {1,3}, {2,3}}
        let s = Domain::set(SetAttr::new_size(2), domain_int!(1..3));
        assert_eq!(s.length(), Ok(3));

        // {{1}, {2}, {3}, {1,2}, {1,3}, {2,3}}
        let s = Domain::set(SetAttr::new_min_max_size(1, 2), domain_int!(1..3));
        assert_eq!(s.length(), Ok(6));

        // {{1}, {2}, {3}, {1,2}, {1,3}, {2,3}, {1,2,3}}
        let s = Domain::set(SetAttr::new_min_size(1), domain_int!(1..3));
        assert_eq!(s.length(), Ok(7));

        // {∅, {1}, {2}, {3}, {1,2}, {1,3}, {2,3}}
        let s = Domain::set(SetAttr::new_max_size(2), domain_int!(1..3));
        assert_eq!(s.length(), Ok(7));
    }

    #[test]
    fn test_set_representation_preference_display() {
        let s = Domain::set(
            SetAttr::new_max_size(3).with_representation("packed"),
            domain_int!(1..4),
        );
        assert_eq!(
            s.to_string(),
            "set (representation packed, maxSize 3) of int(1..4)"
        );
        assert_eq!(s.as_type_string(), "set (representation packed) of int");
        assert_eq!(s.representation_preference(), Some("packed"));

        let nested = Domain::set(
            SetAttr::<IntVal>::default().with_representation("explicit"),
            Domain::set(
                SetAttr::<IntVal>::default().with_representation("occurrence"),
                domain_int!(1..2),
            ),
        );
        assert_eq!(
            nested.to_string(),
            "set (representation explicit) of set (representation occurrence) of int(1..2)"
        );
        assert_eq!(
            nested.as_type_string(),
            "set (representation explicit) of set (representation occurrence) of int"
        );
    }

    #[test]
    fn test_mset_representation_preference_survives_nesting() {
        let mset = Domain::mset(
            MSetAttr::new_max_size(IntVal::Const(6)).with_representation("repetition"),
            domain_int!(1..9),
        );
        let nested = Domain::matrix(
            Domain::record(vec![Field {
                name: Name::user("before"),
                value: mset.clone(),
            }]),
            vec![domain_int!(1..2)],
        );

        assert_eq!(mset.representation_preference(), Some("repetition"));
        assert_eq!(
            mset.as_type_string(),
            "mset (representation repetition) of int"
        );
        assert_eq!(
            mset.to_string(),
            "mset (representation repetition, maxSize 6) of int(1..9)"
        );
        assert!(nested.has_representation_preference());
        assert_eq!(
            nested.to_string(),
            "matrix indexed by [int(1..2)] of record {before: mset (representation repetition, maxSize 6) of int(1..9)}"
        );
    }

    #[test]
    fn test_length_set_nested() {
        // {
        // ∅,                                          -- all size 0
        // {∅}, {{1}}, {{2}}, {{1, 2}},                -- all size 1
        // {∅, {1}}, {∅, {2}}, {∅, {1, 2}},            -- all size 2
        // {{1}, {2}}, {{1}, {1, 2}}, {{2}, {1, 2}}
        // }
        let s2 = Domain::set(
            SetAttr::new_max_size(2),
            // {∅, {1}, {2}, {1,2}}
            Domain::set(SetAttr::<IntVal>::default(), domain_int!(1..2)),
        );
        assert_eq!(s2.length(), Ok(11));
    }

    #[test]
    fn test_length_set_unbounded_inner() {
        // leaf domain is unbounded
        let s2_bad = Domain::set(
            SetAttr::new_max_size(2),
            Domain::set(SetAttr::<IntVal>::default(), domain_int!(1..)),
        );
        assert_eq!(s2_bad.length(), Err(DomainOpError::Unbounded));
    }

    #[test]
    fn test_length_set_overflow() {
        let s = Domain::set(SetAttr::<IntVal>::default(), domain_int!(1..20));
        assert!(s.length().is_ok());

        // current way of calculating the formula overflows for anything larger than this
        let s = Domain::set(SetAttr::<IntVal>::default(), domain_int!(1..63));
        assert_eq!(s.length(), Err(DomainOpError::TooLarge));
    }

    #[test]
    fn test_length_tuple() {
        // 3 ways to pick first element, 2 ways to pick second element
        let t = Domain::tuple(vec![domain_int!(1..3), Domain::bool()]);
        assert_eq!(t.length(), Ok(6));
    }

    #[test]
    fn test_length_record() {
        // 3 ways to pick rec.a, 2 ways to pick rec.b
        let t = Domain::record(vec![
            Field {
                name: Name::user("a"),
                value: domain_int!(1..3),
            },
            Field {
                name: Name::user("b"),
                value: Domain::bool(),
            },
        ]);
        assert_eq!(t.length(), Ok(6));
    }

    #[test]
    fn test_length_matrix_basic() {
        // 3 booleans -> [T, T, T], [T, T, F], ..., [F, F, F]
        let m = Domain::matrix(Domain::bool(), vec![domain_int!(1..3)]);
        assert_eq!(m.length(), Ok(8));

        // 2 numbers, each 1..3 -> 3*3 options
        let m = Domain::matrix(domain_int!(1..3), vec![domain_int!(1..2)]);
        assert_eq!(m.length(), Ok(9));
    }

    #[test]
    fn test_length_matrix_2d() {
        // 2x3 matrix of booleans -> (2**2)**3 = 64 options
        let m = Domain::matrix(Domain::bool(), vec![domain_int!(1..2), domain_int!(1..3)]);
        assert_eq!(m.length(), Ok(64));
    }

    #[test]
    fn test_length_matrix_of_sets() {
        // 3 sets drawn from 1..2; 4**3 = 64 total options
        let m = Domain::matrix(
            Domain::set(SetAttr::<IntVal>::default(), domain_int!(1..2)),
            vec![domain_int!(1..3)],
        );
        assert_eq!(m.length(), Ok(64));
    }
}

/// The ranges of an integer collection that can already be evaluated, if it can.
fn int_ranges_from_constant_collection(values: &Expression) -> Option<Vec<Range<Int>>> {
    let values = crate::ast::eval::generator_values_from_expr(values)?;
    let mut ranges = Vec::with_capacity(values.len());
    for value in values {
        let crate::ast::Literal::Int(value) = value else {
            return None;
        };
        ranges.push(Range::Single(value));
    }
    Some(ranges)
}
