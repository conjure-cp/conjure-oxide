pub(super) mod matrix_index;

use itertools::Itertools;
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::fmt::{Debug, Display, Formatter};
use std::hash::Hash;
use ustr::Ustr;

use super::collection_domains::{SizeBounds, bounded_set};
use super::eval::eval_constant;

use super::{
    Atom, Domain, DomainPtr, Expression, GroundDomain, Moo, PartitionAttr, PermutationAttr, Range,
    ReturnType, SetAttr, Typeable, domains::HasDomain, domains::Int, records::Field,
};
use crate::ast::domains::{MSetAttr, SequenceAttr};
use crate::ast::enumerated::EnumVariant;
use polyquine::Quine;
use uniplate::{Biplate, Tree, Uniplate};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Uniplate, Hash, Quine)]
#[uniplate(walk_into=[AbstractLiteral<Literal>])]
#[biplate(to=Atom)]
#[biplate(to=AbstractLiteral<Literal>)]
#[biplate(to=AbstractLiteral<Expression>)]
#[biplate(to=Field<Literal>)]
#[biplate(to=Field<Expression>)]
#[biplate(to=Expression)]
#[path_prefix(conjure_cp::ast)]
/// A literal value, equivalent to constants in Conjure.
pub enum Literal {
    Int(i32),
    Bool(bool),
    EnumVariant(EnumVariant),
    Unnamed(crate::ast::unnamed::UnnamedValue),
    //abstract literal variant ends in Literal, but that's ok
    #[allow(clippy::enum_variant_names)]
    AbstractLiteral(AbstractLiteral<Literal>),
}

// A type does not require a common domain. For example, the two
// matrices in {[1; int(0)], [1; int(2)]} have different index labels.
impl Typeable for Literal {
    fn return_type(&self) -> ReturnType {
        match self {
            Literal::Int(_) => ReturnType::Int,
            Literal::Bool(_) => ReturnType::Bool,
            Literal::EnumVariant(value) => ReturnType::EnumeratedType(value.ty.clone()),
            Literal::Unnamed(value) => ReturnType::UnnamedType(value.ty.clone()),
            Literal::AbstractLiteral(value) => value.return_type(),
        }
    }
}

impl HasDomain for Literal {
    fn domain_of(&self) -> DomainPtr {
        match self {
            Literal::Int(i) => Domain::int(vec![Range::Single(*i)]),
            Literal::Bool(_) => Domain::bool(),
            Literal::EnumVariant(ev) => {
                Domain::enumerated_ground(ev.ty.clone(), vec![Range::Single(ev.variant)])
            }
            Literal::Unnamed(value) => {
                Moo::new(crate::ast::GroundDomain::UnnamedType(value.ty.clone())).into()
            }
            Literal::AbstractLiteral(abstract_literal) => abstract_literal.domain_of(),
        }
    }
}

/// An ordered key for an Essence value. Borrow a literal for a lookup or
/// retain an owned value when the source is a stream. Both use the same order.
/// Raw `Literal` equality and hashing continue to describe the AST.
#[derive(Clone, Debug)]
pub enum EssenceValue<'a> {
    Borrowed(&'a Literal),
    Owned(Box<Literal>),
}

/// A set of values compared using [Literal::essence_cmp].
pub type EssenceValueSet<'a> = std::collections::BTreeSet<EssenceValue<'a>>;

/// A map keyed by Essence values. Use `key.into()` for insertion and
/// `map.get(&EssenceValue::from(&key))` for a lookup without copying the key.
pub type EssenceValueMap<'a, V> = std::collections::BTreeMap<EssenceValue<'a>, V>;

impl<'a> From<&'a Literal> for EssenceValue<'a> {
    fn from(value: &'a Literal) -> Self {
        Self::Borrowed(value)
    }
}

impl From<Literal> for EssenceValue<'_> {
    fn from(value: Literal) -> Self {
        Self::Owned(Box::new(value))
    }
}

impl AsRef<Literal> for EssenceValue<'_> {
    fn as_ref(&self) -> &Literal {
        match self {
            Self::Borrowed(value) => value,
            Self::Owned(value) => value,
        }
    }
}

impl PartialEq for EssenceValue<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}

impl Eq for EssenceValue<'_> {}

impl PartialOrd for EssenceValue<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for EssenceValue<'_> {
    fn cmp(&self, other: &Self) -> Ordering {
        self.as_ref().essence_cmp(other.as_ref())
    }
}

impl Literal {
    /// A rectangular matrix has no cells if any axis along the first row is empty.
    pub fn has_empty_matrix_axis(&self) -> bool {
        let Literal::AbstractLiteral(AbstractLiteral::Matrix(entries, _)) = self else {
            return false;
        };
        entries.first().is_none_or(Literal::has_empty_matrix_axis)
    }

    /// Recover directed cycles from a bijection in domain order, omitting fixed points.
    pub fn permutation_from_mapping<'a>(
        domain: &[Literal],
        pairs: impl IntoIterator<Item = (&'a Literal, &'a Literal)>,
    ) -> Option<Self> {
        let positions: EssenceValueMap<_> = domain
            .iter()
            .enumerate()
            .map(|(i, point)| (EssenceValue::from(point), i))
            .collect();
        let mut next = vec![None; domain.len()];
        for (key, image) in pairs {
            let from = positions.get(&EssenceValue::from(key))?;
            let to = positions.get(&EssenceValue::from(image))?;
            if next[*from].replace(*to).is_some() {
                return None;
            }
        }
        if next.iter().any(Option::is_none) {
            return None;
        }
        let mut cycles = Vec::new();
        for start in 0..domain.len() {
            let Some(mut current) = next[start].take() else {
                continue;
            };
            if current == start {
                continue;
            }
            let mut cycle = vec![domain[start].clone()];
            while current != start {
                cycle.push(domain[current].clone());
                current = next[current].take()?;
            }
            cycles.push(cycle);
        }
        Some(AbstractLiteral::Permutation(cycles).into())
    }

    /// Compute Essence cardinality without copying the collection. Repeated
    /// set members, relation rows and mappings each count once.
    pub(crate) fn cardinality(&self) -> Option<i32> {
        let Self::AbstractLiteral(collection) = self else {
            return None;
        };
        let n = match collection {
            AbstractLiteral::Matrix(items, _)
            | AbstractLiteral::Sequence(items)
            | AbstractLiteral::MSet(items) => items.len(),
            AbstractLiteral::Set(items) => distinct_literal_count(items),
            AbstractLiteral::Function(entries) => mapping_count(entries)?,
            AbstractLiteral::Relation(rows) => relation_count(rows),
            AbstractLiteral::Permutation(cycles) => moved_point_count(cycles),
            _ => return None,
        };
        i32::try_from(n).ok()
    }

    /// Count the distinct parts and bound their sizes using Essence set equality.
    pub(crate) fn partition_sizes(&self) -> Option<(i32, Range)> {
        let Self::AbstractLiteral(AbstractLiteral::Partition(parts)) = self else {
            return None;
        };
        let parts = sorted_distinct(parts, |a, b| set_essence_cmp(a, b));
        let mut min = i32::MAX;
        let mut max = 0;
        for part in &parts {
            let n = i32::try_from(distinct_literal_count(*part)).ok()?;
            min = min.min(n);
            max = max.max(n);
        }
        let sizes = if parts.is_empty() {
            Range::Unbounded
        } else {
            Range::new(Some(min), Some(max))
        };
        Some((i32::try_from(parts.len()).ok()?, sizes))
    }

    /// Remove repetitions in the outer collection before iteration or lowering.
    /// Keep the order of already distinct inputs. Equal keys with different
    /// images remain visible to function validation. Multiplicity is significant
    /// in multisets and positional collections.
    pub fn normalise_collection(mut self) -> Self {
        if let Self::AbstractLiteral(collection) = &mut self {
            match collection {
                AbstractLiteral::Set(members) => remove_repetitions(members, Self::essence_cmp),
                AbstractLiteral::Function(pairs) => remove_repetitions(pairs, mapping_cmp),
                AbstractLiteral::Relation(rows) => {
                    remove_repetitions(rows, |a, b| literal_slice_cmp(a, b))
                }
                AbstractLiteral::Partition(parts) => {
                    for part in parts.iter_mut() {
                        remove_repetitions(part, Self::essence_cmp);
                    }
                    remove_repetitions(parts, |a, b| set_essence_cmp(a, b));
                }
                _ => {}
            }
        }
        self
    }

    /// Give a valid value a stable spelling for snapshots, preserving ordered components.
    pub fn canonical_value(&self) -> Self {
        self.transform(&|mut value| {
            let Literal::AbstractLiteral(literal) = &mut value else {
                return value;
            };
            match literal {
                AbstractLiteral::Set(items) => canonical_members(items),
                AbstractLiteral::MSet(items) => items.sort_by(Self::essence_cmp),
                AbstractLiteral::Record(fields) => fields.sort_by(|a, b| a.name.cmp(&b.name)),
                AbstractLiteral::Function(pairs) => {
                    sort_distinct(pairs, mapping_cmp);
                }
                AbstractLiteral::Relation(rows) => canonical_rows(rows),
                AbstractLiteral::Partition(parts) => {
                    for part in parts.iter_mut() {
                        canonical_members(part);
                    }
                    canonical_rows(parts);
                }
                AbstractLiteral::Permutation(cycles) => {
                    *cycles = canonical_cycles(cycles)
                        .into_iter()
                        .map(|cycle| cycle.into_iter().cloned().collect())
                        .collect();
                }
                _ => {}
            }
            value
        })
    }

    /// Compare ordered fields or matrix coordinates without building tuple literals.
    pub fn slice_essence_eq(a: &[Self], b: &[Self]) -> bool {
        literal_slice_cmp(a, b).is_eq()
    }

    /// Compare typed values, ignoring order only where Essence does.
    pub fn essence_eq(&self, other: &Self) -> bool {
        self.essence_cmp(other).is_eq()
    }

    /// Compare values using Essence-aware value ordering.
    ///
    /// Booleans and integers use their natural order, tuple-like values use
    /// lexicographic order, and sets use lexicographic occurrence order over
    /// ascending element values (`false < true`).
    pub fn essence_cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Literal::Unnamed(lhs), Literal::Unnamed(rhs)) => {
                (&lhs.ty.name, lhs.ty.size, lhs.value).cmp(&(&rhs.ty.name, rhs.ty.size, rhs.value))
            }
            (Literal::Bool(lhs), Literal::Bool(rhs)) => lhs.cmp(rhs),
            (Literal::Int(lhs), Literal::Int(rhs)) => lhs.cmp(rhs),
            (Literal::EnumVariant(lhs), Literal::EnumVariant(rhs)) => (
                &lhs.ty.name,
                &lhs.ty.variants,
                lhs.variant,
            )
                .cmp(&(&rhs.ty.name, &rhs.ty.variants, rhs.variant)),
            (Literal::AbstractLiteral(lhs), Literal::AbstractLiteral(rhs)) => {
                abstract_literal_essence_cmp(lhs, rhs)
            }
            _ => literal_kind(self).cmp(&literal_kind(other)),
        }
    }
}

