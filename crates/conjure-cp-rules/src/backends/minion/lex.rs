use crate::shared::utils::{as_resolved_atom, to_aux_var_in};
use crate::types::enumerated::nominal_rank;
use crate::types::matrix::MatrixComponents;
use crate::types::record::{RecordComponents, RecordPacked, record_expr_entries};
use crate::types::tuple::{TupleComponents, TuplePacked};
use conjure_cp::ast::{
    Atom, Expression as Expr, GroundDomain, Metadata, Moo, Name, ReprLookup, ReturnType,
    SymbolTable, matrix,
};
use conjure_cp::into_matrix_expr;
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

/// Entries still relevant to the comparison, in row-major order.
#[derive(Default)]
struct LexPrefix {
    left: Vec<Expr>,
    right: Vec<Expr>,
    expanded: bool,
}

impl LexPrefix {
    /// A shorter row settles a tie before any later row can be considered,
    /// even when the row is empty. Expand compound cells one layer at a time.
    fn collect(
        &mut self,
        lhs: Vec<Expr>,
        rhs: Vec<Expr>,
    ) -> Result<std::cmp::Ordering, ApplicationError> {
        let lengths = lhs.len().cmp(&rhs.len());
        for (a, b) in lhs.into_iter().zip(rhs) {
            if a.is_matrix_literal() || b.is_matrix_literal() {
                let (a, _) = a.unwrap_matrix_unchecked().ok_or(RuleNotApplicable)?;
                let (b, _) = b.unwrap_matrix_unchecked().ok_or(RuleNotApplicable)?;
                let order = self.collect(a, b)?;
                if !order.is_eq() {
                    return Ok(order);
                }
            } else if let Some((x, y)) = common_ranks(&a, &b) {
                self.expanded |= !matches!((&x, &y), (Expr::Atomic(..), Expr::Atomic(..)));
                self.left.push(x);
                self.right.push(y);
            } else {
                match (lex_fields(&a), lex_fields(&b)) {
                    (Some(xs), Some(ys)) if xs.len() == ys.len() => {
                        self.left.extend(xs);
                        self.right.extend(ys);
                        self.expanded = true;
                    }
                    (None, None) => {
                        self.left.push(a);
                        self.right.push(b);
                    }
                    _ => return Err(RuleNotApplicable),
                }
            }
        }
        Ok(lengths)
    }
}

/// Compare members of one nominal type by their declaration indices.
/// Packed ranks are comparable only within the same field domains.
fn common_ranks(a: &Expr, b: &Expr) -> Option<(Expr, Expr)> {
    if let Some(ty @ (ReturnType::EnumeratedType(_) | ReturnType::UnnamedType(_))) =
        a.try_return_type()
    {
        if b.try_return_type().as_ref() != Some(&ty) {
            return None;
        }
        let last = match ty {
            ReturnType::EnumeratedType(t) => Some(i32::try_from(t.len()).ok()? - 1),
            _ => None,
        };
        return Some((nominal_rank(a, last)?, nominal_rank(b, last)?));
    }
    let (Expr::Atomic(_, Atom::Reference(a)), Expr::Atomic(_, Atom::Reference(b))) = (a, b) else {
        return None;
    };
    let lookup = ReprLookup::SelectedOrStored;
    if let Some(pair) = a.with_repr::<TuplePacked, _>(lookup, |x| {
        b.with_repr::<TuplePacked, _>(lookup, |y| {
            (x.values == y.values).then(|| (x.packed_expr(), y.packed_expr()))
        })
        .flatten()
    }) {
        return pair;
    }
    a.with_repr::<RecordPacked, _>(lookup, |x| {
        b.with_repr::<RecordPacked, _>(lookup, |y| {
            (x.indices == y.indices && x.values == y.values)
                .then(|| (x.packed_expr(), y.packed_expr()))
        })
        .flatten()
    })
    .flatten()
}

