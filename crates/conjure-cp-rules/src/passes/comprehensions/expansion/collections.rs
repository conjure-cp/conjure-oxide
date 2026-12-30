//! Consumers of collections whose size depends on a decision variable.
mod matrix_comparison;
mod rows;

use super::expand_guarded_entries;
use conjure_cp::{
    ast::{
        AbstractLiteral, Domain, DomainPtr, Expression as Expr, GroundDomain, Literal, Metadata,
        Moo, Range, ReturnType, SliceIndex, SymbolTable,
        ac_operators::ACOperatorKind as Op,
        comprehension::{Comprehension, ComprehensionKind as Kind, ComprehensionQualifier},
        eval::mapping_agreement,
        eval_constant, matrix,
    },
    essence_expr, into_matrix_expr,
    rule_engine::{
        ApplicationError::RuleNotApplicable, ApplicationResult, RuleEffect, register_rule,
    },
};

/// The whole source must be defined, including unselected entries.
fn protect(result: Expr, checks: &[Expr]) -> Expr {
    if checks.is_empty() {
        result
    } else {
        Expr::Bubble(
            Metadata::new(),
            Moo::new(result),
            Moo::new(fold(Op::And, checks.iter().cloned())),
        )
    }
}

/// Each entry retains its guard until the consumer decides how to skip it.
struct Entries {
    kind: Kind,
    items: Vec<[Expr; 2]>,
    checks: Vec<Expr>,
}

/// `f = f ~~> and(checks)` for a filtered function comprehension.
/// Each active key must have a unique image. This requires no
/// representation of the function, even if unused elsewhere.
#[register_rule("Base", 18900, [Eq / Comprehension])]
fn filtered_function_defined(expr: &Expr, symbols: &SymbolTable) -> ApplicationResult {
    let Expr::Eq(_, a, b) = expr else {
        return Err(RuleNotApplicable);
    };
    if !matches!(a.as_ref(), Expr::Comprehension(_, c) if c.kind == Kind::Function) || a != b {
        return Err(RuleNotApplicable);
    }
    let mut updated = None;
    let entries = Entries::filtered(a, symbols, &mut updated, false).ok_or(RuleNotApplicable)?;
    let guard = fold(Op::And, entries.checks.into_iter());
    Ok(match updated {
        Some(symbols) => RuleEffect::with_symbols(guard, symbols),
        None => RuleEffect::pure(guard),
    })
}

/// Apply a list operator to the generated constraints or terms.
fn fold(op: Op, terms: impl Iterator<Item = Expr>) -> Expr {
    op.as_expression(into_matrix_expr![terms.collect::<Vec<_>>()])
}

/// Count active positions, including repeated values.
fn count(guards: impl Iterator<Item = Expr>) -> Expr {
    fold(Op::Sum, guards.map(|g| essence_expr!(toInt(&g))))
}

impl Entries {
    /// Carry mapping agreement through projections of both generated and literal functions.
    fn filtered(
        source: &Expr,
        symbols: &SymbolTable,
        updated: &mut Option<SymbolTable>,
        literal_graph: bool,
    ) -> Option<Self> {
        let (source, projection) = match source {
            Expr::Defined(_, f) => (f.as_ref(), Some((0, None))),
            Expr::Range(_, f) => (f.as_ref(), Some((1, None))),
            Expr::PreImage(_, f, v) => (f.as_ref(), Some((0, Some(v)))),
            Expr::ImageSet(_, f, k) => (f.as_ref(), Some((1, Some(k)))),
            _ => (source, None),
        };
        if let Some((_, Some(target))) = projection
            && !target.is_safe_resolving_lettings()
        {
            return None;
        }
        let mut xs = source.with_resolved(|e| match e {
            Expr::Comprehension(_, c)
                if !c.kind.is_matrix() && super::comprehension_has_non_quantified_guards(c) =>
            {
                let items =
                    expand_guarded_entries(c, updated.get_or_insert_with(|| symbols.clone()))?;
                Some(Self::new(c.kind, items))
            }
            Expr::AbstractLiteral(_, AbstractLiteral::Permutation(cycles))
                if eval_constant(e).is_none() =>
            {
                Some(Self::literal(
                    Kind::Permutation,
                    cycles
                        .iter()
                        .map(|row| AbstractLiteral::Tuple(row.clone()).into()),
                ))
            }
            Expr::AbstractLiteral(_, AbstractLiteral::Function(pairs))
                if (literal_graph || projection.is_some())
                    && conjure_cp::ast::eval_constant(e).is_none() =>
            {
                Some(Self::literal(
                    Kind::Function,
                    pairs
                        .iter()
                        .map(|(k, v)| AbstractLiteral::Tuple(vec![k.clone(), v.clone()]).into()),
                ))
            }
            _ => None,
        })??;
        if xs.kind == Kind::Function {
            let mappings = xs.mappings()?;
            for (i, (guard, mapping)) in mappings.iter().enumerate() {
                for (other_guard, other) in &mappings[..i] {
                    if let Some(agree) = mapping_agreement(mapping, other) {
                        xs.checks
                            .push(essence_expr!(r"(&guard /\ &other_guard) -> &agree"));
                    }
                }
            }
            if let Some((field, filter)) = projection {
                xs.kind = Kind::Set;
                xs.items = mappings
                    .into_iter()
                    .map(|(g, (k, v))| {
                        let (item, other) = if field == 0 { (k, v) } else { (v, k) };
                        let guard = if let Some(target) = filter {
                            essence_expr!(r"&g /\ (&other = &target)")
                        } else {
                            g
                        };
                        [guard, item]
                    })
                    .collect();
            }
        } else if projection.is_some() {
            return None;
        }
        xs.check_parts_and_cycles()?;
        Some(xs)
    }