fn literal_kind(literal: &Literal) -> u8 {
    match literal {
        Literal::Bool(_) => 0,
        Literal::Int(_) => 1,
        Literal::AbstractLiteral(_) => 2,
        Literal::EnumVariant(_) => 3,
        Literal::Unnamed(_) => 4,
    }
}

/// Compare compound values recursively, including the index labels of matrices.
fn abstract_literal_essence_cmp(
    lhs: &AbstractLiteral<Literal>,
    rhs: &AbstractLiteral<Literal>,
) -> Ordering {
    match (lhs, rhs) {
        (AbstractLiteral::Set(lhs), AbstractLiteral::Set(rhs)) => set_essence_cmp(lhs, rhs),
        (AbstractLiteral::MSet(lhs), AbstractLiteral::MSet(rhs)) => {
            sorted_slice_cmp(lhs, rhs, Literal::essence_cmp)
        }
        (AbstractLiteral::Matrix(lhs, lhs_index), AbstractLiteral::Matrix(rhs, rhs_index)) => {
            literal_slice_cmp(lhs, rhs).then_with(|| {
                matrix_index::compare(
                    &super::matrix::bound_index_domain_from_length(lhs_index.clone(), lhs.len()),
                    &super::matrix::bound_index_domain_from_length(rhs_index.clone(), rhs.len()),
                )
            })
        }
        (AbstractLiteral::Tuple(lhs), AbstractLiteral::Tuple(rhs))
        | (AbstractLiteral::Sequence(lhs), AbstractLiteral::Sequence(rhs)) => {
            literal_slice_cmp(lhs, rhs)
        }
        (AbstractLiteral::Record(lhs), AbstractLiteral::Record(rhs)) => {
            sorted_slice_cmp(lhs, rhs, |a, b| {
                a.name
                    .cmp(&b.name)
                    .then_with(|| a.value.essence_cmp(&b.value))
            })
        }
        (AbstractLiteral::Function(lhs), AbstractLiteral::Function(rhs)) => {
            distinct_slice_cmp(lhs, rhs, mapping_cmp)
        }
        (AbstractLiteral::Variant(lhs), AbstractLiteral::Variant(rhs)) => lhs
            .name
            .cmp(&rhs.name)
            .then_with(|| lhs.value.essence_cmp(&rhs.value)),
        (AbstractLiteral::Partition(lhs), AbstractLiteral::Partition(rhs)) => {
            distinct_slice_cmp(lhs, rhs, |a, b| set_essence_cmp(a, b))
        }
        (AbstractLiteral::Relation(lhs), AbstractLiteral::Relation(rhs)) => {
            distinct_slice_cmp(lhs, rhs, |a, b| literal_slice_cmp(a, b))
        }
        (AbstractLiteral::Permutation(lhs), AbstractLiteral::Permutation(rhs)) => {
            let lhs = canonical_cycles(lhs);
            let rhs = canonical_cycles(rhs);
            ordered_slice_cmp(&lhs, &rhs, |a, b| {
                ordered_slice_cmp(a, b, |a, b| a.essence_cmp(b))
            })
        }
        _ => abstract_literal_kind(lhs).cmp(&abstract_literal_kind(rhs)),
    }
}

fn abstract_literal_kind(literal: &AbstractLiteral<Literal>) -> u8 {
    match literal {
        AbstractLiteral::Set(_) => 0,
        AbstractLiteral::MSet(_) => 1,
        AbstractLiteral::Matrix(..) => 2,
        AbstractLiteral::Tuple(_) => 3,
        AbstractLiteral::Record(_) => 4,
        AbstractLiteral::Sequence(_) => 5,
        AbstractLiteral::Function(_) => 6,
        AbstractLiteral::Variant(_) => 7,
        AbstractLiteral::Partition(_) => 8,
        AbstractLiteral::Relation(_) => 9,
        AbstractLiteral::Permutation(_) => 10,
    }
}

/// Matrix ordering compares entries at every axis. Matrix equality also checks the labels.
pub(super) fn matrix_order(lhs: &[Literal], rhs: &[Literal]) -> Ordering {
    ordered_slice_cmp(lhs, rhs, |a, b| match (a, b) {
        (
            Literal::AbstractLiteral(AbstractLiteral::Matrix(a, _)),
            Literal::AbstractLiteral(AbstractLiteral::Matrix(b, _)),
        ) => matrix_order(a, b),
        _ => a.essence_cmp(b),
    })
}

pub(super) fn literal_slice_cmp(lhs: &[Literal], rhs: &[Literal]) -> Ordering {
    ordered_slice_cmp(lhs, rhs, Literal::essence_cmp)
}

fn ordered_slice_cmp<T>(lhs: &[T], rhs: &[T], cmp: impl Fn(&T, &T) -> Ordering) -> Ordering {
    lhs.iter()
        .zip(rhs)
        .map(|(a, b)| cmp(a, b))
        .find(|ord| !ord.is_eq())
        .unwrap_or_else(|| lhs.len().cmp(&rhs.len()))
}

/// Compare unordered entries in a common order without copying their values.
fn sorted_slice_cmp<T>(lhs: &[T], rhs: &[T], cmp: impl Fn(&T, &T) -> Ordering) -> Ordering {
    let sorted = |items: &&T, other: &&T| cmp(items, other);
    lhs.iter()
        .sorted_unstable_by(sorted)
        .zip(rhs.iter().sorted_unstable_by(sorted))
        .map(|(a, b)| cmp(a, b))
        .find(|order| !order.is_eq())
        .unwrap_or_else(|| lhs.len().cmp(&rhs.len()))
}

/// Omit fixed points and start each directed cycle at its least element.
fn canonical_cycles(cycles: &[Vec<Literal>]) -> Vec<Vec<&Literal>> {
    let mut cycles = cycles
        .iter()
        .filter(|cycle| cycle.len() > 1)
        .map(|cycle| {
            let start = cycle
                .iter()
                .position_min_by(|a, b| a.essence_cmp(b))
                .expect("nonempty cycle");
            cycle[start..].iter().chain(&cycle[..start]).collect_vec()
        })
        .collect_vec();
    cycles.sort_unstable_by(|a, b| ordered_slice_cmp(a, b, |a, b| a.essence_cmp(b)));
    cycles
}

/// Avoid reordering an already distinct collection, e.g. a generator input.
fn remove_repetitions<T>(items: &mut Vec<T>, cmp: impl Fn(&T, &T) -> Ordering) {
    if items.len() > 1 && sorted_distinct(items, &cmp).len() != items.len() {
        sort_distinct(items, cmp);
    }
}

/// Sort and coalesce equal neighbours with a single choice of ordering.
fn sort_distinct<T>(items: &mut Vec<T>, cmp: impl Fn(&T, &T) -> Ordering) {
    items.sort_by(&cmp);
    items.dedup_by(|a, b| cmp(a, b).is_eq());
}

/// Order set members without retaining duplicates.
fn canonical_members(items: &mut Vec<Literal>) {
    sort_distinct(items, Literal::essence_cmp);
}

