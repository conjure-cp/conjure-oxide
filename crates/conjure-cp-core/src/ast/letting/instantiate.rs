//! Substitute the formals in one definition. A nested application only
//! needs its arguments rebound. It retains its own uninstantiated body.

use super::{LettingApplication, LettingArgument as Arg, ParameterisedLetting, ResultAnnotation};
use crate::ast::{
    AbstractLiteral, Atom, DeclarationPtr, Domain, DomainPtr, EnumVariantVal, Expression as E,
    IntVal, Literal, Metadata, Moo, Name, Range, Reference, ReturnType, SymbolTablePtr, Typeable,
    UnresolvedDomain as D,
    comprehension::{Comprehension, ComprehensionBuilder, ComprehensionQualifier as Q},
    matching::{Arm, Pattern},
};
use funcmap::FuncMap;
use uniplate::Uniplate;

impl LettingApplication {
    /// Instantiate this value, leaving any applications in its body intact.
    pub fn expand_value(&self) -> E {
        if let Some(operation) = &self.module {
            return operation.expand_value(self);
        }
        let def = self.definition();
        let Arg::Value(body) = &def.body else {
            crate::bug!("expected a value letting")
        };
        let frame = Frame::new(&def, &self.arguments, &self.captures);
        let value = frame.expression(body);
        match &def.annotation {
            Some(ResultAnnotation::Type(d)) => {
                E::TypeAnnotation(Metadata::new(), Moo::new(value), frame.domain(d))
            }
            Some(ResultAnnotation::Domain(d)) => {
                E::DomainAnnotation(Metadata::new(), Moo::new(value), frame.domain(d))
            }
            None => value,
        }
    }

    /// Instantiate the outer domain without grounding any of its bounds.
    pub fn expand_domain(&self) -> DomainPtr {
        self.try_expand_domain()
            .expect("a checked domain application has a domain")
    }

    /// A choice can have a known record type before its fields have representable bounds.
    pub fn try_expand_domain(&self) -> Option<DomainPtr> {
        if let Some(operation) = &self.module {
            return operation.expand_domain(self);
        }
        let def = self.definition();
        let Arg::Domain(body) = &def.body else {
            crate::bug!("expected a domain letting")
        };
        Some(Frame::new(&def, &self.arguments, &self.captures).domain(body))
    }
}

/// Substitute a generator value wherever its declaration is used.
/// A match exposes only its subject to ordinary rewriting. Inside each
/// arm, include the pattern domains, guard and body in the substitution.
pub fn replace_reference(expr: E, old: &DeclarationPtr, value: &E) -> E {
    expr.transform(&|e| match e {
        E::Atomic(_, Atom::Reference(r)) if r.ptr() == old => value.clone(),
        E::LettingApplication(md, call) => E::LettingApplication(
            md,
            call.map_values(|arg| replace_reference(arg, old, value)),
        ),
        E::Match(md, subject, arms) => {
            let bindings = [(old.clone(), value.clone())];
            E::Match(
                md,
                subject,
                arms.iter().map(|arm| arm.substitute(&bindings)).collect(),
            )
        }
        other => other,
    })
}

impl Arm {
    /// Capture enclosing generator bindings while they are in scope.
    /// A binding in the arm itself has its own declaration, even if it
    /// has the same name as one of the generators.
    pub fn substitute(&self, bindings: &[(DeclarationPtr, E)]) -> Self {
        let frame = Substitution::pattern(self.scope.clone(), bindings);
        frame.0.arm(self)
    }
}

/// Rebind declarations in a module instance using the same capture-avoiding
/// traversal as a parameterised letting. Local aliases leave their scope here.
pub struct Substitution<'a>(Frame<'a>);

impl<'a> Substitution<'a> {
    /// Map local decisions to the corresponding quantified values.
    pub fn new(scope: SymbolTablePtr, bindings: &'a [(DeclarationPtr, E)]) -> Self {
        Self(Frame {
            def: None,
            bindings,
            arguments: &[],
            captures: &[],
            locals: vec![],
            scope: Some(scope),
            expand_aliases: true,
            in_annotation: false,
        })
    }

    /// Arm bindings are local. Aliases from the enclosing model stay references.
    pub(crate) fn pattern(scope: SymbolTablePtr, bindings: &'a [(DeclarationPtr, E)]) -> Self {
        let mut substitution = Self::new(scope, bindings);
        substitution.0.expand_aliases = false;
        substitution
    }

    /// Expand a value in the destination scope.
    pub fn expression(&self, e: &E) -> E {
        self.0.expression(e)
    }

    /// Rebind references in bounds, attributes and index domains.
    pub fn domain(&self, d: &DomainPtr) -> DomainPtr {
        self.0.domain(d)
    }
}

