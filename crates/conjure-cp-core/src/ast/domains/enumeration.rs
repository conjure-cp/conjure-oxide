//! Finite collection enumeration without materialising the Cartesian product.

use super::{
    BinaryAttr, DomainOpError, FuncAttr, GroundDomain, JectivityAttr, MSetAttr, PartialityAttr,
    Range, RelAttr, SequenceAttr, SetAttr,
};
use crate::ast::{AbstractLiteral, EssenceValue, EssenceValueSet, Literal, Moo};
use itertools::Itertools;

type Values = Box<dyn Iterator<Item = Literal>>;
type Rows = Box<dyn Iterator<Item = Vec<Literal>>>;

/// Starts each factor lazily and restarts it when advancing an earlier factor.
pub(super) fn product(domains: Vec<Moo<GroundDomain>>) -> Result<Rows, DomainOpError> {
    let iterators = domains
        .iter()
        .map(|domain| distinct_values(domain))
        .collect::<Result<_, _>>()?;
    Ok(Box::new(Product {
        domains,
        iterators,
        current: vec![],
        started: false,
        done: false,
    }))
}

struct Product {
    domains: Vec<Moo<GroundDomain>>,
    iterators: Vec<Values>,
    current: Vec<Literal>,
    started: bool,
    done: bool,
}

impl Iterator for Product {
    type Item = Vec<Literal>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.done {
            return None;
        }
        if !self.started {
            self.started = true;
            for iterator in &mut self.iterators {
                let Some(value) = iterator.next() else {
                    self.done = true;
                    return None;
                };
                self.current.push(value);
            }
        } else {
            let mut advanced = false;
            for index in (0..self.iterators.len()).rev() {
                if let Some(value) = self.iterators[index].next() {
                    self.current[index] = value;
                    advanced = true;
                    break;
                }
                // These immutable factors were validated when the product was constructed.
                self.iterators[index] =
                    distinct_values(&self.domains[index]).expect("validated factor");
                self.current[index] = self.iterators[index].next().expect("nonempty factor");
            }
            if !advanced {
                self.done = true;
                return None;
            }
        }
        Some(self.current.clone())
    }
}

/// Keep the first spelling of each domain value. Scalar domain iterators
/// already produce each member once, even for overlapping integer ranges.
fn distinct_values(domain: &GroundDomain) -> Result<Values, DomainOpError> {
    let values = domain.values()?;
    if matches!(
        domain,
        GroundDomain::Bool
            | GroundDomain::Int(..)
            | GroundDomain::EnumeratedType(..)
            | GroundDomain::UnnamedType(..)
    ) {
        return Ok(values);
    }
    let mut seen = EssenceValueSet::new();
    Ok(Box::new(
        values.filter(move |value| seen.insert(value.clone().into())),
    ))
}

fn bounds(size: &Range<i32>, natural_max: Option<usize>) -> Result<(usize, usize), DomainOpError> {
    let (minimum, maximum) = cardinality_bounds(size, natural_max.map(|maximum| maximum as u64))?;
    Ok((minimum.try_into()?, maximum.try_into()?))
}

/// Selects distinct source values, stopping once the requested length cannot be filled.
fn selections(
    domain: Moo<GroundDomain>,
    minimum: usize,
    maximum: usize,
    ordered: bool,
) -> Result<Rows, DomainOpError> {
    drop(distinct_values(&domain)?);
    Ok(Box::new(
        (minimum..=maximum)
            .map_while(move |size| {
                // Check before constructing itertools' index buffers: an impossible large size needs no
                // allocation proportional to that size.
                if distinct_values(&domain)
                    .expect("validated source")
                    .take(size)
                    .count()
                    != size
                {
                    return None;
                }
                let source = distinct_values(&domain).expect("validated source");
                let rows: Rows = if ordered {
                    Box::new(source.permutations(size))
                } else {
                    Box::new(source.combinations(size))
                };
                Some(rows)
            })
            .flatten(),
    ))
}

fn vectors(domain: Moo<GroundDomain>, size: usize) -> Result<Rows, DomainOpError> {
    product(std::iter::repeat_n(domain, size).collect())
}

/// Compare images by value, including unordered compound images.
fn jective(images: &[Literal], codomain: &GroundDomain, attribute: &JectivityAttr) -> bool {
    if *attribute == JectivityAttr::None {
        return true;
    }
    let support: EssenceValueSet = images.iter().map(EssenceValue::from).collect();
    let injective = || support.len() == images.len();
    let surjective = || {
        distinct_values(codomain)
            .expect("validated codomain")
            .all(|value| support.contains(&EssenceValue::from(&value)))
    };
    match attribute {
        JectivityAttr::None => true,
        JectivityAttr::Injective => injective(),
        JectivityAttr::Surjective => surjective(),
        JectivityAttr::Bijective => injective() && surjective(),
    }
}

