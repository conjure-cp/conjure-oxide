//! Ordered cases and conditionals. A condition controls both the value
//! of its result and which branch needs to be defined.

use conjure_cp::{
    ast::{
        DeclarationKind, Definedness, Domain, Expression as E, Literal, Metadata as M, Moo, Range,
        ReturnType, SymbolTable,
        comprehension::{ComprehensionQualifier, scope::detach_comprehension_scopes},
        eval_constant, matching, matrix, undefined_value,
    },
    into_matrix_expr, matrix_expr,
    rule_engine::{
        ApplicationError::RuleNotApplicable, ApplicationResult, RuleEffect, register_rule,
    },
};
use uniplate::Uniplate;

/// `match t { Some(x) --> x, None --> 0 } ~~> if active(t,Some) then t.Some else 0`.
/// Each arm gets its own substitutions, also in its guard.
#[register_rule("Base", 21200, [Match])]
fn lower_match(expr: &E, _: &SymbolTable) -> ApplicationResult {
    let E::Match(md, subject, arms) = expr else {
        return Err(RuleNotApplicable);
    };
    // Expose an aliased lookup before projecting the value. Otherwise
    // the bounds guard can be lost inside e.g. min(m[j]).
    if matches!(subject.as_ref(), E::Atomic(..) | E::LettingApplication(..))
        && let Some(Some(index)) = subject.with_resolved(|s| {
            matches!(s, E::UnsafeIndex(..) | E::SafeIndex(..)).then(|| s.clone())
        })
    {
        return Ok(RuleEffect::pure(E::Match(
            md.clone(),
            Moo::new(index),
            arms.clone(),
        )));
    }
    if let Some(selected) = indexed_match(subject, |cell| {
        E::Match(md.clone(), Moo::new(cell), arms.clone())
    }) {
        return Ok(RuleEffect::pure(selected));
    }
    // Let a partial lookup expose its guard first. In particular,
    // comparing an undefined set to itself can otherwise become two
    // vacuous subset tests. A bubble lifts through the match as usual.
    if !matches!(subject.try_return_type(), Some(ReturnType::Bool))
        && subject.is_partial_operation()
        // Literals and filtered comprehensions lower at the point
        // of use. The match checks their definedness.
        && !matches!(subject.as_ref(), E::AbstractLiteral(..) | E::Comprehension(..))
        && eval_constant(subject).is_none()
    {
        return Err(RuleNotApplicable);
    }
    matching::lower(subject, arms)
        .map(RuleEffect::pure)
        .ok_or(RuleNotApplicable)
}

/// `[None,Some(x)][i].Some ~~> if i = 1 then {0 @ false} else x`.
/// For a literal matrix of variants, project the selected cell before
/// its representation loses the types of inactive alternatives.
#[register_rule("Base", 8750, [RecordField / SafeIndex, Active / SafeIndex])]
fn indexed_variant_projection(expr: &E, _: &SymbolTable) -> ApplicationResult {
    let (E::RecordField(_, subject, _) | E::Active(_, subject, _)) = expr else {
        return Err(RuleNotApplicable);
    };
    let E::SafeIndex(_, matrix, _) = subject.as_ref() else {
        return Err(RuleNotApplicable);
    };
    if !matches!(subject.try_return_type(), Some(ReturnType::Variant(_)))
        || !matrix
            .with_value_lettings(E::is_matrix_literal)
            .unwrap_or(false)
        || !matrix.is_safe_resolving_lettings()
    {
        return Err(RuleNotApplicable);
    }
    indexed_match(subject, |cell| expr.with_children([cell].into()))
        .map(RuleEffect::pure)
        .ok_or(RuleNotApplicable)
}

