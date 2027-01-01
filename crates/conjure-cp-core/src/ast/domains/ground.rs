use crate::ast::domains::attrs::{PartitionAttr, PermutationAttr};
use crate::ast::domains::{JectivityAttr, MSetAttr, PartialityAttr, SequenceAttr};
use crate::ast::enumerated::EnumeratedType;
use crate::ast::pretty::pretty_vec;
use crate::ast::unnamed::UnnamedType;
use crate::ast::{
    AbstractLiteral, DomainOpError, FuncAttr, Literal, Moo, Name, RelAttr, SetAttr, Typeable,
    domains::{domain::Int, range::Range},
    matrix,
    records::Field,
};
use crate::bug_assert;
use crate::range;
#[cfg(test)]
use crate::utils::stirling_second_kind;
use crate::utils::{count_combinations, derangements, restricted_partition_count};
use conjure_cp_core::ast::ReturnType;
use funcmap::FuncMap;
use itertools::{Itertools, izip};
use num_traits::ToPrimitive;
use polyquine::Quine;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{Display, Formatter};
use std::iter::zip;
use uniplate::Uniplate;

pub(super) type FieldGround = Field<Moo<GroundDomain>>;

/// Compare a finite collection's size with the number of values in a domain.
fn covers_domain(count: usize, domain: &GroundDomain) -> Result<bool, DomainOpError> {
    match domain.length() {
        Ok(size) => Ok(count as u64 == size),
        Err(DomainOpError::Unbounded | DomainOpError::TooLarge) => Ok(false),
        Err(error) => Err(error),
    }
}

/// Check injectivity and surjectivity after checking that every image belongs to the codomain.
fn satisfies_jectivity<'a>(
    attr: &JectivityAttr,
    images: impl Iterator<Item = &'a Literal>,
    size: usize,
    codomain: &GroundDomain,
) -> Result<bool, DomainOpError> {
    if *attr == JectivityAttr::None {
        return Ok(true);
    }
    let distinct = crate::ast::literals::distinct_literal_count(images);
    match attr {
        JectivityAttr::Injective => Ok(distinct == size),
        JectivityAttr::Surjective => covers_domain(distinct, codomain),
        JectivityAttr::Bijective => Ok(distinct == size && covers_domain(distinct, codomain)?),
        JectivityAttr::None => {
            crate::bug!("the unrestricted case should have returned before counting images")
        }
    }
}

/// Sorts and merges non-empty inclusive intervals.
fn merge_intervals(mut intervals: Vec<(i32, i32)>) -> Vec<(i32, i32)> {
    intervals.sort_unstable();
    let mut merged: Vec<(i32, i32)> = Vec::new();
    for (lo, hi) in intervals {
        if let Some(last) = merged.last_mut()
            && i64::from(lo) <= i64::from(last.1) + 1
        {
            last.1 = last.1.max(hi);
        } else {
            merged.push((lo, hi));
        }
    }
    merged
}

/// Enumerates the union of finite ranges once per value, in numeric order.
fn integer_values(
    ranges: &[Range<i32>],
) -> Result<impl Iterator<Item = i32> + use<>, DomainOpError> {
    let mut intervals = Vec::with_capacity(ranges.len());
    for range in ranges {
        let lo = *range.low().ok_or(DomainOpError::Unbounded)?;
        let hi = *range.high().ok_or(DomainOpError::Unbounded)?;
        if lo <= hi {
            intervals.push((lo, hi));
        }
    }
    Ok(merge_intervals(intervals)
        .into_iter()
        .flat_map(|(lo, hi)| lo..=hi))
}

/// Print an integer domain with its representation preference, preserving empty ranges.
pub(super) fn write_int_domain<A>(
    f: &mut Formatter<'_>,
    ranges: &[Range<A>],
    representation: Option<&str>,
) -> std::fmt::Result
where
    Range<A>: Display,
{
    if ranges.iter().any(Range::is_unbounded) {
        return f.write_str(&int_type_string(representation));
    }
    let mut args = Vec::new();
    if let Some(representation) = representation {
        args.push(format!("representation {representation}"));
    }
    args.extend(ranges.iter().map(ToString::to_string));
    write!(f, "int({})", args.join(", "))
}

/// ` (representation X)`, for domains whose attribute list holds nothing else; empty without a
/// preference.
pub(super) fn representation_attribute(representation: &Option<String>) -> String {
    match representation {
        Some(representation) => format!(" (representation {representation})"),
        None => String::new(),
    }
}

/// Print the unrestricted integer type with its representation preference.
pub(super) fn int_type_string(representation: Option<&str>) -> String {
    match representation {
        Some(representation) => format!("int(representation {representation}, ..)"),
        None => "int".to_string(),
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Quine, Uniplate)]
#[path_prefix(conjure_cp::ast)]
/// Variants use the project-wide type/domain ordering; keep broad matches in the same order.
pub enum GroundDomain {
    /// An empty domain of a given type
    Empty(ReturnType),
    /// A boolean value (true / false)
    Bool,
    /// An integer value in the given ranges (e.g. int(1, 3..5)), with an optional representation
    /// preference (e.g. `int(representation order, 1..5)`)
    Int(Vec<Range<Int>>, Option<String>),
    /// A tuple of N elements, each with its own domain, and an optional representation preference
    Tuple(Vec<Moo<GroundDomain>>, Option<String>),
    /// A record, with an optional representation preference
    Record(Vec<FieldGround>, Option<String>),
    /// A variant domain with its domain options (reusing field entries), and an optional
    /// representation preference
    Variant(Vec<FieldGround>, Option<String>),
    /// An N-dimensional matrix of elements drawn from the inner domain,
    /// and indices from the n index domains, with an optional representation preference
    Matrix(Moo<GroundDomain>, Vec<Moo<GroundDomain>>, Option<String>),
    /// A sequence of elements drawn from the inner domain
    Sequence(SequenceAttr, Moo<GroundDomain>),
    /// A set of elements drawn from the inner domain
    Set(SetAttr<Int>, Moo<GroundDomain>),
    /// A multiset of elements drawn from the inner domain
    MSet(MSetAttr<Int>, Moo<GroundDomain>),
    /// A function with a domain and codomain
    Function(FuncAttr, Moo<GroundDomain>, Moo<GroundDomain>),
    /// A relation as a set of tuples
    Relation(RelAttr, Vec<Moo<GroundDomain>>),
    /// An enumerated type
    EnumeratedType(Moo<EnumeratedType>, Vec<Range<u32>>),
    /// An unnamed type
    UnnamedType(Moo<UnnamedType>),
    /// A partition
    Partition(PartitionAttr, Moo<GroundDomain>),
    /// A permutation
    Permutation(PermutationAttr, Moo<GroundDomain>),
}

/// Counts partitions of `n` labelled elements into unlabelled blocks that are *all* exactly
/// `block_size` (a `regular` partition), i.e. `n / (block_size! ^ k) / k!` for `k = n /
/// block_size` -- computed by choosing the `k` same-size groups one at a time (dividing out the
/// groups' own arbitrary ordering with one final `/ k!`) rather than via raw factorials, so
/// intermediate values stay as small as the final answer allows.
fn regular_partition_count(n: u64, block_size: u64) -> Result<u64, DomainOpError> {
    if n == 0 {
        return Ok(1);
    }
    if block_size == 0 || !n.is_multiple_of(block_size) {
        return Ok(0);
    }
    let num_parts = n / block_size;
    let mut numerator = 1u64;
    let mut remaining = n;
    for _ in 0..num_parts {
        let choose = count_combinations(remaining, block_size)?;
        numerator = numerator
            .checked_mul(choose)
            .ok_or(DomainOpError::TooLarge)?;
        remaining -= block_size;
    }
    let num_parts_factorial = (1..=num_parts)
        .try_fold(1u64, |acc, x| acc.checked_mul(x))
        .ok_or(DomainOpError::TooLarge)?;
    numerator
        .checked_div(num_parts_factorial)
        .ok_or(DomainOpError::TooLarge)
}

/// Every unordered partition of `elements` into blocks whose size falls in `[block_min,
/// block_max]` (both inclusive; `block_min` is floored to `1`, since a block can't be empty).
///
/// Built by always rooting the block containing the *first* remaining element (`elements` is
/// consumed in its given order), then recursing on whatever's left -- the same canonical
/// construction [`restricted_partition_count`] counts without generating, so the two stay
/// consistent by construction. Each returned partition is a `Vec` of blocks in the order they
/// were rooted; each block is a `Vec` of elements in `[root, ..combination order]`.
fn restricted_partitions(
    elements: &[Literal],
    block_min: usize,
    block_max: usize,
) -> Vec<Vec<Vec<Literal>>> {
    let block_min = block_min.max(1);
    if elements.is_empty() {
        return vec![vec![]];
    }
    let (first, rest) = elements.split_first().expect("checked non-empty above");

    let max_extra = block_max.saturating_sub(1).min(rest.len());
    if block_min.saturating_sub(1) > max_extra {
        return vec![];
    }

    let mut results = vec![];
    for extra in block_min.saturating_sub(1)..=max_extra {
        for combo in rest.iter().cloned().combinations(extra) {
            let mut block = vec![first.clone()];
            block.extend(combo.iter().cloned());

            let remaining: Vec<Literal> = rest
                .iter()
                .filter(|elem| !combo.iter().any(|member| member.essence_eq(elem)))
                .cloned()
                .collect();

            for sub_partition in restricted_partitions(&remaining, block_min, block_max) {
                let mut whole = vec![block.clone()];
                whole.extend(sub_partition);
                results.push(whole);
            }
        }
    }
    results
}

/// Every permutation of `n` in `0..len` (representing positions in `elements`) whose number of
/// non-fixed positions falls in `[moved_min, moved_max]`, returned as the concrete value each
/// position maps to (i.e. `result[i]` is what `elements[i]` is sent to).
fn restricted_permutations(
    elements: &[Literal],
    moved_min: usize,
    moved_max: usize,
) -> impl Iterator<Item = Vec<Literal>> + '_ {
    let n = elements.len();
    (0..n)
        .permutations(n)
        .filter(move |perm| {
            let moved = perm.iter().enumerate().filter(|&(i, p)| i != *p).count();
            moved >= moved_min && moved <= moved_max
        })
        .map(move |perm| perm.into_iter().map(|i| elements[i].clone()).collect())
}

/// The size attribute covering both sizes, for a union of two sequence domains.
///
/// Sizes have to survive the union: without a maximum, nothing downstream can tell how many
/// positions a sequence has -- iterating one, for instance, needs to know the range of positions.
fn union_sequence_sizes(left: &Range<i32>, right: &Range<i32>) -> Range<i32> {
    let bounds = |range: &Range<i32>| match range {
        Range::Single(size) => (*size, Some(*size)),
        Range::Bounded(min, max) => (*min, Some(*max)),
        Range::UnboundedL(max) => (0, Some(*max)),
        Range::UnboundedR(min) => (*min, None),
        Range::Unbounded => (0, None),
    };

    let (left_min, left_max) = bounds(left);
    let (right_min, right_max) = bounds(right);
    let min = left_min.min(right_min);

    match (left_max, right_max) {
        (Some(left_max), Some(right_max)) => {
            let max = left_max.max(right_max);
            if min == max {
                Range::Single(min)
            } else {
                Range::Bounded(min, max)
            }
        }
        _ => Range::UnboundedR(min),
    }
}

/// A union needs the same labels on every axis, even after an empty one.
/// In particular, int(1) and int(1..1) describe the same axis.
fn same_matrix_axes(lhs: &[Moo<GroundDomain>], rhs: &[Moo<GroundDomain>]) -> bool {
    lhs.len() == rhs.len()
        && lhs
            .iter()
            .zip(rhs)
            .all(|(a, b)| crate::ast::literals::matrix_index::compare(a, b).is_eq())
}

