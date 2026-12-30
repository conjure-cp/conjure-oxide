//! Functions for pretty printing Conjure models.
//!
//! Most things can be pretty printed using `Display`; however some, notably collections
//! can not, for example, Vec<Expression>

use std::fmt::{self, Display, Formatter};

use super::{Expression, Name, SatEncodingDecision, SymbolTable};
use crate::ast::domains::HasDomain;
use itertools::Itertools;

/// Pretty prints a `Vec<Expression>` as if it were a top level constraint list in a `such that`.
///
/// Each expression is printed on a new line, and expressions are delimited by commas.
///
/// For some input expressions A,B,C:
/// ```text
/// A,
/// B,
/// C
/// ```
///
/// Each `Expression` is printed using its underlying `Display` implementation.
pub fn pretty_expressions_as_top_level(expressions: &[Expression]) -> String {
    expressions.iter().map(|x| format!("{x}")).join(",\n")
}

/// Pretty-print semantic SAT encoding decisions.
pub fn pretty_sat_decisions(clauses: &[SatEncodingDecision]) -> String {
    clauses.iter().map(|clause| format!("{clause}")).join(",\n")
}

/// Pretty prints a `Vec<Expression>` as if it were a conjunction.
///
/// For some input expressions A,B,C:
///
/// ```text
/// (A /\ B /\ C)
/// ```
///
/// Each `Expression` is printed using its underlying `Display` implementation.
pub fn pretty_expressions_as_conjunction(expressions: &[Expression]) -> String {
    let mut str = expressions.iter().map(|x| format!("{x}")).join(" /\\ ");

    str.insert(0, '(');
    str.push(')');

    str
}

/// Pretty prints a `Vec<T>` in a vector like syntax.
///
/// For some input values A,B,C:
///
/// ```text
/// [A,B,C]
/// ````
///
/// Each element is printed using its underlying `Display` implementation.
pub fn pretty_vec<T: Display>(elems: &[T]) -> String {
    let mut str = elems.iter().map(|x| format!("{x}")).join(", ");
    str.insert(0, '[');
    str.push(']');

    str
}

/// Pretty prints an expression with an Essence-style type annotation.
///
/// `::` is treated as an expression operator for parenthesisation purposes.
pub fn pretty_expression_type_annotation(expr: &Expression, ty: impl Display) -> String {
    pretty_expression_annotation(expr, "::", ty)
}

/// Pretty prints an expression with an Essence-style domain annotation.
///
/// `:` is treated as an expression operator for parenthesisation purposes.
pub fn pretty_expression_domain_annotation(expr: &Expression, domain: impl Display) -> String {
    pretty_expression_annotation(expr, ":", domain)
}

fn pretty_expression_annotation(
    expr: &Expression,
    operator: &str,
    annotation: impl Display,
) -> String {
    // An annotation has a narrower grammar than an operand in an
    // arithmetic expression. Even a call such as product([2,i]) needs
    // parentheses here, despite binding more tightly than the colon.
    use Expression as E;
    let operand = match expr {
        E::Atomic(_, super::Atom::Literal(super::Literal::Int(n))) if *n < 0 => {
            Operand::Parenthesised
        }
        E::Atomic(..)
        | E::AbstractLiteral(..)
        | E::Comprehension(..)
        | E::Metavar(..)
        | E::RecordField(..)
        | E::UnsafeIndex(..)
        | E::UnsafeSlice(..)
        | E::Flatten(..)
        | E::ElementId(..) => Operand::Above(Precedence::Annotation),
        _ => Operand::Parenthesised,
    };
    let expr = operand.display(expr);
    format!("{expr} {operator} {annotation}")
}

/// Quantifiers are stored as operators on comprehensions. Use the shorter
/// syntax when the generator and guard can be written that way. In particular,
/// `forAll x in a.b . x.c` needs a gap at the separator, never at a selection.
pub(super) fn quantified(expr: &Expression) -> Option<String> {
    use super::{
        AbstractLiteral as A, Atom, Expression as E,
        ac_operators::ACOperatorKind as Op,
        comprehension::{ComprehensionKind, ComprehensionQualifier as Q},
    };
    let (word, op, source) = match expr {
        E::And(_, x) => ("forAll", Op::And, x),
        E::Or(_, x) => ("exists", Op::Or, x),
        E::Sum(_, x) => ("sum", Op::Sum, x),
        E::Min(_, x) => ("min", Op::Min, x),
        E::Max(_, x) => ("max", Op::Max, x),
        _ => return None,
    };
    let E::Comprehension(_, c) = source.as_ref() else {
        return None;
    };
    if c.kind != ComprehensionKind::Matrix || c.skip_operator != Some(op) {
        return None;
    }
    let (generator, guard) = match c.qualifiers.as_slice() {
        [g] => (g, String::new()),
        [g, Q::Condition(p)] if matches!(op, Op::And | Op::Or) => (g, format!(", {p}")),
        _ => return None,
    };
    let binding = match generator {
        Q::Generator { ptr } => format!("{} : {}", ptr.name(), ptr.domain()?),
        Q::ExpressionGenerator { ptr } => {
            let source = ptr.as_quantified_expr()?;
            // Keep the comprehension syntax for sources outside quantifierCollection.
            match &*source {
                E::Atomic(_, Atom::Reference(_))
                | E::RecordField(..)
                | E::UnsafeIndex(..)
                | E::UnsafeSlice(..)
                | E::Comprehension(..)
                | E::Flatten(..)
                | E::Parts(..)
                | E::Party(..)
                | E::Participants(..)
                | E::AbstractLiteral(
                    _,
                    A::Matrix(..) | A::Set(..) | A::Tuple(..) | A::Record(..),
                ) => {}
                _ => return None,
            }
            format!("{} in {source}", ptr.name())
        }
        _ => return None,
    };
    let body = &c.return_expression;
    Some(format!("{word} {binding}{guard} . {body}"))
}