/// `match m[j] { ... } ~~> if j=1 then match m[1] { ... } else match m[2] { ... }`
/// for a safe index into two compound values. The cells can have different
/// representations. Project each cell separately and keep its definedness
/// local to the selected branch.
fn indexed_match(subject: &E, apply: impl Fn(E) -> E) -> Option<E> {
    let E::SafeIndex(md, matrix, indices) = subject else {
        return None;
    };
    if matches!(
        subject.try_return_type(),
        Some(ReturnType::Bool | ReturnType::Int)
    ) {
        return None;
    }
    let slot = indices.iter().position(|i| eval_constant(i).is_none())?;
    let index = &indices[slot];
    if !index.is_safe_resolving_lettings() {
        return None;
    }
    let axes = matrix::bound_index_domains_of_expr(matrix)?;
    let labels: Vec<_> = axes.get(slot)?.values().ok()?.collect();
    if labels.is_empty() {
        return None;
    }
    let cell = |label: &Literal| {
        let mut coords = indices.clone();
        coords[slot] = label.clone().into();
        apply(E::SafeIndex(md.clone(), matrix.clone(), coords))
    };
    // Bound the depth of the tree even for a long, sparse axis.
    fn select(labels: &[Literal], index: &Moo<E>, cell: &impl Fn(&Literal) -> E) -> E {
        if let [label] = labels {
            return cell(label);
        }
        let (left, right) = labels.split_at(labels.len() / 2);
        let equal =
            |label: &Literal| E::Eq(M::new(), index.clone(), Moo::new(label.clone().into()));
        let test = match left {
            [label] => equal(label),
            // Integer labels are enumerated in order, including on sparse axes.
            [.., label @ Literal::Int(_)] => {
                E::Leq(M::new(), index.clone(), Moo::new(label.clone().into()))
            }
            _ => E::Or(
                M::new(),
                Moo::new(into_matrix_expr!(
                    left.iter().map(equal).collect::<Vec<_>>()
                )),
            ),
        };
        E::IfThenElse(
            M::new(),
            Moo::new(test),
            Moo::new(select(left, index, cell)),
            Moo::new(select(right, index, cell)),
        )
    }
    Some(select(&labels, &Moo::new(index.clone()), &cell))
}

/// `if true then a else b ~~> a`. Leave an unselected branch alone,
/// even if it contains a partial operation or another application.
#[register_rule("Base", 21300, [IfThenElse])]
fn select_branch(expr: &E, _: &SymbolTable) -> ApplicationResult {
    let E::IfThenElse(_, condition, yes, no) = expr else {
        return Err(RuleNotApplicable);
    };
    match eval_constant(condition) {
        Some(Literal::Bool(b)) => Ok(RuleEffect::pure(if b { yes } else { no }.as_ref().clone())),
        _ => Err(RuleNotApplicable),
    }
}

/// `[f(x) | x <- if c then xs else ys] ~~> if c then [f(x) | x <- xs] else [f(x) | x <- ys]`.
/// The source lives inside its declaration. Choose it before finding its
/// shape, since the two branches can have different lengths or axes.
/// For the first qualifier this is always independent of earlier bindings.
/// Later choices stay inside their generator and use per-entry guards.
#[register_rule("Base", 21250, [Comprehension])]
fn conditional_generator(expr: &E, _: &SymbolTable) -> ApplicationResult {
    let E::Comprehension(_, c) = expr else {
        return Err(RuleNotApplicable);
    };
    let Some(ComprehensionQualifier::ExpressionGenerator { ptr }) = c.qualifiers.first() else {
        return Err(RuleNotApplicable);
    };
    let body = |source: &E| -> Option<E> {
        // Each branch needs a private copy of the binder and all its uses.
        let selected = detach_comprehension_scopes(expr.clone());
        let E::Comprehension(_, comp) = &selected else {
            return None;
        };
        let ComprehensionQualifier::ExpressionGenerator { ptr } = comp.qualifiers.first()? else {
            return None;
        };
        ptr.clone()
            .replace_kind(DeclarationKind::QuantifiedExpr(source.clone()));
        Some(selected)
    };
    ptr.as_quantified_expr()
        .and_then(|source| {
            source.with_resolved(|s| match s {
                E::IfThenElse(md, cond, yes, no) => Some(E::IfThenElse(
                    md.clone(),
                    cond.clone(),
                    Moo::new(body(yes)?),
                    Moo::new(body(no)?),
                )),
                E::Match(md, subject, arms) => {
                    let mut arms = arms.clone();
                    for arm in &mut arms {
                        arm.body = body(&arm.body)?;
                    }
                    Some(E::Match(md.clone(), subject.clone(), arms))
                }
                _ => None,
            })
        })
        .flatten()
        .map(RuleEffect::pure)
        .ok_or(RuleNotApplicable)
}

