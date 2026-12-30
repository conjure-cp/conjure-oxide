#![allow(clippy::arc_with_non_send_sync)]

mod collection;
pub mod scope;
pub use collection::ComprehensionKind;

use std::{collections::BTreeSet, fmt::Display};

use crate::bug_assert;
use conjure_cp_core::ast::ReturnType;
use itertools::Itertools as _;
use parking_lot::RwLockReadGuard;
use serde::{Deserialize, Serialize};
use serde_with::serde_as;
use uniplate::{Biplate, Uniplate};

use super::{
    DeclarationPtr, DomainPtr, Expression, Model, Name, SymbolTable, SymbolTablePtr, Typeable,
    ac_operators::ACOperatorKind,
    categories::{Category, CategoryOf},
    serde::{AsId, PtrAsInner},
};

#[serde_as]
#[derive(Clone, PartialEq, Eq, Hash, Serialize, Deserialize, Debug, Uniplate)]
#[biplate(to=Expression)]
#[biplate(to=DomainPtr)]
#[biplate(to=Name)]
#[biplate(to=DeclarationPtr)]
#[biplate(to=SymbolTablePtr)]
pub enum ComprehensionQualifier {
    ExpressionGenerator {
        #[serde_as(as = "AsId")]
        ptr: DeclarationPtr,
    },
    Generator {
        #[serde_as(as = "AsId")]
        ptr: DeclarationPtr,
    },
    /// A value in scope for subsequent qualifiers and the result, never a search variable.
    Letting {
        #[serde_as(as = "AsId")]
        ptr: DeclarationPtr,
    },
    Condition(Expression),
}

/// A comprehension.
#[serde_as]
#[derive(Clone, PartialEq, Eq, Hash, Uniplate, Serialize, Deserialize, Debug)]
#[biplate(to=Expression)]
#[biplate(to=DomainPtr)]
#[biplate(to=SymbolTable)]
#[biplate(to=SymbolTablePtr)]
#[non_exhaustive]
pub struct Comprehension {
    pub return_expression: Expression,
    /// The type of collection to construct after applying the qualifiers.
    #[serde(default, skip_serializing_if = "ComprehensionKind::is_matrix")]
    pub kind: ComprehensionKind,
    pub qualifiers: Vec<ComprehensionQualifier>,
    /// When this comprehension appears inside an AC operator, records which operator so
    /// expansion can apply the correct skip semantics for symbolic guards.
    #[serde(default)]
    pub skip_operator: Option<ACOperatorKind>,
    /// Part of a module query or its instantiation checks. A solution set
    /// includes definedness guards for its fields. Queries cannot exclude
    /// their own instantiation checks.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub module_query: bool,
    #[doc(hidden)]
    #[serde_as(as = "PtrAsInner")]
    pub symbols: SymbolTablePtr,
}

impl Comprehension {
    /// An explicit set per row lets expansion check that the parts are disjoint.
    pub fn builds_partition_literal(&self) -> bool {
        self.kind == ComprehensionKind::Partition
            && matches!(
                self.return_expression,
                Expression::AbstractLiteral(_, super::AbstractLiteral::Set(_))
            )
    }

    /// Match generator sources in qualifier order, following aliases in declarations.
    /// Only the matched result escapes the read guard. Matrix substitution can
    /// search backwards with `next_back()` when later sources depend on earlier ones.
    pub fn matching_generators<T>(
        &self,
        inspect: impl Fn(&Expression) -> Option<T>,
    ) -> impl DoubleEndedIterator<Item = (usize, DeclarationPtr, T)> {
        self.qualifiers
            .iter()
            .enumerate()
            .filter_map(move |(index, q)| {
                let ComprehensionQualifier::ExpressionGenerator { ptr } = q else {
                    return None;
                };
                let source = ptr.as_quantified_expr()?;
                let result = source.with_resolved(&inspect)??;
                Some((index, ptr.clone(), result))
            })
    }