/// Order distinct tuples or already ordered parts.
pub(super) fn canonical_rows(rows: &mut Vec<Vec<Literal>>) {
    sort_distinct(rows, |a, b| literal_slice_cmp(a, b));
}

/// Compare mappings by key and then by image in Essence value order.
fn mapping_cmp(
    (key, value): &(Literal, Literal),
    (other_key, other_value): &(Literal, Literal),
) -> Ordering {
    key.essence_cmp(other_key)
        .then_with(|| value.essence_cmp(other_value))
}

/// Keep one mapping per key in Essence order. Conflicting images have no function value.
/// Callers can pass owned mappings or references to them.
pub fn distinct_mappings<T: std::borrow::Borrow<(Literal, Literal)>>(
    mut entries: Vec<T>,
) -> Result<Vec<T>, Vec<T>> {
    sort_distinct(&mut entries, |a, b| mapping_cmp(a.borrow(), b.borrow()));
    if entries
        .windows(2)
        .any(|pair| pair[0].borrow().0.essence_eq(&pair[1].borrow().0))
    {
        Err(entries)
    } else {
        Ok(entries)
    }
}

/// Count distinct mappings, rejecting keys with conflicting images.
pub(super) fn mapping_count(entries: &[(Literal, Literal)]) -> Option<usize> {
    distinct_mappings(entries.iter().collect())
        .ok()
        .map(|pairs| pairs.len())
}

/// Count distinct tuples in a relation literal.
pub(super) fn relation_count(rows: &[Vec<Literal>]) -> usize {
    sorted_distinct(rows, |a, b| literal_slice_cmp(a, b)).len()
}

/// Count the points a permutation sends to a different value.
pub(super) fn moved_point_count<T>(cycles: &[Vec<T>]) -> usize {
    cycles
        .iter()
        .filter(|cycle| cycle.len() > 1)
        .map(Vec::len)
        .sum()
}

/// Borrow the distinct entries in the order given by the comparator.
pub(super) fn sorted_distinct<T>(items: &[T], cmp: impl Fn(&T, &T) -> Ordering) -> Vec<&T> {
    let mut sorted = items.iter().collect_vec();
    sorted.sort_unstable_by(|a, b| cmp(a, b));
    sorted.dedup_by(|a, b| cmp(a, b).is_eq());
    sorted
}

fn distinct_slice_cmp<T>(lhs: &[T], rhs: &[T], cmp: impl Fn(&T, &T) -> Ordering) -> Ordering {
    let lhs = sorted_distinct(lhs, &cmp);
    let rhs = sorted_distinct(rhs, &cmp);
    lhs.iter()
        .zip(&rhs)
        .map(|(a, b)| cmp(a, b))
        .find(|order| !order.is_eq())
        .unwrap_or_else(|| lhs.len().cmp(&rhs.len()))
}

/// Compare sets as occurrence vectors over the ordered union of their elements.
pub(super) fn set_essence_cmp(lhs: &[Literal], rhs: &[Literal]) -> Ordering {
    let lhs = sorted_distinct(lhs, Literal::essence_cmp);
    let rhs = sorted_distinct(rhs, Literal::essence_cmp);

    let (mut lhs_index, mut rhs_index) = (0, 0);
    while lhs_index < lhs.len() && rhs_index < rhs.len() {
        match lhs[lhs_index].essence_cmp(rhs[rhs_index]) {
            Ordering::Equal => {
                lhs_index += 1;
                rhs_index += 1;
            }
            // `lhs` contains the least differing element and `rhs` does not.
            Ordering::Less => return Ordering::Greater,
            // `rhs` contains the least differing element and `lhs` does not.
            Ordering::Greater => return Ordering::Less,
        }
    }
    match (lhs_index < lhs.len(), rhs_index < rhs.len()) {
        (false, false) => Ordering::Equal,
        (true, false) => Ordering::Greater,
        (false, true) => Ordering::Less,
        (true, true) => crate::bug!("set comparison stopped before exhausting either set"),
    }
}

// make possible values of an AbstractLiteral a closed world to make the trait bounds more sane (particularly in Uniplate instances!!)
pub trait AbstractLiteralValue:
    Clone + Eq + PartialEq + Display + Uniplate + Biplate<Field<Self>> + 'static
{
    type Dom: Clone
        + Eq
        + PartialEq
        + Debug
        + Display
        + Quine
        + From<GroundDomain>
        + Into<DomainPtr>;

    /// Index domain used when constructing a list of this length.
    fn implied_list_domain(len: usize) -> Self::Dom;

    /// Whether this domain indexes a list of the given length.
    fn has_implied_list_domain(domain: &Self::Dom, len: usize) -> bool;

    /// Whether the value is literally `tuple()`, so a variant can omit it.
    fn is_empty_tuple(&self) -> bool;
}
impl AbstractLiteralValue for Expression {
    type Dom = DomainPtr;

    /// Keep `variant { None = x }` as written even if `x` denotes `tuple()`.
    fn is_empty_tuple(&self) -> bool {
        match self {
            Expression::AbstractLiteral(_, AbstractLiteral::Tuple(items)) => items.is_empty(),
            Expression::Atomic(_, Atom::Literal(literal)) => literal.is_empty_tuple(),
            _ => false,
        }
    }

    fn implied_list_domain(_len: usize) -> Self::Dom {
        GroundDomain::Int(vec![Range::UnboundedR(1)], None).into()
    }

    fn has_implied_list_domain(domain: &Self::Dom, _len: usize) -> bool {
        let Domain::Ground(domain) = domain.as_ref() else {
            return false;
        };
        matches!(domain.as_ref(), GroundDomain::Int(ranges, _) if ranges.as_slice() == [Range::UnboundedR(1)])
    }
}
impl AbstractLiteralValue for Literal {
    type Dom = Moo<GroundDomain>;

    /// Only the empty tuple can be omitted from a variant value.
    fn is_empty_tuple(&self) -> bool {
        matches!(self, Literal::AbstractLiteral(AbstractLiteral::Tuple(items)) if items.is_empty())
    }

    fn implied_list_domain(len: usize) -> Self::Dom {
        let last = i32::try_from(len).expect("list length must fit an Essence index");
        GroundDomain::Int(vec![Range::Bounded(1, last)], None).into()
    }

    fn has_implied_list_domain(domain: &Self::Dom, len: usize) -> bool {
        let GroundDomain::Int(ranges, _) = domain.as_ref() else {
            return false;
        };
        match ranges.as_slice() {
            [Range::UnboundedR(1)] => true,
            [Range::Bounded(1, last)] => usize::try_from(*last).ok() == Some(len),
            [Range::Single(1)] => len == 1,
            _ => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, Quine)]
#[path_prefix(conjure_cp::ast)]
pub enum AbstractLiteral<T: AbstractLiteralValue> {
    Set(Vec<T>),

    MSet(Vec<T>),

    /// A 1 dimensional matrix slice with an index domain.
    Matrix(Vec<T>, T::Dom),

    // a tuple of literals
    Tuple(Vec<T>),

    Record(Vec<Field<T>>),

    Sequence(Vec<T>),

    Function(Vec<(T, T)>),

    // Variants only contain one of their name-domain pairs
    Variant(Moo<Field<T>>),

    // A list of partitions, each part has a set of values
    Partition(Vec<Vec<T>>),
    Relation(Vec<Vec<T>>),

