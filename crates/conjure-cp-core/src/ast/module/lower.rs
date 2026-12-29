//! Finite reference refinement. Quantify over visible decisions once,
//! then ask whether each assignment has an optimal auxiliary extension.

use super::{Body, Kind};
use crate::ast::{
    AbstractLiteral, DeclarationPtr, Domain, DomainPtr, Expression as E, Field, LettingApplication,
    LettingArgument as Arg, Literal, Metadata as M, Moo, Name, OptimiseDirection, Reference,
    ReturnType, SymbolTablePtr, Typeable,
    ac_operators::ACOperatorKind as Op,
    comprehension::{ComprehensionBuilder, ComprehensionKind, ComprehensionQualifier as Q},
    letting::Substitution,
};

fn and(mut terms: Vec<E>) -> E {
    match terms.len() {
        0 => true.into(),
        1 => terms.remove(0),
        _ => Op::And.as_expression(crate::into_matrix_expr![terms]),
    }
}

struct Rows {
    builder: ComprehensionBuilder,
    scope: SymbolTablePtr,
    bindings: Vec<(DeclarationPtr, E)>,
}

impl Rows {
    fn new(
        parent: SymbolTablePtr,
        decisions: impl Iterator<Item = DeclarationPtr>,
        outer: &[(DeclarationPtr, E)],
    ) -> Self {
        let mut builder = ComprehensionBuilder::new(parent);
        let scope = builder.generator_symboltable();
        let mut bindings = outer.to_vec();
        for decl in decisions {
            let d = Substitution::new(scope.clone(), &bindings)
                .domain(&decl.domain().expect("decision domain"));
            let mut name = decl.name().clone();
            while scope.read().lookup(&name).is_some() {
                name = scope.write().gen_sym();
            }
            builder = builder.generator(DeclarationPtr::new_find(name.clone(), d));
            let local = scope.read().lookup_local(&name).expect("just inserted");
            bindings.push((decl, Reference::new(local).into()));
        }
        Self {
            builder,
            scope,
            bindings,
        }
    }

    fn subst(&self) -> Substitution<'_> {
        Substitution::new(self.scope.clone(), &self.bindings)
    }

    fn aggregate(self, op: Op, body: E) -> E {
        let mut c = self.builder.with_return_value(body);
        // The empty tuple contributes one candidate. Keep the query
        // boundary so a filter cannot guard its own where checks.
        if c.qualifiers.is_empty() {
            c.qualifiers.push(Q::Condition(true.into()));
        }
        c.skip_operator = Some(op);
        c.module_query = true;
        op.as_expression(E::Comprehension(M::new(), Moo::new(c)))
    }
}

impl Body {
    pub(super) fn decisions(&self) -> impl Iterator<Item = DeclarationPtr> {
        self.model()
            .symbols()
            .iter_local()
            .filter(|(_, d)| d.as_find().is_some())
            .map(|(_, d)| d.clone())
            .collect::<Vec<_>>()
            .into_iter()
    }

    pub(super) fn fields(&self) -> Vec<Field<E>> {
        let mut fields = vec![];

        for (name, decl) in self.model().symbols().iter_local() {
            let value = if decl.as_find().is_some() && !decl.is_find_auxiliary() {
                Reference::new(decl.clone()).into()
            } else if let Some(e) = decl.as_value_letting()
                && e.decision_dependency().is_some()
            {
                if self
                    .decisions()
                    .any(|d| d.is_find_auxiliary() && e.uses_decision(&d))
                {
                    continue;
                }
                e.clone()
            } else {
                continue;
            };
            fields.push(Field {
                name: name.clone(),
                value,
            });
        }
        fields
    }

    fn feasible(&self, rows: &Rows) -> E {
        let subst = rows.subst();
        let mut terms = self
            .model()
            .constraints()
            .iter()
            .map(|c| subst.expression(c))
            .collect::<Vec<_>>();
        for (_, d) in self.model().symbols().iter_local() {
            if let Some(e) = d.as_value_letting() {
                subst.expression(&e).require_value(&mut terms);
            }
        }
        if let Some(obj) = &self.model().objective {
            subst.expression(&obj.expression).require_value(&mut terms);
        }
        and(terms)
    }

    fn sat(&self, parent: SymbolTablePtr, inputs: &[(DeclarationPtr, E)]) -> E {
        let rows = Rows::new(parent, self.decisions(), inputs);
        let feasible = self.feasible(&rows);
        rows.aggregate(Op::Or, feasible)
    }

