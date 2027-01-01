//! Membership and counting on the graph of a finite function.
use crate::shared::utils::as_eq_or_neq;
use conjure_cp::ast::{
    AbstractLiteral, Atom, Expression as Expr, Literal, Metadata, Moo, ReturnType, SymbolTable,
    eval_constant,
};
use conjure_cp::rule_engine::{
    ApplicationError, ApplicationError::RuleNotApplicable, ApplicationResult, RuleEffect,
    register_rule,
};
use conjure_cp::{essence_expr, into_matrix_expr, matrix_expr};

/// Test for a mapping before using its image, which can be undefined.
pub(super) fn defined(f: &Expr, k: &Moo<Expr>) -> Expr {
    Expr::In(
        Metadata::new(),
        k.clone(),
        Moo::new(Expr::Defined(Metadata::new(), Moo::new(f.clone()))),
    )
}

/// Enumerate the possible keys, including absent ones in a partial function.
fn keys(f: &Expr) -> Result<Vec<Literal>, ApplicationError> {
    let (_, domain, _) = f
        .domain_of()
        .and_then(|d| d.as_mapping())
        .ok_or(RuleNotApplicable)?;
    Ok(domain.values().map_err(|_| RuleNotApplicable)?.collect())
}

/// A mapping exists precisely when its key is defined and has the requested image.
fn maps(f: &Moo<Expr>, key: &Moo<Expr>, value: &Moo<Expr>) -> Expr {
    if let Expr::Atomic(_, Atom::Reference(reference)) = f.as_ref()
        && let Some(graph) = reference.get_repr_as::<super::FunctionAsRelation>()
    {
        let pair: Expr =
            AbstractLiteral::Tuple(vec![key.as_ref().clone(), value.as_ref().clone()]).into();
        return Expr::In(
            Metadata::new(),
            Moo::new(pair),
            Moo::new(graph.relation_expr()),
        );
    }
    let image = Expr::Image(Metadata::new(), f.clone(), key.clone());
    let equal = Expr::Eq(Metadata::new(), Moo::new(image), value.clone());
    Expr::And(
        Metadata::new(),
        Moo::new(matrix_expr![defined(f, key), equal]),
    )
}

/// Iterate over the graph of a function through the same membership test as a set.
/// `[e | p <- f] ~~> [e | p : (K,V), p in f]`.
/// For a partial expression `f(i)`, require a valid graph at every reachable `i`.
/// `[e | i : D, g, p <- f(i)] ~~> {[e | i : D, g, p : (K,V), p in f(i)] @ and([valid(f(i)) | i : D, g])}`.
#[register_rule("Base", 8600, [Comprehension])]
fn function_generator(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    crate::passes::comprehensions::membership::lower_guarded_membership_generator(
        expr,
        |source| matches!(source.try_return_type(), Some(ReturnType::Function(..))),
        graph_guard,
    )
}

/// A function literal must have defined entries and equal images for coincident keys.
fn graph_guard(source: &Expr) -> Option<Expr> {
    use conjure_cp::ast::eval::{function_literal_guards, function_mappings};

    if eval_constant(source).is_some() {
        return None;
    }
    let pairs = function_mappings(source)?;
    let mut checks = function_literal_guards(&pairs).collect::<Vec<_>>();
    for (key, value) in &pairs {
        for entry in [key, value] {
            if !entry.is_safe_resolving_lettings() {
                checks.push(essence_expr!(&entry = &entry));
            }
        }
    }
    (!checks.is_empty()).then(|| Expr::And(Metadata::new(), Moo::new(into_matrix_expr![checks])))
}

/// `image(restrict(f,D),x) ~~> {image(f,x) @ x in D}`.
#[register_rule("Minion", 8900, [Image / Restrict])]
fn restricted_image(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::Image(_, restricted, key) = expr else {
        return Err(RuleNotApplicable);
    };
    let Expr::Restrict(_, f, domain) = restricted.as_ref() else {
        return Err(RuleNotApplicable);
    };
    let image = Expr::Image(Metadata::new(), f.clone(), key.clone());
    let inside = Expr::InDomain(Metadata::new(), key.clone(), domain.clone());
    Ok(RuleEffect::pure(Expr::Bubble(
        Metadata::new(),
        Moo::new(image),
        Moo::new(inside),
    )))
}