    /// Excluded rows impose no condition. Active parts must be
    /// nonempty and either equal or disjoint. A point can occur only
    /// once across the active cycles, including singleton cycles.
    fn check_parts_and_cycles(&mut self) -> Option<()> {
        if self.kind == Kind::Partition {
            let card = |s: &Expr| Expr::Card(Metadata::new(), Moo::new(s.clone()));
            for (i, [g, a]) in self.items.iter().enumerate() {
                let size = card(a);
                self.checks.push(essence_expr!(&g -> (&size > 0)));
                for [h, b] in &self.items[..i] {
                    let common = card(&Expr::Intersect(
                        Metadata::new(),
                        Moo::new(a.clone()),
                        Moo::new(b.clone()),
                    ));
                    self.checks
                        .push(essence_expr!(r"(&g /\ &h) -> ((&a = &b) \/ (&common = 0))"));
                }
            }
        }
        if self.kind == Kind::Permutation {
            let mut seen: Vec<(Expr, Expr)> = Vec::new();
            for [g, cycle] in &self.items {
                for x in cycle.tuple_entries()? {
                    for (h, y) in &seen {
                        self.checks.push(essence_expr!(r"(&g /\ &h) -> (&x != &y)"));
                    }
                    seen.push((g.clone(), x));
                }
            }
        }
        Some(())
    }

    /// An undefined selected value makes the collection undefined, even if
    /// another value witnesses membership. Excluded entries are never required.
    fn new(kind: Kind, items: Vec<[Expr; 2]>) -> Self {
        let checks = items
            .iter()
            .filter(|[_, value]| !value.is_safe_resolving_lettings())
            .map(|[guard, value]| essence_expr!(&guard -> (&value = &value)))
            .collect();
        Self {
            kind,
            items,
            checks,
        }
    }

    /// Once a fixed-size collection has expanded, every entry is present.
    fn literal(kind: Kind, values: impl Iterator<Item = Expr>) -> Self {
        Self::new(kind, values.map(|v| [true.into(), v]).collect())
    }

    /// Pass the collection's definedness to the enclosing expression.
    fn protect(&self, result: Expr) -> Expr {
        protect(result, &self.checks)
    }

    /// Include the first active copy of each set element or relation row.
    fn present(&self, i: usize) -> Expr {
        let [guard, value] = &self.items[i];
        if !matches!(self.kind, Kind::Set | Kind::Relation | Kind::Function) {
            return guard.clone();
        }
        fold(
            Op::And,
            std::iter::once(guard.clone()).chain(
                self.items[..i]
                    .iter()
                    .map(|[g, v]| essence_expr!(&g -> (&v != &value))),
            ),
        )
    }

    /// Use the first active copy of a set member for sums and products.
    /// Repetitions do not change a Boolean aggregate or an extremum.
    fn aggregate(&self, op: Op, value: &Expr) -> Option<Expr> {
        let skip = super::via_solver_common::min_max_skip_value(value, Some(op)).ok()?;
        let result = fold(
            op,
            self.items.iter().enumerate().map(|(i, [g, v])| {
                if let Some(bound) = &skip {
                    op.make_min_max_skip_operation(g.clone(), v.clone(), bound.clone())
                } else if matches!(op, Op::Sum | Op::Product) {
                    op.make_skip_operation(self.present(i), v.clone())
                } else {
                    op.make_skip_operation(g.clone(), v.clone())
                }
            }),
        );
        Some(if skip.is_some() {
            let any = fold(Op::Or, self.items.iter().map(|[g, _]| g.clone()));
            Expr::Bubble(Metadata::new(), Moo::new(result), Moo::new(any))
        } else {
            result
        })
    }

    /// Keep multiplicities when iterating over a multiset or sequence.
    fn matches<'a>(&'a self, needle: &'a Expr) -> impl Iterator<Item = Expr> + 'a {
        self.items
            .iter()
            .map(|[g, v]| essence_expr!(r"&g /\ (&v = &needle)"))
    }

    /// Positions in the filtered sequence are one-based prefix counts.
    fn position(&self, i: usize) -> Expr {
        count(self.items[..=i].iter().map(|[g, _]| g.clone()))
    }

    /// Describe a sequence, function or permutation by guarded key-image pairs.
    fn mappings(&self) -> Option<Vec<(Expr, (Expr, Expr))>> {
        let mut mappings = Vec::new();
        for (i, [guard, value]) in self.items.iter().enumerate() {
            match self.kind {
                Kind::Sequence => mappings.push((guard.clone(), (self.position(i), value.clone()))),
                Kind::Function => {
                    let [k, v] = value.tuple_entries()?.try_into().ok()?;
                    mappings.push((guard.clone(), (k, v)));
                }
                Kind::Permutation => {
                    let cycle = value.tuple_entries()?;
                    if cycle.len() > 1 {
                        for (k, v) in cycle.iter().zip(cycle.iter().cycle().skip(1)) {
                            mappings.push((guard.clone(), (k.clone(), v.clone())));
                        }
                    }
                }
                _ => return None,
            }
        }
        Some(mappings)
    }

    /// Select the first active occurrence of a key. Index zero is undefined.
    fn image(&self, key: &Expr) -> Option<Expr> {
        self.select(key, &[])
    }

