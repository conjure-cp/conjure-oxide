//! Scopes stored in the model, including inside expressions used as bounds.
//! Stable IDs and deserialisation have to agree on which scopes are present.

use super::{DeclarationKind, DeclarationPtr, Expression, HasId as _, ObjId, SymbolTablePtr};
use crate::ast::{
    DomainPtr, IntVal, LettingArgument,
    comprehension::scope::{rebind_comprehension_references, visit_domain},
    letting::ResultAnnotation,
    module::ResultBody,
};
use crate::collections::HashMap;
use std::collections::VecDeque;
use uniplate::Biplate;

pub(in crate::ast) fn in_expression(e: &Expression, pending: &mut VecDeque<SymbolTablePtr>) {
    pending.extend(Biplate::<SymbolTablePtr>::children_bi(e));
    for domain in Biplate::<DomainPtr>::children_bi(e) {
        in_domain(domain, pending);
    }
}

pub(super) fn in_domain(mut d: DomainPtr, pending: &mut VecDeque<SymbolTablePtr>) {
    visit_domain(&mut d, &mut |e| in_expression(e, pending), &mut |_| {});
}

fn in_argument(arg: &LettingArgument, pending: &mut VecDeque<SymbolTablePtr>) {
    match arg {
        LettingArgument::Value(e) => in_expression(e, pending),
        LettingArgument::Domain(d) => in_domain(d.clone(), pending),
    }
}

/// Once a table is reached, visit the declarations it owns. References to
/// other declarations are IDs and must not send us back into the parent.
pub(in crate::ast) fn in_declaration(
    decl: &DeclarationPtr,
    pending: &mut VecDeque<SymbolTablePtr>,
) {
    use DeclarationKind as D;
    match &*decl.kind() {
        D::Find(var) | D::FindAuxiliary(var) => in_domain(var.domain.clone(), pending),
        D::DomainLetting(d) | D::Given(d) => in_domain(d.clone(), pending),
        D::Quantified(q) => in_domain(q.domain().clone(), pending),
        D::ValueLetting(e, d) => {
            in_expression(e, pending);
            if let Some(d) = d {
                in_domain(d.clone(), pending);
            }
        }
        D::QuantifiedExpr(e) | D::TemporaryValueLetting(e) => in_expression(e, pending),
        D::ParameterisedLetting(def) => {
            pending.push_back(def.scope.clone());
            for d in def.parameters.iter().filter_map(|p| p.annotation.as_ref()) {
                in_domain(d.clone(), pending);
            }
            if let Some(ResultAnnotation::Type(d) | ResultAnnotation::Domain(d)) = &def.annotation {
                in_domain(d.clone(), pending);
            }
            in_argument(&def.body, pending);
        }
        D::Module(def) => pending.push_back(def.specialisations.clone()),
        D::ModuleBody(body) => {
            pending.push_back(body.parameters.clone());
            match &body.result {
                ResultBody::Member(arg) => in_argument(arg, pending),
                ResultBody::Model(m) => {
                    pending.push_back(m.symbols_ptr_unchecked().clone());
                    in_expression(m.root(), pending);
                    for e in m
                        .branching
                        .iter()
                        .flatten()
                        .chain(m.objective.iter().map(|o| &o.expression))
                    {
                        in_expression(e, pending);
                    }
                }
            }
        }
        D::UnnamedType(IntVal::Expr(e)) => in_expression(e, pending),
        D::UnnamedType(_) | D::LettingParameter(..) | D::EnumeratedType(_) => {}
    }
}

/// Live declarations for a deserialised model. Expressions can contain
/// domains (e.g. in matrix patterns), and bounds can contain expressions.
pub(super) struct Bindings<'a> {
    pub tables: &'a HashMap<ObjId, SymbolTablePtr>,
    pub declarations: &'a HashMap<ObjId, DeclarationPtr>,
}

impl Bindings<'_> {
    pub(super) fn expression(&self, e: Expression) -> Expression {
        rebind_comprehension_references(e, self.tables, self.declarations)
            .descend_bi(&|d| self.domain(d))
    }

    pub(super) fn domain(&self, mut d: DomainPtr) -> DomainPtr {
        visit_domain(&mut d, &mut |e| *e = self.expression(e.clone()), &mut |r| {
            r.ptr = self.declarations[&r.ptr.id()].clone()
        });
        d
    }
}
