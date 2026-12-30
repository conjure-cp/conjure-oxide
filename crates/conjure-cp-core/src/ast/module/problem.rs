//! Build a fresh problem for a solver-backed query. No declaration in the
//! checked definition can be narrowed or given a representation by this search.

use super::{Body, E, Kind, LettingApplication, Model, Reference, Substitution, SymbolTablePtr};
use crate::ast::{AbstractLiteral, DeclarationPtr, Literal, Name, eval_solution};
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};

/// A pipeline can replace a query by an exact answer. Returning `None`
/// requests the finite rewrite in the containing model.
pub type QueryResolver = Rc<dyn Fn(&LettingApplication) -> Option<E>>;

thread_local! {
    static RESOLVER: RefCell<Option<QueryResolver>> = const { RefCell::new(None) };
}

/// Scope a refinement policy to a synchronous pipeline operation. The core
/// AST is usable without a solver, including during parsing and printing.
pub fn with_query_resolver<T>(resolver: Option<QueryResolver>, f: impl FnOnce() -> T) -> T {
    struct Restore(Option<QueryResolver>);
    impl Drop for Restore {
        fn drop(&mut self) {
            RESOLVER.with(|slot| slot.replace(self.0.take()));
        }
    }
    let _guard = Restore(RESOLVER.with(|slot| slot.replace(resolver)));
    f()
}

pub(super) fn resolve(call: &LettingApplication) -> Option<E> {
    // A query may itself ask a query while solving a nested model.
    let resolver = RESOLVER.with(|slot| slot.borrow().clone())?;
    crate::ast::eval::with_solution_evaluation(false, || resolver(call))
}

/// Reconstruct the original solution fields, including derived values
/// whose decision-valued inputs are now fixed for this particular search.
pub struct Projection {
    visible: Vec<DeclarationPtr>,
    record: E,
}

impl Projection {
    /// Without a visible decision, any witness gives the same record.
    pub fn is_constant(&self) -> bool {
        self.visible.is_empty()
    }

    /// Project a reconstructed assignment to the visible solution record.
    pub fn record(&self, solution: &BTreeMap<Name, Literal>) -> Option<Literal> {
        let bindings = self
            .visible
            .iter()
            .map(|d| Some((d.clone(), solution.get(&*d.name())?.clone().into())))
            .collect::<Option<Vec<_>>>()?;
        eval_solution(&Substitution::new(SymbolTablePtr::new(), &bindings).expression(&self.record))
    }
}

impl Body {
    /// Bind all explicit and captured inputs to known values. As in the
    /// finite rewrite, even unused values and objectives must be defined.
    pub fn problem(&self, inputs: &[E], kind: Kind) -> (Model, Projection) {
        let mut model = Model::default();
        let mut visible = vec![];
        let symbols = model.symbols_ptr_unchecked().clone();
        let mut bindings: Vec<_> = self
            .inputs
            .iter()
            .zip(inputs)
            .map(|(r, v)| (r.ptr().clone(), v.clone()))
            .collect();
        for d in self.decisions() {
            let domain = Substitution::new(symbols.clone(), &bindings)
                .domain(&d.domain().expect("decision domain"));
            let local = if d.is_find_auxiliary() {
                DeclarationPtr::new_find_auxiliary(d.name().clone(), domain)
            } else {
                let find = DeclarationPtr::new_find(d.name().clone(), domain);
                visible.push(find.clone());
                find
            };
            model.add_symbol(local.clone());
            bindings.push((d, Reference::new(local).into()));
        }
        let subst = Substitution::new(symbols, &bindings);
        let (constraints, objective) = self.instantiate(&subst);
        if kind != Kind::Sat {
            model.objective = objective;
        }
        model.add_constraints(constraints);
        let record = if kind == Kind::All {
            subst.expression(&AbstractLiteral::Record(self.fields()).into())
        } else {
            AbstractLiteral::Record(vec![]).into()
        };
        (model, Projection { visible, record })
    }
}