    /// In `[v(i) | i : int(1..h), i <= k][j]` at a fixed position,
    /// `v(j)` is present iff `j <= k`. Detect a prefix after expansion so
    /// we also cover sparse candidate labels. Preserve checks on the whole list.
    fn prefix_entry(&self, key: &Expr) -> Option<Expr> {
        fn bound(mut guard: &Expr) -> Option<(i32, &Expr)> {
            while let Expr::And(_, terms) = guard {
                let [term] = terms.unwrap_list_ref()? else {
                    return None;
                };
                guard = term;
            }
            let Expr::Leq(_, lo, hi) = guard else {
                return None;
            };
            let Literal::Int(n) = eval_constant(lo)? else {
                return None;
            };
            Some((n, hi))
        }
        let Literal::Int(position) = eval_constant(key)? else {
            return None;
        };
        let index = usize::try_from(position)
            .ok()
            .and_then(|n| n.checked_sub(1));
        let Some([guard, value]) = index.and_then(|i| self.items.get(i)) else {
            // Filtering can only shorten the list. Keep a value of the
            // right type under a false guard for an impossible position.
            let dummy = self.items.first()?[1].clone();
            return Some(Expr::Bubble(
                Metadata::new(),
                Moo::new(dummy),
                Moo::new(false.into()),
            ));
        };
        let (mut previous, upper) = bound(&self.items.first()?[0])?;
        for [condition, _] in &self.items[1..] {
            let (n, limit) = bound(condition)?;
            if n < previous || limit != upper {
                return None;
            }
            previous = n;
        }
        Some(self.protect(Expr::Bubble(
            Metadata::new(),
            Moo::new(value.clone()),
            Moo::new(guard.clone()),
        )))
    }

    /// Select from the fixed candidate list. A row slice uses the same
    /// one-based position, including zero for a missing row.
    fn select(&self, key: &Expr, columns: &[SliceIndex]) -> Option<Expr> {
        if self.kind == Kind::Sequence
            && columns.is_empty()
            && let Some(value) = self.prefix_entry(key)
        {
            return Some(value);
        }
        let mappings = self.mappings()?;
        let mut indices = Vec::new();
        let mut values = Vec::new();
        let mut matches = Vec::new();
        for (i, (guard, (k, v))) in mappings.iter().enumerate() {
            let mut selected = essence_expr!(r"&guard /\ (&key = &k)");
            if self.kind == Kind::Function {
                let previous = fold(Op::Or, matches.iter().cloned());
                selected = essence_expr!(r"&selected /\ !&previous");
            }
            matches.push(selected.clone());
            let pos: Expr = i32::try_from(i + 1).ok()?.into();
            indices.push(essence_expr!(&pos * toInt(&selected)));
            values.push(v.clone());
        }
        if self.kind == Kind::Permutation {
            let found = fold(Op::Or, matches.into_iter());
            let pos: Expr = i32::try_from(values.len() + 1).ok()?.into();
            indices.push(essence_expr!(&pos * toInt(!&found)));
            values.push(key.clone());
        }
        if values.is_empty() {
            return None;
        }
        let index = fold(Op::Sum, indices.into_iter());
        let axis = Domain::int(vec![Range::Bounded(1, i32::try_from(values.len()).ok()?)]);
        let matrix = Moo::new(into_matrix_expr![values;axis]);
        let image = if columns.is_empty() {
            Expr::UnsafeIndex(Metadata::new(), matrix, vec![index])
        } else {
            let mut selectors = vec![SliceIndex::At(index)];
            selectors.extend_from_slice(columns);
            Expr::UnsafeSlice(Metadata::new(), matrix, selectors)
        };
        Some(self.protect(image))
    }

    /// Permutation cardinality counts moved points. Singleton cycles contribute none.
    fn cardinality(&self) -> Option<Expr> {
        match self.kind {
            Kind::Partition => None,
            Kind::Permutation => Some(count(self.mappings()?.into_iter().map(|(g, _)| g))),
            _ => Some(count((0..self.items.len()).map(|i| self.present(i)))),
        }
    }

    /// Equal cardinality and inclusion suffice. Multisets must agree on each frequency.
    fn equal(&self, other: &Expr) -> Option<Expr> {
        let mut checks = Vec::new();
        let size = self.cardinality()?;
        match self.kind {
            Kind::Sequence | Kind::Function | Kind::Permutation => {
                let mappings = self.mappings()?;
                for (g, (k, v)) in &mappings {
                    let image = Expr::Image(
                        Metadata::new(),
                        Moo::new(other.clone()),
                        Moo::new(k.clone()),
                    );
                    checks.push(essence_expr!(&g -> (&image = &v)));
                }
            }
            Kind::Set | Kind::Relation | Kind::MSet => {
                for [g, v] in &self.items {
                    let required = if self.kind == Kind::MSet {
                        let expected = count(self.matches(v));
                        let actual = Expr::Freq(
                            Metadata::new(),
                            Moo::new(other.clone()),
                            Moo::new(v.clone()),
                        );
                        essence_expr!(&actual = &expected)
                    } else {
                        Expr::In(
                            Metadata::new(),
                            Moo::new(v.clone()),
                            Moo::new(other.clone()),
                        )
                    };
                    checks.push(essence_expr!(&g -> &required));
                }
            }
            _ => return None,
        };
        let actual = Expr::Card(Metadata::new(), Moo::new(other.clone()));
        checks.push(essence_expr!(&actual = &size));
        Some(fold(Op::And, checks.into_iter()))
    }
}

/// Collect projections of a filtered matrix, inside out.
/// Slicing retains the labels. Flattening renumbers them from one.
enum View {
    Inner(Vec<SliceIndex>),
    Slice(SliceIndex),
    Flatten(Option<usize>),
}