impl GroundDomain {
    /// Combine two compatible ground domains.
    pub fn union(&self, other: &GroundDomain) -> Result<GroundDomain, DomainOpError> {
        match (self, other) {
            (GroundDomain::EnumeratedType(lhs, r1), GroundDomain::EnumeratedType(rhs, r2))
                if lhs == rhs =>
            {
                // An empty range list denotes the full enum domain.
                let ranges = if r1.is_empty() || r2.is_empty() {
                    Vec::new()
                } else {
                    let mut ranges = r1.clone();
                    ranges.extend_from_slice(r2);
                    Range::squeeze(&ranges)
                };
                Ok(GroundDomain::EnumeratedType(lhs.clone(), ranges))
            }
            (GroundDomain::UnnamedType(lhs), GroundDomain::UnnamedType(rhs)) if lhs == rhs => {
                Ok(self.clone())
            }
            (GroundDomain::EnumeratedType(_, _) | GroundDomain::UnnamedType(_), _)
            | (_, GroundDomain::EnumeratedType(_, _) | GroundDomain::UnnamedType(_)) => {
                Err(DomainOpError::WrongType)
            }
            (GroundDomain::Empty(ty), dom) | (dom, GroundDomain::Empty(ty)) => {
                if *ty == dom.return_type() {
                    Ok(dom.clone())
                } else {
                    Err(DomainOpError::WrongType)
                }
            }
            (GroundDomain::Bool, GroundDomain::Bool) => Ok(GroundDomain::Bool),
            (GroundDomain::Bool, _) | (_, GroundDomain::Bool) => Err(DomainOpError::WrongType),
            (GroundDomain::Int(r1, _), GroundDomain::Int(r2, _)) => {
                let rngs = r1
                    .iter()
                    .chain(r2.iter())
                    .filter(|range| !range.is_empty())
                    .cloned()
                    .collect::<Vec<_>>();
                Ok(GroundDomain::Int(Range::squeeze(&rngs), None))
            }
            (GroundDomain::Int(_, _), _) | (_, GroundDomain::Int(_, _)) => {
                Err(DomainOpError::WrongType)
            }
            (GroundDomain::Tuple(in1s, _), GroundDomain::Tuple(in2s, _))
                if in1s.len() == in2s.len() =>
            {
                let mut inners = Vec::new();
                for (in1, in2) in zip(in1s, in2s) {
                    inners.push(Moo::new(in1.union(in2)?));
                }
                Ok(GroundDomain::Tuple(inners, None))
            }
            (GroundDomain::Tuple(_, _), _) | (_, GroundDomain::Tuple(_, _)) => {
                Err(DomainOpError::WrongType)
            }
            (GroundDomain::Record(in1s, _), GroundDomain::Record(in2s, _))
                if in1s.len() == in2s.len() =>
            {
                let lhs_fields: BTreeMap<&Name, &Moo<GroundDomain>> =
                    in1s.iter().map(|x| (&x.name, &x.value)).collect();
                let rhs_fields: BTreeMap<&Name, &Moo<GroundDomain>> =
                    in2s.iter().map(|x| (&x.name, &x.value)).collect();
                let mut new_fields = Vec::with_capacity(in1s.len());
                for (n, d) in lhs_fields {
                    let d2 = rhs_fields.get(&n).ok_or(DomainOpError::WrongType)?;
                    let dom = d.union(d2)?;
                    new_fields.push(Field {
                        name: n.clone(),
                        value: dom.into(),
                    });
                }
                Ok(GroundDomain::Record(new_fields, None))
            }
            (GroundDomain::Record(_, _), _) | (_, GroundDomain::Record(_, _)) => {
                Err(DomainOpError::WrongType)
            }
            (GroundDomain::Matrix(in1, idx1, _), GroundDomain::Matrix(in2, idx2, _))
                if same_matrix_axes(idx1, idx2) =>
            {
                Ok(GroundDomain::Matrix(
                    Moo::new(in1.union(in2)?),
                    idx1.clone(),
                    None,
                ))
            }
            (GroundDomain::Matrix(_, _, _), _) | (_, GroundDomain::Matrix(_, _, _)) => {
                Err(DomainOpError::WrongType)
            }
            (GroundDomain::Set(_, in1), GroundDomain::Set(_, in2)) => Ok(GroundDomain::Set(
                SetAttr::default(),
                Moo::new(in1.union(in2)?),
            )),
            (GroundDomain::Set(_, _), _) | (_, GroundDomain::Set(_, _)) => {
                Err(DomainOpError::WrongType)
            }
            (GroundDomain::MSet(_, in1), GroundDomain::MSet(_, in2)) => Ok(GroundDomain::MSet(
                MSetAttr::default(),
                Moo::new(in1.union(in2)?),
            )),
            (GroundDomain::Sequence(attr1, in1), GroundDomain::Sequence(attr2, in2)) => {
                Ok(GroundDomain::Sequence(
                    SequenceAttr {
                        size: union_sequence_sizes(&attr1.size, &attr2.size),
                        ..SequenceAttr::default()
                    },
                    Moo::new(in1.union(in2)?),
                ))
            }
            (GroundDomain::Sequence(_, _), _) | (_, GroundDomain::Sequence(_, _)) => {
                Err(DomainOpError::WrongType)
            }
            (GroundDomain::Function(_, from1, to1), GroundDomain::Function(_, from2, to2)) => {
                // Totality and other attributes may not hold on the combined domains.
                Ok(GroundDomain::Function(
                    FuncAttr::default(),
                    Moo::new(from1.union(from2)?),
                    Moo::new(to1.union(to2)?),
                ))
            }
            (GroundDomain::Function(..), _) | (_, GroundDomain::Function(..)) => {
                Err(DomainOpError::WrongType)
            }
            (GroundDomain::Relation(_, in1s), GroundDomain::Relation(_, in2s)) => {
                // The empty literal relation() has no columns to infer. Use the
                // other operand's arity instead of silently truncating both.
                if in1s.is_empty() || in2s.is_empty() {
                    let columns = if in1s.is_empty() { in2s } else { in1s };
                    return Ok(Self::Relation(RelAttr::default(), columns.clone()));
                }
                if in1s.len() != in2s.len() {
                    return Err(DomainOpError::WrongType);
                }
                let mut inners = Vec::new();
                for (in1, in2) in zip(in1s, in2s) {
                    inners.push(Moo::new(in1.union(in2)?));
                }
                Ok(GroundDomain::Relation(RelAttr::default(), inners))
            }
            (GroundDomain::Relation(..), _) | (_, GroundDomain::Relation(..)) => {
                Err(DomainOpError::WrongType)
            }
            // Literal images can share a domain even when their parts or cycles
            // are written in different orders. No widening is needed in that case.
            _ if self == other => Ok(self.clone()),
            (Self::Variant(left, _), Self::Variant(right, _)) => {
                let mut fields = left.clone();
                for field in right {
                    if let Some(existing) = fields.iter_mut().find(|f| f.name == field.name) {
                        existing.value = Moo::new(existing.value.union(&field.value)?);
                    } else {
                        fields.push(field.clone());
                    }
                }
                Ok(Self::Variant(fields, None))
            }
            // A partition covers exactly its universe. Widening the universe
            // would exclude the partitions of the smaller domain.
            (Self::Partition(_, a), Self::Partition(_, b)) if a == b => {
                Ok(Self::Partition(PartitionAttr::default(), a.clone()))
            }
            // Additional points in a permutation are implicit fixed points.
            (Self::Permutation(_, a), Self::Permutation(_, b)) => Ok(Self::Permutation(
                PermutationAttr::default(),
                Moo::new(a.union(b)?),
            )),
            _ => Err(DomainOpError::WrongType),
        }
    }

    /// Intersect two ground domains. Integer ranges may have infinite endpoints
    /// and are intersected without enumerating their values.
    ///
    /// # Errors
    ///
    ///  - [`DomainOpError::WrongType`] for incompatible or unsupported domains.
    pub fn intersect(&self, other: &GroundDomain) -> Result<GroundDomain, DomainOpError> {
        match (self, other) {
            // one or more arguments is an empty int domain
            (d @ GroundDomain::Empty(ReturnType::Int), GroundDomain::Int(_, _)) => Ok(d.clone()),
            (GroundDomain::Int(_, _), d @ GroundDomain::Empty(ReturnType::Int)) => Ok(d.clone()),
            (GroundDomain::Empty(ReturnType::Int), d @ GroundDomain::Empty(ReturnType::Int)) => {
                Ok(d.clone())
            }

            // one or more arguments is an empty set(int) domain
            (GroundDomain::Set(_, inner1), d @ GroundDomain::Empty(ReturnType::Set(inner2)))
                if matches!(
                    **inner1,
                    GroundDomain::Int(_, _) | GroundDomain::Empty(ReturnType::Int)
                ) && matches!(**inner2, ReturnType::Int) =>
            {
                Ok(d.clone())
            }
            (d @ GroundDomain::Empty(ReturnType::Set(inner1)), GroundDomain::Set(_, inner2))
                if matches!(**inner1, ReturnType::Int)
                    && matches!(
                        **inner2,
                        GroundDomain::Int(_, _) | GroundDomain::Empty(ReturnType::Int)
                    ) =>
            {
                Ok(d.clone())
            }
            (
                d @ GroundDomain::Empty(ReturnType::Set(inner1)),
                GroundDomain::Empty(ReturnType::Set(inner2)),
            ) if matches!(**inner1, ReturnType::Int) && matches!(**inner2, ReturnType::Int) => {
                Ok(d.clone())
            }

            // both arguments are non-empty
            (GroundDomain::Set(_, x), GroundDomain::Set(_, y)) => Ok(GroundDomain::Set(
                SetAttr::default(),
                Moo::new((*x).intersect(y)?),
            )),

            (GroundDomain::Int(a, _), GroundDomain::Int(b, _)) => {
                let ranges = Range::intersection(a, b);
                if ranges.is_empty() {
                    Ok(GroundDomain::Empty(ReturnType::Int))
                } else {
                    Ok(GroundDomain::Int(ranges, None))
                }
            }
            (left, right) if left == right => Ok(left.clone()),
            _ => Err(DomainOpError::WrongType),
        }
    }

    /// Can an inactive variant alternative still supply a padding value?
    /// Check structural bounds without enumerating values or counting
    /// combinations. A negative answer also covers inconclusive bounds.
    pub(crate) fn has_known_padding(&self) -> bool {
        match self {
            Self::Bool | Self::EnumeratedType(..) | Self::UnnamedType(..) => true,
            Self::Int(ranges, _) => ranges.iter().any(|r| !r.is_empty()),
            Self::Tuple(fields, _) => fields.iter().all(|f| f.has_known_padding()),
            Self::Record(fields, _) | Self::Variant(fields, _) => {
                fields.iter().all(|f| f.value.has_known_padding())
            }
            Self::Matrix(inner, ..) => inner.has_known_padding(),
            Self::Sequence(attr, inner) if attr.jectivity == JectivityAttr::None => {
                attr.size.contains(&0) || inner.has_known_padding()
            }
            Self::Set(attr, inner) => {
                let minimum = i64::from(attr.size.low().copied().unwrap_or(0));
                minimum == 0
                    || crate::ast::collection_domains::ground_capacity(inner)
                        .is_some_and(|n| n >= minimum)
            }
            _ => self.sole_empty_collection().is_some(),
        }
    }

    /// Check for empty component domains without enumerating the other
    /// fields. One empty field suffices for a tuple, but a variant needs
    /// every alternative to be empty.
    pub(crate) fn is_known_empty(&self) -> bool {
        match self {
            Self::Empty(_) => true,
            Self::Int(ranges, _) => ranges.iter().all(Range::is_empty),
            Self::Tuple(fields, _) => fields.iter().any(|field| field.is_known_empty()),
            Self::Record(fields, _) => fields.iter().any(|field| field.value.is_known_empty()),
            Self::Variant(fields, _) => fields.iter().all(|field| field.value.is_known_empty()),
            _ => false,
        }
    }

    /// A zero size bound can determine a collection without enumerating its component domains.
    pub(crate) fn sole_empty_collection(&self) -> Option<AbstractLiteral<Literal>> {
        let (size, empty) = match self {
            Self::Set(attrs, _) => (&attrs.size, AbstractLiteral::Set(vec![])),
            Self::MSet(attrs, _)
                if attrs.occurrence.high() == Some(&0) && attrs.size.contains(&0) =>
            {
                return Some(AbstractLiteral::MSet(vec![]));
            }
            Self::MSet(attrs, _) => (&attrs.size, AbstractLiteral::MSet(vec![])),
            Self::Relation(attrs, _) if attrs.binary.is_empty() => {
                (&attrs.size, AbstractLiteral::Relation(vec![]))
            }
            Self::Sequence(attrs, _)
                if matches!(
                    attrs.jectivity,
                    JectivityAttr::None | JectivityAttr::Injective
                ) =>
            {
                (&attrs.size, AbstractLiteral::Sequence(vec![]))
            }
            Self::Function(attrs, from, _)
                if matches!(
                    attrs.jectivity,
                    JectivityAttr::None | JectivityAttr::Injective
                ) && attrs.size.contains(&0)
                    && from.is_known_empty() =>
            {
                return Some(AbstractLiteral::Function(vec![]));
            }
            Self::Function(attrs, _, _)
                if attrs.partiality == PartialityAttr::Partial
                    && matches!(
                        attrs.jectivity,
                        JectivityAttr::None | JectivityAttr::Injective
                    ) =>
            {
                (&attrs.size, AbstractLiteral::Function(vec![]))
            }
            _ => return None,
        };
        (size.high() == Some(&0) && size.contains(&0)).then_some(empty)
    }