/// Counts assignments without allocating a Stirling-number table for the source domain.
pub(super) fn assignment_count(
    size: u64,
    codomain: u64,
    attribute: &JectivityAttr,
) -> Result<u64, DomainOpError> {
    use crate::utils::count_permutations;
    match attribute {
        JectivityAttr::None => {
            if size == 0 {
                return Ok(1);
            }
            if codomain <= 1 {
                return Ok(codomain);
            }
            codomain
                .checked_pow(size.try_into().map_err(|_| DomainOpError::TooLarge)?)
                .ok_or(DomainOpError::TooLarge)
        }
        JectivityAttr::Injective if size > codomain => Ok(0),
        JectivityAttr::Injective => {
            if size == 0 {
                return Ok(1);
            }
            Ok(count_permutations(codomain, size)?)
        }
        JectivityAttr::Bijective if size != codomain => Ok(0),
        JectivityAttr::Bijective => {
            if size == 0 {
                return Ok(1);
            }
            Ok(count_permutations(codomain, size)?)
        }
        JectivityAttr::Surjective => {
            if codomain > size {
                return Ok(0);
            }
            if codomain == 0 {
                return Ok(u64::from(size == 0));
            }
            if codomain == 1 {
                return Ok(1);
            }
            // Every surjection count is at least codomain!, so this also bounds the row size.
            count_permutations(codomain, codomain)?;
            let columns = usize::try_from(codomain).map_err(|_| DomainOpError::TooLarge)?;
            let mut counts = vec![0u64; columns + 1];
            counts[0] = 1;
            for assigned in 1..=size {
                let minimum = codomain.saturating_sub(size - assigned).max(1) as usize;
                let maximum = codomain.min(assigned) as usize;
                for used in (minimum..=maximum).rev() {
                    counts[used] = counts[used]
                        .checked_add(counts[used - 1])
                        .and_then(|count| count.checked_mul(used as u64))
                        .ok_or(DomainOpError::TooLarge)?;
                }
                // A partial assignment that cannot reach the required image size is irrelevant.
                counts[..minimum].fill(0);
            }
            Ok(counts[columns])
        }
    }
}

/// Restricts nonnegative collection sizes to an intrinsic finite maximum when present.
pub(super) fn cardinality_bounds(
    size: &Range<i32>,
    natural_max: Option<u64>,
) -> Result<(u64, u64), DomainOpError> {
    let minimum = size.low().copied().unwrap_or(0).max(0) as u64;
    let maximum = match size.high().copied() {
        Some(value) if value < 0 => return Ok((1, 0)),
        Some(value) => (value as u64).min(natural_max.unwrap_or(u64::MAX)),
        None => natural_max.ok_or(DomainOpError::Unbounded)?,
    };
    Ok((minimum, maximum))
}

fn counted_choose(total: u64, chosen: u64) -> Result<u64, DomainOpError> {
    crate::utils::count_combinations(total, chosen).map_err(|_| {
        DomainOpError::CardinalityUnavailable(
            "multiset counting needs wider intermediate arithmetic",
        )
    })
}

fn positive_compositions(
    size: u64,
    parts: u64,
    minimum: u64,
    maximum: u64,
) -> Result<u64, DomainOpError> {
    if parts == 0 {
        return Ok(u64::from(size == 0));
    }
    let lower = u128::from(parts) * u128::from(minimum);
    let upper = u128::from(parts) * u128::from(maximum);
    if u128::from(size) < lower || u128::from(size) > upper {
        return Ok(0);
    }
    if parts == 1 || minimum == maximum {
        return Ok(1);
    }
    let capacity = upper - lower;
    let remaining = u128::from(size) - lower;
    // Complementing each count around its bounds gives the same coefficient.
    let remaining = remaining.min(capacity - remaining) as u64;
    let width = maximum - minimum + 1;
    let mut total = 0i128;
    for excluded in 0..=parts.min(remaining / width) {
        let rest = remaining - excluded * width;
        let top = rest
            .checked_add(parts - 1)
            .ok_or(DomainOpError::CardinalityUnavailable(
                "multiset counting needs wider intermediate arithmetic",
            ))?;
        let term = i128::from(counted_choose(parts, excluded)?)
            .checked_mul(i128::from(counted_choose(top, parts - 1)?))
            .ok_or(DomainOpError::CardinalityUnavailable(
                "multiset counting needs wider intermediate arithmetic",
            ))?;
        total = if excluded.is_multiple_of(2) {
            total.checked_add(term)
        } else {
            total.checked_sub(term)
        }
        .ok_or(DomainOpError::CardinalityUnavailable(
            "multiset counting needs wider intermediate arithmetic",
        ))?;
    }
    total.try_into().map_err(|_| DomainOpError::TooLarge)
}