/// Follow lettings at each step, including aliases of sliced lists.
fn matrix_comprehension(source: &Expr, views: &mut Vec<View>) -> Option<Moo<Comprehension>> {
    source.with_resolved(|value| match value {
        Expr::Comprehension(_, c) if c.kind.is_matrix() => Some(c.clone()),
        Expr::UnsafeSlice(_, inner, selectors) => {
            let [range @ SliceIndex::Range(..), rest @ ..] = selectors.as_slice() else {
                return None;
            };
            let c = matrix_comprehension(inner, views)?;
            if range.is_limited() {
                views.push(View::Slice(range.clone()));
            }
            if rest.iter().any(|s| s.index().is_some() || s.is_limited()) {
                views.push(View::Inner(rest.to_vec()));
            }
            Some(c)
        }
        Expr::SafeSlice(_, inner, selectors) if matches!(selectors.as_slice(), [None]) => {
            matrix_comprehension(inner, views)
        }
        Expr::Flatten(_, depth, inner) => {
            let c = matrix_comprehension(inner, views)?;
            let depth = match depth {
                Some(n) => {
                    let conjure_cp::ast::Literal::Int(n) = conjure_cp::ast::eval_constant(n)?
                    else {
                        return None;
                    };
                    Some(usize::try_from(n).ok()?)
                }
                None => None,
            };
            if depth != Some(0) {
                views.push(View::Flatten(depth));
            }
            Some(c)
        }
        _ => None,
    })?
}

/// A source such as `flatten([[j | j : int(1..k)] | i : D])` may only
/// acquire a finite index domain after a preceding generator binds `k`.
pub(super) fn has_matrix_source_after_binding(comp: &Comprehension) -> bool {
    comp.matching_generators(|src| matrix_comprehension(src, &mut Vec::new()))
        .any(|(i, _, _)| {
            comp.qualifiers[..i]
                .iter()
                .any(|q| matches!(q, ComprehensionQualifier::Generator { .. }))
        })
}

/// Consumers outside generator declarations can wait for ordinary expansion
/// unless a decision condition changes the length of the matrix.
fn filtered_matrix(source: &Expr, views: &mut Vec<View>) -> Option<Moo<Comprehension>> {
    matrix_comprehension(source, views)
        .filter(|c| super::comprehension_has_non_quantified_guards(c))
}

/// Return the possible labels and the offset into the original filtered list.
fn view_labels(length: usize, views: Vec<View>) -> Option<(Moo<GroundDomain>, i32)> {
    let axis = |n| Moo::new(GroundDomain::Int(vec![Range::Bounded(1, n)], None));
    let mut labels = axis(i32::try_from(length).ok()?);
    let mut offset = 0;
    for view in views {
        match view {
            View::Inner(_) => return None,
            View::Slice(range) => labels = range.restrict(&labels)?,
            View::Flatten(_) => {
                let GroundDomain::Int(ranges, _) = labels.as_ref() else {
                    return None;
                };
                if let Some(range) = ranges.first() {
                    offset += *range.low()? - 1;
                }
                labels = axis(i32::try_from(labels.length().ok()?).ok()?);
            }
        }
    }
    Some((labels, offset))
}

/// Apply inner selectors to each candidate row. Rectangularity has already
/// been checked, so a fixed coordinate has the same domain in every row.
fn project_rows(
    entries: &mut Entries,
    selectors: &[SliceIndex],
    axes: &mut Vec<Moo<GroundDomain>>,
) -> Option<()> {
    if selectors.len() != axes.len() {
        return None;
    }
    let mut dimensions = Vec::new();
    let mut restricted = Vec::new();
    for (selector, axis) in selectors.iter().zip(std::mem::take(axes)) {
        if let Some(key) = selector.index() {
            entries.checks.push(Expr::InDomain(
                Metadata::new(),
                Moo::new(key.clone()),
                DomainPtr::from(axis.clone()),
            ));
        }
        dimensions.push(selector.index().cloned());
        restricted.push(selector.restrict(&axis)?);
    }
    for [_, row] in &mut entries.items {
        *row =
            crate::types::matrix::expand_slice(&Moo::new(row.clone()), &dimensions, &restricted)?;
    }
    axes.extend(
        restricted
            .into_iter()
            .zip(dimensions)
            .filter_map(|(labels, index)| index.is_none().then_some(labels)),
    );
    Some(())
}

/// Duplicate each row guard over the merged axes. A partial flatten
/// leaves the unmerged axes, with their original labels, on each entry.
fn flatten_rows(
    entries: &mut Entries,
    depth: Option<usize>,
    axes: &mut Vec<Moo<GroundDomain>>,
) -> Option<()> {
    let merged = depth.unwrap_or(axes.len());
    let prefix = axes.get(..merged)?;
    if entries.items.is_empty() {
        axes.drain(..merged);
        return Some(());
    }
    let mut positions = Vec::new();
    for prefix in matrix::try_enumerate_indices(prefix.to_vec()).ok()? {
        let mut selectors: Vec<_> = prefix.into_iter().map(|v| Some(Expr::from(v))).collect();
        selectors.resize(axes.len(), None);
        positions.push(selectors);
    }
    for [guard, row] in std::mem::take(&mut entries.items) {
        let row = Moo::new(row);
        for selectors in &positions {
            let value = crate::types::matrix::expand_slice(&row, selectors, axes)?;
            entries.items.push([guard.clone(), value]);
        }
    }
    axes.drain(..merged);
    Some(())
}