    /// Enumerates values when component domains are finite and required size bounds are available.
    pub fn values(&self) -> Result<Box<dyn Iterator<Item = Literal>>, DomainOpError> {
        if self.is_known_empty() {
            return Ok(Box::new(std::iter::empty()));
        }
        if let Some(empty) = self.sole_empty_collection() {
            return Ok(Box::new(std::iter::once(Literal::AbstractLiteral(empty))));
        }
        match self {
            GroundDomain::Empty(_) => Ok(Box::new(vec![].into_iter())),
            GroundDomain::EnumeratedType(ty, ranges) => {
                let values = enum_indices(ty, ranges)
                    .map(|index| {
                        Literal::EnumVariant(crate::ast::enumerated::EnumVariant::new(
                            ty.clone(),
                            index,
                        ))
                    })
                    .collect::<Vec<_>>();
                Ok(Box::new(values.into_iter()))
            }
            GroundDomain::UnnamedType(ty) => {
                let ty = ty.clone();
                Ok(Box::new((1..=ty.size).map(move |value| {
                    Literal::Unnamed(crate::ast::unnamed::UnnamedValue {
                        ty: ty.clone(),
                        value,
                    })
                })))
            }
            GroundDomain::Bool => Ok(Box::new(
                vec![Literal::from(false), Literal::from(true)].into_iter(),
            )),
            GroundDomain::Int(ranges, _) => {
                Ok(Box::new(integer_values(ranges)?.map(Literal::from)))
            }
            GroundDomain::Tuple(elem_doms, _) => Ok(Box::new(
                super::enumeration::product(elem_doms.clone())?
                    .map(|elems| Literal::AbstractLiteral(AbstractLiteral::Tuple(elems))),
            )),
            GroundDomain::Record(entries, _) => {
                // Sort entries by name
                let mut sorted: Vec<&_> = entries.iter().collect();
                sorted.sort_by(|a, b| a.name.cmp(&b.name));

                let names: Vec<_> = sorted.iter().map(|e| e.name.clone()).collect();
                let value_pools: Vec<Vec<Literal>> = sorted
                    .iter()
                    .map(|e| e.value.values().map(|it| it.collect()))
                    .collect::<Result<_, _>>()?;

                // Generate all combinations in lexicographic order
                let iter = value_pools
                    .into_iter()
                    .multi_cartesian_product()
                    .map(move |vals| {
                        let record_entries = names
                            .iter()
                            .cloned()
                            .zip(vals)
                            .map(|(name, value)| Field { name, value })
                            .collect();
                        Literal::AbstractLiteral(AbstractLiteral::Record(record_entries))
                    });

                Ok(Box::new(iter))
            }
            GroundDomain::Variant(entries, _) => {
                let values = entries
                    .iter()
                    .map(|entry| {
                        let name = entry.name.clone();
                        entry.value.values().map(|values| {
                            values.map(move |value| {
                                Literal::AbstractLiteral(AbstractLiteral::Variant(Moo::new(
                                    Field {
                                        name: name.clone(),
                                        value,
                                    },
                                )))
                            })
                        })
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(Box::new(values.into_iter().flatten()))
            }
            GroundDomain::Matrix(elem_dom, idx_doms, _) => {
                let shape = matrix::shape_of_dom(self)?;
                let idx_doms = idx_doms.clone();

                // Collect all possible element values
                let elem_values: Vec<Literal> = if shape.size == 0 {
                    vec![]
                } else {
                    elem_dom.values()?.collect()
                };

                // Generate all possible cell assignments in lexicographic order
                let iter = std::iter::repeat_n(elem_values, shape.size)
                    .multi_cartesian_product()
                    .map(move |flat_elems| {
                        matrix::unflatten_matrix::<Literal>(&flat_elems, &idx_doms, &shape.strides)
                    });

                Ok(Box::new(iter))
            }
            GroundDomain::Sequence(attrs, inner_dom) => {
                super::enumeration::sequences(attrs, inner_dom)
            }
            GroundDomain::Set(attrs, inner_dom) => super::enumeration::sets(attrs, inner_dom),
            GroundDomain::MSet(attrs, inner) => super::enumeration::multisets(attrs, inner),
            GroundDomain::Function(attrs, domain, codomain) => {
                super::enumeration::functions(attrs, domain, codomain)
            }
            GroundDomain::Relation(attrs, domains) => super::enumeration::relations(attrs, domains),
            GroundDomain::Partition(attr, inner_dom) => {
                let elements: Vec<Literal> = inner_dom.values()?.collect();
                let n = elements.len();

                let block_lo = attr.part_len.low().copied().unwrap_or(1).max(1) as usize;
                let block_hi = attr
                    .part_len
                    .high()
                    .copied()
                    .map(|h| (h.max(0) as usize).min(n))
                    .unwrap_or(n);
                let parts_lo = attr.num_parts.low().copied().unwrap_or(0).max(0) as usize;
                let parts_hi = attr
                    .num_parts
                    .high()
                    .copied()
                    .map(|h| (h.max(0) as usize).min(n))
                    .unwrap_or(n);
                let is_regular = attr.is_regular;

                let partitions = if n > 0 && block_lo > block_hi {
                    vec![]
                } else {
                    restricted_partitions(&elements, block_lo, block_hi)
                };
                let iter = partitions.into_iter().filter(move |parts| {
                    let k = parts.len();
                    if k < parts_lo || k > parts_hi {
                        return false;
                    }
                    !is_regular
                        || parts
                            .first()
                            .is_none_or(|first| parts.iter().all(|p| p.len() == first.len()))
                });
                Ok(Box::new(iter.map(|parts| {
                    Literal::AbstractLiteral(AbstractLiteral::Partition(parts))
                })))
            }
            GroundDomain::Permutation(attr, inner_dom) => {
                let elements: Vec<Literal> = inner_dom.values()?.collect();
                let n = elements.len();

                let moved_lo = attr.num_moved.low().copied().unwrap_or(0).max(0) as usize;
                let moved_hi = attr
                    .num_moved
                    .high()
                    .copied()
                    .map(|h| (h.max(0) as usize).min(n))
                    .unwrap_or(n);

                if moved_lo > moved_hi {
                    return Ok(Box::new(std::iter::empty()));
                }
                let mappings: Vec<Vec<Literal>> =
                    restricted_permutations(&elements, moved_lo, moved_hi).collect();
                let values = mappings.into_iter().map(move |mapped| {
                    Literal::permutation_from_mapping(&elements, elements.iter().zip(&mapped))
                        .expect("permutation enumeration produces a bijection")
                });
                Ok(Box::new(values.collect_vec().into_iter()))
            }
        }
    }

    /// Counts this domain exactly when the result can be established within the work limits.
    ///
    /// # Errors
    ///
    /// - [`DomainOpError::Unbounded`] if the input domain is of infinite size.
    /// - [`DomainOpError::TooLarge`] if the calculation exceeds the supported integer bounds.
    /// - [`DomainOpError::CardinalityUnavailable`] if exact counting needs excessive work.
    pub fn length(&self) -> Result<u64, DomainOpError> {
        if self.is_known_empty() {
            return Ok(0);
        }
        if self.sole_empty_collection().is_some() {
            return Ok(1);
        }
        match self {
            GroundDomain::Empty(_) => Ok(0),
            GroundDomain::Bool => Ok(2),
            GroundDomain::Int(_, _) => crate::ast::collection_domains::ground_capacity(self)
                .map(|count| count as u64)
                .ok_or(DomainOpError::Unbounded),
            GroundDomain::Tuple(domains, _) => {
                let mut ans = 1u64;
                for domain in domains {
                    ans = ans
                        .checked_mul(domain.length()?)
                        .ok_or(DomainOpError::TooLarge)?;
                }
                Ok(ans)
            }
            GroundDomain::Record(entries, _) => {
                // A record is just a named tuple
                let mut ans = 1u64;
                for entry in entries {
                    let sz = entry.value.length()?;
                    ans = ans.checked_mul(sz).ok_or(DomainOpError::TooLarge)?;
                }
                Ok(ans)
            }
            GroundDomain::Variant(entries, _) => {
                let mut ans = 0u64;
                for entry in entries {
                    let sz = entry.value.length()?;
                    // Only one field can be in the variant at once
                    ans = ans.checked_add(sz).ok_or(DomainOpError::TooLarge)?;
                }
                Ok(ans)
            }
            GroundDomain::Matrix(inner_domain, idx_domains, _) => {
                let exp = idx_domains.iter().try_fold(1u32, |acc, val| {
                    let len = u32::try_from(val.length()?).map_err(|_| DomainOpError::TooLarge)?;
                    acc.checked_mul(len).ok_or(DomainOpError::TooLarge)
                })?;
                if exp == 0 {
                    return Ok(1);
                }
                inner_domain
                    .length()?
                    .checked_pow(exp)
                    .ok_or(DomainOpError::TooLarge)
            }
            GroundDomain::Sequence(attrs, inner) => {
                let inner_len = inner.length()?;
                if inner_len == 0 {
                    return Ok(u64::from(attrs.size.contains(&0)));
                }
                let injective = matches!(
                    attrs.jectivity,
                    JectivityAttr::Injective | JectivityAttr::Bijective
                );
                let (mut minimum, mut maximum) = super::enumeration::cardinality_bounds(
                    &attrs.size,
                    injective.then_some(inner_len),
                )?;
                if matches!(
                    attrs.jectivity,
                    JectivityAttr::Surjective | JectivityAttr::Bijective
                ) {
                    minimum = minimum.max(inner_len);
                }
                if matches!(attrs.jectivity, JectivityAttr::Bijective) {
                    maximum = maximum.min(inner_len);
                }
                (minimum..=maximum).try_fold(0u64, |total, size| {
                    total
                        .checked_add(super::enumeration::assignment_count(
                            size,
                            inner_len,
                            &attrs.jectivity,
                        )?)
                        .ok_or(DomainOpError::TooLarge)
                })
            }
            GroundDomain::Set(set_attr, inner_domain) => {
                let inner_len = inner_domain.length()?;
                let (min_sz, max_sz) =
                    super::enumeration::cardinality_bounds(&set_attr.size, Some(inner_len))?;
                if min_sz > max_sz {
                    return Ok(0);
                }
                let mut ans = 0u64;
                for sz in min_sz..=max_sz {
                    let c = count_combinations(inner_len, sz)?;
                    ans = ans.checked_add(c).ok_or(DomainOpError::TooLarge)?;
                }
                Ok(ans)
            }
            GroundDomain::MSet(attrs, inner) => super::enumeration::multiset_length(attrs, inner),
            GroundDomain::Function(attrs, domain, codomain) => {
                let domain_len = domain.length()?;
                let codomain_len = codomain.length()?;
                let (mut minimum, mut maximum) =
                    super::enumeration::cardinality_bounds(&attrs.size, Some(domain_len))?;
                if attrs.partiality == PartialityAttr::Total {
                    return if domain_len < minimum || domain_len > maximum {
                        Ok(0)
                    } else {
                        super::enumeration::assignment_count(
                            domain_len,
                            codomain_len,
                            &attrs.jectivity,
                        )
                    };
                }
                if codomain_len == 0 {
                    maximum = 0;
                }
                if matches!(
                    attrs.jectivity,
                    JectivityAttr::Injective | JectivityAttr::Bijective
                ) {
                    maximum = maximum.min(codomain_len);
                }
                if matches!(
                    attrs.jectivity,
                    JectivityAttr::Surjective | JectivityAttr::Bijective
                ) {
                    minimum = minimum.max(codomain_len);
                }
                (minimum..=maximum).try_fold(0u64, |total, size| {
                    let choose = count_combinations(domain_len, size)?;
                    let assign =
                        super::enumeration::assignment_count(size, codomain_len, &attrs.jectivity)?;
                    choose
                        .checked_mul(assign)
                        .and_then(|count| total.checked_add(count))
                        .ok_or(DomainOpError::TooLarge)
                })
            }
            GroundDomain::Relation(attrs, domains) => {
                super::enumeration::relation_length(attrs, domains)
            }
            GroundDomain::Partition(attr, inner_domain) => {
                let n = inner_domain.length()?;
                if n == 0 {
                    return Ok(u64::from(attr.num_parts.contains(&0)));
                }
                let block_lo = attr.part_len.low().copied().unwrap_or(1).max(1) as u64;
                let block_hi = attr
                    .part_len
                    .high()
                    .copied()
                    .map(|h| (h.max(0) as u64).min(n))
                    .unwrap_or(n);
                let parts_lo = attr.num_parts.low().copied().unwrap_or(0).max(0) as u64;
                let parts_hi = attr
                    .num_parts
                    .high()
                    .copied()
                    .map(|h| (h.max(0) as u64).min(n))
                    .unwrap_or(n);
                if block_lo > block_hi || parts_lo > parts_hi {
                    return Ok(0);
                }

                if attr.is_regular {
                    let mut ans = 0u64;
                    for block_size in block_lo..=block_hi {
                        if n % block_size != 0 {
                            continue;
                        }
                        let num_parts = n / block_size;
                        if num_parts < parts_lo || num_parts > parts_hi {
                            continue;
                        }
                        let c = regular_partition_count(n, block_size)?;
                        ans = ans.checked_add(c).ok_or(DomainOpError::TooLarge)?;
                    }
                    Ok(ans)
                } else {
                    let mut ans = 0u64;
                    for num_parts in parts_lo..=parts_hi {
                        let c = restricted_partition_count(n, num_parts, block_lo, block_hi)?;
                        ans = ans.checked_add(c).ok_or(DomainOpError::TooLarge)?;
                    }
                    Ok(ans)
                }
            }
            GroundDomain::Permutation(attr, inner_domain) => {
                let n = inner_domain.length()?;
                let moved_lo = attr.num_moved.low().copied().unwrap_or(0).max(0) as u64;
                let moved_hi = attr
                    .num_moved
                    .high()
                    .copied()
                    .map(|h| (h.max(0) as u64).min(n))
                    .unwrap_or(n);
                if moved_lo > moved_hi {
                    return Ok(0);
                }

                let mut ans = 0u64;
                for moved in moved_lo..=moved_hi {
                    let choose = count_combinations(n, moved)?;
                    let derange = derangements(moved)?;
                    let term = choose.checked_mul(derange).ok_or(DomainOpError::TooLarge)?;
                    ans = ans.checked_add(term).ok_or(DomainOpError::TooLarge)?;
                }
                Ok(ans)
            }
            GroundDomain::EnumeratedType(et, ranges) => Ok(enum_indices(et, ranges).count() as u64),
            GroundDomain::UnnamedType(ty) => Ok(ty.size as u64),
        }
    }

    /// Get size of this domain as a [usize]
    pub fn len_usize(&self) -> Result<usize, DomainOpError> {
        self.length()?
            .try_into()
            .map_err(|_| DomainOpError::TooLarge)
    }

    /// Whether the literal belongs to this domain.
    pub fn contains(&self, lit: &Literal) -> Result<bool, DomainOpError> {
        // not adding a generic wildcard condition for all domains, so that this gives a compile
        // error when a domain is added.
        match self {
            // empty domain can't contain anything
            GroundDomain::Empty(_) => Ok(false),
            GroundDomain::Bool => match lit {
                Literal::Bool(_) => Ok(true),
                _ => Ok(false),
            },
            GroundDomain::Int(ranges, _) => match lit {
                Literal::Int(x) => {
                    if ranges.is_empty() {
                        return Ok(false);
                    };

                    Ok(ranges.iter().any(|range| range.contains(x)))
                }
                _ => Ok(false),
            },
            GroundDomain::Tuple(elem_domains, _) => {
                match lit {
                    Literal::AbstractLiteral(AbstractLiteral::Tuple(literal_elems)) => {
                        if elem_domains.len() != literal_elems.len() {
                            return Ok(false);
                        }

                        // for every element in the tuple literal, check if it is in the corresponding domain
                        for (elem_domain, elem) in itertools::izip!(elem_domains, literal_elems) {
                            if !elem_domain.contains(elem)? {
                                return Ok(false);
                            }
                        }

                        Ok(true)
                    }
                    _ => Ok(false),
                }
            }
            GroundDomain::Record(entries, _) => match lit {
                Literal::AbstractLiteral(AbstractLiteral::Record(lit_entries)) => {
                    if entries.len() != lit_entries.len() {
                        return Ok(false);
                    }

                    let fields = lit_entries
                        .iter()
                        .map(|field| (&field.name, &field.value))
                        .collect::<BTreeMap<_, _>>();
                    if fields.len() != entries.len() {
                        return Ok(false);
                    }
                    for entry in entries {
                        let Some(value) = fields.get(&entry.name) else {
                            return Ok(false);
                        };
                        if !entry.value.contains(value)? {
                            return Ok(false);
                        }
                    }
                    Ok(true)
                }
                _ => Ok(false),
            },
            GroundDomain::Variant(entries, _) => match lit {
                Literal::AbstractLiteral(AbstractLiteral::Variant(lit_entry)) => {
                    let Some(entry) = entries.iter().find(|entry| entry.name == lit_entry.name)
                    else {
                        return Ok(false);
                    };
                    entry.value.contains(&lit_entry.value)
                }
                _ => Ok(false),
            },
            GroundDomain::Matrix(elem_domain, index_domains, _) => {
                match lit {
                    Literal::AbstractLiteral(AbstractLiteral::Matrix(elems, idx_domain)) => {
                        // Matrix literals are represented as nested 1d matrices, so the elements of
                        // the matrix literal will be the inner dimensions of the matrix.

                        if elems.is_empty()
                            && index_domains
                                .iter()
                                .any(|index_domain| index_domain.length() == Ok(0))
                        {
                            return Ok(true);
                        }

                        let Some((current_index_domain, remaining_index_domains)) =
                            index_domains.split_first()
                        else {
                            crate::bug!("a matrix should have at least one index domain");
                        };

                        let realised =
                            matrix::bound_index_domain_from_length(idx_domain.clone(), elems.len());
                        if !crate::ast::literals::matrix_index::compare(
                            current_index_domain,
                            &realised,
                        )
                        .is_eq()
                        {
                            return Ok(false);
                        };

                        let next_elem_domain = if remaining_index_domains.is_empty() {
                            // Base case - we have a 1D row. Now check if all elements in the
                            // literal are in this row's element domain.
                            elem_domain.as_ref().clone()
                        } else {
                            // Otherwise, go down a dimension (e.g. 2D matrix inside a 3D tensor)
                            GroundDomain::Matrix(
                                elem_domain.clone(),
                                remaining_index_domains.to_vec(),
                                None,
                            )
                        };

                        for elem in elems {
                            if !next_elem_domain.contains(elem)? {
                                return Ok(false);
                            }
                        }

                        Ok(true)
                    }
                    _ => Ok(false),
                }
            }
            GroundDomain::Sequence(seq_attr, inner_dom) => match lit {
                Literal::AbstractLiteral(AbstractLiteral::Sequence(elems)) => {
                    let sz = elems.len().to_i32().ok_or(DomainOpError::TooLarge)?;
                    if !seq_attr.size.contains(&sz) {
                        return Ok(false);
                    }

                    for elem in elems {
                        if !inner_dom.contains(elem)? {
                            return Ok(false);
                        }
                    }
                    satisfies_jectivity(&seq_attr.jectivity, elems.iter(), elems.len(), inner_dom)
                }
                _ => Ok(false),
            },
            GroundDomain::Set(set_attr, inner_domain) => match lit {
                Literal::AbstractLiteral(AbstractLiteral::Set(lit_elems)) => {
                    // check if the literal's size is allowed by the set attribute
                    let sz = crate::ast::literals::distinct_literal_count(lit_elems)
                        .to_i32()
                        .ok_or(DomainOpError::TooLarge)?;
                    if !set_attr.size.contains(&sz) {
                        return Ok(false);
                    }

                    for elem in lit_elems {
                        if !inner_domain.contains(elem)? {
                            return Ok(false);
                        }
                    }
                    Ok(true)
                }
                _ => Ok(false),
            },
            GroundDomain::MSet(mset_attr, inner_domain) => match lit {
                Literal::AbstractLiteral(AbstractLiteral::MSet(lit_elems)) => {
                    // check if the literal's size is allowed by the mset attribute
                    let sz = lit_elems.len().to_i32().ok_or(DomainOpError::TooLarge)?;
                    if !mset_attr.size.contains(&sz) {
                        return Ok(false);
                    }

                    for elem in lit_elems {
                        if !inner_domain.contains(elem)? {
                            return Ok(false);
                        }
                    }
                    if mset_attr.occurrence != Range::Unbounded {
                        let elements = lit_elems.iter().sorted_unstable_by(|a, b| a.essence_cmp(b));
                        for group in elements.as_slice().chunk_by(|a, b| a.essence_eq(b)) {
                            if !mset_attr.occurrence.contains(&Int::try_from(group.len())?) {
                                return Ok(false);
                            }
                        }
                    }
                    Ok(true)
                }
                _ => Ok(false),
            },
            GroundDomain::Function(func_attr, domain, codomain) => match lit {
                Literal::AbstractLiteral(AbstractLiteral::Function(lit_elems)) => {
                    let Some(size) = crate::ast::literals::mapping_count(lit_elems) else {
                        return Ok(false);
                    };
                    let sz = Int::try_from(size)?;
                    if !func_attr.size.contains(&sz) {
                        return Ok(false);
                    }
                    if func_attr.partiality == PartialityAttr::Total
                        && !covers_domain(size, domain)?
                    {
                        return Ok(false);
                    }
                    for lit in lit_elems {
                        let domain_element = &lit.0;
                        let codomain_element = &lit.1;
                        if !domain.contains(domain_element)? {
                            return Ok(false);
                        }
                        if !codomain.contains(codomain_element)? {
                            return Ok(false);
                        }
                    }
                    satisfies_jectivity(
                        &func_attr.jectivity,
                        lit_elems.iter().map(|(_, image)| image),
                        size,
                        codomain,
                    )
                }
                _ => Ok(false),
            },
            GroundDomain::Relation(rel_attr, inner_domains) => match lit {
                Literal::AbstractLiteral(AbstractLiteral::Relation(lit_elems)) => {
                    // check if the literal's size is allowed by the attributes
                    let sz = crate::ast::literals::relation_count(lit_elems)
                        .to_i32()
                        .ok_or(DomainOpError::TooLarge)?;
                    if !rel_attr.size.contains(&sz) {
                        return Ok(false);
                    }

                    for elem_tuple in lit_elems {
                        if elem_tuple.len() == inner_domains.len() {
                            for (elem, inner_dom) in elem_tuple.iter().zip(inner_domains.iter()) {
                                if !inner_dom.contains(elem)? {
                                    return Ok(false);
                                }
                            }
                        } else {
                            return Ok(false);
                        }
                    }
                    if rel_attr.binary.is_empty() {
                        return Ok(true);
                    }
                    let [lhs, rhs] = inner_domains.as_slice() else {
                        return Ok(false);
                    };
                    Ok(lhs == rhs
                        && rel_attr
                            .binary
                            .iter()
                            .all(|attr| super::enumeration::binary_relation(attr, lit_elems, lhs)))
                }
                _ => Ok(false),
            },
            GroundDomain::Partition(attr, dom) => match lit {
                Literal::AbstractLiteral(AbstractLiteral::Partition(lit_elems)) => {
                    use crate::ast::literals::{
                        distinct_literal_count, set_essence_cmp, sorted_distinct,
                    };

                    let parts = sorted_distinct(lit_elems, |a, b| set_essence_cmp(a, b));
                    if !attr.num_parts.contains(&Int::try_from(parts.len())?) {
                        return Ok(false);
                    }
                    let mut participants = Vec::new();
                    let mut first_size = None;
                    for part in parts {
                        let members = sorted_distinct(part, Literal::essence_cmp);
                        let size = Int::try_from(members.len())?;
                        if size == 0
                            || !attr.part_len.contains(&size)
                            || (attr.is_regular && *first_size.get_or_insert(size) != size)
                        {
                            return Ok(false);
                        }
                        for member in members {
                            if !dom.contains(member)? {
                                return Ok(false);
                            }
                            participants.push(member);
                        }
                    }
                    Ok(
                        distinct_literal_count(participants.iter().copied()) == participants.len()
                            && covers_domain(participants.len(), dom)?,
                    )
                }
                _ => Ok(false),
            },
            GroundDomain::EnumeratedType(ty, ranges) => Ok(matches!(lit,
                Literal::EnumVariant(value) if value.ty == *ty && (value.variant as usize) < ty.len()
                && (ranges.is_empty() || ranges.iter().any(|range| range.contains(&value.variant)))
            )),
            GroundDomain::UnnamedType(ty) => Ok(
                matches!(lit, Literal::Unnamed(value) if value.ty == *ty && (1..=ty.size).contains(&value.value)),
            ),
            GroundDomain::Permutation(attr, dom) => match lit {
                Literal::AbstractLiteral(AbstractLiteral::Permutation(cycles)) => {
                    let sz = crate::ast::literals::moved_point_count(cycles)
                        .to_i32()
                        .ok_or(DomainOpError::TooLarge)?;
                    if !attr.num_moved.contains(&sz) {
                        return Ok(false);
                    }

                    if crate::ast::literals::distinct_literal_count(cycles.iter().flatten())
                        != cycles.iter().map(Vec::len).sum::<usize>()
                    {
                        return Ok(false);
                    }
                    for elem in cycles.iter().flatten() {
                        if !dom.contains(elem)? {
                            return Ok(false);
                        }
                    }
                    Ok(true)
                }
                _ => Ok(false),
            },
        }
    }

    /// Returns a list of all possible values in an integer domain.
    ///
    /// # Errors
    ///
    /// - [`DomainOpError::NotInteger`] if the domain is not an integer domain.
    /// - [`DomainOpError::Unbounded`] if the domain is unbounded.
    pub fn values_i32(&self) -> Result<Vec<i32>, DomainOpError> {
        if let GroundDomain::Empty(ReturnType::Int) = self {
            return Ok(vec![]);
        }
        let GroundDomain::Int(ranges, _) = self else {
            return Err(DomainOpError::NotInteger(self.return_type()));
        };

        Ok(integer_values(ranges)?.collect())
    }

    /// Creates an [`Domain::Int`] containing the given integers.
    ///
    /// # Examples
    ///
    /// ```
    /// use conjure_cp_core::ast::{GroundDomain, Range};
    /// use conjure_cp_core::{domain_int_ground,range};
    /// use std::collections::BTreeSet;
    ///
    /// let elements = BTreeSet::from([1,2,3,4,5]);
    ///
    /// let domain = GroundDomain::from_set_i32(&elements);
    ///
    /// assert_eq!(domain,domain_int_ground!(1..5));
    /// ```
    ///
    /// ```
    /// use conjure_cp_core::ast::{GroundDomain,Range};
    /// use conjure_cp_core::{domain_int_ground,range};
    /// use std::collections::BTreeSet;
    ///
    /// let elements = BTreeSet::from([1,2,4,5,7,8,9,10]);
    ///
    /// let domain = GroundDomain::from_set_i32(&elements);
    ///
    /// assert_eq!(domain,domain_int_ground!(1..2,4..5,7..10));
    /// ```
    ///
    /// ```
    /// use conjure_cp_core::ast::{GroundDomain,Range,ReturnType};
    /// use std::collections::BTreeSet;
    ///
    /// let elements = BTreeSet::from([]);
    ///
    /// let domain = GroundDomain::from_set_i32(&elements);
    ///
    /// assert!(matches!(domain,GroundDomain::Empty(ReturnType::Int)))
    /// ```
    pub fn from_set_i32(elements: &BTreeSet<i32>) -> GroundDomain {
        if elements.is_empty() {
            return GroundDomain::Empty(ReturnType::Int);
        }
        if elements.len() == 1 {
            return GroundDomain::Int(vec![Range::Single(*elements.first().unwrap())], None);
        }

        let mut elems_iter = elements.iter().copied();

        let mut ranges: Vec<Range<i32>> = vec![];

        // Loop over the elements in ascending order, turning all sequential runs of
        // numbers into ranges.

        // the bounds of the current run of numbers.
        let mut lower = elems_iter
            .next()
            .expect("if we get here, elements should have => 2 elements");
        let mut upper = lower;

        for current in elems_iter {
            // As elements is a BTreeSet, current is always strictly larger than lower.

            if current == upper + 1 {
                // current is part of the current run - we now have the run lower..current
                //
                upper = current;
            } else {
                // the run lower..upper has ended.
                //
                // Add the run lower..upper to the domain, and start a new run.

                if lower == upper {
                    ranges.push(range!(lower));
                } else {
                    ranges.push(range!(lower..upper));
                }

                lower = current;
                upper = current;
            }
        }

        // add the final run to the domain
        if lower == upper {
            ranges.push(range!(lower));
        } else {
            ranges.push(range!(lower..upper));
        }

        GroundDomain::Int(ranges, None)
    }

    /// Returns the domain that is the result of applying a binary operation to two integer domains.
    ///
    /// The given operator may return `None` if the operation is not defined for its arguments.
    /// Undefined values will not be included in the resulting domain.
    ///
    /// # Errors
    ///
    /// - [`DomainOpError::Unbounded`] if either of the input domains are unbounded.
    /// - [`DomainOpError::NotInteger`] if either of the input domains are not integers.
    pub fn apply_i32(
        &self,
        op: fn(i32, i32) -> Option<i32>,
        other: &GroundDomain,
    ) -> Result<GroundDomain, DomainOpError> {
        let vs1 = self.values_i32()?;
        let vs2 = other.values_i32()?;

        let mut set = BTreeSet::new();
        for (v1, v2) in itertools::iproduct!(vs1, vs2) {
            if let Some(v) = op(v1, v2) {
                set.insert(v);
            }
        }

        Ok(GroundDomain::from_set_i32(&set))
    }

    /// Returns true if the domain is finite.
    pub fn is_finite(&self) -> bool {
        for domain in self.universe() {
            if let GroundDomain::Int(ranges, _) = domain
                && ranges.iter().any(|range| {
                    matches!(
                        range,
                        Range::UnboundedL(_) | Range::UnboundedR(_) | Range::Unbounded
                    )
                })
            {
                return false;
            }
        }
        true
    }

    /// For a vector of literals, creates a domain that contains all the elements.
    ///
    /// The literals must all be of the same type.
    ///
    /// For abstract literals, this method merges the element domains of the literals, but not the
    /// index domains. Thus, for fixed-sized abstract literals (matrices, tuples, records, etc.),
    /// all literals in the vector must also have the same size / index domain:
    ///
    /// + Matrices: all literals must have the same index domain.
    /// + Tuples: all literals must have the same number of elements.
    /// + Records: all literals must have the same fields.
    ///
    /// # Errors
    ///
    /// - [DomainOpError::WrongType] if the input literals are of a different type to
    ///   each-other, as described above.
    ///
    /// # Examples
    ///
    /// ```
    /// use conjure_cp_core::ast::{Range, Literal, ReturnType, GroundDomain};
    ///
    /// let domain = GroundDomain::from_literal_vec(&vec![]);
    /// assert_eq!(domain,Ok(GroundDomain::Empty(ReturnType::Unknown)));
    /// ```
    ///
    /// ```
    /// use conjure_cp_core::ast::{GroundDomain,Range,Literal, AbstractLiteral};
    /// use conjure_cp_core::{domain_int_ground, range, matrix};
    ///
    /// // `[1,2;int(2..3)], [4,5; int(2..3)]` has domain
    /// // `matrix indexed by [int(2..3)] of int(1..2,4..5)`
    ///
    /// let matrix_1 = Literal::AbstractLiteral(matrix![Literal::Int(1),Literal::Int(2);domain_int_ground!(2..3)]);
    /// let matrix_2 = Literal::AbstractLiteral(matrix![Literal::Int(4),Literal::Int(5);domain_int_ground!(2..3)]);
    ///
    /// let domain = GroundDomain::from_literal_vec(&vec![matrix_1,matrix_2]);
    ///
    /// let expected_domain = Ok(GroundDomain::Matrix(
    ///     domain_int_ground!(1..2,4..5),vec![domain_int_ground!(2..3)],None));
    ///
    /// assert_eq!(domain,expected_domain);
    /// ```
    ///
    /// ```
    /// use conjure_cp_core::ast::{GroundDomain,Range,Literal, AbstractLiteral,DomainOpError};
    /// use conjure_cp_core::{domain_int_ground, range, matrix};
    ///
    /// // `[1,2;int(2..3)], [4,5; int(1..2)]` cannot be combined
    /// // `matrix indexed by [int(2..3)] of int(1..2,4..5)`
    ///
    /// let matrix_1 = Literal::AbstractLiteral(matrix![Literal::Int(1),Literal::Int(2);domain_int_ground!(2..3)]);
    /// let matrix_2 = Literal::AbstractLiteral(matrix![Literal::Int(4),Literal::Int(5);domain_int_ground!(1..2)]);
    ///
    /// let domain = GroundDomain::from_literal_vec(&vec![matrix_1,matrix_2]);
    ///
    /// assert_eq!(domain,Err(DomainOpError::WrongType));
    /// ```
    ///
    /// ```
    /// use conjure_cp_core::ast::{GroundDomain,Range,Literal, AbstractLiteral};
    /// use conjure_cp_core::{domain_int_ground,range, matrix};
    ///
    /// // `[[1,2; int(1..2)];int(2)], [[4,5; int(1..2)]; int(2)]` has domain
    /// // `matrix indexed by [int(2),int(1..2)] of int(1..2,4..5)`
    ///
    ///
    /// let matrix_1 = Literal::AbstractLiteral(matrix![Literal::AbstractLiteral(matrix![Literal::Int(1),Literal::Int(2);domain_int_ground!(1..2)]); domain_int_ground!(2)]);
    /// let matrix_2 = Literal::AbstractLiteral(matrix![Literal::AbstractLiteral(matrix![Literal::Int(4),Literal::Int(5);domain_int_ground!(1..2)]); domain_int_ground!(2)]);
    ///
    /// let domain = GroundDomain::from_literal_vec(&vec![matrix_1,matrix_2]);
    ///
    /// let expected_domain = Ok(GroundDomain::Matrix(
    ///     domain_int_ground!(1..2,4..5),
    ///     vec![domain_int_ground!(2),domain_int_ground!(1..2)],
    ///     None));
    ///
    /// assert_eq!(domain,expected_domain);
    /// ```
    ///
    ///
    pub fn from_literal_vec(literals: &[Literal]) -> Result<GroundDomain, DomainOpError> {
        // TODO: use proptest to test this better?

        if literals.is_empty() {
            return Ok(GroundDomain::Empty(ReturnType::Unknown));
        }

        let first_literal = literals.first().unwrap();

        match first_literal {
            Literal::Int(_) => {
                // check all literals are ints, then pass this to Domain::from_set_i32.
                let mut ints = BTreeSet::new();
                for lit in literals {
                    let Literal::Int(i) = lit else {
                        return Err(DomainOpError::WrongType);
                    };

                    ints.insert(*i);
                }

                Ok(GroundDomain::from_set_i32(&ints))
            }
            Literal::Bool(_) => {
                // check all literals are bools
                if literals.iter().any(|x| !matches!(x, Literal::Bool(_))) {
                    Err(DomainOpError::WrongType)
                } else {
                    Ok(GroundDomain::Bool)
                }
            }
            Literal::Unnamed(first) => {
                if literals
                    .iter()
                    .all(|value| matches!(value, Literal::Unnamed(value) if value.ty == first.ty))
                {
                    Ok(GroundDomain::UnnamedType(first.ty.clone()))
                } else {
                    Err(DomainOpError::WrongType)
                }
            }
            Literal::EnumVariant(first_ev) => {
                let mut variants = BTreeSet::new();

                for lit in literals {
                    let Literal::EnumVariant(current_ev) = lit else {
                        return Err(DomainOpError::WrongType);
                    };

                    if current_ev.ty != first_ev.ty {
                        return Err(DomainOpError::WrongType);
                    }

                    variants.insert(current_ev.variant);
                }

                Ok(GroundDomain::EnumeratedType(
                    first_ev.ty.clone(),
                    variants.into_iter().map(Range::Single).collect(),
                ))
            }
            Literal::AbstractLiteral(AbstractLiteral::Set(_)) => {
                let mut all_elems = vec![];

                for lit in literals {
                    let Literal::AbstractLiteral(AbstractLiteral::Set(elems)) = lit else {
                        return Err(DomainOpError::WrongType);
                    };

                    all_elems.extend(elems.clone());
                }
                let elem_domain = GroundDomain::from_literal_vec(&all_elems)?;

                Ok(GroundDomain::Set(SetAttr::default(), Moo::new(elem_domain)))
            }
            Literal::AbstractLiteral(AbstractLiteral::MSet(_)) => {
                let mut all_elems = vec![];

                for lit in literals {
                    let Literal::AbstractLiteral(AbstractLiteral::MSet(elems)) = lit else {
                        return Err(DomainOpError::WrongType);
                    };

                    all_elems.extend(elems.clone());
                }
                let elem_domain = GroundDomain::from_literal_vec(&all_elems)?;

                Ok(GroundDomain::MSet(
                    MSetAttr::default(),
                    Moo::new(elem_domain),
                ))
            }
            Literal::AbstractLiteral(AbstractLiteral::Partition(_)) => {
                let mut participants = Vec::new();
                for literal in literals {
                    let Literal::AbstractLiteral(AbstractLiteral::Partition(parts)) = literal
                    else {
                        return Err(DomainOpError::WrongType);
                    };
                    participants.extend(parts.iter().flatten().cloned());
                }
                let inner = GroundDomain::from_literal_vec(&participants)?;
                Ok(GroundDomain::Partition(
                    PartitionAttr::default(),
                    Moo::new(inner),
                ))
            }
            Literal::AbstractLiteral(AbstractLiteral::Permutation(_)) => {
                let mut elements = Vec::new();
                for literal in literals {
                    let Literal::AbstractLiteral(AbstractLiteral::Permutation(cycles)) = literal
                    else {
                        return Err(DomainOpError::WrongType);
                    };
                    elements.extend(cycles.iter().flatten().cloned());
                }
                let inner = GroundDomain::from_literal_vec(&elements)?;
                Ok(GroundDomain::Permutation(
                    PermutationAttr::default(),
                    Moo::new(inner),
                ))
            }
            l @ Literal::AbstractLiteral(AbstractLiteral::Matrix(_, _)) => {
                let mut first_index_domain = vec![];
                // flatten index domains of n-d matrix into list
                let mut l = l.clone();
                while let Literal::AbstractLiteral(AbstractLiteral::Matrix(elems, idx)) = l {
                    bug_assert!(
                        !matches!(idx.as_ref(), GroundDomain::Matrix(_, _, _)),
                        "n-dimensional matrix literals should be represented as a matrix inside a matrix"
                    );
                    first_index_domain.push(idx);
                    let Some(first_elem) = elems.first() else {
                        break;
                    };
                    l = first_elem.clone();
                }

                let mut all_elems: Vec<Literal> = vec![];

                // check types and index domains
                for lit in literals {
                    let Literal::AbstractLiteral(AbstractLiteral::Matrix(elems, idx)) = lit else {
                        return Err(DomainOpError::NotGround);
                    };

                    all_elems.extend(elems.clone());

                    let mut index_domain = vec![idx.clone()];
                    let Some(first_elem) = elems.first() else {
                        if index_domain != first_index_domain {
                            return Err(DomainOpError::WrongType);
                        }
                        continue;
                    };
                    let mut l = first_elem.clone();
                    while let Literal::AbstractLiteral(AbstractLiteral::Matrix(elems, idx)) = l {
                        bug_assert!(
                            !matches!(idx.as_ref(), GroundDomain::Matrix(_, _, _)),
                            "n-dimensional matrix literals should be represented as a matrix inside a matrix"
                        );
                        index_domain.push(idx);
                        let Some(first_elem) = elems.first() else {
                            break;
                        };
                        l = first_elem.clone();
                    }

                    if index_domain != first_index_domain {
                        return Err(DomainOpError::WrongType);
                    }
                }

                // extract all the terminal elements (those that are not nested matrix literals) from the matrix literal.
                let mut terminal_elements: Vec<Literal> = vec![];
                while let Some(elem) = all_elems.pop() {
                    if let Literal::AbstractLiteral(AbstractLiteral::Matrix(elems, _)) = elem {
                        all_elems.extend(elems);
                    } else {
                        terminal_elements.push(elem);
                    }
                }

                let element_domain = GroundDomain::from_literal_vec(&terminal_elements)?;

                Ok(GroundDomain::Matrix(
                    Moo::new(element_domain),
                    first_index_domain,
                    None,
                ))
            }

            Literal::AbstractLiteral(AbstractLiteral::Tuple(first_elems)) => {
                let n_fields = first_elems.len();

                // for each field, calculate the element domain and add it to this list
                let mut elem_domains = vec![];

                for i in 0..n_fields {
                    let mut all_elems = vec![];
                    for lit in literals {
                        let Literal::AbstractLiteral(AbstractLiteral::Tuple(elems)) = lit else {
                            return Err(DomainOpError::NotGround);
                        };

                        if elems.len() != n_fields {
                            return Err(DomainOpError::NotGround);
                        }

                        all_elems.push(elems[i].clone());
                    }

                    elem_domains.push(Moo::new(GroundDomain::from_literal_vec(&all_elems)?));
                }

                Ok(GroundDomain::Tuple(elem_domains, None))
            }

            Literal::AbstractLiteral(AbstractLiteral::Sequence(_)) => {
                let mut all_elems = vec![];
                let mut lengths = Vec::new();

                for lit in literals {
                    let Literal::AbstractLiteral(AbstractLiteral::Sequence(elems)) = lit else {
                        return Err(DomainOpError::WrongType);
                    };

                    lengths.push(i32::try_from(elems.len()).map_err(|_| DomainOpError::TooLarge)?);
                    all_elems.extend(elems.clone());
                }
                let elem_domain = GroundDomain::from_literal_vec(&all_elems)?;

                // These literals are known values, so their lengths bound the size attribute --
                // without which nothing downstream can tell how many positions to iterate over.
                let min = lengths.iter().copied().min().unwrap_or(0);
                let max = lengths.iter().copied().max().unwrap_or(0);
                let size = if min == max {
                    Range::Single(min)
                } else {
                    Range::Bounded(min, max)
                };

                Ok(GroundDomain::Sequence(
                    SequenceAttr {
                        size,
                        ..SequenceAttr::default()
                    },
                    Moo::new(elem_domain),
                ))
            }

            Literal::AbstractLiteral(AbstractLiteral::Record(first_elems)) => {
                let n_fields = first_elems.len();
                let field_names = first_elems.iter().map(|x| x.name.clone()).collect_vec();

                // for each field, calculate the element domain and add it to this list
                let mut elem_domains = vec![];

                for i in 0..n_fields {
                    let mut all_elems = vec![];
                    for lit in literals {
                        let Literal::AbstractLiteral(AbstractLiteral::Record(elems)) = lit else {
                            return Err(DomainOpError::NotGround);
                        };

                        if elems.len() != n_fields {
                            return Err(DomainOpError::NotGround);
                        }

                        let elem = elems[i].clone();
                        if elem.name != field_names[i] {
                            return Err(DomainOpError::NotGround);
                        }

                        all_elems.push(elem.value);
                    }

                    elem_domains.push(Moo::new(GroundDomain::from_literal_vec(&all_elems)?));
                }

                Ok(GroundDomain::Record(
                    izip!(field_names, elem_domains)
                        .map(|(name, value)| FieldGround { name, value })
                        .collect(),
                    None,
                ))
            }
            Literal::AbstractLiteral(AbstractLiteral::Function(_)) => {
                let mut all_keys = vec![];
                let mut all_values = vec![];

                for lit in literals {
                    let Literal::AbstractLiteral(AbstractLiteral::Function(pairs)) = lit else {
                        return Err(DomainOpError::WrongType);
                    };

                    for (key, value) in pairs {
                        all_keys.push(key.clone());
                        all_values.push(value.clone());
                    }
                }

                let domain = GroundDomain::from_literal_vec(&all_keys)?;
                let codomain = GroundDomain::from_literal_vec(&all_values)?;

                Ok(GroundDomain::Function(
                    FuncAttr::default(),
                    Moo::new(domain),
                    Moo::new(codomain),
                ))
            }
            Literal::AbstractLiteral(AbstractLiteral::Variant(_)) => {
                let mut alternatives: Vec<(Name, Vec<Literal>)> = Vec::new();
                for literal in literals {
                    let Literal::AbstractLiteral(AbstractLiteral::Variant(field)) = literal else {
                        return Err(DomainOpError::WrongType);
                    };
                    if let Some((_, values)) = alternatives
                        .iter_mut()
                        .find(|(name, _)| name == &field.name)
                    {
                        values.push(field.value.clone());
                    } else {
                        alternatives.push((field.name.clone(), vec![field.value.clone()]));
                    }
                }

                Ok(GroundDomain::Variant(
                    alternatives
                        .into_iter()
                        .map(|(name, values)| {
                            Ok(FieldGround {
                                name,
                                value: Moo::new(GroundDomain::from_literal_vec(&values)?),
                            })
                        })
                        .collect::<Result<Vec<_>, DomainOpError>>()?,
                    None,
                ))
            }
            Literal::AbstractLiteral(AbstractLiteral::Relation(_)) => {
                let mut columns: Vec<Vec<Literal>> = vec![];
                for lit in literals {
                    let Literal::AbstractLiteral(AbstractLiteral::Relation(tuples)) = lit else {
                        return Err(DomainOpError::WrongType);
                    };
                    for tuple in tuples {
                        if columns.is_empty() {
                            columns = vec![Vec::new(); tuple.len()];
                        }
                        if tuple.len() != columns.len() {
                            return Err(DomainOpError::NotGround);
                        }
                        for (column, field) in columns.iter_mut().zip(tuple) {
                            column.push(field.clone());
                        }
                    }
                }

                let inner_domains = columns
                    .iter()
                    .map(|column| GroundDomain::from_literal_vec(column).map(Moo::new))
                    .collect::<Result<Vec<_>, _>>()?;

                Ok(GroundDomain::Relation(RelAttr::default(), inner_domains))
            }
        }
    }

    /// Return the domain of a value bound by a collection generator.
    pub fn element_domain(&self) -> Option<Moo<GroundDomain>> {
        match self {
            GroundDomain::Matrix(inner, indices, _) if indices.len() > 1 => Some(Moo::new(
                GroundDomain::Matrix(inner.clone(), indices[1..].to_vec(), None),
            )),
            GroundDomain::Matrix(inner, _, _) => Some(inner.clone()),
            GroundDomain::Set(_, inner) => Some(inner.clone()),
            GroundDomain::MSet(_, inner) => Some(inner.clone()),
            GroundDomain::Partition(attr, inner) => Some(Moo::new(GroundDomain::Set(
                SetAttr::new(attr.part_len.clone()),
                inner.clone(),
            ))),
            GroundDomain::Relation(_, inner_doms) => {
                Some(Moo::new(GroundDomain::Tuple(inner_doms.clone(), None)))
            }
            GroundDomain::Function(_, from, to) => Some(Moo::new(GroundDomain::Tuple(
                vec![from.clone(), to.clone()],
                None,
            ))),
            // A sequence is a function from int(1..|s|), and iterating a function yields its
            // pairs, so iterating a sequence yields (position, value).
            GroundDomain::Sequence(attr, inner) => Some(Moo::new(GroundDomain::Tuple(
                vec![
                    Moo::new(GroundDomain::Int(
                        vec![attr.position_range(inner.length().ok())],
                        None,
                    )),
                    inner.clone(),
                ],
                None,
            ))),
            _ => None,
        }
    }

    /// True if any domain in this tree has a representation preference.
    pub fn has_representation_preference(&self) -> bool {
        match self {
            GroundDomain::Empty(_)
            | GroundDomain::EnumeratedType(_, _)
            | GroundDomain::UnnamedType(_) => false,
            GroundDomain::Bool => false,
            GroundDomain::Int(_, representation) => representation.is_some(),
            GroundDomain::Tuple(inners, representation) => {
                representation.is_some() || inners.iter().any(|d| d.has_representation_preference())
            }
            GroundDomain::Record(entries, representation) => {
                representation.is_some()
                    || entries
                        .iter()
                        .any(|f| f.value.has_representation_preference())
            }
            GroundDomain::Variant(entries, representation) => {
                representation.is_some()
                    || entries
                        .iter()
                        .any(|f| f.value.has_representation_preference())
            }
            GroundDomain::Matrix(inner, idxs, representation) => {
                representation.is_some()
                    || inner.has_representation_preference()
                    || idxs.iter().any(|d| d.has_representation_preference())
            }
            GroundDomain::Sequence(attr, inner) => {
                attr.representation.is_some() || inner.has_representation_preference()
            }
            GroundDomain::Set(attr, inner) => {
                attr.representation.is_some() || inner.has_representation_preference()
            }
            GroundDomain::MSet(attr, inner) => {
                attr.representation.is_some() || inner.has_representation_preference()
            }
            GroundDomain::Function(attr, dom, cdom) => {
                attr.representation.is_some()
                    || dom.has_representation_preference()
                    || cdom.has_representation_preference()
            }
            GroundDomain::Relation(attr, inners) => {
                attr.representation.is_some()
                    || inners.iter().any(|d| d.has_representation_preference())
            }
            GroundDomain::Partition(attr, inner) => {
                attr.representation.is_some() || inner.has_representation_preference()
            }
            GroundDomain::Permutation(attr, inner) => {
                attr.representation.is_some() || inner.has_representation_preference()
            }
        }
    }

    /// Format this domain in Essence type style, omitting size attributes and integer ranges.
    pub fn as_type_string(&self) -> String {
        match self {
            GroundDomain::Empty(ty) => format!("empty({ty})"),
            GroundDomain::EnumeratedType(ty, _) => ty.to_string(),
            GroundDomain::UnnamedType(_) => "unnamed type".to_string(),
            GroundDomain::Bool => "bool".to_string(),
            GroundDomain::Int(_, representation) => int_type_string(representation.as_deref()),
            GroundDomain::Tuple(inners, representation) => {
                let args = representation
                    .iter()
                    .map(|r| format!("representation {r}"))
                    .chain(inners.iter().map(|d| d.as_type_string()))
                    .join(", ");
                format!("tuple ({args})")
            }
            GroundDomain::Record(entries, representation) => {
                let inners = entries
                    .iter()
                    .map(|f| format!("{}: {}", f.name, f.value.as_type_string()))
                    .join(", ");
                format!(
                    "record{} {{{inners}}}",
                    representation_attribute(representation)
                )
            }
            GroundDomain::Variant(entries, representation) => {
                let inners = entries
                    .iter()
                    .map(|f| variant_alternative(f, |d| d.as_type_string()))
                    .join(", ");
                format!(
                    "variant{} {{{inners}}}",
                    representation_attribute(representation)
                )
            }
            GroundDomain::Matrix(inner, idxs, representation) => {
                let idxs = idxs.iter().map(|d| d.as_type_string()).join(", ");
                format!(
                    "matrix{} indexed by [{idxs}] of {}",
                    representation_attribute(representation),
                    inner.as_type_string()
                )
            }
            GroundDomain::Sequence(attrs, inner) => format!(
                "sequence{} of {}",
                representation_attribute(&attrs.representation),
                inner.as_type_string()
            ),
            GroundDomain::Set(attrs, inner) => {
                let mut out = String::from("set");
                if let Some(repr) = &attrs.representation {
                    out.push_str(" (representation ");
                    out.push_str(repr);
                    out.push(')');
                }
                out.push_str(" of ");
                out.push_str(&inner.as_type_string());
                out
            }
            GroundDomain::MSet(attrs, inner) => {
                let mut out = String::from("mset");
                if let Some(repr) = &attrs.representation {
                    out.push_str(" (representation ");
                    out.push_str(repr);
                    out.push(')');
                }
                out.push_str(" of ");
                out.push_str(&inner.as_type_string());
                out
            }
            GroundDomain::Function(attr, dom, cdom) => {
                format!(
                    "function{} {} --> {}",
                    representation_attribute(&attr.representation),
                    dom.as_type_string(),
                    cdom.as_type_string()
                )
            }
            GroundDomain::Relation(attr, inners) => {
                format!(
                    "relation{} of ({})",
                    representation_attribute(&attr.representation),
                    inners.iter().map(|d| d.as_type_string()).join(" * ")
                )
            }
            GroundDomain::Partition(attr, inner) => {
                format!(
                    "partition{} from {}",
                    representation_attribute(&attr.representation),
                    inner.as_type_string()
                )
            }
            GroundDomain::Permutation(attr, inner) => {
                format!(
                    "permutation{} of {}",
                    representation_attribute(&attr.representation),
                    inner.as_type_string()
                )
            }
        }
    }
}

impl Typeable for GroundDomain {
    fn return_type(&self) -> ReturnType {
        match self {
            GroundDomain::Empty(ty) => ty.clone(),
            GroundDomain::Bool => ReturnType::Bool,
            GroundDomain::Int(_, _) => ReturnType::Int,
            GroundDomain::Tuple(inners, _) => {
                let mut inner_types = Vec::new();
                for inner in inners {
                    inner_types.push(inner.return_type());
                }
                ReturnType::Tuple(inner_types)
            }
            GroundDomain::Record(entries, _) => {
                let mut entry_types = Vec::new();
                for entry in entries {
                    entry_types.push(entry.clone().func_map(|x| x.return_type()));
                }
                entry_types.sort();
                ReturnType::Record(entry_types)
            }
            GroundDomain::Variant(entries, _) => {
                let mut entry_types = Vec::new();
                for entry in entries {
                    entry_types.push(entry.clone().func_map(|x| x.return_type()));
                }
                ReturnType::Variant(entry_types)
            }
            GroundDomain::Matrix(inner, axes, _) => {
                inner.return_type().with_matrix_axes(axes.len())
            }
            GroundDomain::Sequence(_attr, inner) => {
                ReturnType::Sequence(Box::new(inner.return_type()))
            }
            GroundDomain::Set(_attr, inner) => ReturnType::Set(Box::new(inner.return_type())),
            GroundDomain::MSet(_attr, inner) => ReturnType::MSet(Box::new(inner.return_type())),
            GroundDomain::Function(_, dom, cdom) => {
                ReturnType::Function(Box::new(dom.return_type()), Box::new(cdom.return_type()))
            }
            GroundDomain::Relation(_, inners) => {
                let mut inner_types = Vec::new();
                for inner in inners {
                    inner_types.push(inner.return_type());
                }
                ReturnType::Relation(inner_types)
            }
            GroundDomain::Partition(_, inner) => {
                ReturnType::Partition(Box::new(inner.return_type()))
            }
            GroundDomain::Permutation(_, inner) => {
                ReturnType::Permutation(Box::new(inner.return_type()))
            }
            GroundDomain::EnumeratedType(et, _) => ReturnType::EnumeratedType(et.clone()),
            // TODO: Ensure bounded range on type level
            GroundDomain::UnnamedType(ty) => ReturnType::UnnamedType(ty.clone()),
        }
    }
}

/// Print `None : tuple()` as `None`. Keep the domain if it specifies a representation.
fn variant_alternative(
    field: &FieldGround,
    render: impl FnOnce(&GroundDomain) -> String,
) -> String {
    if matches!(field.value.as_ref(), GroundDomain::Tuple(items, None) if items.is_empty()) {
        field.name.to_string()
    } else {
        format!("{}: {}", field.name, render(&field.value))
    }
}

impl Display for FieldGround {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.name, self.value)
    }
}