    /// Cycle notation for a permutation: each inner vec is one cycle. Unlike `Partition`, this is
    /// *sparse* -- any element of the permutation's domain not mentioned in any cycle is an
    /// implicit fixed point (maps to itself), rather than every element needing to be covered.
    Permutation(Vec<Vec<T>>),
}

/// Infer a common domain when the items can be described by one Essence domain.
fn union_item_domains(item_domains: Vec<DomainPtr>) -> Option<DomainPtr> {
    let mut domains = item_domains.into_iter();
    let first = domains.next()?;
    domains.try_fold(first, |lhs, rhs| lhs.union(&rhs)).ok()
}

/// Identical cell domains already describe the whole matrix. A union
/// can discard attributes such as the size bound of a multiset.
fn matrix_cell_domain(lhs: DomainPtr, rhs: &DomainPtr) -> Option<DomainPtr> {
    if &lhs == rhs {
        Some(lhs)
    } else {
        lhs.union(rhs).ok()
    }
}

/// A projection retains only the field domain. Preserve the labels of
/// a literal matrix while its entries are still available.
fn member_domain(expr: &Expression) -> Option<DomainPtr> {
    let domain = expr.domain_of()?;
    if let Some((cell, axes)) = domain.as_matrix()
        && axes.iter().any(|axis| !axis.has_finite_bounds())
        && let Some(labels) = expr
            .with_resolved(super::matrix::bound_index_domains_of_expr)
            .flatten()
    {
        return Some(Domain::matrix(
            cell,
            labels.into_iter().map(Into::into).collect(),
        ));
    }
    Some(domain)
}

impl AbstractLiteral<Expression> {
    /// Infer the domain of a literal from its members.
    pub fn domain_of(&self) -> Option<DomainPtr> {
        match self {
            AbstractLiteral::Set(items) => {
                if items.is_empty() {
                    return Some(Domain::set(
                        SetAttr::new_size(0),
                        Domain::empty(ReturnType::Unknown),
                    ));
                }
                // ensure that all items have a domain, or return None
                let item_domains: Vec<DomainPtr> = items
                    .iter()
                    .map(|x| x.domain_of())
                    .collect::<Option<Vec<DomainPtr>>>()?;

                // union all item domains together
                let item_domain = union_item_domains(item_domains)?;

                let values = items.iter().map(eval_constant).collect::<Option<Vec<_>>>();
                let high = i64::try_from(items.len()).ok()?;
                let bounds = match values {
                    Some(values) => {
                        let n = i64::try_from(distinct_literal_count(&values)).ok()?;
                        SizeBounds::new(n, Some(n))
                    }
                    None => SizeBounds::new(1, Some(high)),
                };
                Some(bounded_set(bounds, item_domain))
            }

            AbstractLiteral::MSet(items) => {
                if items.is_empty() {
                    return Some(Domain::mset(
                        MSetAttr::new(Range::Single(0), Range::Single(0)),
                        Domain::empty(ReturnType::Unknown),
                    ));
                }
                let cardinality = i32::try_from(items.len()).ok()?;
                // ensure that all items have a domain, or return None
                let item_domains: Vec<DomainPtr> = items
                    .iter()
                    .map(|x| x.domain_of())
                    .collect::<Option<Vec<DomainPtr>>>()?;

                // union all item domains together
                let item_domain = union_item_domains(item_domains)?;

                let occurrence = if cardinality == 0 {
                    Range::Single(0)
                } else {
                    Range::Bounded(1, cardinality)
                };
                Some(Domain::mset(
                    MSetAttr::new(Range::Single(cardinality), occurrence),
                    item_domain,
                ))
            }

            AbstractLiteral::Sequence(elems) => {
                let item_domains: Vec<DomainPtr> = elems
                    .iter()
                    .map(|x| x.domain_of())
                    .collect::<Option<Vec<DomainPtr>>>()?;

                // Get the union of all domains in the sequence.
                // i.e. if <(1..3), (1..3), (5), (8..9)> then seq dom is (1..3, 5, 8..9)
                let item_domain = union_item_domains(item_domains)?;

                // The literal's own length is its size: without it nothing downstream can tell
                // how many positions the sequence has.
                let size = Range::Single(i32::try_from(elems.len()).ok()?);
                Some(Domain::sequence(
                    SequenceAttr::<Int> {
                        size,
                        ..SequenceAttr::default()
                    },
                    item_domain,
                ))
            }

            AbstractLiteral::Partition(items) => {
                let item_domains: Vec<DomainPtr> = items
                    .iter()
                    .flatten()
                    .map(|x| x.domain_of())
                    .collect::<Option<Vec<DomainPtr>>>()?;

                let item_domain = if item_domains.is_empty() {
                    Domain::empty(ReturnType::Unknown)
                } else {
                    union_item_domains(item_domains)?
                };

                Some(Domain::partition(
                    PartitionAttr::<Int>::default(),
                    item_domain,
                ))
            }

            AbstractLiteral::Permutation(cycles) => {
                // Flatten the Vec<Vec< into a single vec; unlike partition, elements not
                // mentioned in any cycle are implicit fixed points, so an empty literal (or one
                // with no domain-bearing elements) has no way to infer an inner domain.
                let item_domains: Vec<DomainPtr> = cycles
                    .iter()
                    .flatten()
                    .map(|x| x.domain_of())
                    .collect::<Option<Vec<DomainPtr>>>()?;

                let item_domain = union_item_domains(item_domains)?;

                Some(Domain::permutation(
                    PermutationAttr::<Int>::default(),
                    item_domain,
                ))
            }

            AbstractLiteral::Matrix(items, index) => {
                let item_domains = items
                    .iter()
                    .map(Expression::domain_of)
                    .collect::<Option<Vec<_>>>()?;
                // Rows may be slices, projections or aliases. Combine the
                // cell domains here and check the labels at instantiation.
                let mut indices = vec![index.clone()];
                let element = if let Some((cell, axes)) = item_domains.first()?.as_matrix() {
                    indices.extend(axes);
                    item_domains[1..].iter().try_fold(cell, |domain, row| {
                        let (other, _) = row.as_matrix()?;
                        matrix_cell_domain(domain, &other)
                    })?
                } else {
                    let (first, rest) = item_domains.split_first()?;
                    rest.iter().try_fold(first.clone(), matrix_cell_domain)?
                };
                Some(Domain::matrix(element, indices))
            }
            AbstractLiteral::Tuple(items) => Some(Domain::tuple(
                items
                    .iter()
                    .map(member_domain)
                    .collect::<Option<Vec<_>>>()?,
            )),
            AbstractLiteral::Record(items) => Some(Domain::record(
                items
                    .iter()
                    .map(|field| {
                        Some(super::Field {
                            name: field.name.clone(),
                            value: member_domain(&field.value)?,
                        })
                    })
                    .collect::<Option<Vec<_>>>()?,
            )),
            AbstractLiteral::Function(entries) => {
                let (from, to) = if let Some(((key, image), rest)) = entries.split_first() {
                    let mut from = member_domain(key)?;
                    let mut to = member_domain(image)?;
                    for (key, image) in rest {
                        from = from.union(&member_domain(key)?).ok()?;
                        to = to.union(&member_domain(image)?).ok()?;
                    }
                    (from, to)
                } else {
                    let empty = Domain::empty(ReturnType::Unknown);
                    (empty.clone(), empty)
                };
                Some(Domain::function(
                    super::FuncAttr::<Int>::default(),
                    from,
                    to,
                ))
            }
            // Each literal contributes just its active alternative. A
            // collection of these combines their payload domains, including
            // the ones referenced by a pattern before generator expansion.
            AbstractLiteral::Variant(field) => Some(Domain::variant(vec![Field {
                name: field.name.clone(),
                value: member_domain(&field.value)?,
            }])),
            AbstractLiteral::Relation(rows) => {
                let Some((first, rest)) = rows.split_first() else {
                    // The other operand of a union can supply the missing columns.
                    return Some(Domain::relation(
                        super::RelAttr::<Int> {
                            size: Range::Single(0),
                            ..Default::default()
                        },
                        vec![],
                    ));
                };
                let mut columns = first
                    .iter()
                    .map(Expression::domain_of)
                    .collect::<Option<Vec<_>>>()?;
                for row in rest {
                    if row.len() != columns.len() {
                        return None;
                    }
                    for (column, field) in columns.iter_mut().zip(row) {
                        *column = column.union(&field.domain_of()?).ok()?;
                    }
                }
                Some(Domain::relation(super::RelAttr::<Int>::default(), columns))
            }
        }
    }
}

/// Count distinct values using Essence equality.
pub(super) fn distinct_literal_count<'a>(items: impl IntoIterator<Item = &'a Literal>) -> usize {
    items
        .into_iter()
        .map(EssenceValue::from)
        .collect::<EssenceValueSet>()
        .len()
}

impl Literal {
    /// A constant may be well typed without having a single representable
    /// domain, e.g. a set of matrices with different index labels.
    pub fn try_domain_of(&self) -> Option<DomainPtr> {
        match self {
            Self::AbstractLiteral(value) => value.try_domain_of(),
            _ => Some(self.domain_of()),
        }
    }
}

impl HasDomain for AbstractLiteral<Literal> {
    /// Use when the literal has a known common domain.
    fn domain_of(&self) -> DomainPtr {
        self.try_domain_of()
            .expect("literal should have a common domain")
    }
}

impl AbstractLiteral<Literal> {
    /// Infer a common domain where possible, retaining exact cardinalities.
    fn try_domain_of(&self) -> Option<DomainPtr> {
        let domain = Domain::from_literal_vec(&[Literal::AbstractLiteral(self.clone())]).ok()?;
        Some(match self {
            AbstractLiteral::Set(items) => {
                let (_, inner) = domain.as_set().expect("set literal domain");
                let n =
                    i64::try_from(distinct_literal_count(items)).expect("literal fits in memory");
                bounded_set(SizeBounds::new(n, Some(n)), inner)
            }
            AbstractLiteral::MSet(items) => {
                let (_, inner) = domain.as_mset().expect("multiset literal domain");
                let n = i32::try_from(items.len()).expect("literal cardinality fits i32");
                let occurrence = if n == 0 {
                    Range::Single(0)
                } else {
                    Range::Bounded(1, n)
                };
                Domain::mset(MSetAttr::new(Range::Single(n), occurrence), inner)
            }
            _ => domain,
        })
    }
}

/// Infer the alternatives seen across a literal. Each variant expression
/// describes just its active alternative, e.g. {a = 1} or {b = true}.
fn common_literal_type<'a, T: Typeable + 'a>(items: impl Iterator<Item = &'a T>) -> ReturnType {
    items
        .map(Typeable::return_type)
        .try_fold(ReturnType::Unknown, ReturnType::merge_literal_type)
        .unwrap_or(ReturnType::Unknown)
}

