use crate::ast::{
    DomainOpError,
    domains::{Int, OXIDE_INT_MAX, OXIDE_INT_MIN},
};
use funcmap::{FuncMap, TryFuncMap};
use num_traits::Num;
use polyquine::Quine;
use serde::{Deserialize, Serialize};
use std::fmt::Display;

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, FuncMap, TryFuncMap, Quine)]
#[path_prefix(conjure_cp::ast)]
pub enum Range<A = Int> {
    Single(A),
    Bounded(A, A),
    UnboundedL(A),
    UnboundedR(A),
    Unbounded,
}

impl Range<Int> {
    /// Effective endpoints for a finite integer solver. Missing endpoints use the default
    /// machine limits without replacing the unbounded range stored in the model.
    pub fn int_bounds_with_defaults(&self) -> (Int, Int) {
        (
            *self.low().unwrap_or(&OXIDE_INT_MIN),
            *self.high().unwrap_or(&OXIDE_INT_MAX),
        )
    }
}

impl<A> Range<A> {
    /// Whether the range is **bounded** on either side. A bounded range may still be infinite.
    /// See also: [Range::is_finite].
    pub fn is_lower_or_upper_bounded(&self) -> bool {
        match &self {
            Range::Single(_)
            | Range::Bounded(_, _)
            | Range::UnboundedL(_)
            | Range::UnboundedR(_) => true,
            Range::Unbounded => false,
        }
    }

    /// Whether the range is **lower-bounded**.
    pub fn is_lower_bounded(&self) -> bool {
        match &self {
            Range::Single(_) | Range::Bounded(_, _) | Range::UnboundedR(_) => true,
            Range::UnboundedL(_) | Range::Unbounded => false,
        }
    }

    /// Whether the range is **upper-bounded**.
    pub fn is_upper_bounded(&self) -> bool {
        match &self {
            Range::Single(_) | Range::Bounded(_, _) | Range::UnboundedL(_) => true,
            Range::UnboundedR(_) | Range::Unbounded => false,
        }
    }

    /// Whether the range is **unbounded** on both sides.
    pub fn is_unbounded(&self) -> bool {
        !self.is_lower_or_upper_bounded()
    }

    /// Whether the range is **finite**. See also: [Range::is_lower_or_upper_bounded].
    pub fn is_finite(&self) -> bool {
        match &self {
            Range::Single(_) | Range::Bounded(_, _) => true,
            Range::Unbounded | Range::UnboundedL(_) | Range::UnboundedR(_) => false,
        }
    }
}

impl<A: Ord> Range<A> {
    /// Whether the range contains no values.
    pub fn is_empty(&self) -> bool {
        matches!(self, Range::Bounded(lower, upper) if lower > upper)
    }

    pub fn contains(&self, val: &A) -> bool {
        match self {
            Range::Single(x) => x == val,
            Range::Bounded(x, y) => x <= val && val <= y,
            Range::UnboundedR(x) => x <= val,
            Range::UnboundedL(x) => val <= x,
            Range::Unbounded => true,
        }
    }
}

impl<A> Range<A> {
    /// Returns the lower bound of the range, if it has one
    pub fn low(&self) -> Option<&A> {
        match self {
            Range::Single(a) => Some(a),
            Range::Bounded(a, _) => Some(a),
            Range::UnboundedR(a) => Some(a),
            Range::UnboundedL(_) | Range::Unbounded => None,
        }
    }

    /// Returns the upper bound of the range, if it has one
    pub fn high(&self) -> Option<&A> {
        match self {
            Range::Single(a) => Some(a),
            Range::Bounded(_, a) => Some(a),
            Range::UnboundedL(a) => Some(a),
            Range::UnboundedR(_) | Range::Unbounded => None,
        }
    }
}

impl<A> Range<A> {
    /// Create a new range with a lower and upper bound
    pub fn new(lo: Option<A>, hi: Option<A>) -> Range<A> {
        match (lo, hi) {
            (None, None) => Range::Unbounded,
            (Some(l), None) => Range::UnboundedR(l),
            (None, Some(r)) => Range::UnboundedL(r),
            (Some(l), Some(r)) => Range::Bounded(l, r),
        }
    }
}