/// Keep outer ranges as label changes until the consumer needs positions.
/// Flattening rows first applies any ranges on rows, then starts a new list.
fn expanded_matrix(
    comp: &Comprehension,
    views: &mut Vec<View>,
    symbols: &mut SymbolTable,
) -> Option<Entries> {
    let mut entries = Entries::new(Kind::Sequence, expand_guarded_entries(comp, symbols)?);
    // Expansion pairs each value with its guard. Folding that tuple can
    // remove the only remaining evidence of the cell type on an empty row.
    // The open list domain int(1..) describes the source comprehension.
    // The expanded empty row has no indices.
    for [_, value] in &mut entries.items {
        if value.is_empty_matrix_literal()
            && let Some(domain) = comp
                .return_expression
                .with_resolved(|row| match row {
                    Expr::Comprehension(_, c) => matrix::empty_comprehension_domain(c),
                    _ => row.domain_of(),
                })
                .flatten()
        {
            *value = Expr::DomainAnnotation(Metadata::new(), Moo::new(value.clone()), domain);
        }
    }
    // A comprehension can have no rows, or lose its last row when
    // flattening. Keep the remaining axes for subsequent column checks.
    let mut axes = if views.iter().any(|v| !matches!(v, View::Slice(_)))
        && matches!(
            comp.return_expression.try_return_type(),
            Some(ReturnType::Matrix(_))
        ) {
        match entries.items.first() {
            Some([_, row]) => matrix::bound_index_domains_of_expr(row)?,
            None => matrix::generated_row_axes(&comp.return_expression)?,
        }
    } else {
        Vec::new()
    };
    for view in std::mem::take(views) {
        match view {
            View::Inner(selectors) => {
                project_rows(&mut entries, &selectors, &mut axes)?;
            }
            View::Flatten(depth) if !axes.is_empty() => {
                entries = apply_ranges(entries, std::mem::take(views))?;
                flatten_rows(&mut entries, depth, &mut axes)?;
            }
            View::Flatten(_) if views.is_empty() => (),
            view => views.push(view),
        }
    }
    Some(entries)
}

/// The labels of a filtered list are consecutive. A fixed operand can
/// also have a sparse or non-integer axis, which cannot match a nonempty list.
struct List {
    entries: Entries,
    first: Option<i32>,
    positions: Vec<Expr>,
}

impl List {
    /// A slice keeps a consecutive interval of the original prefix counts.
    /// Test its bounds before renumbering the surviving entries for comparison.
    fn filtered(comp: &Comprehension, views: Vec<View>, symbols: &mut SymbolTable) -> Option<Self> {
        let mut views = views;
        let entries = expanded_matrix(comp, &mut views, symbols)?;
        Self::from_entries(entries, views)
    }

    /// Translate original labels to positions within the sliced list.
    fn from_entries(mut entries: Entries, views: Vec<View>) -> Option<Self> {
        let mut positions: Vec<_> = (0..entries.items.len())
            .map(|i| entries.position(i))
            .collect();
        let mut first = Some(1);
        if !views.is_empty() {
            let (axis, offset) = view_labels(entries.items.len(), views)?;
            let GroundDomain::Int(ranges, _) = axis.as_ref() else {
                return None;
            };
            first = Range::low_of(ranges).copied();
            let domain = DomainPtr::from(axis);
            let shift = Expr::from(offset);
            // The labels may start at 2, say, but comparison always starts at position 1.
            let skip = Expr::from(first.unwrap_or(1) - 1);
            for ([guard, _], position) in entries.items.iter_mut().zip(&mut positions) {
                let label = essence_expr!(&position - &shift);
                let keep = Expr::InDomain(Metadata::new(), Moo::new(label.clone()), domain.clone());
                *guard = essence_expr!(r"&guard /\ &keep");
                *position = essence_expr!(&label - &skip);
            }
        }
        Some(Self {
            entries,
            first,
            positions,
        })
    }
}

/// Consumers that ignore labels need prefix counts only for limited slices.
fn retained_entries(
    comp: &Comprehension,
    views: Vec<View>,
    symbols: &mut SymbolTable,
) -> Option<Entries> {
    let mut views = views;
    let entries = expanded_matrix(comp, &mut views, symbols)?;
    apply_ranges(entries, views)
}

/// Avoid computing prefix counts when all outer positions survive.
fn apply_ranges(entries: Entries, views: Vec<View>) -> Option<Entries> {
    if views.is_empty() {
        Some(entries)
    } else {
        Some(List::from_entries(entries, views)?.entries)
    }
}

/// The guard decides which values contribute. The checks apply to the source
/// before any slice or further generator can discard an entry.
pub(crate) struct FilteredMatrix {
    /// Pairs of presence conditions and values in iteration order.
    pub(crate) items: Vec<[Expr; 2]>,
    /// Conditions for the source matrix to be defined.
    pub(crate) checks: Vec<Expr>,
    /// Declarations introduced while expanding the comprehension.
    pub(crate) symbols: SymbolTable,
}

/// Expand a filtered list in iteration order, with any slice bounds in its guards.
pub(crate) fn filtered_matrix_items(
    source: &Expr,
    symbols: &SymbolTable,
) -> Option<FilteredMatrix> {
    let mut views = Vec::new();
    let comp = filtered_matrix(source, &mut views)?;
    matrix_items(comp, views, symbols)
}