/// Binding strength of the outermost operator in the printed Essence expression.
/// The order follows the native grammar. Calls and delimited expressions bind as atoms.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Precedence {
    Top,
    Implication,
    Comparison,
    Additive,
    Multiplicative,
    Annotation,
    Unary,
    Power,
    Postfix,
    Atom,
}

/// Which operators may appear without parentheses in an operand position.
#[derive(Clone, Copy)]
pub(super) enum Operand {
    AtLeast(Precedence),
    Above(Precedence),
    Parenthesised,
}

impl Operand {
    pub(super) fn display(self, expr: &Expression) -> impl Display + '_ {
        fmt::from_fn(move |f| match self {
            Self::Parenthesised => write!(f, "({expr})"),
            _ => expr.fmt_operand(f, self),
        })
    }

    pub(super) fn write(
        self,
        f: &mut Formatter<'_>,
        precedence: Precedence,
        text: impl Display,
    ) -> fmt::Result {
        let allows = match self {
            Self::AtLeast(min) => precedence >= min,
            Self::Above(min) => precedence > min,
            Self::Parenthesised => false,
        };
        if allows {
            write!(f, "{text}")
        } else {
            write!(f, "({text})")
        }
    }
}

/// An infix operator's binding strength and the grammar contexts for its operands.
pub(super) struct Fixity {
    precedence: Precedence,
    left: Operand,
    right: Operand,
}

impl Fixity {
    const fn left(p: Precedence) -> Self {
        Self {
            precedence: p,
            left: Operand::AtLeast(p),
            right: Operand::Above(p),
        }
    }

    // The model and rule-trace printers conventionally group both implication operands.
    pub(super) const IMPLICATION: Self = Self {
        precedence: Precedence::Implication,
        left: Operand::Parenthesised,
        right: Operand::Parenthesised,
    };
    pub(super) const ADDITIVE: Self = Self::left(Precedence::Additive);
    pub(super) const MULTIPLICATIVE: Self = Self::left(Precedence::Multiplicative);
    pub(super) const POWER: Self = Self {
        precedence: Precedence::Power,
        left: Operand::Above(Precedence::Power),
        right: Operand::AtLeast(Precedence::Power),
    };
    pub(super) const COMPARISON: Self = Self {
        precedence: Precedence::Comparison,
        left: Operand::Above(Precedence::Comparison),
        right: Operand::Above(Precedence::Comparison),
    };
    // Set and sequence comparisons take an atom or annotation on the right.
    pub(super) const COLLECTION_COMPARISON: Self = Self {
        right: Operand::AtLeast(Precedence::Annotation),
        ..Self::COMPARISON
    };
    pub(super) const LEX: Self = Self {
        precedence: Precedence::Comparison,
        left: Operand::AtLeast(Precedence::Atom),
        right: Operand::AtLeast(Precedence::Atom),
    };
    pub(super) const SET: Self = Self {
        precedence: Precedence::Top,
        ..Self::LEX
    };