impl<A: Clone + Ord> Range<A> {
    /// Given a slice of ranges, create a single range that spans from the start
    /// of the leftmost range to the end of the rightmost range.
    /// An empty slice is considered equivalent to `Range::unbounded`.
    pub fn spanning(rngs: &[Range<A>]) -> Range<A> {
        if rngs.is_empty() {
            return Range::Unbounded;
        }

        let mut lo = rngs[0].low();
        let mut hi = rngs[0].high();
        for rng in rngs {
            lo = match (lo, rng.low()) {
                (Some(curr), Some(new)) => Some(curr.min(new)),
                _ => None,
            };
            hi = match (hi, rng.high()) {
                (Some(curr), Some(new)) => Some(curr.max(new)),
                _ => None,
            };
        }
        Range::new(lo.cloned(), hi.cloned())
    }
    /// Find the range such that:
    /// - the lower bound is the maximum of the lower bounds
    /// - the upper bound is the minimum of the upper bounds
    /// - **ranges must not be disjoint**
    ///
    /// * `DomainopError::ConflictingArgs`: if given disjoint ranges; e.g. (2..4) (6..8)
    pub fn minimal(rngs: &[Range<A>]) -> Result<Range<A>, DomainOpError> {
        Self::common_range(rngs)
    }

    /// Intersect borrowed ranges without copying the inputs.
    pub(crate) fn common_range<'a>(
        rngs: impl IntoIterator<Item = &'a Self>,
    ) -> Result<Self, DomainOpError>
    where
        A: 'a,
    {
        let mut lo: Option<&A> = None;
        let mut hi: Option<&A> = None;
        for rng in rngs {
            lo = match (lo, rng.low()) {
                (Some(curr), Some(new)) => Some(curr.max(new)),
                (None, Some(new)) => Some(new),
                (Some(curr), None) => Some(curr),
                _ => None,
            };
            hi = match (hi, rng.high()) {
                (Some(curr), Some(new)) => Some(curr.min(new)),
                (None, Some(new)) => Some(new),
                (Some(curr), None) => Some(curr),
                _ => None,
            };
            if let (Some(l), Some(h)) = (lo, hi)
                && l > h
            {
                return Err(DomainOpError::ConflictingAttrs);
            }
        }
        Ok(Range::new(lo.cloned(), hi.cloned()))
    }
}

impl<A: Num + Ord + Clone> Range<A> {
    /// Merge adjacent or overlapping ranges, remembering the first input position
    /// of each run so that [Self::squeeze] can preserve declaration order.
    fn merged(ranges: &[Self]) -> Vec<(usize, Self)> {
        let mut runs: Vec<_> = ranges
            .iter()
            .enumerate()
            .filter(|(_, r)| !r.is_empty())
            .map(|(i, r)| (i, r.clone()))
            .collect();
        runs.sort_unstable_by(|(_, a), (_, b)| a.low().cmp(&b.low()));
        runs.dedup_by(|(i, next), (j, last)| {
            if let Some(joined) = last.join(next) {
                *j = (*i).min(*j);
                *last = joined;
                true
            } else {
                false
            }
        });
        runs
    }

    /// Return disjoint ranges in ascending order, including infinite endpoints.
    pub(crate) fn normalise(ranges: &[Self]) -> Vec<Self> {
        Self::merged(ranges).into_iter().map(|(_, r)| r).collect()
    }

    /// Intersect unions of ranges in a single sweep after sorting. No value enumeration,
    /// including when either operand has an infinite endpoint.
    pub(crate) fn intersection(left: &[Self], right: &[Self]) -> Vec<Self> {
        let left = Self::normalise(left);
        let right = Self::normalise(right);
        let mut result = Vec::new();
        let (mut i, mut j) = (0, 0);
        while let (Some(a), Some(b)) = (left.get(i), right.get(j)) {
            if let Ok(common) = Self::common_range([a, b]) {
                result.push(common);
            }
            match (a.high(), b.high()) {
                (Some(x), Some(y)) if x == y => {
                    i += 1;
                    j += 1;
                }
                (Some(x), Some(y)) if x > y => j += 1,
                (None, _) => j += 1,
                _ => i += 1,
            }
        }
        result
    }