/// Generator sources live in declarations and ordinary rewriting cannot
/// reach them. Project a literal or a comprehension to entries and guards.
/// `[x | x <- [i+j | j : int(1..2)]] ~~> [x | x <- [i+1,i+2]]`.
pub(crate) fn matrix_generator_items(
    source: &Expr,
    symbols: &SymbolTable,
) -> Option<FilteredMatrix> {
    // A multiset literal has one entry per occurrence. Also iterate
    // literals directly when there is no common domain to enumerate,
    // e.g. variants with different active tags. Preserve positions in
    // sequences and use only the first copy of each set or graph entry.
    let literal = match source {
        Expr::AbstractLiteral(_, AbstractLiteral::MSet(vs)) => {
            Some(Entries::literal(Kind::MSet, vs.iter().cloned()))
        }
        Expr::Atomic(
            _,
            conjure_cp::ast::Atom::Literal(Literal::AbstractLiteral(AbstractLiteral::MSet(vs))),
        ) => Some(Entries::literal(
            Kind::MSet,
            vs.iter().cloned().map(Into::into),
        )),
        Expr::AbstractLiteral(_, AbstractLiteral::Set(vs)) if source.domain_of().is_none() => {
            Some(Entries::literal(Kind::Set, vs.iter().cloned()))
        }
        Expr::AbstractLiteral(_, AbstractLiteral::Sequence(vs)) if source.domain_of().is_none() => {
            Some(Entries::literal(
                Kind::Sequence,
                (1_i32..)
                    .zip(vs)
                    .map(|(i, v)| AbstractLiteral::Tuple(vec![i.into(), v.clone()]).into()),
            ))
        }
        Expr::AbstractLiteral(_, AbstractLiteral::Relation(rows))
            if source.domain_of().is_none() =>
        {
            Some(Entries::literal(
                Kind::Relation,
                rows.iter()
                    .map(|row| AbstractLiteral::Tuple(row.clone()).into()),
            ))
        }
        Expr::AbstractLiteral(_, AbstractLiteral::Function(_)) if source.domain_of().is_none() => {
            Entries::filtered(source, symbols, &mut None, true)
        }
        _ => None,
    };
    if let Some(entries) = literal {
        let guards: Vec<_> = (0..entries.items.len())
            .map(|i| entries.present(i))
            .collect();
        let items = guards
            .into_iter()
            .zip(entries.items)
            .map(|(guard, [_, mut value])| {
                pad_excluded_cells(&mut value);
                [guard, value]
            })
            .collect();
        return Some(FilteredMatrix {
            items,
            checks: entries.checks,
            symbols: symbols.clone(),
        });
    }
    if matches!(
        source,
        Expr::IfThenElse(..) | Expr::Match(..) | Expr::Bubble(..)
    ) {
        let mut result = FilteredMatrix {
            items: vec![],
            checks: vec![],
            symbols: symbols.clone(),
        };
        result.append_choice(source, true.into())?;
        return Some(result);
    }
    if let Some(cells) = rows::flattened(source, symbols) {
        return Some(cells);
    }
    let mut views = Vec::new();
    let comp = matrix_comprehension(source, &mut views)?;
    matrix_items(comp, views, symbols)
}

impl FilteredMatrix {
    /// A later source may depend on an earlier binding. Keep the choice
    /// inside the generator and guard every row of the chosen branch.
    /// `[x | i:D, x <- if p(i) then [a] else [b,c]]` iterates over
    /// `[a,b,c]` with respective guards `p(i), !p(i), !p(i)`.
    fn append_choice(&mut self, source: &Expr, active: Expr) -> Option<()> {
        source.with_resolved(|value| {
            match value {
                Expr::Match(_, subject, arms) => {
                    let body = conjure_cp::ast::matching::lower(subject, arms)?;
                    return self.append_choice(&body, active);
                }
                Expr::IfThenElse(_, condition, yes, no) => {
                    let test = condition.as_ref();
                    self.append_choice(yes, essence_expr!(r"&active /\ &test"))?;
                    return self.append_choice(no, essence_expr!(r"&active /\ !&test"));
                }
                Expr::Bubble(_, inner, condition) => {
                    let check = condition.as_ref();
                    self.checks.push(essence_expr!(&active -> &check));
                    return self.append_choice(inner, active);
                }
                _ => {}
            }
            if let Some(list) = matrix_generator_items(value, &self.symbols) {
                self.symbols = list.symbols;
                for check in list.checks {
                    self.checks.push(essence_expr!(&active -> &check));
                }
                for [guard, cell] in list.items {
                    self.items.push([essence_expr!(r"&active /\ &guard"), cell]);
                }
                return Some(());
            }
            let entries = if let Some((cells, _)) = value.unwrap_matrix_unchecked_ref() {
                cells.to_vec()
            } else {
                let axes = matrix::bound_index_domains_of_expr(value)?;
                let matrix = Moo::new(value.clone());
                axes.first()?
                    .values()
                    .ok()?
                    .map(|i| {
                        if axes.len() == 1 {
                            Expr::SafeIndex(Metadata::new(), matrix.clone(), vec![i.into()])
                        } else {
                            let mut slice = vec![None; axes.len()];
                            slice[0] = Some(i.into());
                            Expr::SafeSlice(Metadata::new(), matrix.clone(), slice)
                        }
                    })
                    .collect()
            };
            let mut checks = Vec::new();
            value.require_value(&mut checks);
            for check in checks {
                self.checks.push(essence_expr!(&active -> &check));
            }
            for mut cell in entries {
                pad_excluded_cells(&mut cell);
                self.items.push([active.clone(), cell]);
            }
            Some(())
        })?
    }
}

/// Selection and iteration build a fixed matrix including discarded entries.
/// A discarded cell must not make this matrix undefined. `Entries::new` already
/// requires every retained entry to be defined, including unselected ones.
fn pad_excluded_cells(value: &mut Expr) {
    if value.is_safe_resolving_lettings() {
        return;
    }
    if matches!(value, Expr::AbstractLiteral(..)) {
        use uniplate::Uniplate;
        *value = value.descend(&|mut cell| {
            pad_excluded_cells(&mut cell);
            cell
        });
    } else if value.try_return_type() == Some(ReturnType::Int) {
        *value = Expr::CatchUndefined(Metadata::new(), Moo::new(value.clone()), Moo::new(0.into()));
    }
}

/// Apply the views in source order, keeping checks for discarded entries.
fn matrix_items(
    comp: Moo<Comprehension>,
    views: Vec<View>,
    symbols: &SymbolTable,
) -> Option<FilteredMatrix> {
    let mut symbols = symbols.clone();
    let mut checks = Vec::new();
    let comp = crate::types::matrix::lower_nested_generators(comp, &mut symbols, &mut checks)?;
    let mut entries = retained_entries(&comp, views, &mut symbols)?;
    for [_, value] in &mut entries.items {
        pad_excluded_cells(value);
    }
    checks.extend(entries.checks);
    Some(FilteredMatrix {
        items: entries.items,
        checks,
        symbols,
    })
}

