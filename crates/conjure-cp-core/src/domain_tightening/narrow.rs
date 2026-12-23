//! Intersect the representable parts of a value restriction with a declaration.
//! The original constraint remains responsible for correlations, holes in size
//! attributes and contradictions. Never change the meaning of a declared universe.

use crate::ast::{
    AbstractLiteral, DeclarationPtr, GroundDomain as D, JectivityAttr, Literal, Moo,
    PartialityAttr, Range, Typeable,
};

/// An empty collection needs no elements. An empty product needs no
/// values for its remaining fields. Make these domains finite too.
pub(super) fn compact_empty_collection(decl: &DeclarationPtr) {
    let Some(var) = decl.as_find() else { return };
    // The size can be supplied by a parameter, e.g. set (size n) of int.
    let Ok(domain) = var.domain.resolve() else {
        return;
    };
    let empty_matrix = matches!(domain.as_ref(),D::Matrix(_,axes,_) if axes.iter().any(|axis| axis.is_known_empty()));
    if var.element_domains.is_some()
        || (!domain.is_known_empty() && !empty_matrix && domain.sole_empty_collection().is_none())
    {
        return;
    }
    let mut new = domain.as_ref().clone();
    let clear = |inner: &mut Moo<D>| {
        *inner = Moo::new(match inner.as_ref() {
            D::Int(_, repr) => D::Int(Vec::new(), repr.clone()),
            _ => D::Empty(inner.return_type()),
        });
    };
    // Preserve any existing finite bounds. No value will ever be
    // needed for an inaccessible field or a cell in a zero-size matrix.
    let clear_unbounded = |inner: &mut Moo<D>| {
        if !crate::ast::Domain::Ground(inner.clone()).has_finite_bounds() {
            clear(inner);
        }
    };
    match &mut new {
        D::Tuple(fields, _) => fields.iter_mut().for_each(clear_unbounded),
        D::Record(fields, _) => fields
            .iter_mut()
            .for_each(|f| clear_unbounded(&mut f.value)),
        D::Matrix(cell, ..) => clear_unbounded(cell),
        D::Sequence(_, inner) | D::Set(_, inner) | D::MSet(_, inner) => clear(inner),
        D::Function(_, keys, values) => {
            clear(keys);
            clear(values);
        }
        D::Relation(_, columns) => columns.iter_mut().for_each(clear),
        _ => return,
    }
    if new != *domain {
        drop(var);
        if let Some(mut var) = decl.clone().as_find_mut() {
            var.domain = new.into();
        }
    }
}

/// Locate the attribute constrained by cardinality, including moved points.
pub(super) fn size_mut(domain: &mut D) -> Option<&mut Range> {
    Some(match domain {
        D::Sequence(a, _) => &mut a.size,
        D::Set(a, _) => &mut a.size,
        D::MSet(a, _) => &mut a.size,
        D::Function(a, ..) => &mut a.size,
        D::Relation(a, _) => &mut a.size,
        D::Permutation(a, _) => &mut a.num_moved,
        _ => return None,
    })
}

/// Keep the declared range on conflict so the original predicate detects it.
pub(super) fn limit(size: &mut Range, bound: &Range) {
    if let Ok(common) = Range::common_range([&*size, bound]) {
        *size = common;
    }
}

/// Tighten a collection size without introducing redundant lower bounds of zero.
pub(super) fn limit_size(domain: &mut D, bound: &Range) {
    if let Some(size) = size_mut(domain) {
        let lo = bound.low().copied().filter(|n| *n > 0);
        let hi = bound.high().copied();
        if hi == Some(0) {
            limit(size, &Range::Single(0));
        } else if !matches!(hi, Some(n) if n < 0) {
            limit(size, &Range::new(lo, hi));
        }
    }
}

/// Return the value domain of a collection, treating relation rows as tuples.
pub(super) fn support(domain: &D) -> Option<Moo<D>> {
    match domain {
        D::Set(_, inner) | D::MSet(_, inner) | D::Sequence(_, inner) => Some(inner.clone()),
        D::Relation(_, columns) => Some(Moo::new(D::Tuple(columns.clone(), None))),
        _ => None,
    }
}