struct Frame<'a> {
    def: Option<&'a ParameterisedLetting>,
    bindings: &'a [(DeclarationPtr, E)],
    arguments: &'a [Arg],
    captures: &'a [Arg],
    locals: Vec<(DeclarationPtr, DeclarationPtr)>,
    scope: Option<SymbolTablePtr>,
    in_annotation: bool,
    expand_aliases: bool,
}

impl<'a> Frame<'a> {
    fn new(def: &'a ParameterisedLetting, arguments: &'a [Arg], captures: &'a [Arg]) -> Self {
        Self {
            def: Some(def),
            bindings: &[],
            arguments,
            captures,
            locals: vec![],
            scope: None,
            expand_aliases: false,
            in_annotation: false,
        }
    }

    fn actual(&self, r: &Reference) -> Option<&Arg> {
        let def = self.def?;
        def.slot(r)
            .map(|i| &self.arguments[i])
            .or_else(|| def.capture(self.captures, r))
    }

    fn reference(&self, r: &Reference) -> E {
        if self.def.is_none() {
            if let Some((_, value)) = self.bindings.iter().find(|(ptr, _)| ptr == r.ptr()) {
                return value.clone();
            }
            if self.expand_aliases
                && let Some(value) = r.ptr().as_value_letting()
            {
                return self.expression(&value);
            }
        }
        if let Some(Arg::Value(e)) = self.def.and_then(|d| d.capture(self.captures, r)) {
            return e.clone();
        }
        if let Some(def) = self.def
            && let Some(i) = def.slot(r)
        {
            let Arg::Value(value) = &self.arguments[i] else {
                crate::bug!("expected a value argument")
            };
            if !self.in_annotation
                && let Some(annotation) = &def.parameters[i].annotation
            {
                // The type can mention another formal, even this one. Use
                // the supplied arguments directly inside the annotation.
                let mut raw = Self::new(def, self.arguments, self.captures);
                raw.in_annotation = true;
                let domain = raw.domain(annotation);
                // An annotation can fill in holes or widen a variant, but
                // must never hide additional fields of a record argument.
                let expected = domain.return_type();
                if value.try_return_type().is_none_or(|actual| {
                    actual != expected && actual.merge_literal_type(expected).is_some()
                }) {
                    return E::TypeAnnotation(Metadata::new(), Moo::new(value.clone()), domain);
                }
            }
            return value.clone();
        }
        self.locals
            .iter()
            .find(|(old, _)| old == r.ptr())
            .map(|(_, new)| Reference::new(new.clone()).into())
            .unwrap_or_else(|| r.clone().into())
    }

    fn call(&self, call: &LettingApplication) -> Moo<LettingApplication> {
        let mut instance = call.clone();
        if instance.module.is_none()
            && instance.captures.is_empty()
            && (self.def.is_none() || !self.captures.is_empty())
        {
            instance.captures = call
                .definition()
                .free()
                .map(|r| {
                    if let Some(d) = r.ptr().as_domain_letting() {
                        Arg::Domain(d.clone())
                    } else {
                        Arg::Value(r.clone().into())
                    }
                })
                .collect();
        }
        for arg in instance.arguments.iter_mut().chain(&mut instance.captures) {
            *arg = match arg {
                Arg::Value(E::Atomic(_, Atom::Reference(r)))
                    if matches!(self.actual(r), Some(Arg::Domain(_))) =>
                {
                    self.actual(r).unwrap().clone()
                }
                Arg::Value(e) => Arg::Value(self.expression(e)),
                Arg::Domain(d) => Arg::Domain(self.domain(d)),
            }
        }
        instance.specialise();
        Moo::new(instance)
    }

    fn arm(&self, arm: &Arm) -> Arm {
        Arm {
            bare_alternative: arm.bare_alternative,
            pattern: arm.pattern.transform(&|mut p| {
                if let Pattern::Compound(AbstractLiteral::Matrix(_, domain)) = &mut p {
                    *domain = self.domain(domain);
                }
                p
            }),
            scope: arm.scope.clone(),
            guard: arm.guard.as_ref().map(|e| self.expression(e)),
            body: self.expression(&arm.body),
        }
    }