/// Counts multisets by their active values and bounded positive occurrence counts.
pub(super) fn multiset_length(
    attrs: &MSetAttr,
    inner: &GroundDomain,
) -> Result<u64, DomainOpError> {
    let values = inner.length()?;
    let (minimum, explicit_maximum) = cardinality_bounds(&attrs.size, Some(u64::MAX))?;
    if minimum > explicit_maximum {
        return Ok(0);
    }
    if values == 0 {
        return Ok(u64::from(minimum == 0));
    }
    let max_occurrence = attrs
        .occurrence
        .high()
        .copied()
        .or_else(|| attrs.size.high().copied())
        .ok_or(DomainOpError::Unbounded)?;
    let min_occurrence = attrs.occurrence.low().copied().unwrap_or(0).max(1) as u64;
    if max_occurrence <= 0 || min_occurrence > max_occurrence as u64 {
        return Ok(u64::from(minimum == 0));
    }
    let max_occurrence = max_occurrence as u64;
    let intrinsic_maximum = values.checked_mul(max_occurrence);
    let maximum = explicit_maximum.min(intrinsic_maximum.unwrap_or(u64::MAX));
    if values == 1 {
        let low = minimum.max(min_occurrence);
        let high = maximum.min(max_occurrence);
        let positive = if low <= high { high - low + 1 } else { 0 };
        return positive
            .checked_add(u64::from(minimum == 0))
            .ok_or(DomainOpError::TooLarge);
    }
    if minimum > maximum {
        return Ok(0);
    }
    if minimum <= min_occurrence && intrinsic_maximum.is_some_and(|intrinsic| maximum == intrinsic)
    {
        let choices = u128::from(max_occurrence - min_occurrence + 2);
        let total = choices
            .checked_pow(values.try_into().map_err(|_| DomainOpError::TooLarge)?)
            .ok_or(DomainOpError::TooLarge)?;
        return (total - u128::from(minimum > 0))
            .try_into()
            .map_err(|_| DomainOpError::TooLarge);
    }
    if min_occurrence == 1 && max_occurrence >= maximum {
        let unavailable = || {
            DomainOpError::CardinalityUnavailable(
                "multiset counting needs wider intermediate arithmetic",
            )
        };
        if minimum == maximum {
            let top = values
                .checked_add(maximum)
                .and_then(|sum| sum.checked_sub(1))
                .ok_or_else(unavailable)?;
            return counted_choose(top, maximum);
        }
        let top = values.checked_add(maximum).ok_or_else(unavailable)?;
        let upper = counted_choose(top, maximum)?;
        let lower = if minimum == 0 {
            0
        } else {
            let top = values.checked_add(minimum - 1).ok_or_else(unavailable)?;
            counted_choose(top, minimum - 1)?
        };
        return upper.checked_sub(lower).ok_or_else(unavailable);
    }
    if intrinsic_maximum.is_none() && attrs.size.high().is_none() {
        return Err(DomainOpError::TooLarge);
    }
    let mut work = 4096u64;
    (minimum..=maximum).try_fold(0u64, |total, size| {
        work = work
            .checked_sub(1)
            .ok_or(DomainOpError::CardinalityUnavailable(
                "multiset counting exceeds its 4096-step work limit",
            ))?;
        if size == 0 {
            return total.checked_add(1).ok_or(DomainOpError::TooLarge);
        }
        let minimum_active = size.div_ceil(max_occurrence);
        let maximum_active = values.min(size / min_occurrence);
        (minimum_active..=maximum_active).try_fold(total, |total, active| {
            work = work
                .checked_sub(1)
                .ok_or(DomainOpError::CardinalityUnavailable(
                    "multiset counting exceeds its 4096-step work limit",
                ))?;
            let assignments = positive_compositions(size, active, min_occurrence, max_occurrence)?;
            if assignments == 0 {
                return Ok(total);
            }
            let choices = counted_choose(values, active)?;
            choices
                .checked_mul(assignments)
                .and_then(|count| total.checked_add(count))
                .ok_or(DomainOpError::TooLarge)
        })
    })
}