    fn extension(&self, visible: &Rows) -> E {
        let rows = Rows::new(
            visible.scope.clone(),
            self.decisions().filter(|d| d.is_find_auxiliary()),
            &visible.bindings,
        );
        let mut terms = vec![self.feasible(&rows)];
        if let Some(obj) = &self.model().objective {
            // Compare complete assignments, keeping every tie for these inputs.
            let other = Rows::new(
                rows.scope.clone(),
                self.decisions(),
                &rows.bindings[..self.inputs.len()],
            );
            let better = match obj.direction {
                OptimiseDirection::Minimising => E::Lt,
                OptimiseDirection::Maximising => E::Gt,
            };
            let cmp = better(
                M::new(),
                Moo::new(other.subst().expression(&obj.expression)),
                Moo::new(rows.subst().expression(&obj.expression)),
            );
            let improves = and(vec![self.feasible(&other), cmp]);
            terms.push(E::Not(
                M::new(),
                Moo::new(other.aggregate(Op::Or, improves)),
            ));
        }
        if rows.bindings.len() == visible.bindings.len() {
            and(terms)
        } else {
            rows.aggregate(Op::Or, and(terms))
        }
    }

    pub(super) fn solution_type(&self) -> ReturnType {
        ReturnType::Record(
            self.fields()
                .into_iter()
                .map(|f| Field {
                    name: f.name,
                    value: f.value.return_type(),
                })
                .collect(),
        )
    }

    pub(super) fn choice_type(&self) -> ReturnType {
        ReturnType::Variant(vec![
            Field {
                name: Name::user("UNSAT"),
                value: ReturnType::Tuple(vec![]),
            },
            Field {
                name: Name::user("SAT"),
                value: self.solution_type(),
            },
        ])
    }

    // Construct the scope from the free declarations at this use. In
    // particular, two expansions never share a generator declaration.
    fn parent(inputs: &[(DeclarationPtr, E)]) -> SymbolTablePtr {
        let parent = SymbolTablePtr::new();
        for (_, value) in inputs {
            for r in Arg::Value(value.clone()).dependencies() {
                parent.write().insert(r.ptr);
            }
        }
        parent
    }

    pub(super) fn query(&self, inputs: &[(DeclarationPtr, E)], kind: Kind) -> E {
        let parent = Self::parent(inputs);
        if kind == Kind::Sat {
            return self.sat(parent, inputs);
        }
        let rows = Rows::new(
            parent,
            self.decisions().filter(|d| !d.is_find_auxiliary()),
            inputs,
        );
        let valid = self.extension(&rows);
        match kind {
            Kind::Count => rows.aggregate(Op::Sum, E::ToInt(M::new(), Moo::new(valid))),
            Kind::All => self.solutions(rows, valid),
            _ => crate::bug!("expected a solution query"),
        }
    }

    fn solutions(&self, rows: Rows, valid: E) -> E {
        let mut fields = self.fields();
        for field in &mut fields {
            field.value = rows.subst().expression(&field.value);
        }
        let record = AbstractLiteral::Record(fields).into();
        let mut c = rows.builder.guard(valid).with_return_value(record);
        c.kind = ComprehensionKind::Set;
        c.module_query = true;
        E::Comprehension(M::new(), Moo::new(c))
    }

    /// A solver table already contains the projected records, including
    /// derived fields. Quantify over the distinct records it returned, not
    /// the (often much larger) product of all local decision domains.
    ///
    /// For example, answers {a,b} at i=1 and {b} at i=2 give
    /// `{ [a,b][j] | j : int(1..2), [i=1, i=1 \/ i=2][j] }`.
    pub fn tabulated_solutions(
        &self,
        call: &LettingApplication,
        table: Vec<(E, Literal)>,
    ) -> Option<E> {
        use crate::collections::{IndexMap, IndexMapExt};
        let mut answers: IndexMap<Literal, Vec<E>> = IndexMap::new();
        for (guard, answer) in table {
            let Literal::AbstractLiteral(AbstractLiteral::Set(records)) = answer else {
                crate::bug!("expected a set of records")
            };
            for record in records {
                answers.entry(record).or_default().push(guard.clone());
            }
        }
        if answers.is_empty() {
            return Some(Literal::AbstractLiteral(AbstractLiteral::Set(vec![])).into());
        }
        let length = i32::try_from(answers.len()).ok()?;
        let inputs = super::Operation::bindings(self, call);
        let mut builder = ComprehensionBuilder::new(Self::parent(&inputs));
        let scope = builder.generator_symboltable();
        let name = scope.write().gen_sym();
        let domain = Domain::int_ground(vec![crate::ast::Range::Bounded(1, length)]);
        builder = builder.generator(DeclarationPtr::new_find(name.clone(), domain));
        let index: E = Reference::new(scope.read().lookup_local(&name)?).into();

        let mut records = vec![];
        let mut guards = vec![];
        for (record, mut conditions) in answers {
            records.push(E::from(record));
            guards.push(if conditions.len() == 1 {
                conditions.remove(0)
            } else {
                Op::Or.as_expression(crate::into_matrix_expr![conditions])
            });
        }
        let at = |items: Vec<E>| {
            E::SafeIndex(
                M::new(),
                Moo::new(crate::into_matrix_expr![items]),
                vec![index.clone()],
            )
        };
        let mut c = builder.guard(at(guards)).with_return_value(at(records));
        c.kind = ComprehensionKind::Set;
        c.module_query = true;
        Some(E::Comprehension(M::new(), Moo::new(c)))
    }