/// Surjective mappings must still cover the entire declared codomain.
fn can_restrict_images(jectivity: &JectivityAttr) -> bool {
    matches!(jectivity, JectivityAttr::None | JectivityAttr::Injective)
}

/// Restrict possible members while preserving the universe of binary attributes.
pub(super) fn restrict_support(domain: &mut D, other: &D) {
    match domain {
        D::Set(_, inner) | D::MSet(_, inner) => restrict(Moo::make_mut(inner), other),
        D::Sequence(attr, inner) if can_restrict_images(&attr.jectivity) => {
            restrict(Moo::make_mut(inner), other)
        }
        D::Relation(attr, columns) if attr.binary.is_empty() => {
            if let D::Tuple(fields, _) = other {
                restrict_fields(columns, fields);
            }
        }
        _ => {}
    }
}

/// A bound on the number of distinct images is an upper bound on the number
/// of mappings only for injections. Totality and surjectivity refer to the
/// originally declared universes, which must therefore stay intact.
pub(super) fn restrict_mapping(d: &mut D, keys: bool, inner: &D, size: &Range) {
    let jectivity = match d {
        D::Function(a, from, to) => {
            if keys && a.partiality == PartialityAttr::Partial {
                restrict(Moo::make_mut(from), inner);
            }
            if !keys && can_restrict_images(&a.jectivity) {
                restrict(Moo::make_mut(to), inner);
            }
            &a.jectivity
        }
        D::Sequence(a, to) => {
            if !keys && can_restrict_images(&a.jectivity) {
                restrict(Moo::make_mut(to), inner);
            }
            &a.jectivity
        }
        _ => return,
    };
    if keys
        || matches!(
            jectivity,
            JectivityAttr::Injective | JectivityAttr::Bijective
        )
    {
        limit_size(d, size);
    } else {
        limit_size(d, &Range::new(size.low().copied(), None));
    }
}

/// Transfer an element restriction back to the source of a universal generator.
pub(super) fn restrict_elements(domain: &mut D, element: &D) {
    match (domain, element) {
        (d @ (D::Function(..) | D::Sequence(..)), D::Tuple(pair, _)) if pair.len() == 2 => {
            restrict_mapping(d, true, &pair[0], &Range::Unbounded);
            restrict_mapping(d, false, &pair[1], &Range::Unbounded);
        }
        (D::Partition(a, _), D::Set(b, _)) => limit(&mut a.part_len, &b.size),
        (D::Matrix(inner, axes, _), d) if axes.len() == 1 => restrict(Moo::make_mut(inner), d),
        (d, other) => restrict_support(d, other),
    }
}

/// Match tuple fields or relation columns by position and arity.
fn restrict_fields(fields: &mut [Moo<D>], hints: &[Moo<D>]) {
    if fields.len() == hints.len() {
        for (field, hint) in fields.iter_mut().zip(hints) {
            restrict(Moo::make_mut(field), hint);
        }
    }
}