impl<T: AbstractLiteralValue + Typeable> Typeable for AbstractLiteral<T> {
    fn return_type(&self) -> ReturnType {
        let field_type = |field: &Field<T>| Field {
            name: field.name.clone(),
            value: field.value.return_type(),
        };
        match self {
            AbstractLiteral::Set(xs) => ReturnType::Set(Box::new(common_literal_type(xs.iter()))),
            AbstractLiteral::MSet(xs) => ReturnType::MSet(Box::new(common_literal_type(xs.iter()))),
            AbstractLiteral::Sequence(xs) => {
                ReturnType::Sequence(Box::new(common_literal_type(xs.iter())))
            }
            AbstractLiteral::Partition(xs) => {
                ReturnType::Partition(Box::new(common_literal_type(xs.iter().flatten())))
            }
            AbstractLiteral::Permutation(xs) => {
                ReturnType::Permutation(Box::new(common_literal_type(xs.iter().flatten())))
            }
            AbstractLiteral::Matrix(xs, _) => {
                ReturnType::Matrix(Box::new(common_literal_type(xs.iter())))
            }
            AbstractLiteral::Tuple(items) => {
                let mut item_types = vec![];
                for item in items {
                    item_types.push(item.return_type());
                }
                ReturnType::Tuple(item_types)
            }
            AbstractLiteral::Record(items) => {
                let mut item_types: Vec<_> = items.iter().map(field_type).collect();
                item_types.sort();
                ReturnType::Record(item_types)
            }
            AbstractLiteral::Function(items) => ReturnType::Function(
                Box::new(common_literal_type(items.iter().map(|(key, _)| key))),
                Box::new(common_literal_type(items.iter().map(|(_, value)| value))),
            ),
            // A literal on its own only tells us the active alternative.
            AbstractLiteral::Variant(item) => ReturnType::Variant(vec![field_type(item)]),
            AbstractLiteral::Relation(items) => {
                if items.is_empty() {
                    return ReturnType::Relation(vec![ReturnType::Unknown]);
                }
                let item_types = (0..items[0].len())
                    .map(|i| common_literal_type(items.iter().filter_map(|row| row.get(i))))
                    .collect();
                ReturnType::Relation(item_types)
            }
        }
    }
}

impl<T> AbstractLiteral<T>
where
    T: AbstractLiteralValue,
{
    /// Creates a one-based list. A literal value has exactly as many indices as entries.
    pub fn matrix_implied_indices(elems: Vec<T>) -> Self {
        let domain = T::implied_list_domain(elems.len());
        AbstractLiteral::Matrix(elems, domain)
    }

    /// Returns the elements of a one-based list.
    pub fn unwrap_list(&self) -> Option<&Vec<T>> {
        let AbstractLiteral::Matrix(elems, domain) = self else {
            return None;
        };

        T::has_implied_list_domain(domain, elems.len()).then_some(elems)
    }

    /// If this abstract literal is a list, consumes it and returns its elements.
    pub fn into_list(self) -> Option<Vec<T>> {
        let AbstractLiteral::Matrix(elems, domain) = self else {
            return None;
        };

        T::has_implied_list_domain(&domain, elems.len()).then_some(elems)
    }
}

impl<T> Display for AbstractLiteral<T>
where
    T: AbstractLiteralValue,
{
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            AbstractLiteral::Set(elems) => {
                let elems_str: String = elems.iter().map(|x| format!("{x}")).join(",");
                write!(f, "{{{elems_str}}}")
            }
            AbstractLiteral::MSet(elems) => {
                let elems_str: String = elems.iter().map(|x| format!("{x}")).join(",");
                write!(f, "mset({elems_str})")
            }
            AbstractLiteral::Matrix(elems, index_domain) => {
                let elems_str: String = elems.iter().map(|x| format!("{x}")).join(",");
                write!(f, "[{elems_str};{index_domain}]")
            }
            AbstractLiteral::Tuple(elems) if elems.is_empty() => write!(f, "tuple()"),
            AbstractLiteral::Tuple(elems) if let [only] = elems.as_slice() => {
                write!(f, "tuple({only})")
            }
            AbstractLiteral::Tuple(elems) => {
                let elems_str: String = elems.iter().map(|x| format!("{x}")).join(",");
                write!(f, "({elems_str})")
            }
            AbstractLiteral::Sequence(elems) => {
                let elems_str: String = elems.iter().map(|x| format!("{x}")).join(",");
                write!(f, "sequence({elems_str})")
            }
            AbstractLiteral::Partition(parts) => {
                let elems_str: String = parts
                    .iter()
                    .map(|inner| {
                        let elems_str = inner.iter().map(|x| format!("{x}")).join(",");
                        format!("{{{}}}", elems_str)
                    })
                    .join(", ");

                write!(f, "partition({elems_str})")
            }
            AbstractLiteral::Permutation(cycles) => {
                let cycles_str: String = cycles
                    .iter()
                    .map(|cycle| {
                        let elems_str = cycle.iter().map(|x| format!("{x}")).join(",");
                        format!("({elems_str})")
                    })
                    .join(",");

                write!(f, "permutation({cycles_str})")
            }
            AbstractLiteral::Record(entries) => {
                let entries_str: String = entries
                    .iter()
                    .map(|entry| format!("{} = {}", entry.name, entry.value))
                    .join(",");
                write!(f, "record {{{entries_str}}}")
            }
            AbstractLiteral::Function(entries) => {
                let entries_str: String = entries
                    .iter()
                    .map(|entry| format!("{} --> {}", entry.0, entry.1))
                    .join(",");
                write!(f, "function({entries_str})")
            }
            AbstractLiteral::Variant(entry) if entry.value.is_empty_tuple() => {
                write!(f, "variant{{{}}}", entry.name)
            }
            AbstractLiteral::Variant(entry) => {
                write!(f, "variant{{{} = {}}}", entry.name, entry.value)
            }
            AbstractLiteral::Relation(elems) => {
                let elems_str: String = elems
                    .iter()
                    .map(|x| format!("({})", x.iter().map(|x| format!("{x}")).join(",")))
                    .join(",");
                write!(f, "relation({elems_str})")
            }
        }
    }
}

impl<T> Uniplate for AbstractLiteral<T>
where
    T: AbstractLiteralValue + Biplate<AbstractLiteral<T>>,
{
    fn uniplate(&self) -> (Tree<Self>, Box<dyn Fn(Tree<Self>) -> Self>) {
        // walking into T
        match self {
            AbstractLiteral::Set(vec) => {
                let (f1_tree, f1_ctx) = <_ as Biplate<AbstractLiteral<T>>>::biplate(vec);
                (f1_tree, Box::new(move |x| AbstractLiteral::Set(f1_ctx(x))))
            }
            AbstractLiteral::MSet(vec) => {
                let (f1_tree, f1_ctx) = <_ as Biplate<AbstractLiteral<T>>>::biplate(vec);
                (f1_tree, Box::new(move |x| AbstractLiteral::MSet(f1_ctx(x))))
            }
            AbstractLiteral::Matrix(elems, index_domain) => {
                let index_domain = index_domain.clone();
                let (f1_tree, f1_ctx) = <_ as Biplate<AbstractLiteral<T>>>::biplate(elems);
                (
                    f1_tree,
                    Box::new(move |x| AbstractLiteral::Matrix(f1_ctx(x), index_domain.clone())),
                )
            }
            AbstractLiteral::Sequence(vec) => {
                let (f1_tree, f1_ctx) = <_ as Biplate<AbstractLiteral<T>>>::biplate(vec);
                (
                    f1_tree,
                    Box::new(move |x| AbstractLiteral::Sequence(f1_ctx(x))),
                )
            }
            AbstractLiteral::Tuple(elems) => {
                let (f1_tree, f1_ctx) = <_ as Biplate<AbstractLiteral<T>>>::biplate(elems);
                (
                    f1_tree,
                    Box::new(move |x| AbstractLiteral::Tuple(f1_ctx(x))),
                )
            }
            AbstractLiteral::Record(entries) => {
                let (f1_tree, f1_ctx) = <_ as Biplate<AbstractLiteral<T>>>::biplate(entries);
                (
                    f1_tree,
                    Box::new(move |x| AbstractLiteral::Record(f1_ctx(x))),
                )
            }
            AbstractLiteral::Function(entries) => {
                let entry_count = entries.len();
                let flattened: Vec<T> = entries
                    .iter()
                    .flat_map(|(lhs, rhs)| [lhs.clone(), rhs.clone()])
                    .collect();

                let (f1_tree, f1_ctx) =
                    <Vec<T> as Biplate<AbstractLiteral<T>>>::biplate(&flattened);
                (
                    f1_tree,
                    Box::new(move |x| {
                        let rebuilt = f1_ctx(x);
                        assert_eq!(
                            rebuilt.len(),
                            entry_count * 2,
                            "number of function literal children should remain unchanged"
                        );

                        let mut iter = rebuilt.into_iter();
                        let mut pairs = Vec::with_capacity(entry_count);
                        while let (Some(lhs), Some(rhs)) = (iter.next(), iter.next()) {
                            pairs.push((lhs, rhs));
                        }

                        AbstractLiteral::Function(pairs)
                    }),
                )
            }
            AbstractLiteral::Variant(entries) => {
                let (f1_tree, f1_ctx) = <_ as Biplate<AbstractLiteral<T>>>::biplate(entries);
                (
                    f1_tree,
                    Box::new(move |x| AbstractLiteral::Variant(f1_ctx(x))),
                )
            }
            AbstractLiteral::Relation(elems) => {
                let (f1_tree, f1_ctx) = <_ as Biplate<AbstractLiteral<T>>>::biplate(elems);
                (
                    f1_tree,
                    Box::new(move |x| AbstractLiteral::Relation(f1_ctx(x))),
                )
            }
            AbstractLiteral::Partition(elems) => {
                let (f1_tree, f1_ctx) = <_ as Biplate<AbstractLiteral<T>>>::biplate(elems);
                (
                    f1_tree,
                    Box::new(move |x| AbstractLiteral::Partition(f1_ctx(x))),
                )
            }
            AbstractLiteral::Permutation(elems) => {
                let (f1_tree, f1_ctx) = <_ as Biplate<AbstractLiteral<T>>>::biplate(elems);
                (
                    f1_tree,
                    Box::new(move |x| AbstractLiteral::Permutation(f1_ctx(x))),
                )
            }
        }
    }
}