    fn field_domain(field: &Field<E>, subst: &Substitution<'_>) -> Option<DomainPtr> {
        let value = subst.expression(&field.value);
        value.domain_of().map(|d| subst.domain(&d))
    }

    /// Typing and representation selection need at most the number of
    /// visible assignments. Computing this bound never opens a query.
    pub(crate) fn query_domain(call: &LettingApplication, kind: Kind) -> Option<DomainPtr> {
        use crate::ast::{Range, SetAttr};
        if kind == Kind::Sat {
            return Some(Domain::bool());
        }
        let body = Body::get(call.function.ptr());
        let inputs = super::Operation::bindings(&body, call);
        let subst = Substitution::new(Self::parent(&inputs), &inputs);
        let upper = body
            .decisions()
            .filter(|d| !d.is_find_auxiliary())
            .try_fold(1i32, |n, d| {
                let domain = subst.domain(&d.domain()?);
                if domain.depends_on_application() {
                    return None;
                }
                let size = domain.resolve().ok()?.length().ok()?;
                n.checked_mul(i32::try_from(size).ok()?)
            });
        let size = upper.map_or(Range::UnboundedR(0), |n| Range::Bounded(0, n));
        if kind == Kind::Count {
            Some(Domain::int_ground(vec![size]))
        } else {
            Some(Domain::set(
                SetAttr::new(size),
                body.solution_domain(&inputs)?,
            ))
        }
    }

    fn solution_domain(&self, inputs: &[(DeclarationPtr, E)]) -> Option<DomainPtr> {
        use crate::domain_tightening::candidates::IntegerBounds;
        // Derived fields such as x+y need the instantiated domains of x
        // and y. Do not narrow these declarations using feasibility tests.
        let parent = Self::parent(inputs);
        let mut bindings = inputs.to_vec();
        for decl in self.decisions() {
            let mut domain = Substitution::new(parent.clone(), &bindings).domain(&decl.domain()?);
            if domain.decision_dependency().is_some()
                && let Some(candidates) = IntegerBounds::default().candidates(&domain)
            {
                domain = candidates;
            }
            let local = DeclarationPtr::new_find(decl.name().clone(), domain);
            bindings.push((decl, Reference::new(local).into()));
        }
        let subst = Substitution::new(parent, &bindings);
        let mut domains = vec![];
        for field in self.fields() {
            let mut domain = Self::field_domain(&field, &subst)?;
            // The SAT payload needs a fixed domain. Check membership
            // in the original range only on the SAT branch.
            if domain.decision_dependency().is_some()
                && let Some(candidates) = IntegerBounds::default().candidates(&domain)
            {
                domain = candidates;
            }
            domains.push(Field {
                name: field.name,
                value: domain,
            });
        }
        Some(Domain::record(domains))
    }

    pub(super) fn choice_domain(&self, inputs: &[(DeclarationPtr, E)]) -> Option<DomainPtr> {
        Some(Domain::variant(vec![
            Field {
                name: Name::user("UNSAT"),
                value: Domain::tuple(vec![]),
            },
            Field {
                name: Name::user("SAT"),
                value: self.solution_domain(inputs)?,
            },
        ]))
    }

    pub(super) fn choice_constraint(&self, inputs: &[(DeclarationPtr, E)], selected: E) -> E {
        use crate::domain_tightening::candidates::{IntegerBounds, integer_membership};
        let scope = Self::parent(inputs);
        let sat = Name::user("SAT");
        let r = Moo::new(selected);
        let active = Moo::new(E::Active(M::new(), r.clone(), sat.clone()));
        let status = E::Iff(
            M::new(),
            active.clone(),
            Moo::new(self.sat(scope.clone(), inputs)),
        );
        let record = Moo::new(E::RecordField(M::new(), r, sat));
        let select = |name| E::RecordField(M::new(), record.clone(), name);
        let subst = Substitution::new(scope.clone(), inputs);
        let mut rows = Rows::new(scope, std::iter::empty(), inputs);
        for d in self.decisions().filter(|d| !d.is_find_auxiliary()) {
            rows.bindings.push((d.clone(), select(d.name().clone())));
        }
        let mut tests = vec![self.extension(&rows)];
        for field in self.fields() {
            if let Some(domain) = Self::field_domain(&field, &subst)
                && domain.decision_dependency().is_some()
                && IntegerBounds::default().candidates(&domain).is_some()
                && let Some(ranges) = rows.subst().domain(&domain).as_int()
            {
                tests.push(integer_membership(
                    Moo::new(select(field.name.clone())),
                    ranges,
                ));
            }
            if self
                .model()
                .symbols()
                .lookup_local(&field.name)
                .is_some_and(|d| d.as_value_letting().is_some())
            {
                tests.push(E::Eq(
                    M::new(),
                    Moo::new(select(field.name)),
                    Moo::new(rows.subst().expression(&field.value)),
                ));
            }
        }
        and(vec![
            status,
            E::Imply(M::new(), active, Moo::new(and(tests))),
        ])
    }
}
