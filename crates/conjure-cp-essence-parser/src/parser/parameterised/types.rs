//! Unification for a letting signature. An unknown in an Essence type
//! (e.g. the element of an empty set) is a fresh type variable. Reusing
//! a variable records an equality such as the one in `same(x,y) be x=y`.

use crate::parser::util::TypecheckingContext;
use conjure_cp_core::ast::ReturnType;

/// A type variable in a single inference context.
pub(super) type Var = usize;

/// An overloaded operation can constrain a type without fixing it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Requirement {
    Callable,
    Image,
    Indexable,
    NamedFields,
    Difference,
    SetOperation,
    IntegerSource,
    IntegerAggregate,
    BooleanAggregate,
    Cardinality,
    Collection,
}

impl Requirement {
    fn alternatives(self) -> &'static [TypecheckingContext] {
        use TypecheckingContext::{
            Arithmetic, Function, MSet, Matrix, Partition, Permutation, Record, Relation, Sequence,
            Set, Tuple,
        };
        match self {
            Self::Callable => &[Function, Sequence, Relation, Permutation],
            Self::Image => &[Function, Sequence, Permutation],
            Self::Indexable => &[Tuple, Record, Matrix],
            Self::NamedFields => &[Record],
            Self::Difference => &[Arithmetic, Set, MSet, Relation],
            Self::SetOperation => &[Set, MSet, Function, Relation],
            Self::IntegerSource => &[Arithmetic, Matrix, Sequence, Set, MSet],
            Self::IntegerAggregate | Self::BooleanAggregate => &[Matrix, Set, MSet],
            Self::Cardinality => &[
                Arithmetic,
                Matrix,
                Sequence,
                Set,
                MSet,
                Function,
                Relation,
                Partition,
                Permutation,
            ],
            Self::Collection => &[
                Matrix,
                Sequence,
                Set,
                MSet,
                Function,
                Relation,
                Partition,
                Permutation,
            ],
        }
    }

    fn element(self) -> Option<ReturnType> {
        match self {
            Self::IntegerSource | Self::IntegerAggregate => Some(ReturnType::Int),
            Self::BooleanAggregate => Some(ReturnType::Bool),
            _ => None,
        }
    }

    pub(super) fn description(self) -> &'static str {
        match self {
            Self::Callable => "a function, sequence, permutation or relation",
            Self::Image => "a function, sequence or permutation",
            Self::Indexable => "a matrix, tuple, record or variant",
            Self::NamedFields => "a record or variant",
            Self::Difference => "integers, sets, multisets or relations",
            Self::SetOperation => "a set, multiset, function or relation",
            Self::IntegerSource => "an integer or a collection of integers",
            Self::IntegerAggregate => "a matrix, set or multiset of integers",
            Self::BooleanAggregate => "a matrix, set or multiset of Booleans",
            Self::Cardinality => "an integer or collection",
            Self::Collection => "a collection",
        }
    }
}

/// Structural types whose components can contain type variables.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Constructor {
    Tuple,
    Matrix,
    Sequence,
    Set,
    MSet,
    Function,
    Relation,
    Partition,
    Permutation,
}

impl Constructor {
    fn build(self, mut fields: Vec<ReturnType>) -> ReturnType {
        use ReturnType as R;
        match self {
            Self::Tuple => R::Tuple(fields),
            Self::Relation => R::Relation(fields),
            Self::Function => R::Function(Box::new(fields.remove(0)), Box::new(fields.remove(0))),
            Self::Matrix => R::Matrix(Box::new(fields.remove(0))),
            Self::Sequence => R::Sequence(Box::new(fields.remove(0))),
            Self::Set => R::Set(Box::new(fields.remove(0))),
            Self::MSet => R::MSet(Box::new(fields.remove(0))),
            Self::Partition => R::Partition(Box::new(fields.remove(0))),
            Self::Permutation => R::Permutation(Box::new(fields.remove(0))),
        }
    }
}

#[derive(Clone)]
enum Type {
    Free(Vec<Requirement>),
    Link(Var),
    Known(ReturnType),
    Applied(Constructor, Vec<Var>),
}

/// Type variables for one definition or specialisation, with links added by unification.
#[derive(Default)]
pub(super) struct Types(Vec<Type>);

impl Types {
    fn push(&mut self, t: Type) -> Var {
        self.0.push(t);
        self.0.len() - 1
    }

    pub(super) fn fresh(&mut self) -> Var {
        self.push(Type::Free(Vec::new()))
    }

    pub(super) fn construct(&mut self, head: Constructor, fields: Vec<Var>) -> Var {
        self.push(Type::Applied(head, fields))
    }

    pub(super) fn known(&mut self, ty: ReturnType) -> Var {
        use Constructor as C;
        use ReturnType as R;
        let (head, fields) = match ty {
            R::Unknown => return self.fresh(),
            R::Tuple(xs) => (C::Tuple, xs),
            R::Matrix(x) => (C::Matrix, vec![*x]),
            R::Sequence(x) => (C::Sequence, vec![*x]),
            R::Set(x) => (C::Set, vec![*x]),
            R::MSet(x) => (C::MSet, vec![*x]),
            R::Function(k, v) => (C::Function, vec![*k, *v]),
            R::Relation(xs) if xs == [R::Unknown] => return self.fresh(),
            R::Relation(xs) => (C::Relation, xs),
            R::Partition(x) => (C::Partition, vec![*x]),
            R::Permutation(x) => (C::Permutation, vec![*x]),
            t => return self.push(Type::Known(t)),
        };
        let children = fields.into_iter().map(|t| self.known(t)).collect();
        self.construct(head, children)
    }