    pub fn length(&self) -> Option<A> {
        match self {
            Range::Single(_) => Some(A::one()),
            Range::Bounded(i, j) if i > j => Some(A::zero()),
            Range::Bounded(i, j) => Some(j.clone() - i.clone() + A::one()),
            Range::UnboundedR(_) | Range::UnboundedL(_) | Range::Unbounded => None,
        }
    }

    /// Returns true if this interval overlaps another one, i.e. at least one
    /// number is part of both `self` and `other`
    /// E.g:
    /// - [0, 2] overlaps [2, 4]
    /// - [1, 3] overlaps [2, 4]
    /// - [4, 6] overlaps [2, 4]
    pub fn overlaps(&self, other: &Range<A>) -> bool {
        self.low()
            .is_none_or(|la| other.high().is_none_or(|rb| la <= rb))
            && self
                .high()
                .is_none_or(|ra| other.low().is_none_or(|lb| ra >= lb))
    }

    /// Returns true if this interval touches another one on the left
    /// E.g: [1, 2] touches_left  [3, 4]
    pub fn touches_left(&self, other: &Range<A>) -> bool {
        self.high().zip(other.low()).is_some_and(|(ra, lb)| {
            // The strict ordering rules out overflowing at the largest endpoint.
            ra < lb && ra.clone() + A::one() == *lb
        })
    }

    /// Returns true if this interval touches another one on the right
    /// E.g: [3, 4] touches_right  [1, 2]
    pub fn touches_right(&self, other: &Range<A>) -> bool {
        self.low().zip(other.high()).is_some_and(|(la, rb)| {
            // The strict ordering rules out overflowing at the smallest endpoint.
            la > rb && la.clone() - A::one() == *rb
        })
    }

    /// Returns true if this interval overlaps or touches another one
    /// E.g:
    /// - [1, 3] joins [4, 6]
    /// - [2, 4] joins [4, 6]
    /// - [3, 5] joins [4, 6]
    /// - [6, 8] joins [4, 6]
    /// - [7, 8] joins [4, 6]
    pub fn joins(&self, other: &Range<A>) -> bool {
        self.touches_left(other) || self.overlaps(other) || self.touches_right(other)
    }

    /// Returns true if this interval is strictly before another one
    pub fn is_before(&self, other: &Range<A>) -> bool {
        self.high()
            .is_some_and(|ra| other.low().is_some_and(|lb| ra < &(lb.clone() - A::one())))
    }

    /// Returns true if this interval is strictly after another one
    pub fn is_after(&self, other: &Range<A>) -> bool {
        self.low()
            .is_some_and(|la| other.high().is_some_and(|rb| la > &(rb.clone() + A::one())))
    }

    /// If the two ranges join, return a new range which spans both
    pub fn join(&self, other: &Range<A>) -> Option<Range<A>> {
        if self.joins(other) {
            let lo = Ord::min(self.low(), other.low());
            let hi = match (self.high(), other.high()) {
                (Some(a), Some(b)) => Some(Ord::max(a, b)),
                _ => None,
            };
            return Some(Range::new(lo.cloned(), hi.cloned()));
        }
        None
    }

    /// Merge overlapping and adjacent ranges in O(n log n) time. Each merged
    /// range takes the position of its first occurrence in the input.
    pub fn squeeze(rngs: &[Self]) -> Vec<Self> {
        let mut runs = Self::merged(rngs);
        runs.sort_unstable_by_key(|(i, _)| *i);
        runs.into_iter().map(|(_, r)| r).collect()
    }

    /// If this range is bounded, returns a lazy iterator over all values within the range.
    /// Otherwise, returns None.
    pub fn iter(&self) -> Option<RangeIterator<A>> {
        match self {
            Range::Single(val) => Some(RangeIterator::Single(Some(val.clone()))),
            Range::Bounded(start, end) => Some(RangeIterator::Bounded {
                current: start.clone(),
                end: end.clone(),
            }),
            Range::UnboundedL(_) | Range::UnboundedR(_) | Range::Unbounded => None,
        }
    }

    /// Lazily iterate all values in a list of ranges
    pub fn values(rngs: &[Range<A>]) -> Option<impl Iterator<Item = A>> {
        let itrs = rngs
            .iter()
            .map(Range::iter)
            .collect::<Option<Vec<RangeIterator<A>>>>()?;
        Some(itrs.into_iter().flatten())
    }