    /// Find the first reference generator using R. Inspect the representation
    /// on the terminal declaration, including represented value lettings.
    pub fn represented_generator<R: crate::representation::ReprRule, T>(
        &self,
        lookup: super::ReprLookup,
        inspect: impl Fn(&R::DeclLevel) -> T,
    ) -> Option<(usize, DeclarationPtr, T)> {
        self.qualifiers.iter().enumerate().find_map(|(index, q)| {
            let ComprehensionQualifier::ExpressionGenerator { ptr } = q else {
                return None;
            };
            let Expression::Atomic(_, super::Atom::Reference(reference)) =
                &*ptr.as_quantified_expr()?
            else {
                return None;
            };
            let result = reference.with_repr::<R, _>(lookup, &inspect)?;
            Some((index, ptr.clone(), result))
        })
    }

    /// Estimate the maximum number of generator assignments before guards are applied.
    ///
    /// Return `None` for collection generators or unresolved domains. Saturate
    /// on overflow so large products never give a spuriously small upper bound.
    pub fn candidate_count(&self) -> Option<u64> {
        let mut assignments = 1u64;

        for qualifier in &self.qualifiers {
            match qualifier {
                ComprehensionQualifier::Generator { ptr } => {
                    let domain = ptr.domain()?;
                    let length = domain.resolve().ok()?.length().ok()?;
                    assignments = assignments.saturating_mul(length);
                }
                ComprehensionQualifier::ExpressionGenerator { .. } => return None,
                ComprehensionQualifier::Condition(_) | ComprehensionQualifier::Letting { .. } => {}
            }
        }

        Some(assignments)
    }

    /// Infer the domain of the collection built by the comprehension.
    pub fn domain_of(&self) -> Option<DomainPtr> {
        self.kind.domain(self.return_expression.domain_of()?, self)
    }

    pub fn return_expression(self) -> Expression {
        self.return_expression
    }

    pub fn replace_return_expression(&mut self, new_expr: Expression) {
        self.return_expression = new_expr;
    }

    pub fn symbols(&self) -> RwLockReadGuard<'_, SymbolTable> {
        self.symbols.read()
    }

    /// Names to enumerate, excluding local value bindings.
    pub fn quantified_vars(&self) -> Vec<Name> {
        self.qualifiers
            .iter()
            .filter_map(|q| match q {
                ComprehensionQualifier::ExpressionGenerator { ptr } => Some(ptr.name().clone()),
                ComprehensionQualifier::Generator { ptr } => Some(ptr.name().clone()),
                ComprehensionQualifier::Condition(_) | ComprehensionQualifier::Letting { .. } => {
                    None
                }
            })
            .collect()
    }

    /// Guards in source order.
    pub fn generator_conditions(&self) -> Vec<Expression> {
        self.qualifiers
            .iter()
            .filter_map(|q| match q {
                ComprehensionQualifier::Condition(c) => Some(c.clone()),
                _ => None,
            })
            .collect()
    }

    /// Whether this scope binds any named intermediate values.
    pub fn has_local_lettings(&self) -> bool {
        self.qualifiers
            .iter()
            .any(|q| matches!(q, ComprehensionQualifier::Letting { .. }))
    }

    /// Builds a temporary model containing generator qualifiers and guards.
    pub fn to_generator_model(&self) -> Model {
        let mut model = self.empty_model_with_symbols();
        model.add_constraints(self.generator_conditions());
        model
    }

    /// Builds a temporary model containing the return expression only.
    pub fn to_return_expression_model(&self) -> Model {
        let mut model = self.empty_model_with_symbols();
        model.add_constraint(self.return_expression.clone());
        model
    }

    /// Share the bindings while instantiating the result.
    fn empty_model_with_symbols(&self) -> Model {
        let mut model = self
            .symbols
            .read()
            .parent()
            .clone()
            .map(Model::new_in_parent_scope)
            .unwrap_or_default();
        *model.symbols_ptr_unchecked_mut() = self.symbols.clone();
        model
    }

    /// Adds a guard to the comprehension.
    ///
    /// Returns false if the guard references non-quantified decision variables.
    pub fn add_quantified_guard(&mut self, guard: Expression) -> bool {
        if self.is_quantified_guard(&guard) {
            self.qualifiers
                .push(ComprehensionQualifier::Condition(guard));
            true
        } else {
            false
        }
    }

    /// True iff expr does not reference non-quantified decision variables.
    pub fn is_quantified_guard(&self, expr: &Expression) -> bool {
        let quantified: BTreeSet<Name> = self.quantified_vars().into_iter().collect();
        is_quantified_guard(&self.symbols.read(), &quantified, expr)
    }
}