    fn expression(&self, e: &E) -> E {
        match e {
            E::Atomic(_, Atom::Reference(r)) => return self.reference(r),
            E::FromSolution(md, atom) => {
                if let Atom::Reference(r) = atom.as_ref() {
                    if let Some(Arg::Value(E::Atomic(_, a @ Atom::Reference(_)))) = self.actual(r) {
                        return E::FromSolution(md.clone(), Moo::new(a.clone()));
                    }
                    return e.clone();
                }
            }
            E::LettingApplication(md, call) => {
                return E::LettingApplication(md.clone(), self.call(call));
            }
            E::Match(md, subject, arms) => {
                let arms = arms.iter().map(|arm| self.arm(arm)).collect();
                return E::Match(md.clone(), Moo::new(self.expression(subject)), arms);
            }
            E::Comprehension(md, c) => {
                return E::Comprehension(md.clone(), Moo::new(self.comprehension(c)));
            }
            E::In(md, x, ys) => {
                if let E::Atomic(_, Atom::Reference(r)) = ys.as_ref()
                    && let Some(Arg::Domain(d)) = self.actual(r)
                {
                    return E::InDomain(md.clone(), Moo::new(self.expression(x)), d.clone());
                }
            }
            _ => {}
        }
        let mut value = e.descend(&|child| self.expression(&child));
        match &mut value {
            E::RecordField(_, subject, key) => {
                // A variant literal only stores its active alternative.
                // Before substitution the original access still carries
                // the result type of an inactive alternative.
                if let E::Atomic(
                    _,
                    Atom::Literal(Literal::AbstractLiteral(AbstractLiteral::Variant(field))),
                ) = subject.as_ref()
                    && field.name != *key
                    && let Some(ty) = e.try_return_type()
                    && let Some(failed) = crate::ast::undefined_value(&ty)
                {
                    return failed;
                }
            }
            E::InDomain(_, _, domain)
            | E::Restrict(_, _, domain)
            | E::TypeAnnotation(_, _, domain)
            | E::DomainAnnotation(_, _, domain)
            | E::AbstractLiteral(_, AbstractLiteral::Matrix(_, domain)) => {
                *domain = self.domain(domain);
            }
            E::Minus(md, x, y)
                if matches!(
                    x.try_return_type(),
                    Some(ReturnType::Set(_) | ReturnType::MSet(_) | ReturnType::Relation(_))
                ) =>
            {
                return E::Difference(md.clone(), x.clone(), y.clone());
            }
            E::Abs(md, x)
                if !matches!(
                    x.try_return_type(),
                    None | Some(ReturnType::Int | ReturnType::Unknown)
                ) =>
            {
                return E::Card(md.clone(), x.clone());
            }
            E::RelationProj(md, subject, entries) if entries.iter().all(Option::is_some) => {
                // A formal applied using f(x) may turn out to be a function,
                // sequence, permutation or relation.
                let args: Vec<_> = std::mem::take(entries).into_iter().flatten().collect();
                if matches!(subject.try_return_type(), Some(ReturnType::Relation(_))) {
                    let row = E::AbstractLiteral(Metadata::new(), AbstractLiteral::Tuple(args));
                    return E::In(md.clone(), Moo::new(row), subject.clone());
                }
                let arg = match <[E; 1]>::try_from(args) {
                    Ok([one]) => one,
                    Err(many) => E::AbstractLiteral(Metadata::new(), AbstractLiteral::Tuple(many)),
                };
                return E::Image(md.clone(), subject.clone(), Moo::new(arg));
            }
            _ => {}
        }
        value
    }

    fn int(&self, v: IntVal) -> IntVal {
        let e = match v {
            IntVal::Const(_) => return v,
            IntVal::Expr(e) => self.expression(&e),
            IntVal::Reference(r) => self.reference(&r),
        };
        match e {
            E::Atomic(_, Atom::Literal(Literal::Int(n))) => IntVal::new_const(n),
            E::Atomic(_, Atom::Reference(r)) => IntVal::Reference(r),
            e => IntVal::Expr(Moo::new(e)),
        }
    }

