//! The collection built from a comprehension's return values.

use crate::ast::{
    AbstractLiteral, Atom, Domain, DomainPtr, Expression, FuncAttr, Literal, MSetAttr, Metadata,
    Moo, PartitionAttr, PermutationAttr, Range, RelAttr, ReturnType, SequenceAttr, SetAttr,
    domains::Int, literals::AbstractLiteralValue,
};
use serde::{Deserialize, Serialize};

/// The outer constructor, independent of the generators and guards.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ComprehensionKind {
    #[default]
    Matrix,
    Sequence,
    Set,
    MSet,
    /// Each result supplies a key and its image.
    Function,
    /// Each result supplies one tuple.
    Relation,
    /// Each result supplies a set of members forming one part.
    Partition,
    /// Each result supplies a cycle in tuple form.
    Permutation,
}

impl ComprehensionKind {
    /// Matrix comprehensions are also used for quantifiers and aggregates.
    pub fn is_matrix(&self) -> bool {
        matches!(self, Self::Matrix)
    }

    /// Infer the result type and diagnose a return value of the wrong shape.
    pub fn result_type(self, element: ReturnType) -> Result<ReturnType, &'static str> {
        use ReturnType as T;
        Ok(match (self, element) {
            (Self::Matrix, ty) => T::Matrix(Box::new(ty)),
            (Self::Sequence, ty) => T::Sequence(Box::new(ty)),
            (Self::Set, ty) => T::Set(Box::new(ty)),
            (Self::MSet, ty) => T::MSet(Box::new(ty)),
            (Self::Function, T::Tuple(fields)) if fields.len() == 2 => {
                let [key, image] = fields.try_into().expect("pair");
                T::Function(Box::new(key), Box::new(image))
            }
            (Self::Relation, T::Tuple(fields)) if !fields.is_empty() => T::Relation(fields),
            (Self::Partition, T::Set(ty)) => T::Partition(ty),
            (Self::Permutation, T::Tuple(fields)) if !fields.is_empty() => {
                let ty = fields
                    .iter()
                    .find(|t| **t != T::Unknown)
                    .unwrap_or(&T::Unknown);
                if fields.iter().any(|t| *t != T::Unknown && t != ty) {
                    return Err("All points in a permutation cycle must have the same type");
                }
                T::Permutation(Box::new(ty.clone()))
            }
            (_, T::Unknown) => T::Unknown,
            (Self::Function, _) => {
                return Err("A function comprehension must return a (key, image) pair");
            }
            (Self::Relation, _) => return Err("A relation comprehension must return a tuple"),
            (Self::Partition, _) => {
                return Err("A partition comprehension must return a set for each part");
            }
            (Self::Permutation, _) => {
                return Err("A permutation comprehension must return a tuple for each cycle");
            }
        })
    }

    /// Infer the collection domain before the number of entries is known.
    pub(super) fn domain(
        self,
        element: DomainPtr,
        source: &super::Comprehension,
    ) -> Option<DomainPtr> {
        let size = || {
            source
                .candidate_count()
                .and_then(|n| i32::try_from(n).ok())
                .map_or(Range::Unbounded, |n| Range::UnboundedL(Int::from(n)))
        };
        Some(match self {
            Self::Matrix => {
                let mut indices = vec![Domain::int(vec![Range::UnboundedR(1)])];
                if let Some((cell, axes)) = element.as_matrix() {
                    indices.extend(axes);
                    Domain::matrix(cell, indices)
                } else {
                    Domain::matrix(element, indices)
                }
            }
            Self::Sequence => Domain::sequence(
                SequenceAttr {
                    size: size(),
                    ..Default::default()
                },
                element,
            ),
            Self::Set => Domain::set(SetAttr::<Int>::default(), element),
            Self::MSet => Domain::mset(
                MSetAttr {
                    size: size(),
                    ..Default::default()
                },
                element,
            ),
            Self::Function => {
                let [key, image] = element.as_tuple()?.try_into().ok()?;
                Domain::function(FuncAttr::<Int>::default(), key, image)
            }
            Self::Relation => Domain::relation(RelAttr::<Int>::default(), element.as_tuple()?),
            Self::Partition => {
                Domain::partition(PartitionAttr::<Int>::default(), element.as_set()?.1)
            }
            Self::Permutation => {
                let mut fields = element.as_tuple()?.into_iter();
                let first = fields.next()?;
                let points = fields.try_fold(first, |a, b| a.union(&b)).ok()?;
                Domain::permutation(PermutationAttr::<Int>::default(), points)
            }
        })
    }

    /// Assemble constants and decision expressions with the same rules for rows and mappings.
    fn collect<T: AbstractLiteralValue>(
        self,
        values: Vec<T>,
        fields: impl Fn(T) -> Option<Vec<T>>,
    ) -> Option<AbstractLiteral<T>> {
        use AbstractLiteral as L;
        Some(match self {
            Self::Matrix => L::matrix_implied_indices(values),
            Self::Sequence => L::Sequence(values),
            Self::Set => L::Set(values),
            Self::MSet => L::MSet(values),
            Self::Function => L::Function(
                values
                    .into_iter()
                    .map(|item| {
                        let [key, image] = fields(item)?.try_into().ok()?;
                        Some((key, image))
                    })
                    .collect::<Option<_>>()?,
            ),
            Self::Relation => L::Relation(values.into_iter().map(fields).collect::<Option<_>>()?),
            Self::Partition => L::Partition(values.into_iter().map(fields).collect::<Option<_>>()?),
            Self::Permutation => {
                L::Permutation(values.into_iter().map(fields).collect::<Option<_>>()?)
            }
        })
    }

    /// Extract the members of a part or the fields of a tuple.
    fn literal_fields(self, value: Literal) -> Option<Vec<Literal>> {
        match (self, value) {
            (Self::Partition, Literal::AbstractLiteral(AbstractLiteral::Set(items))) => Some(items),
            (
                Self::Function | Self::Relation | Self::Permutation,
                Literal::AbstractLiteral(AbstractLiteral::Tuple(items)),
            ) => Some(items),
            _ => None,
        }
    }

    /// Materialise a constant comprehension before collection normalisation.
    pub(crate) fn collect_literals(self, values: Vec<Literal>) -> Option<AbstractLiteral<Literal>> {
        self.collect(values, |item| self.literal_fields(item))
    }

    /// Preserve each row, part or mapping when substituting generator values.
    pub fn collect_expressions(
        self,
        values: Vec<Expression>,
    ) -> Option<AbstractLiteral<Expression>> {
        self.collect(values, |item| {
            if let Some(fields) = item.with_resolved(|value| match value {
                Expression::AbstractLiteral(_, AbstractLiteral::Set(fields))
                    if self == Self::Partition =>
                {
                    Some(fields.clone())
                }
                Expression::AbstractLiteral(_, AbstractLiteral::Tuple(fields))
                    if self != Self::Partition =>
                {
                    Some(fields.clone())
                }
                Expression::Atomic(_, Atom::Literal(lit)) => Some(
                    self.literal_fields(lit.clone())?
                        .into_iter()
                        .map(Expression::from)
                        .collect(),
                ),
                _ => None,
            })? {
                return Some(fields);
            }
            // A tuple-valued decision or lookup can supply a whole row.
            let ReturnType::Tuple(fields) = item.try_return_type()? else {
                return None;
            };
            if self == Self::Partition {
                return None;
            }
            let tuple = Moo::new(item);
            Some(
                (1..=i32::try_from(fields.len()).ok()?)
                    .map(|i| Expression::SafeIndex(Metadata::new(), tuple.clone(), vec![i.into()]))
                    .collect(),
            )
        })
    }
}