impl Typeable for Comprehension {
    fn return_type(&self) -> ReturnType {
        self.kind
            .result_type(self.return_expression.return_type())
            .unwrap_or(ReturnType::Unknown)
    }
}

/// A local letting filters the current binding. Use the same definedness
/// test as a model-level declaration, here as a comprehension condition.
fn local_guard(value: &Expression) -> Option<Expression> {
    use super::{Literal, Metadata, Moo, eval_constant};
    // Do not instantiate a call just to construct or display a qualifier.
    // The equality asks whether this value is defined for the current row.
    if value.depends_on_application() {
        if value.try_return_type() == Some(ReturnType::Bool) {
            return None;
        }
        let e = Moo::new(value.clone());
        return Some(Expression::Eq(Metadata::new(), e.clone(), e));
    }
    let mut conditions = Vec::new();
    value.require_value(&mut conditions);
    conditions.retain(|e| !matches!(eval_constant(e), Some(Literal::Bool(true))));
    match conditions.len() {
        0 => None,
        1 => conditions.pop(),
        _ => Some(Expression::And(
            Metadata::new(),
            Moo::new(crate::into_matrix_expr![conditions]),
        )),
    }
}

impl Display for Comprehension {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The parser will add this condition again when reading the letting.
        let mut implicit = None;
        let generators_and_guards = self
            .qualifiers
            .iter()
            .filter(|q| {
                let guard = implicit.take();
                match q {
                    ComprehensionQualifier::Letting { ptr } => {
                        implicit = ptr.as_value_letting().and_then(|v| local_guard(&v));
                        true
                    }
                    ComprehensionQualifier::Condition(e) => guard.as_ref() != Some(e),
                    _ => true,
                }
            })
            .map(|qualifier| match qualifier {
                ComprehensionQualifier::Generator { ptr } => {
                    let domain = ptr.domain().expect("generator declaration has domain");
                    format!("{} : {domain}", ptr.name())
                }
                ComprehensionQualifier::ExpressionGenerator { ptr } => {
                    let name = ptr.name();
                    if let Some(expr) = ptr.as_quantified_expr() {
                        format!("{name} <- {expr}")
                    } else {
                        crate::bug!("expected a quantified expression for {name}")
                    }
                }
                ComprehensionQualifier::Letting { ptr } => {
                    let value = ptr.as_value_letting().expect("local letting has a value");
                    format!("letting {} be {value}", ptr.name())
                }
                // A guard such as `i : D > 1` starts like a generator after
                // expanding a letting. Keep it a guard when read back.
                ComprehensionQualifier::Condition(expr)
                    if expr.any_expression(|e| matches!(e, Expression::DomainAnnotation(..))) =>
                {
                    format!("({expr})")
                }
                ComprehensionQualifier::Condition(expr) => format!("{expr}"),
            })
            .join(", ");

        if self.kind == ComprehensionKind::Function
            && let Some(pair) = self.return_expression.tuple_entries()
            && let [key, image] = pair.as_slice()
        {
            return write!(f, "function({key} --> {image} | {generators_and_guards})");
        }

        use ComprehensionKind as K;
        let (open, close) = match self.kind {
            K::Matrix => ("[ ", " ]"),
            K::Sequence => ("sequence(", ")"),
            K::Set => ("{", "}"),
            K::MSet => ("mset(", ")"),
            K::Function => ("function(", ")"),
            K::Relation => ("relation(", ")"),
            K::Partition => ("partition(", ")"),
            K::Permutation => ("permutation(", ")"),
        };
        write!(
            f,
            "{open}{} | {generators_and_guards}{close}",
            self.return_expression
        )
    }
}

/// A builder for a comprehension.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComprehensionBuilder {
    qualifiers: Vec<ComprehensionQualifier>,
    // A single scope for generators and return expression.
    symbols: SymbolTablePtr,
    quantified_variables: BTreeSet<Name>,
}

impl ComprehensionBuilder {
    pub fn new(symbol_table_ptr: SymbolTablePtr) -> Self {
        ComprehensionBuilder {
            qualifiers: vec![],
            symbols: SymbolTablePtr::with_parent(symbol_table_ptr),
            quantified_variables: BTreeSet::new(),
        }
    }