/// Literal entries and filtered comprehensions already carry their values.
/// Keep the original guards so set duplicates are removed after filtering.
pub(crate) fn aggregate_entries(
    op: Op,
    source: &Expr,
    symbols: &SymbolTable,
) -> Option<RuleEffect> {
    let mut updated = None;
    let result = source.with_resolved(|body| match body {
        Expr::AbstractLiteral(_, AbstractLiteral::Set(items))
            if matches!(op, Op::Sum | Op::Product) =>
        {
            let xs = Entries::literal(Kind::Set, items.iter().cloned());
            Some(xs.protect(xs.aggregate(op, body)?))
        }
        Expr::AbstractLiteral(
            _,
            AbstractLiteral::Set(items)
            | AbstractLiteral::MSet(items)
            | AbstractLiteral::Sequence(items),
        ) => Some(fold(op, items.iter().cloned())),
        _ => {
            let xs = Entries::filtered(body, symbols, &mut updated, false)?;
            let value = match body {
                Expr::Comprehension(_, comp) => &comp.return_expression,
                _ => body,
            };
            Some(xs.protect(xs.aggregate(op, value)?))
        }
    })??;
    Some(match updated {
        Some(symbols) => RuleEffect::with_symbols(result, symbols),
        None => RuleEffect::pure(result),
    })
}

/// Membership and cardinality inspect whole entries, including rows.
/// `sum([i | i : int(1..2), i <= x][2..]) ~~> 2 * toInt(x >= 2)`.
fn consume_filtered_matrix(expr: &Expr, source: &Expr, symbols: &SymbolTable) -> ApplicationResult {
    if matches!(expr, Expr::In(..) | Expr::Card(..))
        && let Some((values, _)) = source.unwrap_matrix_unchecked_ref()
    {
        let xs = Entries::literal(Kind::Sequence, values.iter().cloned());
        let result = match expr {
            Expr::In(_, needle, _) => fold(Op::Or, xs.matches(needle)),
            _ => i32::try_from(values.len())
                .map_err(|_| RuleNotApplicable)?
                .into(),
        };
        return Ok(RuleEffect::pure(xs.protect(result)));
    }
    let mut views = Vec::new();
    if !matches!(expr, Expr::Min(..) | Expr::Max(..))
        && let Some(cells) = rows::flattened(source, symbols)
    {
        // Avoid building and expanding an intermediate comprehension.
        // Only extrema need a bound on its return expression.
        let xs = Entries {
            kind: Kind::Sequence,
            items: cells.items,
            checks: cells.checks,
        };
        return consume_entries(expr, xs, source, cells.symbols);
    }
    let comp = filtered_matrix(source, &mut views).ok_or(RuleNotApplicable)?;
    // Leave plain aggregates to their expanders, except for partial extrema.
    // A projected row only acquires its operator here, after parsing.
    // Keep the guard alongside the value until the skip value is in place.
    let partial_extremum = matches!(expr, Expr::Min(..) | Expr::Max(..))
        && !comp.return_expression.is_safe_resolving_lettings();
    if matches!(source, Expr::Comprehension(..))
        && comp.skip_operator.is_some()
        && !partial_extremum
        && !matches!(expr, Expr::In(..) | Expr::Card(..))
    {
        return Err(RuleNotApplicable);
    }
    let mut symbols = symbols.clone();
    let xs = retained_entries(&comp, views, &mut symbols).ok_or(RuleNotApplicable)?;
    consume_entries(expr, xs, &comp.return_expression, symbols)
}

fn consume_entries(
    expr: &Expr,
    xs: Entries,
    item: &Expr,
    symbols: SymbolTable,
) -> ApplicationResult {
    if !matches!(expr, Expr::In(..) | Expr::Card(..))
        && xs
            .items
            .first()
            .is_some_and(|[_, v]| matches!(v.try_return_type(), Some(ReturnType::Matrix(_))))
    {
        return Err(RuleNotApplicable);
    }
    let result = match expr {
        Expr::In(_, v, _) => fold(Op::Or, xs.matches(v)),
        Expr::Card(..) => count(xs.items.iter().map(|[g, _]| g.clone())),
        _ => {
            let (op, _) = super::super::aggregate::operand(expr).ok_or(RuleNotApplicable)?;
            xs.aggregate(op, item).ok_or(RuleNotApplicable)?
        }
    };
    Ok(RuleEffect::with_symbols(xs.protect(result), symbols))
}

/// Map the requested label back to a position before slicing. The actual
/// number of retained entries is checked by the prefix counts in `image`.
fn original_position(entries: &mut Entries, key: &Expr, views: Vec<View>) -> Option<Expr> {
    if views.is_empty() {
        return Some(key.clone());
    }
    let (labels, offset) = view_labels(entries.items.len(), views)?;
    entries.checks.push(Expr::InDomain(
        Metadata::new(),
        Moo::new(key.clone()),
        DomainPtr::from(labels),
    ));
    if offset == 0 {
        Some(key.clone())
    } else {
        let shift = Expr::from(offset);
        Some(essence_expr!(&key + &shift))
    }
}