impl<U, To> Biplate<To> for AbstractLiteral<U>
where
    To: Uniplate,
    U: AbstractLiteralValue + Biplate<AbstractLiteral<U>> + Biplate<To>,
    Field<U>: Biplate<AbstractLiteral<U>> + Biplate<To>,
{
    fn biplate(&self) -> (Tree<To>, Box<dyn Fn(Tree<To>) -> Self>) {
        if std::any::TypeId::of::<To>() == std::any::TypeId::of::<AbstractLiteral<U>>() {
            // To ==From => return One(self)

            unsafe {
                // SAFETY: asserted the type equality above
                let self_to = std::mem::transmute::<&AbstractLiteral<U>, &To>(self).clone();
                let tree = Tree::One(self_to);
                let ctx = Box::new(move |x| {
                    let Tree::One(x) = x else {
                        crate::bug!("expected Tree::One");
                    };

                    std::mem::transmute::<&To, &AbstractLiteral<U>>(&x).clone()
                });

                (tree, ctx)
            }
        } else {
            // walking into T
            match self {
                AbstractLiteral::Set(vec) => {
                    let (f1_tree, f1_ctx) = <_ as Biplate<To>>::biplate(vec);
                    (f1_tree, Box::new(move |x| AbstractLiteral::Set(f1_ctx(x))))
                }
                AbstractLiteral::MSet(vec) => {
                    let (f1_tree, f1_ctx) = <_ as Biplate<To>>::biplate(vec);
                    (f1_tree, Box::new(move |x| AbstractLiteral::MSet(f1_ctx(x))))
                }
                AbstractLiteral::Matrix(elems, index_domain) => {
                    use uniplate::impl_helpers::{
                        transmute_if_same_type, try_transmute_if_same_type,
                    };
                    let (items, rebuild) = <Vec<U> as Biplate<To>>::biplate(elems);
                    // Matrix axes are domains in their own right. A pattern
                    // can refer to a parameter here, e.g. [x,y; int(i..)].
                    // Keep the axis out of ordinary expression traversals.
                    if let Some(axis) = transmute_if_same_type::<U::Dom, To>(index_domain) {
                        return (
                            Tree::Many([items, Tree::One(axis.clone())].into()),
                            Box::new(move |x| {
                                let Tree::Many(mut parts) = x else {
                                    crate::bug!("expected the entries and axis of a matrix");
                                };
                                let (Some(xs), Some(Tree::One(axis))) =
                                    (parts.pop_front(), parts.pop_front())
                                else {
                                    crate::bug!("expected the entries and axis of a matrix");
                                };
                                let axis = try_transmute_if_same_type::<To, U::Dom>(&axis);
                                AbstractLiteral::Matrix(rebuild(xs), axis.clone())
                            }),
                        );
                    }
                    let axis = index_domain.clone();
                    (
                        items,
                        Box::new(move |x| AbstractLiteral::Matrix(rebuild(x), axis.clone())),
                    )
                }
                AbstractLiteral::Sequence(vec) => {
                    let (f1_tree, f1_ctx) = <_ as Biplate<To>>::biplate(vec);
                    (
                        f1_tree,
                        Box::new(move |x| AbstractLiteral::Sequence(f1_ctx(x))),
                    )
                }
                AbstractLiteral::Tuple(elems) => {
                    let (f1_tree, f1_ctx) = <_ as Biplate<To>>::biplate(elems);
                    (
                        f1_tree,
                        Box::new(move |x| AbstractLiteral::Tuple(f1_ctx(x))),
                    )
                }
                AbstractLiteral::Record(entries) => {
                    let (f1_tree, f1_ctx) = <_ as Biplate<To>>::biplate(entries);
                    (
                        f1_tree,
                        Box::new(move |x| AbstractLiteral::Record(f1_ctx(x))),
                    )
                }
                AbstractLiteral::Function(entries) => {
                    let entry_count = entries.len();
                    let flattened: Vec<U> = entries
                        .iter()
                        .flat_map(|(lhs, rhs)| [lhs.clone(), rhs.clone()])
                        .collect();

                    let (f1_tree, f1_ctx) = <Vec<U> as Biplate<To>>::biplate(&flattened);
                    (
                        f1_tree,
                        Box::new(move |x| {
                            let rebuilt = f1_ctx(x);
                            assert_eq!(
                                rebuilt.len(),
                                entry_count * 2,
                                "number of function literal children should remain unchanged"
                            );

                            let mut iter = rebuilt.into_iter();
                            let mut pairs = Vec::with_capacity(entry_count);
                            while let (Some(lhs), Some(rhs)) = (iter.next(), iter.next()) {
                                pairs.push((lhs, rhs));
                            }

                            AbstractLiteral::Function(pairs)
                        }),
                    )
                }
                AbstractLiteral::Variant(entries) => {
                    let (f1_tree, f1_ctx) = <_ as Biplate<To>>::biplate(entries);
                    (
                        f1_tree,
                        Box::new(move |x| AbstractLiteral::Variant(f1_ctx(x))),
                    )
                }
                AbstractLiteral::Relation(elems) => {
                    let (f1_tree, f1_ctx) = <_ as Biplate<To>>::biplate(elems);
                    (
                        f1_tree,
                        Box::new(move |x| AbstractLiteral::Relation(f1_ctx(x))),
                    )
                }
                AbstractLiteral::Partition(elems) => {
                    let (f1_tree, f1_ctx) = <_ as Biplate<To>>::biplate(elems);
                    (
                        f1_tree,
                        Box::new(move |x| AbstractLiteral::Partition(f1_ctx(x))),
                    )
                }
                AbstractLiteral::Permutation(elems) => {
                    let (f1_tree, f1_ctx) = <_ as Biplate<To>>::biplate(elems);
                    (
                        f1_tree,
                        Box::new(move |x| AbstractLiteral::Permutation(f1_ctx(x))),
                    )
                }
            }
        }
    }

    fn children_bi_count(&self) -> usize {
        // Manual `biplate` (not derive): delegate counts to the plated containers so wide
        // matrices/lists stay O(1) instead of materialising `children_bi`.
        if std::any::TypeId::of::<To>() == std::any::TypeId::of::<AbstractLiteral<U>>() {
            return 1;
        }
        match self {
            AbstractLiteral::Set(v)
            | AbstractLiteral::MSet(v)
            | AbstractLiteral::Sequence(v)
            | AbstractLiteral::Tuple(v)
            | AbstractLiteral::Matrix(v, _) => <Vec<U> as Biplate<To>>::children_bi_count(v),
            AbstractLiteral::Record(entries) => {
                <Vec<Field<U>> as Biplate<To>>::children_bi_count(entries)
            }
            AbstractLiteral::Variant(entry) => {
                <Moo<Field<U>> as Biplate<To>>::children_bi_count(entry)
            }
            AbstractLiteral::Relation(elems)
            | AbstractLiteral::Partition(elems)
            | AbstractLiteral::Permutation(elems) => {
                <Vec<Vec<U>> as Biplate<To>>::children_bi_count(elems)
            }
            AbstractLiteral::Function(_) => <Self as Biplate<To>>::children_bi(self).len(),
        }
    }

    fn try_replace_child_at_bi(&mut self, index: usize, child: To) -> bool {
        // Same as `children_bi_count`: keep in-place updates for owned vectors (lee-distance).
        if std::any::TypeId::of::<To>() == std::any::TypeId::of::<AbstractLiteral<U>>() {
            if index != 0 {
                return false;
            }
            // SAFETY: TypeId equality means To and AbstractLiteral<U> are the same type.
            unsafe {
                let child_as_self = std::mem::transmute_copy::<To, AbstractLiteral<U>>(&child);
                std::mem::forget(child);
                *self = child_as_self;
            }
            return true;
        }
        match self {
            AbstractLiteral::Set(v)
            | AbstractLiteral::MSet(v)
            | AbstractLiteral::Sequence(v)
            | AbstractLiteral::Tuple(v)
            | AbstractLiteral::Matrix(v, _) => {
                <Vec<U> as Biplate<To>>::try_replace_child_at_bi(v, index, child)
            }
            AbstractLiteral::Record(entries) => {
                <Vec<Field<U>> as Biplate<To>>::try_replace_child_at_bi(entries, index, child)
            }
            AbstractLiteral::Variant(entry) => {
                <Moo<Field<U>> as Biplate<To>>::try_replace_child_at_bi(entry, index, child)
            }
            AbstractLiteral::Relation(elems)
            | AbstractLiteral::Partition(elems)
            | AbstractLiteral::Permutation(elems) => {
                <Vec<Vec<U>> as Biplate<To>>::try_replace_child_at_bi(elems, index, child)
            }
            AbstractLiteral::Function(_) => {
                let mut children = <Self as Biplate<To>>::children_bi(self);
                if index >= children.len() {
                    return false;
                }
                children[index] = child;
                *self = self.with_children_bi(children);
                true
            }
        }
    }
}