    /// Backwards-compatible parser API: same table for generators and return expression.
    pub fn generator_symboltable(&mut self) -> SymbolTablePtr {
        self.symbols.clone()
    }

    /// Backwards-compatible parser API: same table for generators and return expression.
    pub fn return_expr_symboltable(&mut self) -> SymbolTablePtr {
        self.symbols.clone()
    }

    /// Bind a name in qualifier order without introducing another generator.
    pub fn letting(mut self, name: Name, value: Expression) -> Self {
        let guard = local_guard(&value);
        self = self.bind_letting(name, value);
        if let Some(guard) = guard {
            self = self.guard(guard);
        }
        self
    }

    /// Copy a qualifier whose definedness condition is already in the body.
    pub(crate) fn bind_letting(mut self, name: Name, value: Expression) -> Self {
        let ptr = DeclarationPtr::new_value_letting(name, value);
        self.symbols.write().insert(ptr.clone());
        self.qualifiers
            .push(ComprehensionQualifier::Letting { ptr });
        self
    }

    /// Restrict the assignments that reach later qualifiers.
    pub fn guard(mut self, guard: Expression) -> Self {
        self.qualifiers
            .push(ComprehensionQualifier::Condition(guard));
        self
    }

    pub fn generator(mut self, declaration: DeclarationPtr) -> Self {
        let name = declaration.name().clone();
        bug_assert!(!self.quantified_variables.contains(&name));

        self.quantified_variables.insert(name.clone());

        // insert into comprehension scope as a local quantified variable
        let quantified_decl = DeclarationPtr::new_quantified(name, declaration.domain().unwrap());
        self.symbols.write().insert(quantified_decl.clone());

        self.qualifiers.push(ComprehensionQualifier::Generator {
            ptr: quantified_decl,
        });

        self
    }

    pub fn expression_generator(mut self, name: Name, expr: Expression) -> Self {
        bug_assert!(!self.quantified_variables.contains(&name));

        self.quantified_variables.insert(name.clone());

        // insert into comprehension scope as a local quantified variable
        let quantified_decl = DeclarationPtr::new_quantified_expr(name, expr);
        self.symbols.write().insert(quantified_decl.clone());

        self.qualifiers
            .push(ComprehensionQualifier::ExpressionGenerator {
                ptr: quantified_decl,
            });

        self
    }

    /// Creates a comprehension with the given return expression.
    ///
    /// Guards are always stored as [`ComprehensionQualifier::Condition`] entries. When a guard
    /// references non-quantified decision variables, the enclosing AC operator applies the
    /// appropriate skip semantics during comprehension expansion.
    pub fn with_return_value(self, expression: Expression) -> Comprehension {
        Comprehension {
            return_expression: expression,
            qualifiers: self.qualifiers,
            skip_operator: None,
            module_query: false,
            kind: ComprehensionKind::Matrix,
            symbols: self.symbols,
        }
    }
}

/// True iff the guard does not reference non-quantified decision variables.
fn is_quantified_guard(
    symbols: &SymbolTable,
    quantified_variables: &BTreeSet<Name>,
    guard: &Expression,
) -> bool {
    // The name traversal skips domain bounds and nested comprehensions.
    // In particular an existential witness inside a module solution filter
    // may still depend on decisions in the calling model.
    if guard.any_expression(|expr| match expr {
        Expression::InDomain(_, _, domain) | Expression::DomainAnnotation(_, _, domain) => {
            domain.decision_dependency().is_some()
        }
        Expression::Comprehension(..) => expr.decision_dependency().is_some(),
        _ => false,
    }) {
        return false;
    }
    guard.universe_bi().iter().all(|name| {
        quantified_variables.contains(name)
            || symbols.lookup(name).is_some_and(|decl| {
                // A nested generator may be expanded before this
                // outer binding has a value. Keep its test as a guard.
                !matches!(
                    &*decl.kind(),
                    super::DeclarationKind::Quantified(_)
                        | super::DeclarationKind::QuantifiedExpr(_)
                ) && decl.category_of() != Category::Decision
            })
    })
}