/// Read tuple fields by position and record fields by name. Leave projections
/// of packed fields for their representation rules to decode.
fn lex_fields(cell: &Expr) -> Option<Vec<Expr>> {
    if let Some(fields) = cell.tuple_entries() {
        return Some(fields);
    }
    if let Some(mut fields) = record_expr_entries(cell) {
        fields.sort_by(|a, b| a.name.cmp(&b.name));
        return Some(fields.into_iter().map(|f| f.value).collect());
    }
    let Expr::Atomic(_, Atom::Reference(reference)) = cell else {
        return None;
    };
    let lookup = ReprLookup::SelectedOrStored;
    reference
        .with_repr::<TupleComponents, _>(lookup, |t| t.field_exprs())
        .or_else(|| reference.with_repr::<RecordComponents, _>(lookup, |r| r.field_exprs()))
        .or_else(|| {
            reference.with_repr::<TuplePacked, _>(lookup, |t| {
                let source = Moo::new(cell.clone());
                (1..=t.values.len())
                    .map(|i| {
                        Expr::SafeIndex(Metadata::new(), source.clone(), vec![Expr::from(i as i32)])
                    })
                    .collect()
            })
        })
        .or_else(|| {
            reference.with_repr::<RecordPacked, _>(lookup, |r| {
                let source = Moo::new(cell.clone());
                r.indices
                    .left_values()
                    .sorted()
                    .map(|name| Expr::RecordField(Metadata::new(), source.clone(), name.clone()))
                    .collect()
            })
        })
}

/// Preserve Minion's left-to-right auxiliary declaration and search order.
fn lex_atoms(
    entries: &[Expr],
    symbols: &mut SymbolTable,
    tops: &mut Vec<Expr>,
) -> Result<Vec<Atom>, ApplicationError> {
    entries
        .iter()
        .map(|element| {
            if let Some(atom) = as_resolved_atom(element) {
                return Ok(atom);
            }
            let (reference, top) = to_aux_var_in(element, symbols).ok_or(RuleNotApplicable)?;
            tops.push(top);
            Ok(Atom::Reference(reference))
        })
        .collect()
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

/// `[x] < [Blue] ~~> FlatLexLt([rank(x)], [rank(Blue)])` for an enum x.
/// `[(a,b)] < [(c,d)] ~~> [a,b] < [c,d]`.
/// `[[a],[b]] < [[c,d],[e,f]] ~~> FlatLexLeq([a], [c])` since the first left row is shorter.
#[register_rule("Minion", 2000, [LexLt, LexLeq])]
fn flatten_lex_lt_leq(expr: &Expr, symbols: &SymbolTable) -> ApplicationResult {
    let (lhs, rhs) = match expr {
        Expr::LexLt(_, lhs, rhs) | Expr::LexLeq(_, lhs, rhs) => (lhs, rhs),
        _ => return Err(RuleNotApplicable),
    };

    let mut prefix = LexPrefix::default();
    let lengths = prefix.collect(
        lex_operand_elements(lhs, symbols)?,
        lex_operand_elements(rhs, symbols)?,
    )?;
    let allow_tie = lengths.is_lt() || (lengths.is_eq() && matches!(expr, Expr::LexLeq(..)));
    let LexPrefix {
        left,
        right,
        expanded,
    } = prefix;
    // Scalar components can go straight to Minion. Projections and nested fields
    // still need their representation rules.
    if expanded
        && !left.iter().chain(&right).all(|field| {
            matches!(field, Expr::Atomic(..))
                && matches!(
                    field.try_return_type(),
                    Some(ReturnType::Int | ReturnType::Bool)
                )
        })
    {
        let op = if allow_tie { Expr::LexLeq } else { Expr::LexLt };
        return Ok(RuleEffect::pure(op(
            Metadata::new(),
            Moo::new(into_matrix_expr![left]),
            Moo::new(into_matrix_expr![right]),
        )));
    }
    let mut symbols = symbols.clone();
    let mut tops = vec![];
    let left = lex_atoms(&left, &mut symbols, &mut tops)?;
    let right = lex_atoms(&right, &mut symbols, &mut tops)?;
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
