//! Unification for a letting signature. An unknown in an Essence type
//! (e.g. the element of an empty set) is a fresh type variable. Reusing
//! a variable records an equality such as the one in `same(x,y) be x=y`.

use crate::ast::{Field, Name, ReturnType};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Shape {
    Arithmetic,
    Enum,
    Function,
    MSet,
    Matrix,
    Partition,
    Permutation,
    Record,
    Relation,
    Sequence,
    Set,
    Tuple,
    Variant,
}

/// A type variable in a single inference context.
pub type Var = usize;

/// An overloaded operation can constrain a type without fixing it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Requirement {
    EnumMember,
    Callable,
    Image,
    FunctionOrSequence,
    ToSet,
    ToMSet,
    Invertible,
    Indexable,
    NamedFields,
    Record,
    Variant,
    Relation,
    Difference,
    SetOperation,
    IntegerSource,
    IntegerAggregate,
    BooleanAggregate,
    Cardinality,
    Collection,
}

impl Requirement {
    fn alternatives(self) -> &'static [Shape] {
        use Shape::{
            Arithmetic, Function, MSet, Matrix, Partition, Permutation, Record, Relation, Sequence,
            Set, Tuple,
        };
        match self {
            Self::EnumMember => &[Shape::Enum],
            Self::Callable => &[Function, Sequence, Relation, Permutation],
            Self::Image => &[Function, Sequence, Permutation],
            Self::FunctionOrSequence => &[Function, Sequence],
            Self::ToSet => &[Function, Matrix, MSet, Relation],
            Self::ToMSet => &[Function, Set, Relation],
            Self::Invertible => &[Function, Permutation],
            Self::Indexable => &[Tuple, Record, Matrix, Shape::Variant],
            Self::NamedFields => &[Record, Shape::Variant],
            Self::Record => &[Record],
            Self::Variant => &[Shape::Variant],
            Self::Relation => &[Relation],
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

    /// Describe the alternatives in a diagnostic.
    pub fn description(self) -> &'static str {
        match self {
            Self::EnumMember => "an enum member",
            Self::Callable => "a function, sequence, permutation or relation",
            Self::Image => "a function, sequence or permutation",
            Self::FunctionOrSequence => "a function or sequence",
            Self::ToSet => "a function, matrix, multiset or relation",
            Self::ToMSet => "a function, set or relation",
            Self::Invertible => "a function or permutation",
            Self::Indexable => "a matrix, tuple, record or variant",
            Self::NamedFields => "a record or variant",
            Self::Record => "a record",
            Self::Variant => "a variant",
            Self::Relation => "a relation",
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
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Constructor {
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

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
enum Type {
    Free(Vec<Requirement>),
    Link(Var),
    Known(ReturnType),
    Applied(Constructor, Vec<Var>),
    Fields {
        variant: bool,
        fields: Vec<Field<Var>>,
        // Keep the direction of a parameter constraint when forwarding
        // an unknown argument through another definition.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        parameter: bool,
    },
}

/// Type variables for one definition or specialisation, with links added by unification.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Types(Vec<Type>);

impl Types {
    fn push(&mut self, t: Type) -> Var {
        self.0.push(t);
        self.0.len() - 1
    }

    /// Allocate an unconstrained variable.
    pub fn fresh(&mut self) -> Var {
        self.push(Type::Free(Vec::new()))
    }

    /// Form a structural type with the supplied component types.
    pub fn construct(&mut self, head: Constructor, mut fields: Vec<Var>) -> Var {
        // ReturnType only records the rank of a matrix. Keep an extra
        // variable per axis for checking e.g. xs[true] at an application.
        if head == Constructor::Matrix && fields.len() == 1 {
            fields.push(self.fresh());
        }
        self.push(Type::Applied(head, fields))
    }

    /// A record or variant can contain formal types in its fields.
    pub fn named_fields(&mut self, fields: Vec<Field<Var>>, variant: bool) -> Var {
        self.push(Type::Fields {
            variant,
            fields,
            parameter: false,
        })
    }

    /// Import an Essence type, giving each unknown its own variable.
    pub fn known(&mut self, ty: ReturnType) -> Var {
        use Constructor as C;
        use ReturnType as R;
        let variant = matches!(ty, R::Variant(_));
        let (head, fields) = match ty {
            R::Record(fields) | R::Variant(fields) => {
                let fields = fields
                    .into_iter()
                    .map(|f| Field {
                        name: f.name,
                        value: self.known(f.value),
                    })
                    .collect();
                return self.named_fields(fields, variant);
            }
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

    /// Read the type known so far, preserving holes.
    pub fn get(&self, v: Var) -> ReturnType {
        match &self.0[self.root(v)] {
            Type::Free(_) => ReturnType::Unknown,
            Type::Known(t) => t.clone(),
            Type::Fields {
                variant, fields, ..
            } => {
                let fields = fields
                    .iter()
                    .map(|f| Field {
                        name: f.name.clone(),
                        value: self.get(f.value),
                    })
                    .collect();
                if *variant {
                    ReturnType::Variant(fields)
                } else {
                    ReturnType::Record(fields)
                }
            }
            Type::Applied(c, fields) => c.build(fields.iter().map(|&v| self.get(v)).collect()),
            Type::Link(_) => crate::bug!("type variable root is still a link"),
        }
    }

    /// A matrix type in Essence records its rank and element type. Track
    /// the axis types as well, for checking indices before domain inference.
    pub fn axes(&self, mut ty: Var) -> Vec<ReturnType> {
        let mut axes = Vec::new();
        while let Some((Constructor::Matrix, &[element, axis])) = self.components(ty) {
            axes.push(self.get(axis));
            ty = element;
        }
        axes
    }

    /// Preserve the variables in a collection's element or tuple's fields.
    pub fn components(&self, v: Var) -> Option<(Constructor, &[Var])> {
        match &self.0[self.root(v)] {
            Type::Applied(head, fields) => Some((*head, fields)),
            _ => None,
        }
    }

    /// The type variable of a declared record field or variant payload.
    pub fn field(&self, owner: Var, name: &Name) -> Option<Var> {
        let Type::Fields { fields, .. } = &self.0[self.root(owner)] else {
            return None;
        };
        fields.iter().find(|f| &f.name == name).map(|f| f.value)
    }

    /// Describe the strongest known requirement on a variable.
    pub fn expected(&self, v: Var) -> String {
        if let Type::Free(uses) = &self.0[self.root(v)]
            && let Some(first) = uses.first()
        {
            return first.description().to_owned();
        }
        self.get(v).to_string()
    }

    /// Constrain an overloaded operand.
    pub fn require(&mut self, v: Var, constraint: Requirement) -> bool {
        use Constructor as C;
        use Shape as T;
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
            Type::Known(ReturnType::EnumeratedType(_)) => T::Enum,
            Type::Fields { variant: true, .. } => T::Variant,
            Type::Fields { variant: false, .. } => T::Record,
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
            && let Some((_, &[element, ..])) = self.components(i)
        {
            let expected = self.known(ty);
            return self.unify(expected, element);
        }
        true
    }

    fn occurs(&self, needle: Var, v: Var) -> bool {
        let v = self.root(v);
        needle == v
            || match &self.0[v] {
                Type::Applied(_, fields) => fields.iter().any(|&f| self.occurs(needle, f)),
                Type::Fields { fields, .. } => fields.iter().any(|f| self.occurs(needle, f.value)),
                _ => false,
            }
    }

    /// Would making these types equal put one inside itself?
    pub fn recursive(&self, a: Var, b: Var) -> bool {
        let (a, b) = (self.root(a), self.root(b));
        a != b && (self.occurs(a, b) || self.occurs(b, a))
    }

    /// Record annotations state a minimum set of fields, variant
    /// annotations a maximum set of alternatives. Ordinary unification
    /// (e.g. comparing two records) still requires matching record shapes.
    pub fn mark_parameter(&mut self, ty: Var) {
        let root = self.root(ty);
        match &mut self.0[root] {
            Type::Fields {
                parameter, fields, ..
            } => {
                *parameter = true;
                for f in fields.clone() {
                    self.mark_parameter(f.value);
                }
            }
            Type::Applied(_, children) => {
                for child in children.clone() {
                    self.mark_parameter(child);
                }
            }
            _ => {}
        }
    }

    /// A variant parameter may be used in a branch whose other arm
    /// contributes more alternatives. Share the payload variables with
    /// the body, but keep the declared input tags separate from the join.
    pub fn variant_input(&mut self, ty: Var) -> Option<Var> {
        let root = self.root(ty);
        matches!(self.0[root], Type::Fields { variant: true, .. })
            .then(|| self.push(self.0[root].clone()))
    }

    /// Forwarding an unknown record to two lettings may require a
    /// different set of fields at each call. Keep both sets of checks
    /// pending and share the whole record with any result that returns it.
    pub fn forward_argument(
        &mut self,
        expected: Var,
        actual: Var,
        pending: &mut Vec<Operation>,
    ) -> bool {
        let (a, b) = (self.root(expected), self.root(actual));
        if let Type::Fields {
            variant: false,
            parameter: true,
            fields,
        } = &self.0[a]
            && matches!(self.0[b], Type::Free(_))
        {
            let fields = fields.clone();
            if self.recursive(a, b) || !self.require(b, Requirement::Record) {
                return false;
            }
            pending.extend(fields.into_iter().map(|field| Operation::Field {
                record: b,
                name: field.name,
                result: field.value,
            }));
            self.0[a] = Type::Link(b);
            return true;
        }
        self.argument(a, b)
    }

    /// Match a value against a parameter. The caller retains
    /// the entire record, including fields the function does not inspect.
    /// A variant argument can supply fewer alternatives, never more.
    pub fn argument(&mut self, expected: Var, actual: Var) -> bool {
        let (a, b) = (self.root(expected), self.root(actual));
        if a == b {
            return true;
        }
        match (&self.0[a], &self.0[b]) {
            (
                Type::Fields {
                    variant,
                    fields: left,
                    parameter,
                },
                Type::Fields {
                    variant: other,
                    fields: right,
                    ..
                },
            ) if variant == other => {
                if !parameter {
                    return self.unify(a, b);
                }
                if self.recursive(a, b) {
                    return false;
                }
                let variant = *variant;
                let required = if variant { right } else { left };
                for field in required.clone() {
                    let Some(expected) = self.field(a, &field.name) else {
                        return false;
                    };
                    let Some(actual) = self.field(b, &field.name) else {
                        return false;
                    };
                    if !self.argument(expected, actual) {
                        return false;
                    }
                }
                if !variant {
                    self.0[a] = Type::Link(b);
                }
                true
            }
            (Type::Applied(c, xs), Type::Applied(d, ys)) if c == d && xs.len() == ys.len() => xs
                .clone()
                .into_iter()
                .zip(ys.clone())
                .all(|(x, y)| self.argument(x, y)),
            _ => self.unify(a, b),
        }
    }

    /// Unify the common fields. A variant can acquire new alternatives
    /// when inferring the common type of several values.
    pub fn unify(&mut self, a: Var, b: Var) -> bool {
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
            (
                Type::Fields {
                    variant,
                    fields: left,
                    ..
                },
                Type::Fields {
                    variant: other,
                    fields: right,
                    ..
                },
            ) if variant == other => {
                if (!variant && left.len() != right.len()) || self.recursive(a, b) {
                    return false;
                }
                let variant = *variant;
                let mut fields = left.clone();
                for field in right.clone() {
                    if let Some(value) = self.field(a, &field.name) {
                        if !self.unify(value, field.value) {
                            return false;
                        }
                    } else if variant {
                        fields.push(field);
                    } else {
                        return false;
                    }
                }
                self.0[b] = Type::Fields {
                    variant,
                    fields,
                    parameter: false,
                };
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
    fn specialise(&mut self, scheme: &Self) -> impl FnMut(Var) -> Var {
        let mut copies = vec![None; scheme.0.len()];
        move |v| self.copy_type(scheme, v, &mut copies)
    }

    fn copy_type(&mut self, scheme: &Self, v: Var, copies: &mut [Option<Var>]) -> Var {
        let v = scheme.root(v);
        if let Some(copy) = copies[v] {
            return copy;
        }
        let copy = match &scheme.0[v] {
            Type::Fields {
                variant,
                fields,
                parameter,
            } => {
                let fields = fields
                    .iter()
                    .map(|f| Field {
                        name: f.name.clone(),
                        value: self.copy_type(scheme, f.value, copies),
                    })
                    .collect();
                self.push(Type::Fields {
                    variant: *variant,
                    fields,
                    parameter: *parameter,
                })
            }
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

/// Values and domains occupy different argument positions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Kind {
    Value,
    Domain,
}

impl Kind {
    /// Name the required kind in a diagnostic.
    pub fn description(self) -> &'static str {
        match self {
            Self::Value => "a value",
            Self::Domain => "a domain",
        }
    }
}

/// Requirements imposed by all occurrences of one formal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Parameter {
    /// Unconstrained for unused formals and sources of overloaded membership tests.
    pub kind: Option<Kind>,
    pub ty: Var,
    /// In `x in ys`, the type of x may constrain ys itself or its element type.
    pub member: Option<Var>,
}

/// A tuple field number may only be known at the application site.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Position {
    Literal(i32),
    /// Index in the formal parameter list.
    Parameter(usize),
    Dynamic,
}

/// A relation between types that cannot be settled until a call supplies its operands.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Operation {
    /// Inversion interchanges the key and value types of a function.
    Inverse { left: Var, right: Var },
    /// Flattening to a fixed depth can retain some of the inner axes.
    Flatten {
        matrix: Var,
        depth: Option<usize>,
        element: Var,
    },
    /// The type of x in x <- xs or x in xs, once the collection type is known.
    Element {
        source: Var,
        element: Var,
        generator: bool,
    },
    /// A function, sequence, permutation or relation application.
    Lookup {
        function: Var,
        arguments: Vec<Var>,
        result: Var,
    },
    /// Selecting a record field or variant alternative.
    Field {
        record: Var,
        name: Name,
        result: Var,
    },
    /// One axis of a matrix, or a tuple field.
    Index {
        collection: Var,
        index: Var,
        position: Position,
        result: Var,
    },
}

/// Shared type variables for one parameterised letting.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Signature {
    pub types: Types,
    pub parameters: Vec<Parameter>,
    pub result: Var,
    pub operations: Vec<Operation>,
}

impl Signature {
    /// Keep only the variables reachable from the signature. Sharing the
    /// two scalar types also gives repeated requirements the same identity.
    /// Otherwise, if f(x) uses x[1], g(x) = f(x) + f(x) carries two checks
    /// for the same index, and each successive definition doubles that list.
    pub fn new(
        mut types: Types,
        parameters: Vec<Parameter>,
        result: Var,
        operations: Vec<Operation>,
    ) -> Self {
        let (mut int, mut boolean) = (None, None);
        for (i, ty) in types.0.iter_mut().enumerate() {
            let slot = match ty {
                Type::Known(ReturnType::Int) => &mut int,
                Type::Known(ReturnType::Bool) => &mut boolean,
                _ => continue,
            };
            if let Some(previous) = *slot {
                *ty = Type::Link(previous);
            } else {
                *slot = Some(i);
            }
        }
        let scheme = Self {
            types,
            parameters,
            result,
            operations,
        };
        let mut types = Types::default();
        let (parameters, result, mut operations) =
            scheme.specialise(&mut types, Position::Parameter);
        let mut seen = crate::collections::HashSet::default();
        operations.retain(|op| seen.insert(op.clone()));
        Self {
            types,
            parameters,
            result,
            operations,
        }
    }

    /// Copy the reachable variables once for each application.
    pub fn specialise(
        &self,
        types: &mut Types,
        position_of: impl Fn(usize) -> Position,
    ) -> (Vec<Parameter>, Var, Vec<Operation>) {
        let mut fresh = types.specialise(&self.types);
        let parameters = self
            .parameters
            .iter()
            .map(|p| Parameter {
                kind: p.kind,
                ty: fresh(p.ty),
                member: p.member.map(&mut fresh),
            })
            .collect();
        let operations = self
            .operations
            .iter()
            .map(|operation| match operation {
                Operation::Inverse { left, right } => Operation::Inverse {
                    left: fresh(*left),
                    right: fresh(*right),
                },
                Operation::Flatten {
                    matrix,
                    depth,
                    element,
                } => Operation::Flatten {
                    matrix: fresh(*matrix),
                    depth: *depth,
                    element: fresh(*element),
                },
                Operation::Element {
                    source,
                    element,
                    generator,
                } => Operation::Element {
                    source: fresh(*source),
                    element: fresh(*element),
                    generator: *generator,
                },
                Operation::Lookup {
                    function,
                    arguments,
                    result,
                } => Operation::Lookup {
                    function: fresh(*function),
                    arguments: arguments.iter().copied().map(&mut fresh).collect(),
                    result: fresh(*result),
                },
                Operation::Field {
                    record,
                    name,
                    result,
                } => Operation::Field {
                    record: fresh(*record),
                    name: name.clone(),
                    result: fresh(*result),
                },
                Operation::Index {
                    collection,
                    index,
                    position,
                    result,
                } => Operation::Index {
                    collection: fresh(*collection),
                    index: fresh(*index),
                    position: match *position {
                        Position::Parameter(i) => position_of(i),
                        other => other,
                    },
                    result: fresh(*result),
                },
            })
            .collect();
        (parameters, fresh(self.result), operations)
    }
}

impl Types {
    fn same(&mut self, expected: Var, actual: Var) -> Result<(), String> {
        if self.unify(expected, actual) {
            Ok(())
        } else {
            Err(format!(
                "expected {}, got {}",
                self.expected(expected),
                self.get(actual)
            ))
        }
    }

    // Two projections of the same type have the same component types,
    // even if the components are still unknown. Share those variables
    // before copying a signature into its caller. Otherwise duplicating
    // e.g. |defined(f)| at each level doubles the number of lookups.
    fn share_projections(&mut self, pending: &mut Vec<Operation>) -> Result<(), String> {
        #[derive(PartialEq, Eq, Hash)]
        enum Projection {
            Lookup(usize),
            Field(Name),
            Element(bool),
            Index(Position),
            Flatten(Option<usize>),
            Inverse,
        }
        use crate::collections::HashMap;
        use std::collections::hash_map::Entry;

        let mut projections = HashMap::default();
        for op in std::mem::take(pending) {
            let (subject, projection, components) = match &op {
                Operation::Lookup {
                    function,
                    arguments,
                    result,
                } => {
                    let mut fields = arguments.clone();
                    fields.push(*result);
                    (*function, Projection::Lookup(arguments.len()), fields)
                }
                Operation::Field {
                    record,
                    name,
                    result,
                } => (*record, Projection::Field(name.clone()), vec![*result]),
                Operation::Element {
                    source,
                    generator,
                    element,
                } => (*source, Projection::Element(*generator), vec![*element]),
                Operation::Index {
                    collection,
                    index,
                    position,
                    result,
                } => {
                    // Two different tuple fields need not have the same type.
                    if *position == Position::Dynamic {
                        pending.push(op);
                        continue;
                    }
                    (
                        *collection,
                        Projection::Index(*position),
                        vec![*index, *result],
                    )
                }
                Operation::Flatten {
                    matrix,
                    depth,
                    element,
                } => (*matrix, Projection::Flatten(*depth), vec![*element]),
                Operation::Inverse { left, right } => (*left, Projection::Inverse, vec![*right]),
            };
            match projections.entry((self.root(subject), projection)) {
                Entry::Vacant(slot) => {
                    slot.insert(components);
                    pending.push(op);
                }
                Entry::Occupied(slot) => {
                    for (&old, new) in slot.get().iter().zip(components) {
                        self.same(old, new)?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Resolve overloads as the types of their operands become available.
    pub fn resolve_operations(&mut self, pending: &mut Vec<Operation>) -> Result<(), String> {
        use Constructor as C;
        loop {
            let old = std::mem::take(pending);
            let count = old.len();
            for op in old {
                match op {
                    Operation::Inverse { left, right } => {
                        let (known, other) = if self.components(left).is_some() {
                            (left, right)
                        } else {
                            (right, left)
                        };
                        let inverse = match self.components(known) {
                            Some((C::Function, &[key, value])) => {
                                self.construct(C::Function, vec![value, key])
                            }
                            Some((C::Permutation, _)) => known,
                            _ => {
                                pending.push(op);
                                continue;
                            }
                        };
                        self.same(inverse, other)?;
                    }
                    Operation::Flatten {
                        matrix,
                        depth,
                        element,
                    } => {
                        // flatten(n,m) replaces the first n+1 axes by one.
                        // With no n we need the leaf type, which might be
                        // determined only when m is supplied at a call.
                        let mut inner = matrix;
                        let mut rank = 0;
                        while let Some((C::Matrix, &[row, _])) = self.components(inner) {
                            rank += 1;
                            inner = row;
                            if depth.is_some_and(|n| rank > n) {
                                break;
                            }
                        }
                        if depth.is_none_or(|n| rank <= n) {
                            if matches!(self.0[self.root(inner)], Type::Free(_)) {
                                pending.push(op);
                                continue;
                            }
                            if let Some(n) = depth {
                                return Err(format!(
                                    "flatten depth {n} requires at least {} axes, got {rank}",
                                    n + 1
                                ));
                            }
                        }
                        self.same(element, inner)?;
                    }
                    Operation::Element {
                        source,
                        element,
                        generator,
                    } => {
                        let Some((head, fields)) = self.components(source) else {
                            pending.push(op);
                            continue;
                        };
                        let item = match (head, fields) {
                            (C::Set | C::MSet, &[t]) => t,
                            (C::Matrix, &[t, ..]) if generator => t,
                            (C::Relation | C::Function, fields) => {
                                self.construct(C::Tuple, fields.to_vec())
                            }
                            (C::Partition, &[t]) => self.construct(C::Set, vec![t]),
                            (C::Sequence, &[t]) if generator => {
                                let index = self.known(ReturnType::Int);
                                self.construct(C::Tuple, vec![index, t])
                            }
                            _ => continue,
                        };
                        self.same(item, element)?;
                    }
                    Operation::Lookup {
                        function,
                        ref arguments,
                        result,
                    } => {
                        let Some((head, fields)) = self.components(function) else {
                            pending.push(op);
                            continue;
                        };
                        let (key, value) = match (head, fields) {
                            (C::Function, &[key, value]) => (key, value),
                            (C::Permutation, &[t]) => (t, t),
                            (C::Sequence, &[value]) => (self.known(ReturnType::Int), value),
                            (C::Relation, fields) => {
                                let key = self.construct(C::Tuple, fields.to_vec());
                                (key, self.known(ReturnType::Bool))
                            }
                            _ => {
                                return Err(
                                    "Expected a function, sequence, permutation or relation"
                                        .to_owned(),
                                );
                            }
                        };
                        let actual = match arguments.as_slice() {
                            [arg] if head != C::Relation => *arg,
                            _ => self.construct(C::Tuple, arguments.clone()),
                        };
                        self.same(key, actual)?;
                        self.same(value, result)?;
                    }
                    Operation::Field {
                        record,
                        ref name,
                        result,
                    } => {
                        let Some(value) = self.field(record, name) else {
                            if matches!(self.0[self.root(record)], Type::Free(_)) {
                                pending.push(op);
                                continue;
                            }
                            return Err(format!("Unknown field '{name}'"));
                        };
                        self.same(value, result)?;
                    }
                    Operation::Index {
                        collection,
                        index,
                        position,
                        result,
                    } => {
                        let Some((head, fields)) = self.components(collection) else {
                            if self.get(collection) != ReturnType::Unknown {
                                return Err("Expected a matrix or tuple".into());
                            }
                            pending.push(op);
                            continue;
                        };
                        match (head, fields) {
                            (C::Tuple, fields) => {
                                let selected = match position {
                                    Position::Literal(i) => {
                                        let field = i.checked_sub(1)
                                            .and_then(|n| usize::try_from(n).ok())
                                            .and_then(|n| fields.get(n))
                                            .ok_or_else(|| format!(
                                                "Tuple index {i} is out of bounds; valid indices are 1..{}",
                                                fields.len()
                                            ))?;
                                        Some(*field)
                                    }
                                    Position::Dynamic | Position::Parameter(_) => None,
                                };
                                let key = self.known(ReturnType::Int);
                                self.same(key, index)?;
                                if let Some(field) = selected {
                                    self.same(field, result)?;
                                } else if matches!(position, Position::Parameter(_)) {
                                    pending.push(op);
                                }
                            }
                            (C::Matrix, &[element, axis]) => {
                                self.same(axis, index)?;
                                self.same(element, result)?;
                            }
                            _ => return Err("Expected a matrix or tuple".into()),
                        }
                    }
                }
            }
            if pending.len() == count && count > 1 {
                self.share_projections(pending)?;
            }
            if pending.is_empty() || pending.len() == count {
                return Ok(());
            }
        }
    }
}