    fn root(&self, mut v: Var) -> Var {
        while let Type::Link(parent) = self.0[v] {
            v = parent;
        }
        v
    }

    pub(super) fn get(&self, v: Var) -> ReturnType {
        match &self.0[self.root(v)] {
            Type::Free(_) => ReturnType::Unknown,
            Type::Known(t) => t.clone(),
            Type::Applied(c, fields) => c.build(fields.iter().map(|&v| self.get(v)).collect()),
            Type::Link(_) => unreachable!(),
        }
    }

    /// Preserve the variables in a collection's element or tuple's fields.
    pub(super) fn components(&self, v: Var) -> Option<(Constructor, &[Var])> {
        match &self.0[self.root(v)] {
            Type::Applied(head, fields) => Some((*head, fields)),
            _ => None,
        }
    }

    pub(super) fn expected(&self, v: Var) -> String {
        if let Type::Free(uses) = &self.0[self.root(v)]
            && let Some(first) = uses.first()
        {
            return first.description().to_owned();
        }
        self.get(v).to_string()
    }

    pub(super) fn require(&mut self, v: Var, constraint: Requirement) -> bool {
        use Constructor as C;
        use TypecheckingContext as T;
        let i = self.root(v);
        let allowed = constraint.alternatives();
        let context = match &mut self.0[i] {
            Type::Free(uses) => {
                // Reject incompatible uses such as x(1) and x[1] even when
                // no application has supplied a concrete type for x.
                if !allowed
                    .iter()
                    .any(|t| uses.iter().all(|r| r.alternatives().contains(t)))
                    || constraint.element().is_some_and(|element| {
                        uses.iter()
                            .filter_map(|u| u.element())
                            .any(|e| e != element)
                    })
                {
                    return false;
                }
                if !uses.contains(&constraint) {
                    uses.push(constraint);
                }
                return true;
            }
            Type::Known(ReturnType::Int) => T::Arithmetic,
            // Selection has the same syntax on records and variants.
            Type::Known(ReturnType::Record(_) | ReturnType::Variant(_)) => T::Record,
            Type::Applied(c, _) => match c {
                C::Tuple => T::Tuple,
                C::Matrix => T::Matrix,
                C::Sequence => T::Sequence,
                C::Set => T::Set,
                C::MSet => T::MSet,
                C::Function => T::Function,
                C::Relation => T::Relation,
                C::Partition => T::Partition,
                C::Permutation => T::Permutation,
            },
            _ => return false,
        };
        if !allowed.contains(&context) {
            return false;
        }
        if let Some(ty) = constraint.element()
            && let Some((_, &[element])) = self.components(i)
        {
            let expected = self.known(ty);
            return self.unify(expected, element);
        }
        true
    }

    fn occurs(&self, needle: Var, v: Var) -> bool {
        let v = self.root(v);
        needle == v
            || matches!(&self.0[v], Type::Applied(_, fields) if fields.iter().any(|&f| self.occurs(needle, f)))
    }

    /// Would making these types equal put one inside itself?
    pub(super) fn recursive(&self, a: Var, b: Var) -> bool {
        let (a, b) = (self.root(a), self.root(b));
        a != b && (self.occurs(a, b) || self.occurs(b, a))
    }

    pub(super) fn unify(&mut self, a: Var, b: Var) -> bool {
        let (a, b) = (self.root(a), self.root(b));
        if a == b {
            return true;
        }
        match (&self.0[a], &self.0[b]) {
            (Type::Free(uses), _) if !self.occurs(a, b) => {
                for constraint in uses.clone() {
                    if !self.require(b, constraint) {
                        return false;
                    }
                }
                self.0[a] = Type::Link(b);
            }
            (_, Type::Free(_)) => return self.unify(b, a),
            (Type::Known(x), Type::Known(y)) => {
                let Some(ty) = x.clone().merge_literal_type(y.clone()) else {
                    return false;
                };
                self.0[b] = Type::Known(ty);
                self.0[a] = Type::Link(b);
            }
            (Type::Applied(c, xs), Type::Applied(d, ys)) if c == d && xs.len() == ys.len() => {
                for (x, y) in xs.clone().into_iter().zip(ys.clone()) {
                    if !self.unify(x, y) {
                        return false;
                    }
                }
                self.0[a] = Type::Link(b);
            }
            _ => return false,
        }
        true
    }

    /// Copy just the types reachable from the parameters and result,
    /// sharing variables within this application only.
    pub(super) fn specialise(&mut self, scheme: &Self) -> impl FnMut(Var) -> Var {
        let mut copies = vec![None; scheme.0.len()];
        move |v| self.copy_type(scheme, v, &mut copies)
    }

    fn copy_type(&mut self, scheme: &Self, v: Var, copies: &mut [Option<Var>]) -> Var {
        let v = scheme.root(v);
        if let Some(copy) = copies[v] {
            return copy;
        }
        let copy = match &scheme.0[v] {
            Type::Applied(c, fields) => {
                let children = fields
                    .iter()
                    .map(|&v| self.copy_type(scheme, v, copies))
                    .collect();
                self.construct(*c, children)
            }
            ty => self.push(ty.clone()),
        };
        copies[v] = Some(copy);
        copy
    }
}