    fn domain(&self, d: &DomainPtr) -> DomainPtr {
        let Some(unresolved) = d.as_unresolved() else {
            return d.clone();
        };
        let dom = |d: &DomainPtr| self.domain(d);
        let domains = |ds: &[DomainPtr]| ds.iter().map(dom).collect();
        let int = |x| self.int(x);
        let d = match unresolved {
            D::Reference(r) => {
                if self.def.is_none()
                    && let Some(d) = r.ptr().as_domain_letting()
                {
                    return self.domain(&d);
                }
                return match self.actual(r) {
                    Some(Arg::Domain(argument)) => argument.clone(),
                    _ => d.clone(),
                };
            }
            D::LettingApplication(call) => D::LettingApplication(self.call(call)),
            D::Int(ranges, repr) => {
                let updated: Vec<_> = ranges.iter().cloned().map(|r| r.func_map(int)).collect();
                if let [Range::Single(source)] = updated.as_slice()
                    && let Ok(expr) = E::try_from(source.clone())
                    && matches!(
                        expr.try_return_type(),
                        Some(
                            ReturnType::Matrix(_)
                                | ReturnType::Set(_)
                                | ReturnType::MSet(_)
                                | ReturnType::Sequence(_)
                        )
                    )
                {
                    return Domain::int_from_values(expr);
                }
                D::Int(updated, repr.clone())
            }
            D::IntFromValues(values) => D::IntFromValues(Moo::new(self.expression(values))),
            D::Tuple(ds, r) => D::Tuple(domains(ds), r.clone()),
            D::Record(fields, r) => D::Record(
                fields
                    .iter()
                    .cloned()
                    .map(|f| f.func_map(|d| dom(&d)))
                    .collect(),
                r.clone(),
            ),
            D::Variant(fields, r) => D::Variant(
                fields
                    .iter()
                    .cloned()
                    .map(|f| f.func_map(|d| dom(&d)))
                    .collect(),
                r.clone(),
            ),
            D::Matrix(v, axes, r) => D::Matrix(dom(v), domains(axes), r.clone()),
            D::Sequence(a, v) => D::Sequence(a.clone().func_map(int), dom(v)),
            D::Set(a, v) => D::Set(a.clone().func_map(int), dom(v)),
            D::MSet(a, v) => D::MSet(a.clone().func_map(int), dom(v)),
            D::Function(a, k, v) => D::Function(a.clone().func_map(int), dom(k), dom(v)),
            D::Relation(a, ds) => D::Relation(a.clone().func_map(int), domains(ds)),
            D::Partition(a, v) => D::Partition(a.clone().func_map(int), dom(v)),
            D::Permutation(a, v) => D::Permutation(a.clone().func_map(int), dom(v)),
            D::EnumeratedType(ty, ranges) => D::EnumeratedType(
                ty.clone(),
                ranges
                    .iter()
                    .cloned()
                    .map(|range| {
                        range.func_map(|bound| {
                            let reference = match self.reference(&bound.0) {
                                E::Atomic(_, Atom::Reference(r)) => r,
                                value => Reference::new(DeclarationPtr::new_value_letting(
                                    bound.0.name().clone(),
                                    value,
                                )),
                            };
                            EnumVariantVal(reference)
                        })
                    })
                    .collect(),
            ),
            D::UnnamedType(..) => return d.clone(),
        };
        Moo::new(Domain::Unresolved(Moo::new(d)))
    }

    // Give each instance its own local declarations. A caller can pass w
    // to a definition that binds another w. Preserve both identities and
    // choose different spellings when displaying the instantiated body.
    fn comprehension(&self, c: &Comprehension) -> Comprehension {
        let parent = self.scope.clone().unwrap_or_else(|| {
            let scope = SymbolTablePtr::new();
            for dep in &self
                .def
                .expect("definition without a parent scope")
                .dependencies
            {
                if let Some(arg) = self.actual(dep) {
                    for r in super::super::categories::letting_dependencies(arg, None) {
                        scope.write().insert(r.ptr);
                    }
                } else {
                    scope.write().insert(dep.ptr.clone());
                }
            }
            scope
        });
        let mut builder = ComprehensionBuilder::new(parent);
        let scope = builder.generator_symboltable();
        let mut inner = Self {
            locals: self.locals.clone(),
            scope: Some(scope.clone()),
            ..*self
        };
        for qualifier in &c.qualifiers {
            let ptr = match qualifier {
                Q::Condition(guard) => {
                    builder = builder.guard(inner.expression(guard));
                    continue;
                }
                Q::Generator { ptr } | Q::ExpressionGenerator { ptr } | Q::Letting { ptr } => ptr,
            };
            let mut name = ptr.name().clone();
            if scope.read().lookup(&name).is_some() {
                loop {
                    name = scope.write().gen_sym();
                    if scope.read().lookup(&name).is_none()
                        && scope
                            .read()
                            .lookup(&Name::user(&name.to_string()))
                            .is_none()
                    {
                        break;
                    }
                }
            }
            builder = match qualifier {
                Q::Generator { .. } => builder.generator(DeclarationPtr::new_find(
                    name.clone(),
                    inner.domain(&ptr.domain().unwrap()),
                )),
                Q::ExpressionGenerator { .. } => builder.expression_generator(
                    name.clone(),
                    inner.expression(&ptr.as_quantified_expr().unwrap()),
                ),
                Q::Letting { .. } => builder.bind_letting(
                    name.clone(),
                    inner.expression(&ptr.as_value_letting().unwrap()),
                ),
                Q::Condition(_) => crate::bug!("a comprehension condition cannot bind a name"),
            };
            let new = scope.read().lookup_local(&name).unwrap();
            inner.locals.push((ptr.clone(), new));
        }
        let mut instance = builder.with_return_value(inner.expression(&c.return_expression));
        instance.kind = c.kind;
        instance.module_query = c.module_query;
        instance.skip_operator = c.skip_operator;
        instance
    }
}