/// `(if c then r else s).x ~~> if c then r.x else s.x`.
/// Use the corresponding projection in each branch. The two records,
/// collections or variants need not have the same representation.
#[register_rule("Base", 21250, [* / IfThenElse])]
fn consume_conditional(expr: &E, _: &SymbolTable) -> ApplicationResult {
    // Keep the branch in its own scope. In particular, a condition
    // in a comprehension may mention a generator. Splitting an entire
    // literal for each conditional entry could also duplicate the rest
    // of the entries exponentially.
    if matches!(
        expr,
        E::Root(..)
            | E::Comprehension(..)
            | E::Match(..)
            | E::LettingApplication(..)
            | E::AbstractLiteral(..)
            | E::IfThenElse(..)
    ) {
        return Err(RuleNotApplicable);
    }
    let children = expr.children();
    for (i, child) in children.iter().enumerate() {
        if let E::IfThenElse(_, c, yes, no) = child
            && !matches!(
                child.try_return_type(),
                Some(ReturnType::Int | ReturnType::Bool)
            )
        {
            let project = |replacement: &E| {
                // The selected alternative need only exist on one side.
                // Preserve its type when projecting from the other side.
                if let E::RecordField(_, _, name) = expr
                    && let Some(ReturnType::Variant(fields)) = replacement.try_return_type()
                    && !fields.iter().any(|f| f.name == *name)
                    && let Some(failed) = expr.try_return_type().as_ref().and_then(undefined_value)
                {
                    return Moo::new(failed);
                }
                let mut args = children.clone();
                args[i] = replacement.clone();
                Moo::new(expr.with_children(args))
            };
            return Ok(RuleEffect::pure(E::IfThenElse(
                M::new(),
                c.clone(),
                project(yes),
                project(no),
            )));
        }
    }
    Err(RuleNotApplicable)
}

/// `if c then p else q ~~> (c /\ p) \/ (!c /\ q)` for Booleans.
/// `if c then {x @ p} else y ~~> { [y,x; int(0..1)][toInt(c)] @ (c -> p) }`.
/// When one branch is always undefined, the other only needs a guard.
#[register_rule("Base", 8850, [IfThenElse])]
fn lower_conditional(expr: &E, _: &SymbolTable) -> ApplicationResult {
    let E::IfThenElse(_, c, yes, no) = expr else {
        return Err(RuleNotApplicable);
    };
    let negated = || E::Not(M::new(), c.clone());
    let ty = expr.try_return_type();
    if ty == Some(ReturnType::Bool) {
        let selected =
            |test: E, branch: &E| E::And(M::new(), Moo::new(matrix_expr![test, branch.clone()]));
        return Ok(RuleEffect::pure(E::Or(
            M::new(),
            Moo::new(matrix_expr![
                selected(c.as_ref().clone(), yes),
                selected(negated(), no)
            ]),
        )));
    }
    // A surrounding operation chooses how to project a structured
    // value. Do not build an array of, for example, variant records.
    if ty != Some(ReturnType::Int) {
        return Err(RuleNotApplicable);
    }
    select_integer(c, yes, no)
}

/// Keep both conditional syntax and integer `catchUndefined` on the
/// same path, including when a comprehension introduces a default
/// during the rewrite of a scalar letting.
pub(super) fn select_integer(c: &Moo<E>, yes: &Moo<E>, no: &Moo<E>) -> ApplicationResult {
    let negated = || E::Not(M::new(), c.clone());
    // An impossible branch may have no representable value (e.g. 1/0).
    // Drop it before building the matrix of selectable values.
    let branch = |e: &E| match e.definedness() {
        Definedness::Guarded { guard, .. } if eval_constant(&guard) == Some(false.into()) => {
            Definedness::Undefined
        }
        other => other,
    };
    let mut guards = Vec::new();
    let left = match branch(yes) {
        Definedness::Total => yes.as_ref().clone(),
        Definedness::Undefined => {
            return Ok(RuleEffect::pure(E::Bubble(
                M::new(),
                no.clone(),
                Moo::new(negated()),
            )));
        }
        Definedness::Guarded { value, guard } => {
            guards.push(E::Imply(M::new(), c.clone(), guard));
            Moo::unwrap_or_clone(value)
        }
        Definedness::Unknown => return Err(RuleNotApplicable),
    };
    let right = match branch(no) {
        Definedness::Total => no.as_ref().clone(),
        Definedness::Undefined => {
            return Ok(RuleEffect::pure(E::Bubble(
                M::new(),
                yes.clone(),
                c.clone(),
            )));
        }
        Definedness::Guarded { value, guard } => {
            guards.push(E::Imply(M::new(), Moo::new(negated()), guard));
            Moo::unwrap_or_clone(value)
        }
        Definedness::Unknown => return Err(RuleNotApplicable),
    };
    let index = E::ToInt(M::new(), c.clone());
    let selected = E::SafeIndex(
        M::new(),
        Moo::new(matrix_expr![right,left; Domain::int(vec![Range::Bounded(0,1)])]),
        vec![index],
    );
    Ok(RuleEffect::pure(if guards.is_empty() {
        selected
    } else {
        E::Bubble(
            M::new(),
            Moo::new(selected),
            Moo::new(E::And(
                M::new(),
                Moo::new(conjure_cp::into_matrix_expr![guards]),
            )),
        )
    }))
}