fn needs_domain_coverage(attribute: &BinaryAttr) -> bool {
    matches!(
        attribute,
        BinaryAttr::Reflexive
            | BinaryAttr::Total
            | BinaryAttr::Serial
            | BinaryAttr::LeftTotal
            | BinaryAttr::RightTotal
            | BinaryAttr::Equivalence
            | BinaryAttr::PartialOrder
            | BinaryAttr::LinearOrder
            | BinaryAttr::WeakOrder
            | BinaryAttr::PreOrder
    )
}

fn pairwise_relation_choices(attributes: &[BinaryAttr]) -> (u64, u64, bool) {
    let local = |attribute: &BinaryAttr| {
        matches!(
            attribute,
            BinaryAttr::Reflexive
                | BinaryAttr::Irreflexive
                | BinaryAttr::Coreflexive
                | BinaryAttr::Symmetric
                | BinaryAttr::AntiSymmetric
                | BinaryAttr::ASymmetric
                | BinaryAttr::Total
                | BinaryAttr::Connex
        )
    };
    let diagonal = [false, true]
        .into_iter()
        .filter(|present| {
            attributes.iter().all(|attribute| match attribute {
                BinaryAttr::Reflexive | BinaryAttr::Total => *present,
                BinaryAttr::Irreflexive | BinaryAttr::ASymmetric => !present,
                _ => true,
            })
        })
        .count() as u64;
    let off_diagonal = [(false, false), (false, true), (true, false), (true, true)]
        .into_iter()
        .filter(|(forward, backward)| {
            attributes.iter().all(|attribute| match attribute {
                BinaryAttr::Coreflexive => !forward && !backward,
                BinaryAttr::Symmetric => forward == backward,
                BinaryAttr::AntiSymmetric | BinaryAttr::ASymmetric => !forward || !backward,
                BinaryAttr::Total | BinaryAttr::Connex => *forward || *backward,
                _ => true,
            })
        })
        .count() as u64;
    (diagonal, off_diagonal, attributes.iter().all(local))
}

/// Counts local relation attributes directly, with bounded work for the remaining predicates.
pub(super) fn relation_length(
    attrs: &RelAttr,
    domains: &[Moo<GroundDomain>],
) -> Result<u64, DomainOpError> {
    const WORK_LIMIT: u64 = 4096;
    let sizes = domains
        .iter()
        .map(|domain| domain.length())
        .collect::<Result<Vec<_>, _>>()?;
    let universe = if sizes.contains(&0) {
        Some(0)
    } else {
        sizes
            .iter()
            .try_fold(1u64, |total, size| total.checked_mul(*size))
    };
    let (minimum, maximum) = cardinality_bounds(&attrs.size, universe.or(Some(u64::MAX)))?;
    if minimum > maximum {
        return Ok(0);
    }
    if attrs.binary.is_empty() {
        let Some(universe) = universe else {
            return if maximum == 0 {
                Ok(1)
            } else {
                Err(DomainOpError::TooLarge)
            };
        };
        return (minimum..=maximum).try_fold(0u64, |total, size| {
            total
                .checked_add(crate::utils::count_combinations(universe, size)?)
                .ok_or(DomainOpError::TooLarge)
        });
    }
    if domains.len() != 2 || domains[0] != domains[1] {
        return Err(DomainOpError::ConflictingAttrs);
    }
    let size = sizes[0];
    if attrs.binary.iter().any(needs_domain_coverage) && size > maximum {
        return Ok(0);
    }
    let (diagonal, pairs, all_local) = pairwise_relation_choices(&attrs.binary);
    if (size > 0 && diagonal == 0) || (size > 1 && pairs == 0) {
        return Ok(0);
    }
    if matches!(attrs.size, Range::Unbounded) && all_local {
        let diagonal = assignment_count(size, diagonal, &JectivityAttr::None)?;
        let exponent = u128::from(size) * u128::from(size.saturating_sub(1)) / 2;
        let pairs = if pairs <= 1 {
            if exponent == 0 { 1 } else { pairs }
        } else {
            assignment_count(
                exponent.try_into().map_err(|_| DomainOpError::TooLarge)?,
                pairs,
                &JectivityAttr::None,
            )?
        };
        return diagonal.checked_mul(pairs).ok_or(DomainOpError::TooLarge);
    }
    if matches!(attrs.size, Range::Unbounded) {
        if attrs
            .binary
            .iter()
            .all(|attribute| matches!(attribute, BinaryAttr::Serial | BinaryAttr::LeftTotal))
            || attrs
                .binary
                .iter()
                .all(|attribute| matches!(attribute, BinaryAttr::RightTotal))
        {
            let nonempty_subsets =
                assignment_count(size, 2, &JectivityAttr::None)?.saturating_sub(1);
            return assignment_count(size, nonempty_subsets, &JectivityAttr::None);
        }
        if attrs
            .binary
            .iter()
            .all(|attribute| matches!(attribute, BinaryAttr::LinearOrder))
        {
            return assignment_count(size, size, &JectivityAttr::Bijective);
        }
    }
    let unavailable = || {
        DomainOpError::CardinalityUnavailable(
            "relation counting exceeds its 4096-candidate work limit",
        )
    };
    let universe = universe.ok_or_else(unavailable)?;
    if universe > WORK_LIMIT && maximum > 0 {
        return Err(unavailable());
    }
    let mut candidates = 0u64;
    for size in minimum..=maximum {
        candidates = candidates
            .checked_add(
                crate::utils::count_combinations(universe, size).map_err(|_| unavailable())?,
            )
            .ok_or_else(unavailable)?;
        if candidates > WORK_LIMIT {
            return Err(unavailable());
        }
    }
    relations(attrs, domains)?.try_fold(0u64, |total, _| {
        total.checked_add(1).ok_or(DomainOpError::TooLarge)
    })
}