    pub(super) fn write(
        &self,
        f: &mut Formatter<'_>,
        parent: Operand,
        left: &Expression,
        op: &str,
        right: &Expression,
    ) -> fmt::Result {
        let left = self.left.display(left);
        let right = self.right.display(right);
        parent.write(f, self.precedence, format_args!("{left} {op} {right}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::{Atom, DeclarationPtr, Domain, Metadata, Moo, Name, Range};

    fn atom(name: &str) -> Expression {
        Expression::Atomic(
            Metadata::new(),
            Atom::new_ref(DeclarationPtr::new_find(
                Name::user(name),
                Domain::int(vec![Range::Bounded(0, 10)]),
            )),
        )
    }

    #[test]
    fn domain_annotation_parenthesises_comparison_lhs() {
        let expr = Expression::Eq(
            Metadata::new(),
            Moo::new(atom("y")),
            Moo::new(Expression::Card(Metadata::new(), Moo::new(atom("x")))),
        );

        assert_eq!(
            pretty_expression_domain_annotation(&expr, "bool"),
            "(y = |x|) : bool"
        );
    }

    #[test]
    fn domain_annotation_parenthesises_cardinality_but_not_an_atom() {
        let x = atom("x");
        let card = Expression::Card(Metadata::new(), Moo::new(x.clone()));

        assert_eq!(pretty_expression_domain_annotation(&x, "int"), "x : int");
        assert_eq!(
            pretty_expression_domain_annotation(&card, "int"),
            "(|x|) : int"
        );
    }

    #[test]
    fn type_annotation_uses_same_expression_precedence_as_domain_annotation() {
        let expr = Expression::Eq(Metadata::new(), Moo::new(atom("x")), Moo::new(atom("y")));

        assert_eq!(
            pretty_expression_type_annotation(&expr, "bool"),
            "(x = y) :: bool"
        );
    }
}

/// Pretty prints, in essence syntax, the variable declaration for the given symbol.
///
/// E.g.
///
/// ```text
/// find a: int(1..5)
/// ```
///
/// When a representation has been selected for an abstract domain, the domain is printed with
/// that representation's short name, e.g.
/// `find x: set (representation occurrence, maxSize 3) of int(1..4)`.
///
/// Returns None if the symbol is not in the symbol table, or if it is not a variable.
pub fn pretty_variable_declaration(symbol_table: &SymbolTable, var_name: &Name) -> Option<String> {
    let decl = symbol_table.lookup(var_name)?;
    let var = decl.as_find()?;
    let domain = var.domain_of();
    let keyword = if decl.is_find_auxiliary() {
        "findAux"
    } else {
        "find"
    };
    if let Some(super::UnresolvedDomain::LettingApplication(call)) = domain.as_unresolved()
        && call
            .module
            .as_ref()
            .is_some_and(|op| op.kind == super::module::Kind::ChoiceDomain)
    {
        return Some(format!("{keyword} {var_name} be {call}"));
    }
    let domain_str = format_domain_with_selected_representation(&decl, &domain);
    Some(format!("{keyword} {var_name}: {domain_str}"))
}

/// Format a domain for display, overlaying a selected representation short name when present.
fn format_domain_with_selected_representation(
    decl: &crate::ast::DeclarationPtr,
    domain: &crate::ast::DomainPtr,
) -> String {
    let selected = decl
        .reprs()
        .iter()
        .map(|(_, state)| state.rule().short_name())
        .next();

    // Only sets and multisets show their selected representation in a declaration; rule traces
    // and snapshots have always printed every other domain as written.
    let shows_selection =
        selected.is_some() && (domain.as_set().is_some() || domain.as_mset().is_some());

    match selected {
        Some(short_name)
            if shows_selection && domain.representation_preference() != Some(short_name) =>
        {
            format_domain_with_representation(domain, short_name)
        }
        _ => domain.to_string(),
    }
}

/// Pretty-print a find/findAux declaration with `repr` annotated on its domain.
///
/// Example: `find x: set (representation packed, maxSize 3) of int(1..4)`.
pub fn pretty_find_with_representation(
    decl: &crate::ast::DeclarationPtr,
    repr: &str,
) -> Option<String> {
    let domain = decl.domain()?;
    let domain_str = format_domain_with_representation(&domain, repr);
    let keyword = if decl.is_find_auxiliary() {
        "findAux"
    } else {
        "find"
    };
    Some(format!("{keyword} {}: {domain_str}", decl.name()))
}

/// Print `domain` as usual, but with `repr` as its top-level representation preference.
pub fn format_domain_with_representation(domain: &crate::ast::DomainPtr, repr: &str) -> String {
    domain.with_representation_preference(repr).to_string()
}

/// Pretty prints, in essence syntax, the declaration for the given value letting.
///
/// E.g.
///
/// ```text
/// letting A be 1+2+3
/// ```
///
/// Returns None if the symbol is not in the symbol table, or if it is not a value letting.
pub fn pretty_value_letting_declaration(symbol_table: &SymbolTable, name: &Name) -> Option<String> {
    let decl = symbol_table.lookup(name)?;
    let letting = decl.as_value_letting()?;
    Some(format!("letting {name} be {letting}"))
}

/// Pretty prints, in essence syntax, the declaration for the given domain letting.
///
/// E.g.
///
/// ```text
/// letting A be domain bool
/// ```
///
/// Returns None if the symbol is not in the symbol table, or if it is not a domain letting.
pub fn pretty_domain_letting_declaration(
    symbol_table: &SymbolTable,
    name: &Name,
) -> Option<String> {
    let decl = symbol_table.lookup(name)?;
    let letting = decl.as_domain_letting()?;
    Some(format!("letting {name} be domain {letting}"))
}