    /// True if the list of ranges is contiguous
    pub fn is_contiguous(rngs: &[Range<A>]) -> bool {
        Self::squeeze(rngs).len() <= 1
    }

    /// Lowest value from a sequence of ranges
    pub fn low_of(rngs: &[Range<A>]) -> Option<&A> {
        let mut low = rngs.first()?.low()?;
        for rng in rngs {
            low = Ord::min(low, rng.low()?);
        }
        Some(low)
    }

    /// Highest value from a sequence of ranges.
    pub fn high_of(rngs: &[Range<A>]) -> Option<&A> {
        let mut hi = rngs.first()?.high()?;
        for rng in rngs {
            hi = Ord::max(hi, rng.high()?);
        }
        Some(hi)
    }

    /// Total number of values across a slice of ranges.
    /// Returns `None` if any range is unbounded.
    pub fn total_length(rngs: &[Range<A>]) -> Option<A> {
        rngs.iter()
            .try_fold(A::zero(), |acc, r| Some(acc + r.length()?))
    }
}

/// Iterator for Range<A> that yields values lazily
pub enum RangeIterator<A> {
    Single(Option<A>),
    Bounded { current: A, end: A },
}

impl<A: Num + Ord + Clone> Iterator for RangeIterator<A> {
    type Item = A;

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            RangeIterator::Single(val) => val.take(),
            RangeIterator::Bounded { current, end } => {
                if current > end {
                    return None;
                }

                let result = current.clone();
                *current = current.clone() + A::one();

                Some(result)
            }
        }
    }
}

impl<A: Display> Display for Range<A> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Range::Single(i) => write!(f, "{i}"),
            Range::Bounded(i, j) => write!(f, "{i}..{j}"),
            Range::UnboundedR(i) => write!(f, "{i}.."),
            Range::UnboundedL(i) => write!(f, "..{i}"),
            Range::Unbounded => write!(f, ""),
        }
    }
}

#[allow(unused_imports)]
mod test {
    use super::*;
    use crate::range;

    #[test]
    pub fn test_range_macros() {
        assert_eq!(range!(1..3), Range::Bounded(1, 3));
        assert_eq!(range!(1..), Range::UnboundedR(1));
        assert_eq!(range!(..3), Range::UnboundedL(3));
        assert_eq!(range!(1), Range::Single(1));
    }

    #[test]
    pub fn test_range_low() {
        assert_eq!(range!(1..3).low(), Some(&1));
        assert_eq!(range!(1..).low(), Some(&1));
        assert_eq!(range!(1).low(), Some(&1));
        assert_eq!(range!(..3).low(), None);
        assert_eq!(Range::<Int>::Unbounded.low(), None);
    }

    #[test]
    pub fn test_range_high() {
        assert_eq!(range!(1..3).high(), Some(&3));
        assert_eq!(range!(1..).high(), None);
        assert_eq!(range!(1).high(), Some(&1));
        assert_eq!(range!(..3).high(), Some(&3));
        assert_eq!(Range::<Int>::Unbounded.high(), None);
    }

    #[test]
    pub fn test_range_is_finite() {
        assert!(range!(1..3).is_finite());
        assert!(range!(1).is_finite());
        assert!(!range!(1..).is_finite());
        assert!(!range!(..3).is_finite());
        assert!(!Range::<Int>::Unbounded.is_finite());
    }

    #[test]
    pub fn test_range_bounded() {
        assert!(range!(1..3).is_lower_or_upper_bounded());
        assert!(range!(1).is_lower_or_upper_bounded());
        assert!(range!(1..).is_lower_or_upper_bounded());
        assert!(range!(..3).is_lower_or_upper_bounded());
        assert!(!Range::<Int>::Unbounded.is_lower_or_upper_bounded());
    }

    #[test]
    pub fn test_range_length() {
        assert_eq!(range!(1..3).length(), Some(3));
        assert_eq!(range!(1).length(), Some(1));
        assert_eq!(range!(1..).length(), None);
        assert_eq!(range!(..3).length(), None);
        assert_eq!(Range::<Int>::Unbounded.length(), None);
    }