fn feasible_jectivity(
    domain: &GroundDomain,
    codomain: &GroundDomain,
    attribute: &JectivityAttr,
) -> bool {
    if matches!(attribute, JectivityAttr::None) {
        return true;
    }
    let mut source = distinct_values(domain).expect("validated source");
    let mut target = distinct_values(codomain).expect("validated codomain");
    loop {
        match (source.next(), target.next()) {
            (None, None) => return true,
            (Some(_), None) => return matches!(attribute, JectivityAttr::Surjective),
            (None, Some(_)) => return matches!(attribute, JectivityAttr::Injective),
            (Some(_), Some(_)) => {}
        }
    }
}

/// Enumerates bounded sequences, also using injectivity as a finite length bound.
pub(super) fn sequences(
    attrs: &SequenceAttr,
    inner: &Moo<GroundDomain>,
) -> Result<Values, DomainOpError> {
    drop(distinct_values(inner)?);
    let injective = matches!(
        attrs.jectivity,
        JectivityAttr::Injective | JectivityAttr::Bijective
    );
    if attrs.size.high().is_none() && !injective {
        if inner.length()? == 0 {
            return Ok(Box::new(
                attrs
                    .size
                    .contains(&0)
                    .then_some(Literal::AbstractLiteral(AbstractLiteral::Sequence(vec![])))
                    .into_iter(),
            ));
        }
        return Err(DomainOpError::Unbounded);
    }
    let (minimum, maximum) = bounds(&attrs.size, injective.then_some(usize::MAX))?;
    if minimum > maximum {
        return Ok(Box::new(std::iter::empty()));
    }
    let inner = inner.clone();
    let attribute = attrs.jectivity.clone();
    Ok(Box::new(
        std::iter::once_with(move || {
            let mut minimum = minimum;
            let mut maximum = maximum;
            if matches!(
                attribute,
                JectivityAttr::Surjective | JectivityAttr::Bijective
            ) {
                let size = distinct_values(&inner)
                    .expect("validated source")
                    .take(maximum.saturating_add(1))
                    .count();
                if size > maximum {
                    return Box::new(std::iter::empty()) as Values;
                }
                minimum = minimum.max(size);
                if injective || size == 0 {
                    maximum = maximum.min(size);
                }
            }
            if !injective
                && minimum > 0
                && distinct_values(&inner)
                    .expect("validated source")
                    .next()
                    .is_none()
            {
                return Box::new(std::iter::empty()) as Values;
            }
            let rows = if injective {
                selections(inner.clone(), minimum, maximum, true).expect("validated source")
            } else {
                let source = inner.clone();
                Box::new(
                    (minimum..=maximum)
                        .map_while(move |size| {
                            let mut rows = vectors(source.clone(), size)
                                .expect("validated source")
                                .peekable();
                            rows.peek()?;
                            Some(rows)
                        })
                        .flatten(),
                ) as Rows
            };
            Box::new(
                rows.filter(move |values| jective(values, &inner, &attribute))
                    .map(|values| Literal::AbstractLiteral(AbstractLiteral::Sequence(values))),
            ) as Values
        })
        .flatten(),
    ))
}

