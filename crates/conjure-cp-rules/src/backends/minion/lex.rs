use crate::shared::utils::{as_resolved_atom, to_aux_var_in};
use crate::types::matrix::MatrixComponents;
use crate::types::record::RecordComponents;
use crate::types::tuple::{TupleComponents, TuplePacked};
use conjure_cp::ast::{
    Atom, Expression as Expr, GroundDomain, Metadata, Name, SymbolTable, matrix,
};
use conjure_cp::representation::ReprRule;
use conjure_cp::rule_engine::{
    ApplicationError, ApplicationError::RuleNotApplicable, ApplicationResult, RuleEffect,
    register_rule,
};
use itertools::Itertools as _;

/// Read entries in index order, preserving row boundaries unless explicitly flattened.
fn lex_operand_elements(
    operand: &Expr,
    symbols: &SymbolTable,
) -> Result<Vec<Expr>, ApplicationError> {
    if let Some(entries) = represented_matrix_entries(operand, symbols)? {
        return Ok(entries);
    }
    crate::backends::counting::matrix_entries(operand).ok_or(RuleNotApplicable)
}

/// Collect the common prefix for Minion. An unequal row length breaks a tie
/// before any later row can be considered, even when a row is empty.
fn lex_prefix(
    lhs: Vec<Expr>,
    rhs: Vec<Expr>,
    left: &mut Vec<Atom>,
    right: &mut Vec<Atom>,
    symbols: &mut SymbolTable,
    tops: &mut Vec<Expr>,
) -> Result<std::cmp::Ordering, ApplicationError> {
    let lengths = lhs.len().cmp(&rhs.len());
    if lhs.iter().chain(&rhs).any(Expr::is_matrix_literal) {
        for (a, b) in lhs.into_iter().zip(rhs) {
            let (a, _) = a.unwrap_matrix_unchecked().ok_or(RuleNotApplicable)?;
            let (b, _) = b.unwrap_matrix_unchecked().ok_or(RuleNotApplicable)?;
            let order = lex_prefix(a, b, left, right, symbols, tops)?;
            if !order.is_eq() {
                return Ok(order);
            }
        }
    } else {
        // Preserve Minion's left-to-right auxiliary declaration and search order.
        let limit = lhs.len().min(rhs.len());
        for (entries, atoms) in [(lhs, left), (rhs, right)] {
            for element in entries.iter().take(limit) {
                atoms.extend(flatten_lex_element(element, symbols, tops)?);
            }
        }
    }
    Ok(lengths)
}

/// Expand one lex-operand element into the flat scalar atoms Minion's `FlatLexLt`/`FlatLexLeq`
/// need. A list element is not always already scalar -- e.g. a matrix-of-tuples operand (produced
/// by a set's own "compare through representation" ordering rule when its elements are tuples)
/// has tuple-typed elements, and treating one of those as a ready atom would leak its still-
/// abstract declaration name straight into the backend. Splicing a compound element's own fields
/// into the flat list in its place instead preserves lex semantics exactly: comparing
/// `[t1, t2]` against `[u1, u2]` lexicographically is equivalent to comparing
/// `[t1.f1, t1.f2, t2.f1, t2.f2]` against `[u1.f1, u1.f2, u2.f1, u2.f2]`, since a tuple's own
/// ordering is itself lexicographic over its fields. Recurses so a field that is itself a
/// tuple/record keeps unwinding.
fn flatten_lex_element(
    element: &Expr,
    symbols: &mut SymbolTable,
    tops: &mut Vec<Expr>,
) -> Result<Vec<Atom>, ApplicationError> {
    if let Some(atom) = as_resolved_atom(element) {
        return Ok(vec![atom]);
    }

    if let Expr::Atomic(_, Atom::Reference(reference)) = element {
        // Tuple/record fields decompose into several sub-elements; a packed tuple is already a
        // single scalar integer that preserves lex order by construction (see
        // `types::tuple::packed::vertical::packed_cmp`), so it decomposes into just itself.
        let sub_elements = if let Some(repr) = reference.ptr().get_repr::<TupleComponents>() {
            Some(repr.field_exprs())
        } else if let Some(repr) = reference.ptr().get_repr::<RecordComponents>() {
            Some(repr.field_exprs())
        } else {
            reference
                .ptr()
                .get_repr::<TuplePacked>()
                .map(|repr| vec![repr.packed_expr()])
        };
        if let Some(sub_elements) = sub_elements {
            let mut flattened = Vec::with_capacity(sub_elements.len());
            for sub_element in &sub_elements {
                flattened.extend(flatten_lex_element(sub_element, symbols, tops)?);
            }
            return Ok(flattened);
        }
    }

    if let Some((reference, top)) = to_aux_var_in(element, symbols) {
        tops.push(top);
        return Ok(vec![Atom::Reference(reference)]);
    }

    Err(RuleNotApplicable)
}