impl Display for GroundDomain {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match &self {
            GroundDomain::Empty(ty) => write!(f, "empty({ty})"),
            GroundDomain::Bool => write!(f, "bool"),
            GroundDomain::Int(ranges, representation) => {
                write_int_domain(f, ranges, representation.as_deref())
            }
            GroundDomain::Tuple(domains, representation) => {
                let args = representation
                    .iter()
                    .map(|r| format!("representation {r}"))
                    .chain(domains.iter().map(|d| d.to_string()))
                    .join(", ");
                write!(f, "tuple ({args})")
            }
            GroundDomain::Record(entries, representation) => {
                let inners = entries.iter().map(|t| format!("{}", t)).join(", ");
                let attrs = representation_attribute(representation);
                write!(f, "record{attrs} {{{inners}}}",)
            }
            GroundDomain::Variant(entries, representation) => {
                let inners = entries
                    .iter()
                    .map(|f| variant_alternative(f, ToString::to_string))
                    .join(", ");
                let attrs = representation_attribute(representation);
                write!(f, "variant{attrs} {{{inners}}}",)
            }
            GroundDomain::Matrix(value_domain, index_domains, representation) => {
                write!(
                    f,
                    "matrix{} indexed by {} of {value_domain}",
                    representation_attribute(representation),
                    pretty_vec(&index_domains.iter().collect_vec())
                )
            }
            GroundDomain::Sequence(attrs, inner_dom) => {
                write!(f, "sequence {attrs} of {inner_dom}")
            }
            GroundDomain::Set(attrs, inner_dom) => {
                write!(f, "set")?;
                let attrs = attrs.to_string();
                if attrs.is_empty() {
                    write!(f, " of {inner_dom}")
                } else {
                    write!(f, " {attrs} of {inner_dom}")
                }
            }
            GroundDomain::MSet(attrs, inner_dom) => {
                write!(f, "mset")?;
                let attrs = attrs.to_string();
                if attrs.is_empty() {
                    write!(f, " of {inner_dom}")
                } else {
                    write!(f, " {attrs} of {inner_dom}")
                }
            }
            GroundDomain::Function(attribute, domain, codomain) => {
                write!(f, "function {} {} --> {} ", attribute, domain, codomain)
            }
            GroundDomain::Relation(attrs, domains) => {
                write!(f, "relation {} of ({})", attrs, domains.iter().join(" * "))
            }
            GroundDomain::Partition(attrs, inner) => {
                write!(f, "partition {attrs} from {inner}")
            }
            GroundDomain::EnumeratedType(et, ranges) => {
                if !ranges.is_empty() && ranges.iter().all(Range::is_lower_or_upper_bounded) {
                    let ranges = ranges
                        .iter()
                        .cloned()
                        .map(|range| {
                            range.func_map(|index| {
                                et.variants
                                    .get(index as usize)
                                    .map(ToString::to_string)
                                    .unwrap_or_else(|| index.to_string())
                            })
                        })
                        .join(", ");
                    write!(f, "{}({ranges})", et.name)
                } else {
                    write!(f, "{}", et.name)
                }
            }
            GroundDomain::UnnamedType(ty) => {
                write!(f, "{}", ty.name)
            }
            GroundDomain::Permutation(attrs, inner) => {
                write!(f, "permutation {attrs} of {inner}")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::Name;
    use crate::{domain_int_ground, matrix_lit};

    /// Equal relation domains intersect even when there is no rule for unequal ones.
    #[test]
    fn intersect_relation_domains() {
        let relation =
            GroundDomain::Relation(RelAttr::default(), vec![Moo::new(GroundDomain::Bool)]);
        let other =
            GroundDomain::Relation(RelAttr::default(), vec![Moo::new(domain_int_ground!(1, 2))]);
        assert_eq!(relation.intersect(&relation).unwrap(), relation);
        assert!(matches!(
            relation.intersect(&other),
            Err(DomainOpError::WrongType)
        ));
    }

    #[test]
    fn integer_intersection_matches_all_small_sparse_sets() {
        for a_mask in 0..128 {
            let a = GroundDomain::Int(
                (-3..=3)
                    .filter(|i| a_mask & (1 << (i + 3)) != 0)
                    .map(Range::Single)
                    .collect(),
                None,
            );
            for b_mask in 0..128 {
                let b = GroundDomain::Int(
                    (-3..=3)
                        .filter(|i| b_mask & (1 << (i + 3)) != 0)
                        .map(Range::Single)
                        .collect(),
                    None,
                );
                let expected: BTreeSet<_> = (-3..=3)
                    .filter(|i| (a_mask & b_mask) & (1 << (i + 3)) != 0)
                    .collect();
                let actual = a
                    .intersect(&b)
                    .unwrap()
                    .values_i32()
                    .unwrap()
                    .into_iter()
                    .collect::<BTreeSet<_>>();
                assert_eq!(actual, expected);
            }
        }
    }

    #[test]
    fn integer_enumeration_handles_overlaps_and_machine_endpoints() {
        let domain = GroundDomain::Int(
            vec![
                Range::Bounded(i32::MAX - 1, i32::MAX),
                Range::Single(i32::MIN),
                Range::Bounded(2, 1),
                Range::Bounded(i32::MAX - 2, i32::MAX - 1),
            ],
            None,
        );
        let expected = [i32::MIN, i32::MAX - 2, i32::MAX - 1, i32::MAX];
        assert_eq!(domain.values_i32().unwrap(), expected);
        assert_eq!(
            domain.values().unwrap().collect::<Vec<_>>(),
            expected.map(Literal::Int)
        );
    }

    #[test]
    fn integer_intersection_handles_large_overlapping_and_empty_ranges() {
        let full = GroundDomain::Int(vec![Range::Bounded(i32::MIN, i32::MAX)], None);
        let positive = GroundDomain::Int(vec![Range::Bounded(0, i32::MAX)], None);
        assert_eq!(full.intersect(&positive).unwrap(), positive);
        assert_eq!(full.intersect(&full).unwrap(), full);
        let empty = GroundDomain::Empty(ReturnType::Int);
        assert_eq!(full.intersect(&empty).unwrap(), empty);
        let unsorted = GroundDomain::Int(
            vec![
                Range::Bounded(5, 10),
                Range::Bounded(-8, 6),
                Range::Single(i32::MAX),
            ],
            None,
        );
        let overlap = GroundDomain::Int(
            vec![
                Range::Bounded(0, 12),
                Range::Bounded(3, 8),
                Range::Single(i32::MAX),
            ],
            None,
        );
        assert_eq!(
            unsorted.intersect(&overlap).unwrap(),
            GroundDomain::Int(vec![Range::Bounded(0, 10), Range::Single(i32::MAX)], None)
        );
        let negative = GroundDomain::Int(vec![Range::Bounded(i32::MIN, -1)], None);
        assert_eq!(negative.intersect(&positive).unwrap(), empty);
        let unbounded = GroundDomain::Int(vec![Range::Unbounded], None);
        assert_eq!(full.intersect(&unbounded).unwrap(), full);
        let no_ranges = GroundDomain::Int(Vec::new(), None);
        assert_eq!(no_ranges.intersect(&unbounded).unwrap(), empty);
    }

    #[test]
    fn matrix_values_1d_bool_of_bool() {
        // matrix indexed by [bool] of bool
        // 2 cells, 2 possible values => 2^2 = 4 matrices
        let dom = GroundDomain::Matrix(
            Moo::new(GroundDomain::Bool),
            vec![Moo::new(GroundDomain::Bool)],
            None,
        );

        let values: Vec<Literal> = dom.values().unwrap().collect();

        assert_eq!(values.len(), 4);
        assert_eq!(
            values[0],
            matrix_lit![false, false; Moo::new(GroundDomain::Bool)]
        );
        assert_eq!(
            values[1],
            matrix_lit![false, true; Moo::new(GroundDomain::Bool)]
        );
        assert_eq!(
            values[2],
            matrix_lit![true, false; Moo::new(GroundDomain::Bool)]
        );
        assert_eq!(
            values[3],
            matrix_lit![true, true; Moo::new(GroundDomain::Bool)]
        );
    }

    #[test]
    fn matrix_values_1d_int() {
        // matrix indexed by [int(1..2)] of int(0..1)
        // 2 cells, 2 possible values => 4 matrices
        let dom = GroundDomain::Matrix(
            domain_int_ground!(0..1),
            vec![domain_int_ground!(1..2)],
            None,
        );

        let values: Vec<Literal> = dom.values().unwrap().collect();

        assert_eq!(values.len(), 4);
        assert_eq!(values[0], matrix_lit![0, 0; domain_int_ground!(1..2)]);
        assert_eq!(values[1], matrix_lit![0, 1; domain_int_ground!(1..2)]);
        assert_eq!(values[2], matrix_lit![1, 0; domain_int_ground!(1..2)]);
        assert_eq!(values[3], matrix_lit![1, 1; domain_int_ground!(1..2)]);
    }

    #[test]
    fn matrix_values_2d_lexicographic() {
        // matrix indexed by [int(1..2), int(1..2)] of int(0..1)
        // 4 cells, 2 possible values => 2^4 = 16 matrices
        let dom = GroundDomain::Matrix(
            domain_int_ground!(0..1),
            vec![domain_int_ground!(1..2), domain_int_ground!(1..2)],
            None,
        );

        let values: Vec<Literal> = dom.values().unwrap().collect();

        assert_eq!(values.len(), 16);

        // First: [[0,0],[0,0]]
        assert_eq!(
            values[0],
            matrix_lit![[0, 0], [0, 0]; [domain_int_ground!(1..2), domain_int_ground!(1..2)]]
        );
        // Second: [[0,0],[0,1]]
        assert_eq!(
            values[1],
            matrix_lit![[0, 0], [0, 1]; [domain_int_ground!(1..2), domain_int_ground!(1..2)]]
        );
        // Third: [[0,0],[1,0]]
        assert_eq!(
            values[2],
            matrix_lit![[0, 0], [1, 0]; [domain_int_ground!(1..2), domain_int_ground!(1..2)]]
        );
        // Fourth: [[0,0],[1,1]]
        assert_eq!(
            values[3],
            matrix_lit![[0, 0], [1, 1]; [domain_int_ground!(1..2), domain_int_ground!(1..2)]]
        );
        // Last: [[1,1],[1,1]]
        assert_eq!(
            values[15],
            matrix_lit![[1, 1], [1, 1]; [domain_int_ground!(1..2), domain_int_ground!(1..2)]]
        );
    }

    #[test]
    fn matrix_values_count_matches_length() {
        // matrix indexed by [int(1..3)] of int(0..1)
        // 3 cells, 2 possible values => 2^3 = 8 matrices
        let dom = GroundDomain::Matrix(
            domain_int_ground!(0..1),
            vec![domain_int_ground!(1..3)],
            None,
        );

        let count = dom.values().unwrap().count();
        let length = dom.length().unwrap();

        assert_eq!(count as u64, length);
    }

    #[test]
    fn tuple_values_two_bools() {
        // tuple of (bool, bool) => 2*2 = 4 values
        let dom = GroundDomain::Tuple(
            vec![Moo::new(GroundDomain::Bool), Moo::new(GroundDomain::Bool)],
            None,
        );

        let values: Vec<Literal> = dom.values().unwrap().collect();

        assert_eq!(values.len(), 4);
        let t = |a, b| {
            Literal::AbstractLiteral(AbstractLiteral::Tuple(vec![
                Literal::Bool(a),
                Literal::Bool(b),
            ]))
        };
        assert_eq!(values[0], t(false, false));
        assert_eq!(values[1], t(false, true));
        assert_eq!(values[2], t(true, false));
        assert_eq!(values[3], t(true, true));
    }

    #[test]
    fn tuple_values_mixed_domains() {
        // tuple of (bool, int(0..2)) => 2*3 = 6 values, lexicographic
        let dom = GroundDomain::Tuple(
            vec![Moo::new(GroundDomain::Bool), domain_int_ground!(0..2)],
            None,
        );

        let values: Vec<Literal> = dom.values().unwrap().collect();

        assert_eq!(values.len(), 6);
        let t = |b: bool, i: i32| {
            Literal::AbstractLiteral(AbstractLiteral::Tuple(vec![
                Literal::Bool(b),
                Literal::Int(i),
            ]))
        };
        // bool false first, then ints 0,1,2
        assert_eq!(values[0], t(false, 0));
        assert_eq!(values[1], t(false, 1));
        assert_eq!(values[2], t(false, 2));
        // then bool true
        assert_eq!(values[3], t(true, 0));
        assert_eq!(values[4], t(true, 1));
        assert_eq!(values[5], t(true, 2));
    }

    #[test]
    fn tuple_values_count_matches_length() {
        let dom = GroundDomain::Tuple(
            vec![
                domain_int_ground!(1..3),
                Moo::new(GroundDomain::Bool),
                domain_int_ground!(0..1),
            ],
            None,
        );
        let count = dom.values().unwrap().count();
        let length = dom.length().unwrap();
        assert_eq!(count as u64, length);
    }

    #[test]
    fn record_values_lexicographic_by_name() {
        // record {b: bool, a: int(0..1)}
        // Entries should be ordered by name: a first, then b
        let dom = GroundDomain::Record(
            vec![
                Field {
                    name: Name::user("b"),
                    value: Moo::new(GroundDomain::Bool),
                },
                Field {
                    name: Name::user("a"),
                    value: domain_int_ground!(0..1),
                },
            ],
            None,
        );

        let values: Vec<Literal> = dom.values().unwrap().collect();

        // 2 * 2 = 4 values
        assert_eq!(values.len(), 4);

        // Entries should be sorted by name: "a" before "b"
        let r = |a_val: i32, b_val: bool| {
            Literal::AbstractLiteral(AbstractLiteral::Record(vec![
                Field {
                    name: Name::user("a"),
                    value: Literal::Int(a_val),
                },
                Field {
                    name: Name::user("b"),
                    value: Literal::Bool(b_val),
                },
            ]))
        };

        // "a" (int) varies slowest, "b" (bool) varies fastest
        assert_eq!(values[0], r(0, false));
        assert_eq!(values[1], r(0, true));
        assert_eq!(values[2], r(1, false));
        assert_eq!(values[3], r(1, true));
        for value in &values {
            assert!(dom.contains(value).unwrap(), "{value}");
        }
        assert!(!dom.contains(&r(2, false)).unwrap());
    }

    #[test]
    fn record_values_count_matches_length() {
        let dom = GroundDomain::Record(
            vec![
                Field {
                    name: Name::user("x"),
                    value: domain_int_ground!(1..3),
                },
                Field {
                    name: Name::user("y"),
                    value: Moo::new(GroundDomain::Bool),
                },
            ],
            None,
        );
        let count = dom.values().unwrap().count();
        let length = dom.length().unwrap();
        assert_eq!(count as u64, length);
    }

    #[test]
    fn variant_values_follow_alternative_order_and_match_length() {
        let dom = GroundDomain::Variant(
            vec![
                Field {
                    name: Name::user("flag"),
                    value: Moo::new(GroundDomain::Bool),
                },
                Field {
                    name: Name::user("value"),
                    value: domain_int_ground!(2..3),
                },
            ],
            None,
        );
        let values = dom.values().unwrap().collect::<Vec<_>>();
        assert_eq!(values.len() as u64, dom.length().unwrap());
        assert_eq!(values.len(), 4);
        assert!(matches!(
            &values[0],
            Literal::AbstractLiteral(AbstractLiteral::Variant(field))
                if field.name == Name::user("flag") && field.value == Literal::Bool(false)
        ));
        assert!(matches!(
            &values[3],
            Literal::AbstractLiteral(AbstractLiteral::Variant(field))
                if field.name == Name::user("value") && field.value == Literal::Int(3)
        ));
        assert!(dom.contains(&values[2]).unwrap());
    }

    #[test]
    fn infers_variant_domain_from_all_observed_alternatives() {
        let variant = |name: &str, value: i32| {
            Literal::AbstractLiteral(AbstractLiteral::Variant(Moo::new(Field {
                name: Name::user(name),
                value: Literal::Int(value),
            })))
        };
        let domain =
            GroundDomain::from_literal_vec(&[variant("a", 10), variant("a", 13), variant("b", 7)])
                .unwrap();
        let GroundDomain::Variant(fields, _) = domain else {
            crate::bug!("expected variant domain");
        };

        assert_eq!(fields.len(), 2);
        assert_eq!(fields[0].name, Name::user("a"));
        assert!(fields[0].value.contains(&Literal::Int(10)).unwrap());
        assert!(fields[0].value.contains(&Literal::Int(13)).unwrap());
        assert_eq!(fields[1].name, Name::user("b"));
        assert!(fields[1].value.contains(&Literal::Int(7)).unwrap());
    }

    fn set_lit(elems: Vec<i32>) -> Literal {
        Literal::AbstractLiteral(AbstractLiteral::Set(
            elems.into_iter().map(Literal::Int).collect(),
        ))
    }

    #[test]
    fn set_values_unbounded() {
        // set of int(1..3) => all 2^3 = 8 subsets, in order of ascending size
        let dom = GroundDomain::Set(SetAttr::default(), domain_int_ground!(1..3));

        let values: Vec<Literal> = dom.values().unwrap().collect();

        assert_eq!(values.len(), 8);
        assert_eq!(values[0], set_lit(vec![])); // size 0
        assert_eq!(values[1], set_lit(vec![1])); // size 1
        assert_eq!(values[2], set_lit(vec![2]));
        assert_eq!(values[3], set_lit(vec![3]));
        assert_eq!(values[4], set_lit(vec![1, 2])); // size 2
        assert_eq!(values[5], set_lit(vec![1, 3]));
        assert_eq!(values[6], set_lit(vec![2, 3]));
        assert_eq!(values[7], set_lit(vec![1, 2, 3])); // size 3
    }

    #[test]
    fn set_values_fixed_size() {
        // set (size 2) of int(1..3) => the 3 two-element subsets
        let dom = GroundDomain::Set(SetAttr::new_size(2), domain_int_ground!(1..3));

        let values: Vec<Literal> = dom.values().unwrap().collect();

        assert_eq!(values.len(), 3);
        assert_eq!(values[0], set_lit(vec![1, 2]));
        assert_eq!(values[1], set_lit(vec![1, 3]));
        assert_eq!(values[2], set_lit(vec![2, 3]));
    }

    #[test]
    fn set_values_bounded_size() {
        // set (minSize 1, maxSize 2) of int(1..3) => subsets of size 1 and 2
        let dom = GroundDomain::Set(SetAttr::new_min_max_size(1, 2), domain_int_ground!(1..3));

        let values: Vec<Literal> = dom.values().unwrap().collect();

        assert_eq!(values.len(), 6);
        assert_eq!(values[0], set_lit(vec![1]));
        assert_eq!(values[1], set_lit(vec![2]));
        assert_eq!(values[2], set_lit(vec![3]));
        assert_eq!(values[3], set_lit(vec![1, 2]));
        assert_eq!(values[4], set_lit(vec![1, 3]));
        assert_eq!(values[5], set_lit(vec![2, 3]));
    }

    #[test]
    fn set_length_clamps_max_size_to_inner_domain() {
        // maxSize 3 of int(1..2) is effectively maxSize 2: 2^2 = 4 subsets.
        let dom = GroundDomain::Set(SetAttr::new_max_size(3), domain_int_ground!(1..2));
        assert_eq!(dom.length().unwrap(), 4);
    }

    #[test]
    fn set_values_count_matches_length() {
        let dom = GroundDomain::Set(SetAttr::default(), domain_int_ground!(1..4));
        let count = dom.values().unwrap().count();
        let length = dom.length().unwrap();
        assert_eq!(count as u64, length);
    }

    fn func_attr(partiality: PartialityAttr, jectivity: JectivityAttr) -> FuncAttr {
        FuncAttr {
            representation: None,
            size: Range::Unbounded,
            partiality,
            jectivity,
        }
    }

    #[test]
    fn total_bijective_function_length_is_factorial_of_the_shared_size() {
        let dom = GroundDomain::Function(
            func_attr(PartialityAttr::Total, JectivityAttr::Bijective),
            domain_int_ground!(1..3),
            domain_int_ground!(1..3),
        );
        assert_eq!(dom.length().unwrap(), 6); // 3!
    }

    #[test]
    fn total_bijective_function_length_is_zero_for_mismatched_sizes() {
        let dom = GroundDomain::Function(
            func_attr(PartialityAttr::Total, JectivityAttr::Bijective),
            domain_int_ground!(1..3),
            domain_int_ground!(1..2),
        );
        assert_eq!(dom.length().unwrap(), 0);
    }

    #[test]
    fn total_injective_function_length_is_a_falling_factorial() {
        // 2 domain elements injectively into 4 codomain elements: 4*3 = 12.
        let dom = GroundDomain::Function(
            func_attr(PartialityAttr::Total, JectivityAttr::Injective),
            domain_int_ground!(1..2),
            domain_int_ground!(1..4),
        );
        assert_eq!(dom.length().unwrap(), 12);
    }

    #[test]
    fn total_surjective_function_length_uses_stirling_numbers() {
        // 3 domain elements onto 2 codomain elements: S(3,2)=3 partitions, * 2! = 6.
        let dom = GroundDomain::Function(
            func_attr(PartialityAttr::Total, JectivityAttr::Surjective),
            domain_int_ground!(1..3),
            domain_int_ground!(1..2),
        );
        assert_eq!(dom.length().unwrap(), 6);
    }

    #[test]
    fn partial_injective_function_length_sums_over_defined_sizes() {
        // 3 domain elements, 2 codomain elements, up to 2 defined: sum over sz=0..=2 of
        // C(3,sz) * P(2,sz) = 1*1 + 3*2 + 3*2 = 13.
        let mut attr = func_attr(PartialityAttr::Partial, JectivityAttr::Injective);
        attr.size = Range::Bounded(0, 2);
        let dom = GroundDomain::Function(attr, domain_int_ground!(1..3), domain_int_ground!(1..2));
        assert_eq!(dom.length().unwrap(), 13);
    }

    fn partition_attr(num_parts: Range<i32>, part_len: Range<i32>) -> PartitionAttr {
        PartitionAttr {
            representation: None,
            num_parts,
            part_len,
            is_regular: false,
        }
    }

    fn partition_lit(parts: Vec<Vec<i32>>) -> Literal {
        Literal::AbstractLiteral(AbstractLiteral::Partition(
            parts
                .into_iter()
                .map(|part| part.into_iter().map(Literal::Int).collect())
                .collect(),
        ))
    }

    #[test]
    fn partition_contains_accepts_a_literal_whose_size_exactly_matches_num_parts_times_part_len() {
        // num_parts=2, part_len=2 => exactly 4 covered elements is valid.
        let dom = GroundDomain::Partition(
            partition_attr(Range::Single(2), Range::Single(2)),
            domain_int_ground!(1..4),
        );
        let lit = partition_lit(vec![vec![1, 2], vec![3, 4]]);
        assert!(
            dom.contains(&lit).unwrap(),
            "a 4-element partition literal should be a valid member of a \
             (numParts 2, partSize 2) domain"
        );
    }

    #[test]
    fn partition_contains_rejects_a_literal_with_the_wrong_covered_size() {
        // num_parts=2, part_len=2 requires exactly 4 covered elements; 3 should be rejected.
        let dom = GroundDomain::Partition(
            partition_attr(Range::Single(2), Range::Single(2)),
            domain_int_ground!(1..6),
        );
        let lit = partition_lit(vec![vec![1, 2, 3]]);
        assert!(
            !dom.contains(&lit).unwrap(),
            "a 3-element partition literal should not be a valid member of a \
             (numParts 2, partSize 2) domain, which requires exactly 4 covered elements"
        );
    }

    #[test]
    fn partition_contains_accepts_any_size_when_attributes_are_unbounded() {
        // Regression: an unattributed partition domain (Range::Unbounded for both num_parts and
        // part_len) must not reject every literal outright -- Range::Unbounded.contains() is
        // always true, which an inverted condition would misread as "always out of range".
        let dom = GroundDomain::Partition(
            partition_attr(Range::Unbounded, Range::Unbounded),
            domain_int_ground!(1..6),
        );
        let lit = partition_lit(vec![vec![1, 2], vec![3, 4, 5, 6]]);
        assert!(
            dom.contains(&lit).unwrap(),
            "an unattributed partition domain should accept a literal covering its whole inner \
             domain"
        );
    }

    #[test]
    fn partition_length_unattributed_matches_the_bell_number() {
        // Bell(4) = 15: every way to partition a 4-element set, no size/count restriction.
        let dom = GroundDomain::Partition(
            partition_attr(Range::Unbounded, Range::Unbounded),
            domain_int_ground!(1..4),
        );
        assert_eq!(dom.length().unwrap(), 15);
    }

    #[test]
    fn partition_length_fixed_num_parts_matches_stirling_second_kind() {
        // S(4, 2) = 7: partitioning 4 elements into exactly 2 unlabelled non-empty blocks, no
        // block-size restriction -- this is restricted_partition_count's block_min=1 case, which
        // should agree with stirling_second_kind exactly.
        let dom = GroundDomain::Partition(
            partition_attr(Range::Single(2), Range::Unbounded),
            domain_int_ground!(1..4),
        );
        assert_eq!(dom.length().unwrap(), stirling_second_kind(4, 2).unwrap());
        assert_eq!(dom.length().unwrap(), 7);
    }

    #[test]
    fn partition_length_regular_fixed_block_size_matches_a_hand_computed_multinomial() {
        // 6 elements into regular blocks of size 3: 6! / (3!^2 * 2!) = 720 / 72 = 10.
        let mut attr = partition_attr(Range::Unbounded, Range::Single(3));
        attr.is_regular = true;
        let dom = GroundDomain::Partition(attr, domain_int_ground!(1..6));
        assert_eq!(dom.length().unwrap(), 10);
    }

    #[test]
    fn partition_values_count_matches_length_and_every_value_is_a_valid_member() {
        let dom = GroundDomain::Partition(
            partition_attr(Range::Bounded(2, 3), Range::Unbounded),
            domain_int_ground!(1..4),
        );
        let values: Vec<Literal> = dom.values().unwrap().collect();
        assert_eq!(values.len() as u64, dom.length().unwrap());
        for value in &values {
            assert!(dom.contains(value).unwrap());
        }
    }

    fn permutation_attr(num_moved: Range<i32>) -> PermutationAttr {
        PermutationAttr {
            representation: None,
            num_moved,
        }
    }

    #[test]
    fn permutation_length_unattributed_matches_factorial() {
        // 4! = 24: every bijection of a 4-element set onto itself, no numMoved restriction.
        let dom =
            GroundDomain::Permutation(permutation_attr(Range::Unbounded), domain_int_ground!(1..4));
        assert_eq!(dom.length().unwrap(), 24);
    }

    #[test]
    fn permutation_length_fully_moved_matches_the_derangement_number() {
        // D(4) = 9: permutations of 4 elements with no fixed points at all.
        let dom =
            GroundDomain::Permutation(permutation_attr(Range::Single(4)), domain_int_ground!(1..4));
        assert_eq!(dom.length().unwrap(), 9);
    }

    #[test]
    fn permutation_values_count_matches_length_and_every_value_is_a_valid_member() {
        let dom = GroundDomain::Permutation(
            permutation_attr(Range::Bounded(1, 2)),
            domain_int_ground!(1..3),
        );
        let values: Vec<Literal> = dom.values().unwrap().collect();
        assert_eq!(values.len() as u64, dom.length().unwrap());
        for value in &values {
            assert!(dom.contains(value).unwrap());
        }
    }
}

fn enum_indices<'a>(
    ty: &'a Moo<EnumeratedType>,
    ranges: &'a [Range<u32>],
) -> impl Iterator<Item = u32> + 'a {
    (0..ty.len() as u32)
        .filter(move |index| ranges.is_empty() || ranges.iter().any(|range| range.contains(index)))
}