/// A filtered list and a sequence number the retained entries from one.
/// For a decision-dependent guard, select by the count of retained entries so far.
/// `[v | i : D, g][k] ~~> image(sequence(v | i : D, g), k)`.
/// For one candidate row, `[r | i : int(1), g][1,..] ~~> [r][toInt(g),..]`.
#[register_rule("Base", 8901, [UnsafeIndex, UnsafeSlice])]
fn index_filtered_matrix(expr: &Expr, symbols: &SymbolTable) -> ApplicationResult {
    let (source, key, remaining, columns) = match expr {
        Expr::UnsafeIndex(_, source, indices) => {
            let (key, rest) = indices.split_first().ok_or(RuleNotApplicable)?;
            (source, key, rest, &[][..])
        }
        Expr::UnsafeSlice(_, source, selectors) => {
            let [SliceIndex::At(key), rest @ ..] = selectors.as_slice() else {
                return Err(RuleNotApplicable);
            };
            (source, key, &[][..], rest)
        }
        _ => return Err(RuleNotApplicable),
    };
    let mut views = Vec::new();
    let comp = filtered_matrix(source, &mut views).ok_or(RuleNotApplicable)?;
    let mut symbols = symbols.clone();
    let mut entries = expanded_matrix(&comp, &mut views, &mut symbols).ok_or(RuleNotApplicable)?;
    let position = original_position(&mut entries, key, views).ok_or(RuleNotApplicable)?;
    for [_, row] in &mut entries.items {
        pad_excluded_cells(row);
        if !remaining.is_empty() {
            *row = Expr::UnsafeIndex(Metadata::new(), Moo::new(row.clone()), remaining.to_vec());
        }
    }
    let value = entries
        .select(&position, columns)
        .ok_or(RuleNotApplicable)?;
    Ok(RuleEffect::with_symbols(value, symbols))
}

/// Keep the guard with each generated value, even under reification.
/// `|[v | i : D, g(i)]| ~~> sum([toInt(g(i)) | i : D])` for total v.
/// `preImage(function(k --> v),y) ~~> {k | v = y}` when the mapping is defined.
/// `x in {f(i) | i : D, g(i)} ~~> or([g(i) /\ x = f(i) | i : D])`.
/// `freq(mset(i | i : D, g(i)), x) ~~> sum([toInt(g(i) /\ x = i) | i : D])`.
#[register_rule("Base", 8901, [In, Freq, Card, Image, Eq, Neq, Sum, Product, And, Or, Min, Max])]
fn consume_filtered_collection(expr: &Expr, symbols: &SymbolTable) -> ApplicationResult {
    if let Expr::Sum(_, source)
    | Expr::Product(_, source)
    | Expr::And(_, source)
    | Expr::Or(_, source)
    | Expr::Min(_, source)
    | Expr::Max(_, source)
    | Expr::Card(_, source)
    | Expr::In(_, _, source) = expr
        && let Ok(result) = consume_filtered_matrix(expr, source, symbols)
    {
        return Ok(result);
    }
    let mut updated = None;
    let mut entries = |source: &Expr| {
        Entries::filtered(
            source,
            symbols,
            &mut updated,
            matches!(expr, Expr::In(..) | Expr::Card(..)),
        )
        .ok_or(RuleNotApplicable)
    };
    let result = match expr {
        Expr::In(_, v, c) => {
            // For x in party(y,p), look for a retained part containing
            // both points. This also checks that y participates in p.
            if let Expr::Party(_, y, partition) = c.as_ref() {
                let xs = entries(partition)?;
                let together = xs.items.iter().map(|[guard, part]| {
                    essence_expr!(r"&guard /\ (&v in &part) /\ (&y in &part)")
                });
                xs.protect(fold(Op::Or, together))
            } else {
                let xs = entries(c)?;
                if !matches!(
                    xs.kind,
                    Kind::Set | Kind::MSet | Kind::Relation | Kind::Function
                ) {
                    return Err(RuleNotApplicable);
                }
                xs.protect(fold(Op::Or, xs.matches(v)))
            }
        }
        Expr::Freq(_, c, v) => {
            let xs = entries(c)?;
            xs.protect(count(xs.matches(v)))
        }
        Expr::Card(_, c) => {
            if let Expr::AbstractLiteral(_, AbstractLiteral::Sequence(values)) = c.as_ref()
                && c.is_safe_resolving_lettings()
            {
                return Ok(RuleEffect::pure(
                    i32::try_from(values.len())
                        .map_err(|_| RuleNotApplicable)?
                        .into(),
                ));
            }

            let xs = match c.as_ref() {
                Expr::AbstractLiteral(_, AbstractLiteral::Relation(rows)) => Entries::literal(
                    Kind::Relation,
                    rows.iter()
                        .map(|row| AbstractLiteral::Tuple(row.clone()).into()),
                ),
                _ => entries(c)?,
            };
            xs.protect(xs.cardinality().ok_or(RuleNotApplicable)?)
        }
        Expr::Image(_, c, key) => entries(c)?.image(key).ok_or(RuleNotApplicable)?,
        Expr::Eq(_, a, b) | Expr::Neq(_, a, b) => {
            let (mut xs, other) = if let Ok(xs) = entries(a) {
                (xs, b)
            } else {
                (entries(b)?, a)
            };
            let self_check = a == b && matches!(xs.kind, Kind::Partition | Kind::Permutation);
            // Use the actual parts. A nested generator's domain may refer
            // to an outer binding that is only known during expansion.
            let parts;
            let other = if xs.kind == Kind::Partition {
                xs.kind = Kind::Set;
                parts = Expr::Parts(Metadata::new(), other.clone());
                &parts
            } else {
                other.as_ref()
            };
            let equal = if self_check {
                // A literal or comprehension compared with itself just
                // needs its definedness checks.
                true.into()
            } else {
                xs.equal(other).ok_or(RuleNotApplicable)?
            };
            xs.protect(if matches!(expr, Expr::Neq(..)) {
                Expr::Not(Metadata::new(), Moo::new(equal))
            } else {
                equal
            })
        }
        _ => return Err(RuleNotApplicable),
    };
    Ok(match updated {
        Some(symbols) => RuleEffect::with_symbols(result, symbols),
        None => RuleEffect::pure(result),
    })
}