/// Project a candidate mapping onto its key and image.
fn contains_mapping(f: &Moo<Expr>, member: &Moo<Expr>) -> Expr {
    let field = |i| {
        Moo::new(Expr::SafeIndex(
            Metadata::new(),
            member.clone(),
            vec![Expr::from(i)],
        ))
    };
    maps(f, &field(1), &field(2))
}

/// `(x,y) in f ~~> x in defined(f) /\ f(x) = y`.
/// `y in imageSet(f,x) ~~> x in defined(f) /\ f(x) = y`.
/// `x in preImage(f,y) ~~> y in imageSet(f,x)`.
/// `x in defined(restrict(f,D)) ~~> x in defined(f) /\ x in D`.
#[register_rule("Base", 8900, [In])]
fn graph_membership(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::In(_, member, source) = expr else {
        return Err(RuleNotApplicable);
    };
    let result = match source.as_ref() {
        Expr::ImageSet(_, f, k) => maps(f, k, member),
        Expr::PreImage(_, f, v) => maps(f, member, v),
        // `i in defined(s) ~~> i >= 1 /\ i <= |s|`.
        Expr::Defined(_, s) if matches!(s.try_return_type(), Some(ReturnType::Sequence(_))) => {
            let length = Expr::Card(Metadata::new(), s.clone());
            let lo = Expr::Leq(Metadata::new(), Moo::new(1.into()), member.clone());
            let hi = Expr::Leq(Metadata::new(), member.clone(), Moo::new(length));
            Expr::And(Metadata::new(), Moo::new(matrix_expr![lo, hi]))
        }
        // `v in range(s) ~~> or([s(i) = v | i : positions(s)])`.
        Expr::Range(_, s)
            if matches!(s.as_ref(), Expr::Restrict(..))
                || matches!(s.try_return_type(), Some(ReturnType::Sequence(_))) =>
        {
            let cases = keys(s)?
                .into_iter()
                .map(|i| maps(s, &Moo::new(i.into()), member))
                .collect::<Vec<_>>();
            Expr::Or(Metadata::new(), Moo::new(into_matrix_expr![cases]))
        }
        Expr::Defined(_, restricted) => {
            let Expr::Restrict(_, f, d) = restricted.as_ref() else {
                return Err(RuleNotApplicable);
            };
            let inside = Expr::InDomain(Metadata::new(), member.clone(), d.clone());
            Expr::And(
                Metadata::new(),
                Moo::new(matrix_expr![inside, defined(f, member)]),
            )
        }
        Expr::ToSet(_, f) | Expr::ToRelation(_, f) => match f.try_return_type() {
            Some(ReturnType::Relation(_)) => Expr::In(Metadata::new(), member.clone(), f.clone()),
            Some(ReturnType::Function(..)) => contains_mapping(f, member),
            _ => return Err(RuleNotApplicable),
        },
        _ if matches!(source.try_return_type(), Some(ReturnType::Function(..))) => {
            contains_mapping(source, member)
        }
        _ => return Err(RuleNotApplicable),
    };
    Ok(RuleEffect::pure(result))
}

/// `|imageSet(f,x)| ~~> toInt(x in defined(f))`.
/// `|preImage(f,y)| ~~> sum([toInt(x in preImage(f,y)) | x : K])`.
/// `|toSet(f)| ~~> |f|` for functions and relations, likewise for graph conversions.
#[register_rule("Minion", 8900, [Card])]
fn graph_cardinality(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::Card(_, source) = expr else {
        return Err(RuleNotApplicable);
    };
    let value = match source.as_ref() {
        Expr::ToSet(_, f) | Expr::ToRelation(_, f)
            if matches!(
                f.try_return_type(),
                Some(ReturnType::Relation(_) | ReturnType::Function(..))
            ) =>
        {
            Expr::Card(Metadata::new(), f.clone())
        }
        Expr::Atomic(_, Atom::Reference(_)) | Expr::Restrict(..)
            if matches!(source.try_return_type(), Some(ReturnType::Function(..))) =>
        {
            let terms = keys(source)?
                .into_iter()
                .map(|k| {
                    Expr::ToInt(
                        Metadata::new(),
                        Moo::new(defined(source, &Moo::new(k.into()))),
                    )
                })
                .collect::<Vec<_>>();
            Expr::Sum(Metadata::new(), Moo::new(into_matrix_expr![terms]))
        }
        Expr::ImageSet(_, _, arg) | Expr::PreImage(_, _, arg)
            if !arg.is_safe_resolving_lettings() =>
        {
            return Err(RuleNotApplicable);
        }
        Expr::ImageSet(_, f, k) => Expr::ToInt(Metadata::new(), Moo::new(defined(f, k))),
        Expr::PreImage(_, f, v) => {
            let terms: Vec<_> = keys(f)?
                .into_iter()
                .map(|key| {
                    let present = maps(f, &Moo::new(key.into()), v);
                    Expr::ToInt(Metadata::new(), Moo::new(present))
                })
                .collect();
            Expr::Sum(Metadata::new(), Moo::new(into_matrix_expr![terms]))
        }
        _ => return Err(RuleNotApplicable),
    };
    Ok(RuleEffect::pure(value))
}

