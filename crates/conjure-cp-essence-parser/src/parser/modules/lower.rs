//! Finite reference refinement. Quantify over visible decisions once,
//! then ask whether each assignment has an optimal auxiliary extension.

use super::Instance;
use conjure_cp_core::{
    Model,
    ast::{
        AbstractLiteral, DeclarationPtr, Domain, Expression as E, Field, Metadata as M, Moo, Name,
        OptimiseDirection, Reference, SymbolTablePtr,
        ac_operators::ACOperatorKind as Op,
        comprehension::{ComprehensionBuilder, ComprehensionKind, ComprehensionQualifier as Q},
        letting::Substitution,
    },
};

fn and(mut terms: Vec<E>) -> E {
    match terms.len() {
        0 => true.into(),
        1 => terms.remove(0),
        _ => Op::And.as_expression(conjure_cp_core::into_matrix_expr![terms]),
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

impl Instance {
    fn decisions(&self) -> impl Iterator<Item = DeclarationPtr> {
        self.model
            .symbols()
            .iter_local()
            .filter(|(_, d)| d.as_find().is_some())
            .map(|(_, d)| d.clone())
            .collect::<Vec<_>>()
            .into_iter()
    }

    fn fields(&self, scope: SymbolTablePtr) -> Vec<Field<E>> {
        let mut fields = vec![];
        let subst = Substitution::new(scope, &[]);
        for (name, decl) in self.model.symbols().iter_local() {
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
                subst.expression(&e)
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
            .model
            .constraints()
            .iter()
            .map(|c| subst.expression(c))
            .collect::<Vec<_>>();
        for (_, d) in self.model.symbols().iter_local() {
            if let Some(e) = d.as_value_letting() {
                subst.expression(&e).require_value(&mut terms);
            }
        }
        if let Some(obj) = &self.model.objective {
            subst.expression(&obj.expression).require_value(&mut terms);
        }
        and(terms)
    }

    fn sat(&self, parent: SymbolTablePtr) -> E {
        let rows = Rows::new(parent, self.decisions(), &[]);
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
        if let Some(obj) = &self.model.objective {
            // Compare complete assignments, keeping every tie for these inputs.
            let other = Rows::new(rows.scope.clone(), self.decisions(), &[]);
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

    pub(super) fn query(&self, parent: SymbolTablePtr, mode: &str) -> Option<E> {
        if mode == "sat" {
            return Some(self.sat(parent));
        }
        let rows = Rows::new(
            parent,
            self.decisions().filter(|d| !d.is_find_auxiliary()),
            &[],
        );
        let valid = self.extension(&rows);
        match mode {
            "count" => Some(rows.aggregate(Op::Sum, E::ToInt(M::new(), Moo::new(valid)))),
            "all" => {
                let mut fields = self.fields(rows.scope.clone());
                for field in &mut fields {
                    field.value = rows.subst().expression(&field.value);
                }
                let record = AbstractLiteral::Record(fields).into();
                let mut c = rows.builder.guard(valid).with_return_value(record);
                c.kind = ComprehensionKind::Set;
                c.module_query = true;
                Some(E::Comprehension(M::new(), Moo::new(c)))
            }
            _ => None,
        }
    }

    pub(super) fn choose(&self, model: &mut Model, key: Name, aux: bool) -> Result<(), String> {
        let scope = model.symbols_ptr_unchecked().clone();
        let fields = self.fields(scope.clone());
        use conjure_cp_core::domain_tightening::candidates::{IntegerBounds, integer_membership};
        let mut domains = vec![];
        let mut guards = vec![];
        for field in &fields {
            let d = field
                .value
                .domain_of()
                .ok_or_else(|| format!("Cannot infer domain of solution field '{}'", field.name))?;
            let mut domain = Substitution::new(scope.clone(), &[]).domain(&d);
            // The SAT payload needs a fixed domain even when a bound
            // depends on another decision. Check the exact range below
            // only for a chosen solution.
            if domain.decision_dependency().is_some()
                && let Some(candidates) = IntegerBounds::default().candidates(&domain)
            {
                guards.push((field.name.clone(), domain));
                domain = candidates;
            }
            domains.push(Field {
                name: field.name.clone(),
                value: domain,
            });
        }
        let sat = Name::user("SAT");
        let domain = Domain::variant(vec![
            Field {
                name: Name::user("UNSAT"),
                value: Domain::tuple(vec![]),
            },
            Field {
                name: sat.clone(),
                value: Domain::record(domains),
            },
        ]);
        let decl = if aux {
            DeclarationPtr::new_find_auxiliary(key, domain)
        } else {
            DeclarationPtr::new_find(key, domain)
        };
        model.add_symbol(decl.clone());
        let r = Moo::new(E::from(Reference::new(decl)));
        let active = Moo::new(E::Active(M::new(), r.clone(), sat.clone()));
        model.add_constraint(E::Iff(
            M::new(),
            active.clone(),
            Moo::new(self.sat(scope.clone())),
        ));
        let record = Moo::new(E::RecordField(M::new(), r, sat));
        let select = |name| E::RecordField(M::new(), record.clone(), name);
        let mut rows = Rows::new(scope, std::iter::empty(), &[]);
        for d in self.decisions().filter(|d| !d.is_find_auxiliary()) {
            rows.bindings.push((d.clone(), select(d.name().clone())));
        }
        let mut tests = vec![self.extension(&rows)];
        for (name, domain) in guards {
            let d = rows.subst().domain(&domain);
            tests.push(integer_membership(
                Moo::new(select(name)),
                d.as_int().expect("integer candidate domain"),
            ));
        }
        for field in fields {
            if self
                .model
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
        model.add_constraint(E::Imply(M::new(), active, Moo::new(and(tests))));
        Ok(())
    }
}