/// Enumerates subsets directly, including nested domains whose cardinality is expensive to count.
pub(super) fn sets(attrs: &SetAttr, inner: &Moo<GroundDomain>) -> Result<Values, DomainOpError> {
    let (minimum, maximum) = bounds(&attrs.size, Some(usize::MAX))?;
    Ok(Box::new(
        selections(inner.clone(), minimum, maximum, false)?
            .map(|values| Literal::AbstractLiteral(AbstractLiteral::Set(values))),
    ))
}

/// Enumerates multisets using positive counts for the selected distinct values.
pub(super) fn multisets(
    attrs: &MSetAttr,
    inner: &Moo<GroundDomain>,
) -> Result<Values, DomainOpError> {
    drop(distinct_values(inner)?);
    let (minimum, maximum) = bounds(&attrs.size, Some(usize::MAX))?;
    if minimum > maximum {
        return Ok(Box::new(std::iter::empty()));
    }
    let max_occurrence = match (attrs.occurrence.high().copied(), attrs.size.high().copied()) {
        (Some(occurrence), Some(size)) => occurrence.min(size),
        (Some(occurrence), None) => occurrence,
        (None, Some(size)) => size,
        (None, None) if inner.length()? == 0 => 0,
        (None, None) => return Err(DomainOpError::Unbounded),
    };
    let min_occurrence = attrs.occurrence.low().copied().unwrap_or(0).max(1);
    if max_occurrence <= 0 || min_occurrence > max_occurrence {
        return Ok(Box::new(
            (minimum == 0)
                .then_some(Literal::AbstractLiteral(AbstractLiteral::MSet(vec![])))
                .into_iter(),
        ));
    }
    let maximum_distinct = maximum / (min_occurrence as usize);
    let selected = selections(inner.clone(), 0, maximum_distinct, false)?;
    let count_domain = Moo::new(GroundDomain::Int(
        vec![Range::Bounded(min_occurrence, max_occurrence)],
        None,
    ));
    Ok(Box::new(selected.flat_map(move |values| {
        vectors(count_domain.clone(), values.len())
            .expect("bounded counts")
            .filter_map(move |counts| {
                let counts = counts
                    .iter()
                    .map(|count| match count {
                        Literal::Int(count) => *count as usize,
                        _ => crate::bug!("expected an integer occurrence count"),
                    })
                    .collect_vec();
                let size = counts
                    .iter()
                    .try_fold(0usize, |size, count| size.checked_add(*count))?;
                if size < minimum || size > maximum {
                    return None;
                }
                Some(Literal::AbstractLiteral(AbstractLiteral::MSet(
                    values
                        .iter()
                        .zip(counts)
                        .flat_map(|(value, count)| std::iter::repeat_n(value.clone(), count))
                        .collect(),
                )))
            })
    })))
}