/// `inverse(f,g) ~~> and([k in defined(f) -> g(f(k)) = k | k : K]) /\ ...`
/// Equal cardinalities rule out additional mappings in the reverse graph.
#[register_rule("Minion", 8800, [Inverse])]
fn inverse_graphs(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let Expr::Inverse(_, a, b) = expr else {
        return Err(RuleNotApplicable);
    };
    if !matches!(a.try_return_type(), Some(ReturnType::Function(..))) {
        return Err(RuleNotApplicable);
    }
    // Equal graph sizes and inclusion in the transposed graph suffice.
    let card = |f| Expr::Card(Metadata::new(), f);
    let mut terms = vec![Expr::Eq(
        Metadata::new(),
        Moo::new(card(a.clone())),
        Moo::new(card(b.clone())),
    )];
    let candidates = keys(b)?;
    for key in keys(a)? {
        let key = Moo::new(Expr::from(key));
        let alternatives = candidates
            .iter()
            .map(|v| {
                let v = Moo::new(Expr::from(v.clone()));
                Expr::And(
                    Metadata::new(),
                    Moo::new(matrix_expr![maps(a, &key, &v), maps(b, &v, &key)]),
                )
            })
            .collect::<Vec<_>>();
        let reverse = Expr::Or(Metadata::new(), Moo::new(into_matrix_expr![alternatives]));
        terms.push(Expr::Imply(
            Metadata::new(),
            Moo::new(defined(a, &key)),
            Moo::new(reverse),
        ));
    }
    Ok(RuleEffect::pure(Expr::And(
        Metadata::new(),
        Moo::new(into_matrix_expr![terms]),
    )))
}

/// `f = function(k --> v) ~~> |defined(f)| = 1 /\ v in imageSet(f,k)`.
/// Counting the distinct constant mappings excludes additional keys.
#[register_rule("Base", 8650, [Eq,Neq])]
fn compare_constant_graph(expr: &Expr, _: &SymbolTable) -> ApplicationResult {
    let (a, b, negate) = as_eq_or_neq(expr)?;
    for (f, literal) in [(a, b), (b, a)] {
        if !matches!(f, Expr::Atomic(_, Atom::Reference(_)))
            || !matches!(f.try_return_type(), Some(ReturnType::Function(..)))
        {
            continue;
        }
        let Some(Literal::AbstractLiteral(AbstractLiteral::Function(entries))) =
            eval_constant(literal)
        else {
            continue;
        };
        let entries = conjure_cp::ast::distinct_mappings(entries).map_err(|_| RuleNotApplicable)?;
        let n = i32::try_from(entries.len()).map_err(|_| RuleNotApplicable)?;
        let f = Moo::new(f.clone());
        let card = Expr::Card(
            Metadata::new(),
            Moo::new(Expr::Defined(Metadata::new(), f.clone())),
        );
        let mut terms = vec![essence_expr!(&card = &n)];
        terms.extend(
            entries
                .into_iter()
                .map(|(k, v)| maps(&f, &Moo::new(k.into()), &Moo::new(v.into()))),
        );
        let equal = Expr::And(Metadata::new(), Moo::new(into_matrix_expr![terms]));
        return Ok(RuleEffect::pure(if negate {
            essence_expr!(!&equal)
        } else {
            equal
        }));
    }
    Err(RuleNotApplicable)
}