/// Read a represented vector before its reference has been expanded.
fn represented_matrix_entries(
    operand: &Expr,
    symbols: &SymbolTable,
) -> Result<Option<Vec<Expr>>, ApplicationError> {
    let Expr::Atomic(_, Atom::Reference(declaration)) = operand else {
        return Ok(None);
    };
    let Name::WithRepresentation(name, representations) = &declaration.name() as &Name else {
        return Ok(None);
    };
    if representations
        .first()
        .is_none_or(|id| *id != MatrixComponents::id())
    {
        return Ok(None);
    }

    let declaration = symbols.lookup(name.as_ref()).ok_or(RuleNotApplicable)?;
    let representation = symbols
        .get_representation(name.as_ref(), &[MatrixComponents::id()])
        .ok_or(RuleNotApplicable)?[0]
        .clone();
    let domain = declaration.resolved_domain().ok_or(RuleNotApplicable)?;
    let GroundDomain::Matrix(_, index_domains, _) = domain.as_ref() else {
        return Ok(None);
    };
    if index_domains.len() != 1 {
        return Ok(None);
    }

    let matrix_values = representation.expression_down(symbols)?;
    matrix::enumerate_indices(index_domains.clone())
        .map(|index| {
            matrix_values
                .get(&Name::Represented(Box::new((
                    name.as_ref().clone(),
                    MatrixComponents::id(),
                    index.iter().join("_").into(),
                ))))
                .cloned()
                .ok_or(RuleNotApplicable)
        })
        .collect::<Result<Vec<_>, _>>()
        .map(Some)
}

/// `[[a],[b]] < [[c,d],[e,f]] ~~> FlatLexLeq([a], [c])` since the first left row is shorter.
#[register_rule("Minion", 2000, [LexLt, LexLeq])]
fn flatten_lex_lt_leq(expr: &Expr, symbols: &SymbolTable) -> ApplicationResult {
    let (lhs, rhs) = match expr {
        Expr::LexLt(_, lhs, rhs) | Expr::LexLeq(_, lhs, rhs) => (lhs, rhs),
        _ => return Err(RuleNotApplicable),
    };

    let mut symbols = symbols.clone();
    let mut tops = vec![];
    let (mut left, mut right) = (Vec::new(), Vec::new());
    let lengths = lex_prefix(
        lex_operand_elements(lhs, &symbols)?,
        lex_operand_elements(rhs, &symbols)?,
        &mut left,
        &mut right,
        &mut symbols,
        &mut tops,
    )?;
    if left.len() != right.len() {
        return Err(RuleNotApplicable);
    }
    let allow_tie = lengths.is_lt() || (lengths.is_eq() && matches!(expr, Expr::LexLeq(..)));
    let new_expression = if allow_tie {
        Expr::FlatLexLeq(Metadata::new(), left, right)
    } else {
        Expr::FlatLexLt(Metadata::new(), left, right)
    };

    if tops.is_empty() {
        Ok(RuleEffect::pure(new_expression))
    } else {
        Ok(RuleEffect::new(new_expression, tops, symbols))
    }
}