impl TryFrom<Literal> for i32 {
    type Error = &'static str;

    fn try_from(value: Literal) -> Result<Self, Self::Error> {
        match value {
            Literal::Int(i) => Ok(i),
            _ => Err("Cannot convert non-i32 literal to i32"),
        }
    }
}

impl TryFrom<Box<Literal>> for i32 {
    type Error = &'static str;

    fn try_from(value: Box<Literal>) -> Result<Self, Self::Error> {
        (*value).try_into()
    }
}

impl TryFrom<&Box<Literal>> for i32 {
    type Error = &'static str;

    fn try_from(value: &Box<Literal>) -> Result<Self, Self::Error> {
        TryFrom::<&Literal>::try_from(value.as_ref())
    }
}

impl TryFrom<&Moo<Literal>> for i32 {
    type Error = &'static str;

    fn try_from(value: &Moo<Literal>) -> Result<Self, Self::Error> {
        TryFrom::<&Literal>::try_from(value.as_ref())
    }
}

impl TryFrom<&Literal> for i32 {
    type Error = &'static str;

    fn try_from(value: &Literal) -> Result<Self, Self::Error> {
        match value {
            Literal::Int(i) => Ok(*i),
            _ => Err("Cannot convert non-i32 literal to i32"),
        }
    }
}

impl TryFrom<Literal> for bool {
    type Error = &'static str;

    fn try_from(value: Literal) -> Result<Self, Self::Error> {
        match value {
            Literal::Bool(b) => Ok(b),
            _ => Err("Cannot convert non-bool literal to bool"),
        }
    }
}

impl TryFrom<&Literal> for bool {
    type Error = &'static str;

    fn try_from(value: &Literal) -> Result<Self, Self::Error> {
        match value {
            Literal::Bool(b) => Ok(*b),
            _ => Err("Cannot convert non-bool literal to bool"),
        }
    }
}

impl TryFrom<Literal> for EnumVariant {
    type Error = &'static str;

    fn try_from(value: Literal) -> Result<Self, Self::Error> {
        match value {
            Literal::EnumVariant(v) => Ok(v),
            _ => Err("Cannot convert non-enum literal to enum variant"),
        }
    }
}

impl TryFrom<&Literal> for EnumVariant {
    type Error = &'static str;

    fn try_from(value: &Literal) -> Result<Self, Self::Error> {
        match value {
            Literal::EnumVariant(v) => Ok(v.clone()),
            _ => Err("Cannot convert non-enum literal to enum variant"),
        }
    }
}

impl From<i32> for Literal {
    fn from(i: i32) -> Self {
        Literal::Int(i)
    }
}

impl From<bool> for Literal {
    fn from(b: bool) -> Self {
        Literal::Bool(b)
    }
}

impl From<Literal> for Ustr {
    fn from(value: Literal) -> Self {
        // TODO: avoid the temporary-allocation of a string by format! here?
        Ustr::from(&format!("{value}"))
    }
}

impl From<AbstractLiteral<Literal>> for Literal {
    fn from(literal: AbstractLiteral<Literal>) -> Self {
        Literal::AbstractLiteral(literal)
    }
}

impl AbstractLiteral<Expression> {
    /// Convert a compound expression whose elements are already literals.
    pub fn into_literals(self) -> Option<AbstractLiteral<Literal>> {
        self.into_literals_with(|expr| match expr {
            Expression::Atomic(_, Atom::Literal(value)) => Some(value),
            Expression::AbstractLiteral(_, literal) => Some(literal.into_literals()?.into()),
            _ => None,
        })
    }
}

impl<T: AbstractLiteralValue<Dom = DomainPtr>> AbstractLiteral<T> {
    /// Convert the elements of a compound literal using the caller's evaluator.
    pub(super) fn into_literals_with(
        self,
        value: impl Fn(T) -> Option<Literal>,
    ) -> Option<AbstractLiteral<Literal>> {
        use AbstractLiteral as A;
        let row = |items: Vec<T>| items.into_iter().map(&value).collect::<Option<Vec<_>>>();
        let rows = |items: Vec<Vec<T>>| items.into_iter().map(row).collect::<Option<Vec<_>>>();
        let field = |f: Field<T>| {
            Some(Field {
                name: f.name,
                value: value(f.value)?,
            })
        };
        Some(match self {
            A::Set(items) => A::Set(row(items)?),
            A::MSet(items) => A::MSet(row(items)?),
            A::Matrix(items, index) => A::Matrix(row(items)?, index.resolve().ok()?),
            A::Tuple(items) => A::Tuple(row(items)?),
            A::Record(fields) => A::Record(fields.into_iter().map(field).collect::<Option<_>>()?),
            A::Sequence(items) => A::Sequence(row(items)?),
            A::Function(entries) => A::Function(
                entries
                    .into_iter()
                    .map(|(k, v)| Some((value(k)?, value(v)?)))
                    .collect::<Option<_>>()?,
            ),
            A::Variant(f) => A::Variant(Moo::new(field(Moo::unwrap_or_clone(f))?)),
            A::Partition(parts) => A::Partition(rows(parts)?),
            A::Relation(tuples) => A::Relation(rows(tuples)?),
            A::Permutation(cycles) => A::Permutation(rows(cycles)?),
        })
    }
}

// need display implementations for other types as well
impl Display for Literal {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match &self {
            Literal::Int(i) => write!(f, "{i}"),
            Literal::Bool(b) => write!(f, "{b}"),
            Literal::EnumVariant(ev) => write!(f, "{}", ev.name()),
            Literal::Unnamed(value) => write!(f, "{}_{}", value.ty.name, value.value),
            Literal::AbstractLiteral(l) => write!(f, "{l}"),
        }
    }
}

#[cfg(test)]
mod tests {

    use super::*;
    use crate::ast::matrix::{flatten, partial_flatten, shape_of};
    use crate::ast::{DeclarationPtr, Metadata, Name};
    use crate::{domain_int_ground, into_matrix, matrix, matrix_lit, range};
    use uniplate::Uniplate;

    /// Every group denotes one value. In particular a borrowed lookup
    /// must find an owned key even when the spellings differ.
    #[test]
    fn essence_equality_laws_for_nested_values() {
        use AbstractLiteral as A;
        let ints = |xs: &[i32]| xs.iter().copied().map(Literal::Int).collect::<Vec<_>>();
        let set = |xs: &[i32]| Literal::from(A::Set(ints(xs)));
        let variant = |tag| {
            Literal::from(A::Variant(Moo::new(Field {
                name: Name::user(tag),
                value: 1.into(),
            })))
        };
        let matrix = |i| {
            Literal::from(A::Matrix(
                ints(&[1]),
                Moo::new(GroundDomain::Int(vec![Range::Single(i)], None)),
            ))
        };
        let mut groups: Vec<Vec<Literal>> = vec![
            vec![true.into()],
            vec![1.into()],
            vec![variant("a")],
            vec![variant("b")],
            vec![matrix(0)],
            vec![matrix(1)],
            vec![A::MSet(ints(&[1, 2])).into(), A::MSet(ints(&[2, 1])).into()],
            vec![A::MSet(ints(&[1, 1, 2])).into()],
            vec![A::Sequence(ints(&[1, 2])).into()],
            vec![A::Sequence(ints(&[2, 1])).into()],
            vec![
                A::Partition(vec![ints(&[1, 2]), ints(&[3])]).into(),
                A::Partition(vec![ints(&[3]), ints(&[2, 1])]).into(),
            ],
            vec![
                A::Permutation(vec![ints(&[1, 2, 3])]).into(),
                A::Permutation(vec![ints(&[4]), ints(&[2, 3, 1])]).into(),
            ],
            vec![A::Permutation(vec![ints(&[3, 2, 1])]).into()],
        ];
        let sets = [set(&[1, 2]), set(&[2, 1]), set(&[2, 1, 2])];
        groups.push(sets.to_vec());
        groups.push(
            sets.iter()
                .map(|s| A::Relation(vec![vec![s.clone(), true.into()]]).into())
                .collect(),
        );
        groups.push(
            sets.iter()
                .map(|s| A::Function(vec![(s.clone(), set(&[3]))]).into())
                .collect(),
        );
        groups.push(
            sets.iter()
                .map(|s| A::Set(vec![A::Tuple(vec![s.clone(), 1.into()]).into()]).into())
                .collect(),
        );

        let mut map = EssenceValueMap::new();
        for (i, values) in groups.iter().enumerate() {
            assert!(map.insert(values[0].clone().into(), i).is_none());
        }
        let values: Vec<_> = groups
            .iter()
            .enumerate()
            .flat_map(|(i, group)| group.iter().map(move |x| (i, x)))
            .collect();
        for &(i, a) in &values {
            assert_eq!(map.get(&EssenceValue::from(a)), Some(&i));
            for &(j, b) in &values {
                let order = a.essence_cmp(b);
                assert_eq!(a.essence_eq(b), i == j);
                assert_eq!(order.is_eq(), i == j);
                assert_eq!(order, b.essence_cmp(a).reverse());
                assert_eq!(a.canonical_value() == b.canonical_value(), i == j);
                for &(_, c) in &values {
                    if order.is_le() && b.essence_cmp(c).is_le() {
                        assert!(a.essence_cmp(c).is_le());
                    }
                }
            }
        }
    }

