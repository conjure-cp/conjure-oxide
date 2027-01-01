//! Compare the index descriptors of matrix values without enumerating their domains.

use crate::ast::{
    BinaryAttr, GroundDomain, JectivityAttr, Name, PartialityAttr, Range, ReturnType,
};
use std::cmp::Ordering;

/// Compare index labels independently of their spelling and representation preferences.
pub(in crate::ast) fn compare(lhs: &GroundDomain, rhs: &GroundDomain) -> Ordering {
    if lhs == rhs {
        return Ordering::Equal;
    }
    index_key(lhs).cmp(&index_key(rhs))
}

type Interval = (i64, i64);

// Representation preferences describe how to solve a model and do not label a matrix entry.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum IndexKey<'a> {
    Empty(Box<IndexKey<'a>>),
    Unknown,
    Bool,
    Int(Vec<Interval>),
    Enum(&'a Name, &'a [Name], Vec<Interval>),
    Unnamed(&'a Name, u32),
    Tuple(Vec<Self>),
    Record(Vec<(&'a Name, Self)>),
    Variant(Vec<(&'a Name, Self)>),
    Matrix(Box<Self>, Box<Self>),
    Sequence(Interval, &'a JectivityAttr, Box<Self>),
    Set(Interval, Box<Self>),
    MSet(Interval, Interval, Box<Self>),
    Function(
        Interval,
        &'a PartialityAttr,
        &'a JectivityAttr,
        Box<Self>,
        Box<Self>,
    ),
    Relation(Interval, Vec<&'a BinaryAttr>, Vec<Self>),
    Partition(Interval, Interval, bool, Box<Self>),
    Permutation(Interval, Box<Self>),
}

fn index_key(domain: &GroundDomain) -> IndexKey<'_> {
    use GroundDomain as D;
    use IndexKey as K;
    let boxed = |d| Box::new(index_key(d));
    match domain {
        D::Empty(ReturnType::Int) => K::Int(vec![]),
        D::Empty(ReturnType::EnumeratedType(ty)) => K::Enum(&ty.name, &ty.variants, vec![]),
        D::Empty(ReturnType::UnnamedType(ty)) if ty.size == 0 => K::Unnamed(&ty.name, 0),
        D::Empty(ty) => K::Empty(Box::new(type_key(ty))),
        D::Bool => K::Bool,
        D::Int(ranges, _) => K::Int(intervals(ranges)),
        D::EnumeratedType(ty, ranges) => {
            let last = ty.len() as i64 - 1;
            let carrier = if ranges.is_empty() {
                if last < 0 { vec![] } else { vec![(0, last)] }
            } else {
                intervals(ranges)
                    .into_iter()
                    .map(|(a, b)| (a.max(0), b.min(last)))
                    .filter(|(a, b)| a <= b)
                    .collect()
            };
            K::Enum(&ty.name, &ty.variants, carrier)
        }
        D::UnnamedType(ty) => K::Unnamed(&ty.name, ty.size),
        D::Tuple(fields, _) => K::Tuple(fields.iter().map(|d| index_key(d)).collect()),
        D::Record(fields, _) | D::Variant(fields, _) => {
            let mut entries: Vec<_> = fields
                .iter()
                .map(|f| (&f.name, index_key(&f.value)))
                .collect();
            entries.sort_unstable();
            if matches!(domain, D::Record(..)) {
                K::Record(entries)
            } else {
                K::Variant(entries)
            }
        }
        D::Matrix(inner, indices, _) => {
            indices.iter().rev().fold(index_key(inner), |inner, idx| {
                K::Matrix(boxed(idx), Box::new(inner))
            })
        }
        D::Sequence(a, d) => K::Sequence(size(&a.size), &a.jectivity, boxed(d)),
        D::Set(a, d) => K::Set(size(&a.size), boxed(d)),
        D::MSet(a, d) => K::MSet(size(&a.size), size(&a.occurrence), boxed(d)),
        D::Function(a, from, to) => K::Function(
            size(&a.size),
            &a.partiality,
            &a.jectivity,
            boxed(from),
            boxed(to),
        ),
        D::Relation(a, cols) => {
            let mut attrs: Vec<_> = a.binary.iter().collect();
            attrs.sort_unstable();
            attrs.dedup();
            K::Relation(
                size(&a.size),
                attrs,
                cols.iter().map(|d| index_key(d)).collect(),
            )
        }
        D::Partition(a, d) => K::Partition(
            size(&a.num_parts),
            size(&a.part_len),
            a.is_regular,
            boxed(d),
        ),
        D::Permutation(a, d) => K::Permutation(size(&a.num_moved), boxed(d)),
    }
}

// Keep the type of an empty index even when it has no labels to compare.
fn type_key(ty: &ReturnType) -> IndexKey<'_> {
    use IndexKey as K;
    use ReturnType as T;
    let boxed = |t| Box::new(type_key(t));
    let any_size = (0, i64::MAX);
    match ty {
        T::Unknown => K::Unknown,
        T::Bool => K::Bool,
        T::Int => K::Int(vec![]),
        T::EnumeratedType(t) => K::Enum(&t.name, &t.variants, vec![]),
        T::UnnamedType(t) => K::Unnamed(&t.name, t.size),
        T::Tuple(fields) => K::Tuple(fields.iter().map(type_key).collect()),
        T::Record(fields) | T::Variant(fields) => {
            let mut entries: Vec<_> = fields
                .iter()
                .map(|f| (&f.name, type_key(&f.value)))
                .collect();
            entries.sort_unstable();
            if matches!(ty, T::Record(_)) {
                K::Record(entries)
            } else {
                K::Variant(entries)
            }
        }
        T::Matrix(t) => K::Matrix(Box::new(K::Unknown), boxed(t)),
        T::Sequence(t) => K::Sequence(any_size, &JectivityAttr::None, boxed(t)),
        T::Set(t) => K::Set(any_size, boxed(t)),
        T::MSet(t) => K::MSet(any_size, any_size, boxed(t)),
        T::Function(k, v) => K::Function(
            any_size,
            &PartialityAttr::Partial,
            &JectivityAttr::None,
            boxed(k),
            boxed(v),
        ),
        T::Relation(cols) => K::Relation(any_size, vec![], cols.iter().map(type_key).collect()),
        T::Partition(t) => K::Partition(any_size, any_size, false, boxed(t)),
        T::Permutation(t) => K::Permutation(any_size, boxed(t)),
    }
}

fn size(range: &Range<i32>) -> Interval {
    (
        i64::from(range.low().copied().unwrap_or(0)),
        range.high().copied().map(i64::from).unwrap_or(i64::MAX),
    )
}

fn intervals<T: Copy + Into<i64>>(ranges: &[Range<T>]) -> Vec<Interval> {
    let mut intervals: Vec<_> = ranges
        .iter()
        .map(|r| {
            (
                r.low().copied().map(Into::into).unwrap_or(i64::MIN),
                r.high().copied().map(Into::into).unwrap_or(i64::MAX),
            )
        })
        .collect();
    intervals.sort_unstable();
    let mut merged: Vec<Interval> = Vec::new();
    for (low, high) in intervals {
        if low > high {
            continue;
        }
        if let Some((_, end)) = merged.last_mut()
            && low <= end.saturating_add(1)
        {
            *end = (*end).max(high);
        } else {
            merged.push((low, high));
        }
    }
    merged
}