    #[test]
    pub fn test_range_contains_value() {
        assert!(range!(1..3).contains(&2));
        assert!(!range!(1..3).contains(&4));
        assert!(range!(1).contains(&1));
        assert!(!range!(1).contains(&2));
        assert!(Range::Unbounded.contains(&42));
    }

    #[test]
    pub fn test_range_overlaps() {
        assert!(range!(1..3).overlaps(&range!(2..4)));
        assert!(range!(1..3).overlaps(&range!(3..5)));
        assert!(!range!(1..3).overlaps(&range!(4..6)));
        assert!(Range::Unbounded.overlaps(&range!(1..3)));
    }

    #[test]
    pub fn test_range_touches_left() {
        assert!(range!(1..2).touches_left(&range!(3..4)));
        assert!(range!(1..2).touches_left(&range!(3)));
        assert!(range!(-5..-4).touches_left(&range!(-3..2)));
        assert!(!range!(1..2).touches_left(&range!(4..5)));
        assert!(!range!(1..2).touches_left(&range!(2..3)));
        assert!(!range!(3..4).touches_left(&range!(1..2)));
    }

    #[test]
    pub fn test_range_touches_right() {
        assert!(range!(3..4).touches_right(&range!(1..2)));
        assert!(range!(3).touches_right(&range!(1..2)));
        assert!(range!(0..1).touches_right(&range!(-2..-1)));
        assert!(!range!(1..2).touches_right(&range!(3..4)));
        assert!(!range!(2..3).touches_right(&range!(1..2)));
        assert!(!range!(1..2).touches_right(&range!(1..2)));
    }

    #[test]
    pub fn test_range_is_before() {
        assert!(range!(1..2).is_before(&range!(4..5)));
        assert!(range!(1..2).is_before(&range!(4..)));
        assert!(!range!(1..2).is_before(&range!(3..)));
        assert!(!range!(1..2).is_before(&range!(..4)));
        assert!(!range!(1..2).is_before(&range!(2..4)));
        assert!(!range!(3..4).is_before(&range!(1..2)));
        assert!(!range!(1..2).is_before(&Range::Unbounded));
    }

    #[test]
    pub fn test_range_is_after() {
        assert!(range!(5..6).is_after(&range!(1..2)));
        assert!(range!(4..5).is_after(&range!(..2)));
        assert!(!range!(4..5).is_after(&range!(..3)));
        assert!(!range!(2..3).is_after(&range!(1..2)));
        assert!(!range!(1..2).is_after(&range!(3..4)));
        assert!(!range!(1..2).is_after(&Range::Unbounded));
    }

    #[test]
    pub fn test_range_squeeze() {
        let input = vec![range!(2..3), range!(4), range!(..1), range!(6..8)];
        let squeezed = Range::squeeze(&input);
        assert_eq!(squeezed, vec![range!(..4), range!(6..8)]);
    }

    #[test]
    pub fn test_range_spanning() {
        assert_eq!(Range::<Int>::spanning(&[]), Range::Unbounded);
        assert_eq!(Range::spanning(&[range!(1..2), range!(4..5)]), range!(1..5));
        assert_eq!(
            Range::spanning(&[range!(..0), range!(2..4)]),
            Range::UnboundedL(4)
        );
        assert_eq!(
            Range::spanning(&[range!(0), range!(2..3), range!(5..)]),
            Range::UnboundedR(0)
        );
        assert_eq!(
            Range::spanning(&[range!(..0), range!(2..)]),
            Range::Unbounded
        );
    }

    #[test]
    pub fn test_range_join() {
        assert_eq!(range!(1..3).join(&range!(2..4)), Some(range!(1..4)));
        assert_eq!(range!(1..3).join(&range!(3..4)), Some(range!(1..4)));
        assert_eq!(range!(1..3).join(&range!(4..5)), Some(range!(1..5)));
        assert_eq!(range!(..3).join(&range!(4..5)), Some(range!(..5)));
        assert_eq!(range!(1..3).join(&range!(4..)), Some(range!(1..)));
        assert_eq!(range!(4..).join(&range!(1..3)), Some(range!(1..)));
        assert_eq!(range!(..3).join(&range!(4..)), Some(Range::Unbounded));
        assert_eq!(range!(1..3).join(&range!(5..6)), None);
    }
}