/// Enumerates partial or total functions with their size and jectivity restrictions.
pub(super) fn functions(
    attrs: &FuncAttr,
    domain: &Moo<GroundDomain>,
    codomain: &Moo<GroundDomain>,
) -> Result<Values, DomainOpError> {
    drop(distinct_values(domain)?);
    drop(distinct_values(codomain)?);
    let (mut minimum, mut maximum) = bounds(&attrs.size, Some(usize::MAX))?;
    if minimum > maximum {
        return Ok(Box::new(std::iter::empty()));
    }
    if matches!(
        attrs.jectivity,
        JectivityAttr::None | JectivityAttr::Injective
    ) && minimum == 0
    {
        let empty = || Literal::AbstractLiteral(AbstractLiteral::Function(vec![]));
        if attrs.partiality == PartialityAttr::Total && distinct_values(domain)?.next().is_none() {
            return Ok(Box::new(std::iter::once(empty())));
        }
        if attrs.partiality == PartialityAttr::Partial {
            if maximum == 0 {
                return Ok(Box::new(std::iter::once(empty())));
            }
            let mut remaining_attrs = attrs.clone();
            remaining_attrs.size = Range::new(Some(1), attrs.size.high().copied());
            let domain = domain.clone();
            let codomain = codomain.clone();
            return Ok(Box::new(
                std::iter::once(empty()).chain(
                    std::iter::once_with(move || {
                        functions(&remaining_attrs, &domain, &codomain)
                            .expect("validated nonempty function sizes")
                    })
                    .flatten(),
                ),
            ));
        }
    }
    if attrs.partiality == PartialityAttr::Total
        && maximum == 0
        && distinct_values(domain)?.next().is_some()
    {
        return Ok(Box::new(std::iter::empty()));
    }
    if attrs.partiality == PartialityAttr::Partial
        && matches!(
            attrs.jectivity,
            JectivityAttr::Surjective | JectivityAttr::Bijective
        )
        && let Ok(size) = codomain.length()
    {
        if size > maximum as u64 {
            return Ok(Box::new(std::iter::empty()));
        }
        minimum = minimum.max(size as usize);
        if attrs.jectivity == JectivityAttr::Bijective {
            maximum = maximum.min(size as usize);
        }
    }
    if distinct_values(codomain)?.next().is_none() {
        let empty_allowed = minimum == 0
            && (attrs.partiality == PartialityAttr::Partial
                || distinct_values(domain)?.next().is_none());
        return Ok(Box::new(
            empty_allowed
                .then_some(Literal::AbstractLiteral(AbstractLiteral::Function(vec![])))
                .into_iter(),
        ));
    }
    let keys: Rows = match attrs.partiality {
        PartialityAttr::Total => {
            let domain = domain.clone();
            let codomain = codomain.clone();
            let attribute = attrs.jectivity.clone();
            Box::new(
                std::iter::once_with(move || {
                    if maximum != usize::MAX
                        && distinct_values(&domain)
                            .expect("validated source")
                            .take(maximum + 1)
                            .count()
                            > maximum
                    {
                        return None;
                    }
                    if distinct_values(&domain)
                        .expect("validated source")
                        .take(minimum)
                        .count()
                        < minimum
                    {
                        return None;
                    }
                    if !feasible_jectivity(&domain, &codomain, &attribute) {
                        return None;
                    }
                    Some(
                        distinct_values(&domain)
                            .expect("validated source")
                            .collect::<Vec<_>>(),
                    )
                })
                .flatten()
                .filter(move |keys| keys.len() >= minimum && keys.len() <= maximum),
            )
        }
        PartialityAttr::Partial => selections(domain.clone(), minimum, maximum, false)?,
    };
    let codomain = codomain.clone();
    let attribute = attrs.jectivity.clone();
    Ok(Box::new(keys.flat_map(move |keys| {
        let codomain = codomain.clone();
        let attribute = attribute.clone();
        let size = keys.len();
        let rows = if matches!(
            attribute,
            JectivityAttr::Surjective | JectivityAttr::Bijective
        ) && distinct_values(&codomain)
            .expect("validated codomain")
            .take(size.saturating_add(1))
            .count()
            > size
        {
            Box::new(std::iter::empty()) as Rows
        } else if matches!(
            attribute,
            JectivityAttr::Injective | JectivityAttr::Bijective
        ) {
            selections(codomain.clone(), size, size, true).expect("validated codomain")
        } else {
            vectors(codomain.clone(), size).expect("validated codomain")
        };
        rows.filter(move |images| jective(images, &codomain, &attribute))
            .map(move |images| {
                Literal::AbstractLiteral(AbstractLiteral::Function(
                    keys.iter().cloned().zip(images).collect(),
                ))
            })
    })))
}

/// Enumerates relations as distinct subsets of their tuple domain.
pub(super) fn relations(
    attrs: &RelAttr,
    domains: &[Moo<GroundDomain>],
) -> Result<Values, DomainOpError> {
    if !attrs.binary.is_empty() && (domains.len() != 2 || domains[0] != domains[1]) {
        return Err(DomainOpError::ConflictingAttrs);
    }
    let (minimum, maximum) = bounds(&attrs.size, Some(usize::MAX))?;
    if !attrs.binary.is_empty() {
        let size = domains[0].length();
        if let Ok(size) = size {
            if attrs.binary.iter().any(needs_domain_coverage) && size > maximum as u64 {
                return Ok(Box::new(std::iter::empty()));
            }
            let (diagonal, pairs, _) = pairwise_relation_choices(&attrs.binary);
            if (size > 0 && diagonal == 0) || (size > 1 && pairs == 0) {
                return Ok(Box::new(std::iter::empty()));
            }
        }
    }
    let tuples = selections(
        Moo::new(GroundDomain::Tuple(domains.to_vec(), None)),
        minimum,
        maximum,
        false,
    )?;
    let binary = attrs.binary.clone();
    let domain = domains.first().cloned();
    Ok(Box::new(
        tuples
            .map(|tuples| {
                tuples
                    .into_iter()
                    .map(|tuple| match tuple {
                        Literal::AbstractLiteral(AbstractLiteral::Tuple(values)) => values,
                        _ => crate::bug!("expected a tuple when enumerating a relation"),
                    })
                    .collect_vec()
            })
            .filter(move |tuples| {
                binary.iter().all(|attribute| {
                    binary_relation(attribute, tuples, domain.as_ref().expect("binary domain"))
                })
            })
            .map(|tuples| Literal::AbstractLiteral(AbstractLiteral::Relation(tuples))),
    ))
}