    #[test]
    fn essence_value_ordering_uses_occurrence_lex_for_sets() {
        let set = |values: &[i32]| {
            Literal::AbstractLiteral(AbstractLiteral::Set(
                values.iter().copied().map(Literal::Int).collect(),
            ))
        };
        let ordered = [
            set(&[]),
            set(&[3]),
            set(&[2]),
            set(&[2, 3]),
            set(&[1]),
            set(&[1, 3]),
            set(&[1, 2]),
            set(&[1, 2, 3]),
        ];

        for pair in ordered.windows(2) {
            assert_eq!(pair[0].essence_cmp(&pair[1]), Ordering::Less);
        }
    }

    #[test]
    fn essence_value_ordering_is_lexicographic_for_tuples_and_matrices() {
        let tuple = |values: &[i32]| {
            Literal::AbstractLiteral(AbstractLiteral::Tuple(
                values.iter().copied().map(Literal::Int).collect(),
            ))
        };
        assert_eq!(tuple(&[1, 2]).essence_cmp(&tuple(&[1, 3])), Ordering::Less);
        assert_eq!(
            tuple(&[1, 2]).essence_cmp(&tuple(&[1, 2, 0])),
            Ordering::Less
        );

        let matrix = |values: &[i32]| {
            Literal::AbstractLiteral(AbstractLiteral::Matrix(
                values.iter().copied().map(Literal::Int).collect(),
                Moo::new(GroundDomain::Int(
                    vec![Range::Bounded(1, values.len() as i32)],
                    None,
                )),
            ))
        };
        assert_eq!(
            matrix(&[1, 2]).essence_cmp(&matrix(&[1, 3])),
            Ordering::Less
        );
    }

    #[test]
    fn mset_domain_accepts_domain_letting_references() {
        let declaration = DeclarationPtr::new_domain_letting(
            Name::user("NUM"),
            Domain::int(vec![Range::Bounded(1, 999)]),
        );
        let alias = Domain::reference(declaration).unwrap();
        let item = Expression::DomainAnnotation(
            Metadata::new(),
            Moo::new(Expression::Atomic(
                Metadata::new(),
                Atom::Literal(Literal::Int(1)),
            )),
            alias,
        );

        let domain = AbstractLiteral::MSet(vec![item.clone(), item])
            .domain_of()
            .unwrap();
        let (_, item_domain) = domain.as_mset().unwrap();

        assert_eq!(
            item_domain.resolve(),
            Ok(Moo::new(GroundDomain::Int(
                vec![Range::Bounded(1, 999)],
                None
            )))
        );
    }

    #[test]
    fn literal_type_survives_different_matrix_labels() {
        let matrix = |index| {
            Literal::from(AbstractLiteral::Matrix(
                vec![Literal::Int(1)],
                Moo::new(GroundDomain::Int(vec![Range::Single(index)], None)),
            ))
        };
        let value = Literal::from(AbstractLiteral::Set(vec![matrix(0), matrix(2)]));
        assert!(value.try_domain_of().is_none());
        let expected = ReturnType::Set(Box::new(ReturnType::Matrix(Box::new(ReturnType::Int))));
        assert_eq!(value.return_type(), expected);
        assert_eq!(Expression::from(value).try_return_type(), Some(expected));
    }

    #[test]
    fn matrix_uniplate_universe() {
        // Can we traverse through matrices with uniplate?
        let my_matrix: AbstractLiteral<Literal> = into_matrix![
            vec![Literal::AbstractLiteral(matrix![Literal::Bool(true);Moo::new(GroundDomain::Bool)]); 5];
            Moo::new(GroundDomain::Bool)
        ];

        let expected_index_domains = vec![Moo::new(GroundDomain::Bool); 6];
        let actual_index_domains: Vec<Moo<GroundDomain>> =
            my_matrix.cata(&move |elem, children| {
                let mut res = vec![];
                res.extend(children.into_iter().flatten());
                if let AbstractLiteral::Matrix(_, index_domain) = elem {
                    res.push(index_domain);
                }

                res
            });

        assert_eq!(actual_index_domains, expected_index_domains);
    }

    #[test]
    fn matrix_flatten() {
        let tensor: AbstractLiteral<Literal> = matrix![
            [
                // batch 1
                [1, 2, 3, 4],
                [5, 6, 7, 8],
                [9, 10, 11, 12]
            ],
            [
                // batch 2
                [13, 14, 15, 16],
                [17, 18, 19, 20],
                [21, 22, 23, 24]
            ]
        ];

        let actual_elems: Vec<Literal> = flatten(&tensor).cloned().collect();
        let expected_elems = (1..25).map(Literal::from).collect::<Vec<_>>();
        assert_eq!(actual_elems, expected_elems);
    }

    #[test]
    fn matrix_domain_1d() {
        let matrix = matrix_lit![10, 11, 12, 13; domain_int_ground!(1..4)];
        let dom = matrix.domain_of();

        let (inner_dom, idx_doms) = dom.as_matrix_ground().expect("must be ground matrix");
        assert_eq!(inner_dom, &domain_int_ground!(10..13));
        assert_eq!(idx_doms.len(), 1);
        assert_eq!(&idx_doms[0], &domain_int_ground!(1..4));
    }

    #[test]
    fn matrix_domain_2d() {
        let matrix = matrix_lit![
            [1, 2, 3, 4],
            [5, 6, 7, 8];
            [
                domain_int_ground!(1..2),
                domain_int_ground!(1..4)
            ]
        ];
        let dom = matrix.domain_of();

        let (inner_dom, idx_doms) = dom.as_matrix_ground().expect("must be ground matrix");
        assert_eq!(inner_dom, &domain_int_ground!(1..8));
        assert_eq!(idx_doms.len(), 2);
        assert_eq!(&idx_doms[0], &domain_int_ground!(1..2));
        assert_eq!(&idx_doms[1], &domain_int_ground!(1..4));
    }

    #[test]
    fn matrix_shape_3d() {
        let tensor: AbstractLiteral<Literal> = matrix![
            [
                [1, 2, 3, 4],
                [5, 6, 7, 8],
                [9, 10, 11, 12]
            ],
            [
                [13, 14, 15, 16],
                [17, 18, 19, 20],
                [21, 22, 23, 24]
            ];
            [
                domain_int_ground!(1..2),
                domain_int_ground!(1..3),
                domain_int_ground!(1..4)
            ]
        ];
        let shape = shape_of(&tensor).expect("shape_of to work on a 3D matrix");

        assert_eq!(shape.size, 24);
        assert_eq!(shape.dims, vec![2, 3, 4]);
        assert_eq!(shape.strides, vec![12, 4, 1]);
        assert_eq!(
            shape.idx_doms,
            vec![
                domain_int_ground!(1..2),
                domain_int_ground!(1..3),
                domain_int_ground!(1..4)
            ]
        );
    }

    #[test]
    fn matrix_partial_flatten() {
        let tensor: AbstractLiteral<Literal> = matrix![
            [
                // batch 1
                [1, 2, 3, 4],
                [5, 6, 7, 8],
                [9, 10, 11, 12]
            ],
            [
                // batch 2
                [13, 14, 15, 16],
                [17, 18, 19, 20],
                [21, 22, 23, 24]
            ]
        ];
        assert_eq!(partial_flatten(0, tensor.clone()), tensor);

        let expected_flatten_1: AbstractLiteral<Literal> = matrix![
            [1, 2, 3, 4],
            [5, 6, 7, 8],
            [9, 10, 11, 12],
            [13, 14, 15, 16],
            [17, 18, 19, 20],
            [21, 22, 23, 24]
        ];
        assert_eq!(partial_flatten(1, tensor.clone()), expected_flatten_1);

        let expected_flatten_2 =
            AbstractLiteral::matrix_implied_indices((1..25).map(Literal::from).collect());
        assert_eq!(partial_flatten(2, tensor), expected_flatten_2);
    }
}
