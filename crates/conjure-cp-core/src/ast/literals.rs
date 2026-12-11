mod matrix_index;

use funcmap::FuncMap;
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
use crate::ast::pretty::pretty_vec;
use crate::bug;
use crate::bug_assert;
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

impl Literal {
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
            literal_slice_cmp(lhs, rhs).then_with(|| matrix_index::compare(lhs_index, rhs_index))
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
            distinct_slice_cmp(lhs, rhs, |(key, value), (other_key, other_value)| {
                key.essence_cmp(other_key)
                    .then_with(|| value.essence_cmp(other_value))
            })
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
fn set_essence_cmp(lhs: &[Literal], rhs: &[Literal]) -> Ordering {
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
        (true, true) => unreachable!(),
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
}
impl AbstractLiteralValue for Expression {
    type Dom = DomainPtr;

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

// TODO: use HasDomain instead once Expression::domain_of returns Domain not Option<Domain>
fn union_item_domains(item_domains: Vec<DomainPtr>, literal_kind: &str) -> Option<DomainPtr> {
    let mut item_domain_iter = item_domains.into_iter();
    let first_item = item_domain_iter.next()?;

    Some(
        item_domain_iter
            .try_fold(first_item, |x, y| x.union(&y))
            .unwrap_or_else(|error| {
                bug!(
                    "taking the union of all item domains of a {literal_kind} literal should succeed: {error}"
                )
            }),
    )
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
                let item_domain = union_item_domains(item_domains, "set")?;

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
                let item_domain = union_item_domains(item_domains, "mset")?;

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
                let item_domain = union_item_domains(item_domains, "sequence")?;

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
                    union_item_domains(item_domains, "partition")?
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

                let item_domain = union_item_domains(item_domains, "permutation")?;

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
                let item_domain = union_item_domains(item_domains, "matrix")?;

                // Combine the dimensions of literal rows, including constant-folded rows.
                // A lookup over matrix-valued expressions selects a whole matrix element.
                let mut indices = vec![index.clone()];
                if items.iter().all(Expression::is_matrix_literal) {
                    let (element, row_indices) = item_domain.as_matrix()?;
                    indices.extend(row_indices);
                    Some(Domain::matrix(element, indices))
                } else {
                    Some(Domain::matrix(item_domain, indices))
                }
            }
            AbstractLiteral::Tuple(items) => Some(Domain::tuple(
                items
                    .iter()
                    .map(Expression::domain_of)
                    .collect::<Option<Vec<_>>>()?,
            )),
            AbstractLiteral::Record(items) => Some(Domain::record(
                items
                    .iter()
                    .map(|field| {
                        Some(super::Field {
                            name: field.name.clone(),
                            value: field.value.domain_of()?,
                        })
                    })
                    .collect::<Option<Vec<_>>>()?,
            )),
            AbstractLiteral::Function(_) => None,
            AbstractLiteral::Variant(_) => None,
            AbstractLiteral::Relation(rows) => {
                let (first, rest) = rows.split_first()?;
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

pub(super) fn distinct_literal_count<'a>(items: impl IntoIterator<Item = &'a Literal>) -> usize {
    let mut sorted = items.into_iter().collect::<Vec<_>>();
    sorted.sort_by(|a, b| a.essence_cmp(b));
    sorted.dedup_by(|a, b| a.essence_cmp(b).is_eq());
    sorted.len()
}

impl HasDomain for AbstractLiteral<Literal> {
    fn domain_of(&self) -> DomainPtr {
        let domain = Domain::from_literal_vec(&[Literal::AbstractLiteral(self.clone())])
            .expect("abstract literals should be correctly typed");
        match self {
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
        }
    }
}

impl Typeable for AbstractLiteral<Expression> {
    fn return_type(&self) -> ReturnType {
        match self {
            AbstractLiteral::Set(items) if items.is_empty() => {
                ReturnType::Set(Box::new(ReturnType::Unknown))
            }
            AbstractLiteral::Set(items) => {
                let item_type = items[0].return_type();

                // if any items do not have a type, return none.
                let item_types: Vec<ReturnType> = items.iter().map(|x| x.return_type()).collect();

                bug_assert!(
                    item_types.iter().all(|x| x == &item_type),
                    "all items in a set should have the same type"
                );

                ReturnType::Set(Box::new(item_type))
            }
            AbstractLiteral::MSet(items) if items.is_empty() => {
                ReturnType::MSet(Box::new(ReturnType::Unknown))
            }
            AbstractLiteral::MSet(items) => {
                let item_type = items[0].return_type();

                // if any items do not have a type, return none.
                let item_types: Vec<ReturnType> = items.iter().map(|x| x.return_type()).collect();

                bug_assert!(
                    item_types.iter().all(|x| x == &item_type),
                    "all items in a set should have the same type"
                );

                ReturnType::MSet(Box::new(item_type))
            }
            AbstractLiteral::Sequence(items) if items.is_empty() => {
                ReturnType::Sequence(Box::new(ReturnType::Unknown))
            }
            AbstractLiteral::Sequence(items) => {
                let item_type = items[0].return_type();

                // if any items do not have a type, return none.
                let item_types: Vec<ReturnType> = items.iter().map(|x| x.return_type()).collect();

                bug_assert!(
                    item_types.iter().all(|x| x == &item_type),
                    "all items in a sequence should have the same type"
                );

                ReturnType::Sequence(Box::new(item_type))
            }
            AbstractLiteral::Partition(items) if items.is_empty() || items[0].is_empty() => {
                ReturnType::Partition(Box::new(ReturnType::Unknown))
            }
            AbstractLiteral::Partition(items) => {
                let item_type = items[0][0].return_type();

                // if any items do not have a type, return none.
                let item_types: Vec<ReturnType> =
                    items.iter().flatten().map(|x| x.return_type()).collect();

                bug_assert!(
                    item_types.iter().all(|x| x == &item_type),
                    "all items in every part of a partition should have the same type"
                );

                ReturnType::Partition(Box::new(item_type))
            }
            AbstractLiteral::Permutation(items) if items.is_empty() || items[0].is_empty() => {
                ReturnType::Permutation(Box::new(ReturnType::Unknown))
            }
            AbstractLiteral::Permutation(items) => {
                let item_type = items[0][0].return_type();

                let item_types: Vec<ReturnType> =
                    items.iter().flatten().map(|x| x.return_type()).collect();

                bug_assert!(
                    item_types.iter().all(|x| x == &item_type),
                    "all items in every cycle of a permutation should have the same type"
                );

                ReturnType::Permutation(Box::new(item_type))
            }
            AbstractLiteral::Matrix(items, _) if items.is_empty() => {
                ReturnType::Matrix(Box::new(ReturnType::Unknown))
            }
            AbstractLiteral::Matrix(items, _) => {
                let item_type = items[0].return_type();

                // if any items do not have a type, return none.
                let item_types: Vec<ReturnType> = items.iter().map(|x| x.return_type()).collect();

                bug_assert!(
                    item_types.iter().all(|x| x == &item_type),
                    "all items in a matrix should have the same type. items: {items} types: {types:#?}",
                    items = pretty_vec(items),
                    types = items
                        .iter()
                        .map(|x| x.return_type())
                        .collect::<Vec<ReturnType>>()
                );

                ReturnType::Matrix(Box::new(item_type))
            }
            AbstractLiteral::Tuple(items) => {
                let mut item_types = vec![];
                for item in items {
                    item_types.push(item.return_type());
                }
                ReturnType::Tuple(item_types)
            }
            AbstractLiteral::Record(items) => {
                let mut item_types = vec![];
                for item in items {
                    item_types.push(item.clone().func_map(|x| x.return_type()));
                }
                item_types.sort();
                ReturnType::Record(item_types)
            }
            AbstractLiteral::Function(items) => {
                if items.is_empty() {
                    return ReturnType::Function(
                        Box::new(ReturnType::Unknown),
                        Box::new(ReturnType::Unknown),
                    );
                }

                // Check that all items have the same return type
                let (x1, y1) = &items[0];
                let (t1, t2) = (x1.return_type(), y1.return_type());
                for (x, y) in items {
                    let (tx, ty) = (x.return_type(), y.return_type());
                    if tx != t1 {
                        bug!("Expected {t1}, got {x}: {tx}");
                    }
                    if ty != t2 {
                        bug!("Expected {t2}, got {y}: {ty}");
                    }
                }

                ReturnType::Function(Box::new(t1), Box::new(t2))
            }
            AbstractLiteral::Variant(item) => {
                // Variants hold multiple possible types. In the case of a literal we know which type it chose
                ReturnType::Variant(vec![item.as_ref().clone().func_map(|x| x.return_type())])
            }
            AbstractLiteral::Relation(items) => {
                if items.is_empty() {
                    return ReturnType::Relation(vec![ReturnType::Unknown]);
                }
                let mut item_types = vec![];
                let x1 = &items[0];
                let size = x1.len();
                for item in x1 {
                    item_types.push(item.return_type());
                }
                for x in items {
                    if x.len() != size {
                        let strs = item_types.iter().map(|x| format!("{}", x)).join(",");
                        bug!("Expected ({strs}) with length {size}, got size {}", x.len());
                    }
                    for i in 1..size {
                        if let Some(new_type) = x.get(i)
                            && let Some(old_type) = item_types.get(i)
                            && new_type.return_type() != *old_type
                        {
                            bug!("Expected {old_type}, got {new_type}");
                        }
                    }
                }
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
                    .join("");

                write!(f, "permutation{cycles_str}")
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
                        panic!();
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
                    let index_domain = index_domain.clone();
                    let (f1_tree, f1_ctx) = <Vec<U> as Biplate<To>>::biplate(elems);
                    (
                        f1_tree,
                        Box::new(move |x| AbstractLiteral::Matrix(f1_ctx(x), index_domain.clone())),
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
    /// If all the elements are literals, returns this as an AbstractLiteral<Literal>.
    /// Otherwise, returns `None`.
    pub fn into_literals(self) -> Option<AbstractLiteral<Literal>> {
        match self {
            AbstractLiteral::Set(elements) => {
                let literals = elements
                    .into_iter()
                    .map(|expr| match expr {
                        Expression::Atomic(_, Atom::Literal(lit)) => Some(lit),
                        Expression::AbstractLiteral(_, abslit) => {
                            Some(Literal::AbstractLiteral(abslit.into_literals()?))
                        }
                        _ => None,
                    })
                    .collect::<Option<Vec<_>>>()?;
                Some(AbstractLiteral::Set(literals))
            }
            AbstractLiteral::MSet(elements) => {
                let literals = elements
                    .into_iter()
                    .map(|expr| match expr {
                        Expression::Atomic(_, Atom::Literal(lit)) => Some(lit),
                        Expression::AbstractLiteral(_, abslit) => {
                            Some(Literal::AbstractLiteral(abslit.into_literals()?))
                        }
                        _ => None,
                    })
                    .collect::<Option<Vec<_>>>()?;
                Some(AbstractLiteral::MSet(literals))
            }
            AbstractLiteral::Partition(elems) => {
                // want to ascertain if every elem in Vec<Vec<Expr>> is a literal. If any are not, return none
                // otherwise confirm it is an abslit<lit>
                let mut partition: Vec<Vec<_>> = Vec::new();

                for part in elems {
                    let literals = part
                        .into_iter()
                        .map(|expr| match expr {
                            Expression::Atomic(_, Atom::Literal(lit)) => Some(lit),
                            Expression::AbstractLiteral(_, abslit) => {
                                Some(Literal::AbstractLiteral(abslit.into_literals()?))
                            }
                            _ => None,
                        })
                        .collect::<Option<Vec<_>>>()?;

                    partition.push(literals);
                }

                Some(AbstractLiteral::Partition(partition))
            }
            AbstractLiteral::Permutation(elems) => {
                let mut permutation: Vec<Vec<_>> = Vec::new();

                for cycle in elems {
                    let literals = cycle
                        .into_iter()
                        .map(|expr| match expr {
                            Expression::Atomic(_, Atom::Literal(lit)) => Some(lit),
                            Expression::AbstractLiteral(_, abslit) => {
                                Some(Literal::AbstractLiteral(abslit.into_literals()?))
                            }
                            _ => None,
                        })
                        .collect::<Option<Vec<_>>>()?;

                    permutation.push(literals);
                }

                Some(AbstractLiteral::Permutation(permutation))
            }
            AbstractLiteral::Matrix(items, domain) => {
                let mut literals = vec![];
                for item in items {
                    let literal = match item {
                        Expression::Atomic(_, Atom::Literal(lit)) => Some(lit),
                        Expression::AbstractLiteral(_, abslit) => {
                            Some(Literal::AbstractLiteral(abslit.into_literals()?))
                        }
                        _ => None,
                    }?;
                    literals.push(literal);
                }

                Some(AbstractLiteral::Matrix(literals, domain.resolve().ok()?))
            }
            AbstractLiteral::Sequence(elements) => {
                let literals = elements
                    .into_iter()
                    .map(|expr| match expr {
                        Expression::Atomic(_, Atom::Literal(lit)) => Some(lit),
                        Expression::AbstractLiteral(_, abslit) => {
                            Some(Literal::AbstractLiteral(abslit.into_literals()?))
                        }
                        _ => None,
                    })
                    .collect::<Option<Vec<_>>>()?;
                Some(AbstractLiteral::Sequence(literals))
            }
            AbstractLiteral::Tuple(items) => {
                let mut literals = vec![];
                for item in items {
                    let literal = match item {
                        Expression::Atomic(_, Atom::Literal(lit)) => Some(lit),
                        Expression::AbstractLiteral(_, abslit) => {
                            Some(Literal::AbstractLiteral(abslit.into_literals()?))
                        }
                        _ => None,
                    }?;
                    literals.push(literal);
                }

                Some(AbstractLiteral::Tuple(literals))
            }
            AbstractLiteral::Record(entries) => {
                let mut literals = vec![];
                for entry in entries {
                    let literal = match entry.value {
                        Expression::Atomic(_, Atom::Literal(lit)) => Some(lit),
                        Expression::AbstractLiteral(_, abslit) => {
                            Some(Literal::AbstractLiteral(abslit.into_literals()?))
                        }
                        _ => None,
                    }?;

                    literals.push((entry.name, literal));
                }
                Some(AbstractLiteral::Record(
                    literals
                        .into_iter()
                        .map(|(name, literal)| Field {
                            name,
                            value: literal,
                        })
                        .collect(),
                ))
            }
            AbstractLiteral::Function(entries) => {
                let mut literals = vec![];
                for (e1, e2) in entries {
                    let literal1 = match e1 {
                        Expression::Atomic(_, Atom::Literal(lit)) => Some(lit),
                        Expression::AbstractLiteral(_, abslit) => {
                            Some(Literal::AbstractLiteral(abslit.into_literals()?))
                        }
                        _ => None,
                    }?;

                    let literal2 = match e2 {
                        Expression::Atomic(_, Atom::Literal(lit)) => Some(lit),
                        Expression::AbstractLiteral(_, abslit) => {
                            Some(Literal::AbstractLiteral(abslit.into_literals()?))
                        }
                        _ => None,
                    }?;

                    literals.push((literal1, literal2));
                }

                Some(AbstractLiteral::Function(literals))
            }
            AbstractLiteral::Variant(entry) => {
                let literal = match entry.value.clone() {
                    Expression::Atomic(_, Atom::Literal(lit)) => Some(lit),
                    Expression::AbstractLiteral(_, abslit) => {
                        Some(Literal::AbstractLiteral(abslit.into_literals()?))
                    }
                    _ => None,
                }?;
                Some(AbstractLiteral::Variant(Moo::new(Field {
                    name: entry.name.clone(),
                    value: literal,
                })))
            }
            AbstractLiteral::Relation(tuples) => {
                let mut literal_tuples = Vec::with_capacity(tuples.len());
                for fields in tuples {
                    let literals = fields
                        .into_iter()
                        .map(|expr| match expr {
                            Expression::Atomic(_, Atom::Literal(lit)) => Some(lit),
                            Expression::AbstractLiteral(_, abslit) => {
                                Some(Literal::AbstractLiteral(abslit.into_literals()?))
                            }
                            _ => None,
                        })
                        .collect::<Option<Vec<_>>>()?;
                    literal_tuples.push(literals);
                }
                Some(AbstractLiteral::Relation(literal_tuples))
            }
        }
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