/// Check a binary relation on the values occurring in its rows. Attributes that
/// require every domain value also need the rows to cover the whole domain.
pub(super) fn binary_relation(
    attribute: &BinaryAttr,
    tuples: &[Vec<Literal>],
    domain: &GroundDomain,
) -> bool {
    let mut participants = Vec::new();
    if needs_domain_coverage(attribute) || matches!(attribute, BinaryAttr::Connex) {
        let size = domain.length();
        if matches!(attribute, BinaryAttr::Connex) && matches!(size, Ok(0 | 1)) {
            return true;
        }
        participants.extend(tuples.iter().flatten());
        participants.sort_unstable_by(|a, b| a.essence_cmp(b));
        participants.dedup_by(|a, b| a.essence_eq(b));
        if !matches!(size, Ok(n) if n == participants.len() as u64) {
            return false;
        }
    }
    relation_on_participants(attribute, tuples, &participants)
}

/// Test the defining properties of a binary relation using Essence equality.
fn relation_on_participants(
    attribute: &BinaryAttr,
    tuples: &[Vec<Literal>],
    participants: &[&Literal],
) -> bool {
    let values = || participants.iter().copied();
    let eq = Literal::essence_eq;
    let member = |x: &Literal, y: &Literal| {
        tuples
            .iter()
            .any(|tuple| eq(&tuple[0], x) && eq(&tuple[1], y))
    };
    match attribute {
        BinaryAttr::Reflexive => values().all(|x| member(x, x)),
        BinaryAttr::Irreflexive => tuples.iter().all(|pair| !eq(&pair[0], &pair[1])),
        BinaryAttr::Coreflexive => tuples.iter().all(|pair| eq(&pair[0], &pair[1])),
        BinaryAttr::Symmetric => tuples.iter().all(|pair| member(&pair[1], &pair[0])),
        BinaryAttr::AntiSymmetric => tuples
            .iter()
            .all(|pair| eq(&pair[0], &pair[1]) || !member(&pair[1], &pair[0])),
        BinaryAttr::ASymmetric => tuples.iter().all(|pair| !member(&pair[1], &pair[0])),
        BinaryAttr::Transitive => tuples.iter().all(|xy| {
            tuples
                .iter()
                .all(|yz| !eq(&xy[1], &yz[0]) || member(&xy[0], &yz[1]))
        }),
        BinaryAttr::Total => values().all(|x| values().all(|y| member(x, y) || member(y, x))),
        BinaryAttr::Connex => {
            values().all(|x| values().all(|y| eq(x, y) || member(x, y) || member(y, x)))
        }
        BinaryAttr::Euclidean => tuples.iter().all(|xy| {
            tuples
                .iter()
                .all(|xz| !eq(&xy[0], &xz[0]) || member(&xy[1], &xz[1]))
        }),
        BinaryAttr::Serial | BinaryAttr::LeftTotal => {
            values().all(|x| tuples.iter().any(|pair| eq(&pair[0], x)))
        }
        BinaryAttr::RightTotal => values().all(|y| tuples.iter().any(|pair| eq(&pair[1], y))),
        BinaryAttr::Equivalence => [
            BinaryAttr::Reflexive,
            BinaryAttr::Symmetric,
            BinaryAttr::Transitive,
        ]
        .iter()
        .all(|a| relation_on_participants(a, tuples, participants)),
        BinaryAttr::PartialOrder => [
            BinaryAttr::Reflexive,
            BinaryAttr::AntiSymmetric,
            BinaryAttr::Transitive,
        ]
        .iter()
        .all(|a| relation_on_participants(a, tuples, participants)),
        BinaryAttr::LinearOrder => [
            BinaryAttr::Total,
            BinaryAttr::AntiSymmetric,
            BinaryAttr::Transitive,
        ]
        .iter()
        .all(|a| relation_on_participants(a, tuples, participants)),
        BinaryAttr::WeakOrder => [BinaryAttr::Total, BinaryAttr::Transitive]
            .iter()
            .all(|a| relation_on_participants(a, tuples, participants)),
        BinaryAttr::PreOrder => [BinaryAttr::Reflexive, BinaryAttr::Transitive]
            .iter()
            .all(|a| relation_on_participants(a, tuples, participants)),
        BinaryAttr::StrictPartialOrder => [
            BinaryAttr::Irreflexive,
            BinaryAttr::ASymmetric,
            BinaryAttr::Transitive,
        ]
        .iter()
        .all(|a| relation_on_participants(a, tuples, participants)),
    }
}