/// Narrow only components whose original meaning survives a smaller domain.
/// E.g. a total function still needs every original key, even under equality.
pub(super) fn restrict(domain: &mut D, hint: &D) {
    if domain == hint {
        return;
    }
    let optional = matches!(hint, D::Variant(fields, _) if fields.len() > 1);
    match (domain, hint) {
        // An empty literal has no element type. Keep the declared type but make
        // the support finite, including for a set of unrestricted integers.
        (D::Int(ranges, _), D::Empty(_)) => ranges.clear(),
        // The projection of an empty set of tuples or records onto
        // any field is empty, even when the literal has no type.
        (D::Tuple(fields, _), empty @ D::Empty(_)) => {
            for field in fields {
                restrict(Moo::make_mut(field), empty);
            }
        }
        (D::Record(fields, _) | D::Variant(fields, _), empty @ D::Empty(_)) => {
            for field in fields {
                restrict(Moo::make_mut(&mut field.value), empty);
            }
        }
        (D::Int(a, _), D::Int(b, _)) => {
            *a = Range::intersection(a, b);
        }
        (D::Tuple(a, _), D::Tuple(b, _)) => restrict_fields(a, b),
        (D::Record(a, _), D::Record(b, _)) | (D::Variant(a, _), D::Variant(b, _)) => {
            for field in a {
                if let Some(other) = b.iter().find(|f| f.name == field.name)
                    && field.value != other.value
                {
                    // Equality can hold through a different tag. A literal with
                    // a single alternative selects its tag unconditionally.
                    let mut value = field.value.clone();
                    restrict(Moo::make_mut(&mut value), &other.value);
                    if !optional || value.has_known_padding() {
                        field.value = value;
                    }
                }
            }
        }
        (D::Matrix(a, idx, _), D::Matrix(b, other, _)) if idx == other => {
            restrict(Moo::make_mut(a), b)
        }
        (D::Sequence(a, x), D::Sequence(b, y)) => {
            limit(&mut a.size, &b.size);
            if can_restrict_images(&a.jectivity) {
                restrict(Moo::make_mut(x), y);
            }
        }
        (d @ D::Set(..), D::Set(b, inner)) => {
            limit_size(d, &b.size);
            restrict_support(d, inner);
        }
        (D::MSet(a, x), D::MSet(b, y)) => {
            limit(&mut a.size, &b.size);
            limit(&mut a.occurrence, &b.occurrence);
            restrict(Moo::make_mut(x), y);
        }
        (D::Function(a, keys, values), D::Function(b, from, to)) => {
            limit(&mut a.size, &b.size);
            if a.partiality == PartialityAttr::Partial {
                restrict(Moo::make_mut(keys), from);
            }
            if can_restrict_images(&a.jectivity) {
                restrict(Moo::make_mut(values), to);
            }
        }
        (D::Relation(a, x), D::Relation(b, y)) => {
            limit(&mut a.size, &b.size);
            if a.binary.is_empty() {
                restrict_fields(x, y);
            }
        }
        (D::EnumeratedType(t, a), D::EnumeratedType(u, b)) if t == u && !b.is_empty() => {
            let overlap = if a.is_empty() {
                b.clone()
            } else {
                Range::intersection(a, b)
            };
            if !overlap.is_empty() {
                *a = overlap;
            }
        }
        (D::Partition(a, _), D::Partition(b, _)) => {
            limit(&mut a.num_parts, &b.num_parts);
            limit(&mut a.part_len, &b.part_len);
        }
        (D::Permutation(a, _), D::Permutation(b, _)) => limit(&mut a.num_moved, &b.num_moved),
        // Bool and unnamed types have no subdomain syntax. Keep the unary constraint.
        _ => {}
    }
}

/// Infer support and exact sizes directly from a literal, including duplicates
/// in multisets and the smallest and largest parts of a partition.
pub(super) fn literal_domain(literal: &Literal) -> Option<D> {
    let mut domain = match literal {
        // Use the member slices directly for large collection parameters.
        Literal::AbstractLiteral(AbstractLiteral::Set(items)) => D::Set(
            Default::default(),
            Moo::new(D::from_literal_vec(items).ok()?),
        ),
        Literal::AbstractLiteral(AbstractLiteral::MSet(items)) => D::MSet(
            Default::default(),
            Moo::new(D::from_literal_vec(items).ok()?),
        ),
        _ => D::from_literal_vec(std::slice::from_ref(literal)).ok()?,
    };
    if let D::Partition(attr, _) = &mut domain {
        let (count, sizes) = literal.partition_sizes()?;
        attr.num_parts = Range::Single(count);
        attr.part_len = sizes;
    } else if let Some(n) = literal.cardinality() {
        limit_size(&mut domain, &Range::Single(n));
    }
    Some(domain)
}
