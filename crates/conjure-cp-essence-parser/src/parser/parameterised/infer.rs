//! Check a definition in its lexical scope. Record constraints on overloaded
//! operations so applications can be checked without visiting the body.

use super::{Argument, Check, Definition, Formal, Kind, ParseContext, error, field};
use crate::parser::atom::{accepts_parameter, type_accepts};
use crate::parser::members::{Local, Member};
use crate::parser::util::named_children;
use conjure_cp_core::ast::letting::types::{
    Constructor as C, Operation, Parameter, Position, Requirement, Signature, Types, Var,
};
use conjure_cp_core::ast::{DeclarationKind, Field, Name, ReturnType as R, Typeable};
use tree_sitter::Node;

/// Instantiate only the type variables at this call site.
pub(super) fn check(
    def: &Definition,
    call: Node,
    nodes: &[Node],
    actuals: &[Argument],
) -> Check<(R, Vec<R>)> {
    let mut types = Types::default();
    let (fresh, result, mut operations) = def
        .signature
        .specialise(&mut types, |i| actuals[i].position());
    for (i, arg) in actuals.iter().enumerate() {
        let formal = &def.parameters[i];
        let parameter = formal.declaration.name();
        if let Some(kind) = fresh[i].kind
            && kind != arg.kind()
        {
            return Err(error(
                nodes[i],
                format!(
                    "Parameter '{parameter}' of '{}' expects {}, got {}",
                    def.name,
                    kind.description(),
                    arg.kind().description()
                ),
            ));
        }
        let ty = arg.return_type();
        let actual = types.known(ty.clone());
        if matches!(ty, R::Matrix(_)) {
            let axes = match arg {
                Argument::Value(expr) => super::super::atom::matrix_axis_types(expr),
                Argument::Domain(d) => super::super::atom::domain_axis_types(d),
            };
            let mut matrix = actual;
            for axis in axes.unwrap_or_default() {
                let Some((C::Matrix, &[element, key])) = types.components(matrix) else {
                    break;
                };
                let label = types.known(axis);
                types.unify(key, label);
                matrix = element;
            }
        }
        // Inference may have joined a parameter with other alternatives
        // in the body. The declared input type still limits the caller.
        let accepted = formal
            .annotation
            .as_ref()
            .is_none_or(|domain| accepts_parameter(domain.return_type(), ty.clone()))
            && types.argument(fresh[i].ty, actual);
        if !accepted {
            return Err(error(
                nodes[i],
                format!(
                    "Type error in argument '{parameter}' of '{}': expected {}, got {ty}",
                    def.name,
                    formal
                        .annotation
                        .as_ref()
                        .map(|d| d.return_type().to_string())
                        .unwrap_or_else(|| types.expected(fresh[i].ty))
                ),
            ));
        }
    }
    for (i, param) in fresh.iter().enumerate() {
        let Some(member) = param.member else { continue };
        let valid = match &actuals[i] {
            Argument::Domain(_) => types.unify(param.ty, member),
            Argument::Value(_) => {
                types.require(param.ty, Requirement::Collection)
                    && super::super::expression::accepts_member(
                        &types.get(param.ty),
                        &types.get(member),
                    )
            }
        };
        if !valid {
            return Err(error(
                nodes[i],
                format!(
                    "In application of '{}': cannot test membership of {} in {}",
                    def.name,
                    types.get(member),
                    types.get(param.ty)
                ),
            ));
        }
    }
    types
        .resolve_operations(&mut operations)
        .map_err(|message| error(call, format!("In application of '{}': {message}", def.name)))?;
    Ok((types.get(result), types.axes(result)))
}

/// Resolve the definition and collect the type requirements imposed by its uses.
pub(super) fn signature(
    ctx: &ParseContext,
    name: &Name,
    parameters: &[Formal],
    body: Node,
    annotation: Option<(Node, Node)>,
) -> Check<Signature> {
    let mut types = Types::default();
    let variables = parameters
        .iter()
        .map(|_| Parameter {
            kind: None,
            ty: types.fresh(),
            member: None,
        })
        .collect();
    let mut check = Inference {
        ctx,
        name,
        parameters,
        locals: parameters
            .iter()
            .enumerate()
            .map(|(i, p)| (p.name.clone(), Local::Parameter(i)))
            .collect(),
        formals: variables,
        operations: Vec::new(),
        types,
    };
    let mut variant_inputs = Vec::new();
    for (i, formal) in parameters.iter().enumerate() {
        if let Some(ty) = formal.annotation() {
            check.require_kind(i, Kind::Value, formal.node)?;
            let expected = check.domain_type(ty, true)?;
            check.types.mark_parameter(expected);
            if let Some(input) = check.types.variant_input(expected) {
                variant_inputs.push((i, input));
            }
            check.same(expected, check.formals[i].ty, ty)?;
        }
    }
    let annotation = if let Some((_, node)) = annotation {
        let expected = check.domain_type(node, true)?;
        Some((expected, node))
    } else {
        None
    };
    let result = if body.kind() == "domain" {
        check.domain(body)?
    } else {
        check.value(body)?
    };
    if let Some((expected, annotation)) = annotation {
        check.annotated(expected, result, annotation)?;
    }
    // Later operands can determine an earlier lookup's target type.
    check.resolve_operations(body)?;
    for (i, formal) in parameters.iter().enumerate() {
        let param = check.formals[i];
        if let (Some(kind), Some(member)) = (param.kind, param.member) {
            check.membership(member, param.ty, kind, formal.node)?;
            check.formals[i].member = None;
        }
    }
    for (i, input) in variant_inputs {
        check.formals[i].ty = input;
    }
    Ok(Signature::new(
        check.types,
        check.formals,
        result,
        check.operations,
    ))
}

struct Inference<'a, 'tree> {
    ctx: &'a ParseContext<'tree>,
    name: &'a Name,
    parameters: &'a [Formal<'tree>],
    locals: Vec<(Name, Local)>,
    formals: Vec<Parameter>,
    operations: Vec<Operation>,
    types: Types,
}

fn inner(node: Node) -> Check<Node> {
    named_children(&node)
        .find(|n| !n.is_extra())
        .ok_or_else(|| error(node, "Missing expression or domain"))
}

fn index_position(ctx: &ParseContext, locals: &[(Name, Local)], node: Node) -> Position {
    let text = &ctx.source_code[node.byte_range()];
    if let Ok(n) = text.parse() {
        return Position::Literal(n);
    }
    let name = Name::user(text);
    if let Some(Local::Parameter(i)) = Local::lookup(locals, &name) {
        return Position::Parameter(i);
    }
    Position::Dynamic
}

impl Inference<'_, '_> {
    fn name(&self, node: Node) -> Name {
        Name::user(&self.ctx.source_code[node.byte_range()])
    }

    fn same(&mut self, expected: Var, actual: Var, at: Node) -> Check<()> {
        if self.types.unify(expected, actual) {
            Ok(())
        } else {
            self.mismatch(expected, actual, at)
        }
    }

    fn mismatch(&self, expected: Var, actual: Var, at: Node) -> Check<()> {
        let reason = if self.types.recursive(expected, actual) {
            "a type cannot contain itself".to_string()
        } else {
            format!(
                "expected {}, got {}",
                self.types.expected(expected),
                self.types.get(actual)
            )
        };
        Err(error(
            at,
            format!("Type error in definition of '{}': {reason}", self.name),
        ))
    }

    fn annotated(&mut self, expected: Var, actual: Var, at: Node) -> Check<()> {
        if !type_accepts(&self.types.get(expected), &self.types.get(actual)) {
            return self.mismatch(expected, actual, at);
        }
        self.same(expected, actual, at)
    }

    fn expect(&mut self, node: Node, expected: R) -> Check<Var> {
        let actual = self.value(node)?;
        let expected = self.types.known(expected);
        self.same(expected, actual, node)?;
        Ok(actual)
    }

    fn require_kind(&mut self, i: usize, kind: Kind, at: Node) -> Check<()> {
        if let Some(old) = self.formals[i].kind
            && old != kind
        {
            return Err(error(
                at,
                format!(
                    "Parameter '{}' of '{}' is used as both a value and a domain",
                    self.parameters[i].name, self.name
                ),
            ));
        }
        self.formals[i].kind = Some(kind);
        Ok(())
    }

    fn local(&self, name: &Name) -> Option<Local> {
        Local::lookup(&self.locals, name)
    }

    fn lookup_member(&mut self, tag: Node) -> Option<(Member, Var)> {
        let name = self.name(tag);
        Member::in_scope(self.ctx, &mut self.types, &self.locals, &name)
    }

    fn payload(&mut self, member: &Member, ty: Var, value: Var, at: Node) -> Check<()> {
        member.check_payload(&self.types.get(value), at)?;
        let expected = self
            .types
            .field(ty, &member.field().name)
            .expect("declaring type");
        if matches!(self.types.get(expected), R::Variant(_)) {
            self.types.mark_parameter(expected);
            if !self.types.argument(expected, value) {
                return self.mismatch(expected, value, at);
            }
            return Ok(());
        }
        self.same(expected, value, at)
    }

    fn constructor(&mut self, node: Node, (ctor, ty): (Member, Var)) -> Check<Var> {
        let arg = ctor.argument(node)?;
        if let Some(arg) = arg {
            let value = self.argument(arg, Some(Kind::Value), false)?;
            self.payload(&ctor, ty, value, arg)?;
        }
        let name = ctor.field().name.clone();
        let value = self.types.field(ty, &name).expect("declared alternative");
        Ok(self.types.named_fields(vec![Field { name, value }], true))
    }

    fn reference(&mut self, node: Node, expected: Option<Kind>) -> Check<Var> {
        let name = self.name(node);
        let local = self.local(&name);
        let (kind, var) = if let Some(Local::Value(v)) = local {
            (Kind::Value, v)
        } else if let Some(Local::Parameter(i)) = local {
            if let Some(kind) = expected {
                self.require_kind(i, kind, node)?;
            }
            return Ok(self.formals[i].ty);
        } else if expected != Some(Kind::Domain)
            && let Some(ctor) = self.lookup_member(node).filter(|(m, _)| m.is_variant())
        {
            return self.constructor(node, ctor);
        } else if let Some(Local::Member(_)) = local {
            return Err(error(
                node,
                format!(
                    "'{name}' is a field, not a {}",
                    expected.unwrap_or(Kind::Value).description()
                ),
            ));
        } else if let Some(decl) = self.ctx.declaration(node) {
            let kind = match &*decl.kind() {
                DeclarationKind::DomainLetting(_)
                | DeclarationKind::EnumeratedType(_)
                | DeclarationKind::UnnamedType(_) => Kind::Domain,
                _ => Kind::Value,
            };
            let ty = decl.return_type();
            (kind, self.types.known(ty))
        } else if let Some(def) = self.ctx.definition(node) {
            return Err(Box::new(def.requires_arguments(node)));
        } else if name == *self.name {
            return Err(error(node, format!("Recursive definition of '{name}'")));
        } else {
            return Err(error(
                node,
                format!("The identifier '{name}' is not defined"),
            ));
        };
        if let Some(required) = expected
            && kind != required
        {
            return Err(error(
                node,
                format!(
                    "Expected {}, got {} '{name}'",
                    required.description(),
                    kind.description()
                ),
            ));
        }
        Ok(var)
    }

    /// Resolve an argument whose kind may be selected by the caller.
    fn argument(&mut self, node: Node, required: Option<Kind>, membership: bool) -> Check<Var> {
        let node = if node.kind() == "atom" {
            inner(node)?
        } else {
            node
        };
        if node.kind() == "identifier" {
            return self.reference(node, required);
        }
        if matches!(node.kind(), "apply_expr" | "enum_domain") {
            return self.application(node, required);
        }
        if required != Some(Kind::Domain)
            && !membership
            && let Some(literal) = super::ambiguous_literal(node)
        {
            return Ok(self.types.known(match literal.kind() {
                "tuple_domain" => R::Tuple(Vec::new()),
                "record_domain" => R::Record(Vec::new()),
                _ => return self.named_literal(literal, true),
            }));
        }
        let domain = matches!(
            node.kind(),
            "membership_domain" | "domain" | "annotation_domain"
        ) || (node.kind() == "tuple"
            && (required == Some(Kind::Domain)
                || membership
                || required.is_none() && self.tuple_domain(node)));
        match (domain, required) {
            (true, Some(Kind::Value)) => Err(error(node, "Expected a value, got a domain")),
            (false, Some(Kind::Domain)) => Err(error(node, "Expected a domain, got a value")),
            (true, _) => self.domain(node),
            _ => self.value(node),
        }
    }

    // The grammar also accepts (D,D) as a tuple literal. Resolve its first
    // component in the scope of this definition, respecting shadowing.
    fn tuple_domain(&self, node: Node) -> bool {
        let Ok(mut first) = inner(node) else {
            return false;
        };
        if first.kind() == "atom"
            && let Ok(value) = inner(first)
        {
            first = value;
        }
        if first.kind() == "tuple" {
            return self.tuple_domain(first);
        }
        let name = self.name(first.child_by_field_name("function").unwrap_or(first));
        match self.local(&name) {
            Some(Local::Parameter(i)) => self.formals[i].kind == Some(Kind::Domain),
            Some(_) => false,
            None => super::domain_argument(self.ctx, first, false).is_some(),
        }
    }

    fn application(&mut self, node: Node, required: Option<Kind>) -> Check<Var> {
        let callee = field(node, "function")?;
        let name = self.name(callee);
        if callee.kind() == "identifier"
            && node.kind() == "apply_expr"
            && required != Some(Kind::Domain)
            && (name != *self.name || self.local(&name).is_some())
            && let Some(ctor) = self.lookup_member(callee).filter(|(m, _)| m.is_variant())
        {
            return self.constructor(node, ctor);
        }
        if callee.kind() == "identifier" && self.local(&name).is_none() {
            if let Some(def) = self.ctx.definition(callee) {
                if let Some(kind) = required
                    && def.is_domain() != (kind == Kind::Domain)
                {
                    return Err(error(
                        node,
                        format!(
                            "Expected {}, got an application of '{name}'",
                            kind.description()
                        ),
                    ));
                }
                let args = def.match_arguments(self.ctx.source_code, node)?;
                let sig = &def.signature;
                let (fresh, result, operations) = sig.specialise(&mut self.types, |i| {
                    index_position(self.ctx, &self.locals, args[i])
                });
                for ((param, formal), arg) in fresh.iter().zip(&def.parameters).zip(args) {
                    let actual = self.argument(arg, param.kind, param.member.is_some())?;
                    if let Some(domain) = &formal.annotation
                        && !accepts_parameter(domain.return_type(), self.types.get(actual))
                    {
                        let declared = self.types.known(domain.return_type());
                        self.mismatch(declared, actual, arg)?;
                    }
                    if !self
                        .types
                        .forward_argument(param.ty, actual, &mut self.operations)
                    {
                        self.mismatch(param.ty, actual, arg)?;
                    }
                    if let Some(member) = param.member {
                        self.require_member(member, actual, arg)?;
                    }
                }
                if !operations.is_empty() {
                    self.operations.extend(operations);
                    self.resolve_operations(node)?;
                }
                return Ok(result);
            }
            if let Some(decl) = self.ctx.declaration(callee)
                && decl.as_enumerated_type().is_some()
            {
                if required == Some(Kind::Value) {
                    return Err(error(
                        node,
                        format!("'{name}' is an enumerated type, not a function"),
                    ));
                }
                let ty = self.reference(callee, Some(Kind::Domain))?;
                if node.child_by_field_name("argument").is_none() {
                    return Err(error(
                        node,
                        "Expected one or more enumerated values or ranges",
                    ));
                }
                for arg in node.children_by_field_name("argument", &mut node.walk()) {
                    if arg.kind() == "named_argument" {
                        return Err(error(
                            arg,
                            "Named arguments require a parameterised letting",
                        ));
                    }
                    if arg.kind() == "int_range" {
                        for bound in named_children(&arg) {
                            let value = self.value(bound)?;
                            self.same(ty, value, bound)?;
                        }
                    } else {
                        let value = self.value(arg)?;
                        self.same(ty, value, arg)?;
                    }
                }
                return Ok(ty);
            }
        }

        // An ordinary function, sequence or relation may itself be a formal.
        let function = self.value(callee)?;
        if required == Some(Kind::Domain) {
            return Err(error(node, "Expected a domain application"));
        }
        let explicit_image = matches!(node.kind(), "image_expr" | "image_set_expr");
        self.require(
            function,
            if explicit_image {
                Requirement::Image
            } else {
                Requirement::Callable
            },
            callee,
        )?;
        let mut args = Vec::new();
        let mut projection = Vec::new();
        for arg in node.children_by_field_name("argument", &mut node.walk()) {
            if arg.kind() == "named_argument" {
                return Err(error(
                    arg,
                    "Named arguments require a parameterised letting",
                ));
            }
            if arg.kind() == "int_range" {
                return Err(error(
                    arg,
                    "A range in an application requires an enumerated domain",
                ));
            }
            if !explicit_image && &self.ctx.source_code[arg.byte_range()] == "_" {
                let column = self.types.fresh();
                args.push(column);
                projection.push(column);
            } else {
                args.push(self.value(arg)?);
            }
        }
        if args.is_empty() {
            return Err(error(node, "Expected an argument"));
        }
        if !projection.is_empty() {
            let relation = self.types.construct(C::Relation, args);
            self.same(relation, function, node)?;
            return Ok(self.types.construct(C::Relation, projection));
        }
        let result = self.types.fresh();
        self.operations.push(Operation::Lookup {
            function,
            arguments: args,
            result,
        });
        if self.types.components(function).is_some() {
            self.resolve_operations(node)?;
        }
        if node.kind() == "image_set_expr" {
            Ok(self.types.construct(C::Set, vec![result]))
        } else {
            Ok(result)
        }
    }

    fn resolve_operations(&mut self, node: Node) -> Check<()> {
        self.types
            .resolve_operations(&mut self.operations)
            .map_err(|message| {
                error(
                    node,
                    format!("Type error in definition of '{}': {message}", self.name),
                )
            })
    }

    fn domain(&mut self, node: Node) -> Check<Var> {
        self.domain_type(node, false)
    }

    // Only an explicit record or variant introduces member names.
    // Referring to an earlier domain must not reintroduce its labels.
    fn domain_type(&mut self, node: Node, declare: bool) -> Check<Var> {
        let kind = node
            .kind()
            .strip_prefix("annotation_")
            .unwrap_or(node.kind());
        match kind {
            "domain" | "membership_domain" | "atom" => {
                return self.domain_type(inner(node)?, declare);
            }
            "identifier" => return self.reference(node, Some(Kind::Domain)),
            "enum_domain" | "apply_expr" => return self.application(node, Some(Kind::Domain)),
            "record_domain" | "variant_domain" => {
                return self.named_fields(node, kind == "variant_domain", declare);
            }
            "bool_domain" => return Ok(self.types.known(R::Bool)),
            "int_domain" => {
                if let Some(ranges) = node.child_by_field_name("ranges") {
                    for item in named_children(&ranges).filter(|n| !n.is_extra()) {
                        if item.kind() == "int_range" {
                            for bound in named_children(&item).filter(|n| !n.is_extra()) {
                                self.expect(bound, R::Int)?;
                            }
                        } else {
                            // A single expression may also be a collection of integers.
                            let value = self.value(item)?;
                            if ranges.named_child_count() > 1 {
                                let int = self.types.known(R::Int);
                                self.same(int, value, item)?;
                            } else {
                                self.require(value, Requirement::IntegerSource, item)?;
                            }
                        }
                    }
                }
                return Ok(self.types.known(R::Int));
            }
            _ => {}
        }

        let mut fields = Vec::new();
        for child in named_children(&node).filter(|n| !n.is_extra()) {
            match child.kind() {
                "representation_attribute" => {}
                "index_domain_list" | "relation_domain_list" => {
                    for d in named_children(&child).filter(|n| !n.is_extra()) {
                        fields.push(self.domain_type(d, declare)?);
                    }
                }
                name if name.ends_with("_attributes") => {
                    for attr in named_children(&child) {
                        if let Some(value) = attr.child_by_field_name("value")
                            && value.kind() != "identifier"
                        {
                            self.expect(value, R::Int)?;
                        }
                    }
                }
                _ => fields.push(self.domain_type(child, declare)?),
            }
        }
        let head = match kind {
            "tuple_domain" | "tuple" => C::Tuple,
            "matrix_domain" => {
                let mut element = fields
                    .pop()
                    .ok_or_else(|| error(node, "Missing matrix element domain"))?;
                for axis in fields.into_iter().rev() {
                    element = self.types.construct(C::Matrix, vec![element, axis]);
                }
                return Ok(element);
            }
            "set_domain" => C::Set,
            "mset_domain" => C::MSet,
            "sequence_domain" => C::Sequence,
            "function_domain" => C::Function,
            "relation_domain" => C::Relation,
            "partition_domain" => C::Partition,
            "permutation_domain" => C::Permutation,
            _ => return Ok(self.types.fresh()),
        };
        Ok(self.types.construct(head, fields))
    }

    fn named_literal(&mut self, node: Node, variant: bool) -> Check<Var> {
        let actual = self.named_fields(node, variant, false)?;
        // Resolve each name separately. A field can occur in several
        // record shapes. The literal parser verifies the complete shape.
        for name in named_children(&node).filter_map(|entry| entry.child_by_field_name("name")) {
            let Some((member, owner)) = self
                .lookup_member(name)
                .filter(|(m, _)| m.is_variant() == variant)
            else {
                let kind = if variant {
                    "variant alternative"
                } else {
                    "record field"
                };
                return Err(error(name, format!("Unknown {kind} '{}'", self.name(name))));
            };
            let payload = self
                .types
                .field(actual, &member.field().name)
                .expect("literal field");
            self.payload(&member, owner, payload, node)?;
        }
        Ok(actual)
    }

    fn named_fields(&mut self, node: Node, variant: bool, declare: bool) -> Check<Var> {
        let mut fields = Vec::new();
        for entry in named_children(&node)
            .filter(|n| !n.is_extra() && n.kind() != "representation_attribute")
        {
            let name = self.name(field(entry, "name")?);
            let value = if entry.kind() == "unit_variant" {
                self.types.construct(C::Tuple, Vec::new())
            } else if let Some(domain) = entry.child_by_field_name("domain") {
                self.domain_type(domain, declare)?
            } else {
                self.value(field(entry, "value")?)?
            };
            fields.push(Field { name, value });
        }
        let ty = self.types.named_fields(fields, variant);
        if declare {
            for name in named_children(&node).filter_map(|entry| entry.child_by_field_name("name"))
            {
                self.locals.push((self.name(name), Local::Member(ty)));
            }
        }
        Ok(ty)
    }

    // Use the same key and value variables as an application. In particular
    // a sequence has integer keys even in a generic definition of defined(f).
    fn function_operator(&mut self, node: Node) -> Check<Var> {
        let function = self.value(field(node, "function")?)?;
        if matches!(node.kind(), "to_set_expr" | "to_mset_expr") {
            let (required, head) = if node.kind() == "to_set_expr" {
                (Requirement::ToSet, C::Set)
            } else {
                (Requirement::ToMSet, C::MSet)
            };
            self.require(function, required, node)?;
            let element = self.types.fresh();
            self.operations.push(Operation::Element {
                source: function,
                element,
                generator: true,
            });
            self.resolve_operations(node)?;
            return Ok(self.types.construct(head, vec![element]));
        }
        let key = self.types.fresh();
        let value = self.types.fresh();
        if matches!(node.kind(), "restrict_expr" | "to_relation_expr") {
            let ty = self.types.construct(C::Function, vec![key, value]);
            self.same(ty, function, node)?;
            if let Some(d) = node.child_by_field_name("domain") {
                let domain = self.domain(d)?;
                self.same(key, domain, d)?;
                return Ok(function);
            }
            return Ok(self.types.construct(C::Relation, vec![key, value]));
        }
        self.require(function, Requirement::FunctionOrSequence, node)?;
        self.operations.push(Operation::Lookup {
            function,
            arguments: vec![key],
            result: value,
        });
        if let Some(arg) = node.child_by_field_name("argument") {
            let target = self.value(arg)?;
            self.same(value, target, arg)?;
        }
        self.resolve_operations(node)?;
        let element = if node.kind() == "range_expr" {
            value
        } else {
            key
        };
        Ok(self.types.construct(C::Set, vec![element]))
    }

    fn partition_operator(&mut self, node: Node) -> Check<Var> {
        let source = self.value(field(node, "partition")?)?;
        let element = self.types.fresh();
        let partition = self.types.construct(C::Partition, vec![element]);
        self.same(partition, source, node)?;
        let part = self.types.construct(C::Set, vec![element]);
        if let Some(elements) = node.child_by_field_name("elements") {
            let set = self.value(elements)?;
            self.same(part, set, elements)?;
            return Ok(self.types.known(R::Bool));
        }
        if let Some(arg) = node.child_by_field_name("element") {
            let target = self.value(arg)?;
            self.same(element, target, arg)?;
        }
        if node.kind() == "parts_expr" {
            return Ok(self.types.construct(C::Set, vec![part]));
        }
        Ok(part)
    }

    fn value(&mut self, node: Node) -> Check<Var> {
        let ty = match node.kind() {
            "atom" | "comparison_expr" | "annotation_expr" | "annotation_subject"
            | "sub_atom_expr" | "sub_arith_expr" | "sub_bool_expr" => {
                return self.value(inner(node)?);
            }
            "identifier" => return self.reference(node, Some(Kind::Value)),
            "from_solution" => return self.reference(field(node, "variable")?, Some(Kind::Value)),
            "constant" => {
                if inner(node)?.kind() == "integer" {
                    R::Int
                } else {
                    R::Bool
                }
            }
            "apply_expr" | "image_expr" | "image_set_expr" => {
                return self.application(node, Some(Kind::Value));
            }
            "enum_operator" => {
                let arg = self.value(field(node, "argument")?)?;
                self.require(arg, Requirement::EnumMember, node)?;
                return Ok(arg);
            }
            "defined_expr" | "range_expr" | "pre_image_expr" | "to_set_expr" | "to_mset_expr"
            | "to_relation_expr" | "restrict_expr" => {
                return self.function_operator(node);
            }
            "parts_expr" | "participants_expr" | "party_expr" | "together_expr" | "apart_expr" => {
                return self.partition_operator(node);
            }
            "inverse_expr" => {
                let left = self.value(field(node, "left")?)?;
                let right = self.value(field(node, "right")?)?;
                self.require(left, Requirement::Invertible, node)?;
                self.require(right, Requirement::Invertible, node)?;
                self.operations.push(Operation::Inverse { left, right });
                self.resolve_operations(node)?;
                R::Bool
            }
            "perm_inverse_expr" | "compose_expr" => {
                let element = self.types.fresh();
                let permutation = self.types.construct(C::Permutation, vec![element]);
                for operand in named_children(&node).filter(|n| !n.is_extra()) {
                    let operand_ty = self.value(operand)?;
                    self.same(permutation, operand_ty, operand)?;
                }
                return Ok(permutation);
            }
            "bool_expr" => return self.expect(inner(node)?, R::Bool),
            "arithmetic_expr" => return self.value(inner(node)?),
            "type_annotation" | "domain_annotation" => {
                let lhs = self.value(field(node, "left")?)?;
                let key = if node.kind() == "type_annotation" {
                    "type"
                } else {
                    "domain"
                };
                let rhs = self.domain(field(node, key)?)?;
                self.annotated(rhs, lhs, node)?;
                return Ok(rhs);
            }
            "and_expr" | "or_expr" | "iff_expr" | "implication" => {
                self.expect(field(node, "left")?, R::Bool)?;
                self.expect(field(node, "right")?, R::Bool)?;
                R::Bool
            }
            "not_expr" | "toInt_expr" => {
                self.expect(field(node, "expression")?, R::Bool)?;
                if node.kind() == "not_expr" {
                    R::Bool
                } else {
                    R::Int
                }
            }
            "negative_expr" | "factorial_expr" => {
                self.expect(field(node, "expression")?, R::Int)?;
                R::Int
            }
            "abs_value" => {
                let operand = self.value(field(node, "expression")?)?;
                self.require(operand, Requirement::Cardinality, node)?;
                R::Int
            }
            "list_combining_expr_arith" | "list_combining_expr_bool" => {
                let collection = self.value(field(node, "arg")?)?;
                if node.kind() == "list_combining_expr_bool" {
                    self.require(collection, Requirement::BooleanAggregate, node)?;
                    R::Bool
                } else {
                    self.require(collection, Requirement::IntegerAggregate, node)?;
                    R::Int
                }
            }
            "freq_expr" => {
                let entry = self.value(field(node, "member")?)?;
                let collection = self.value(field(node, "multiset")?)?;
                let expected = self.types.construct(C::MSet, vec![entry]);
                self.same(expected, collection, node)?;
                R::Int
            }
            "active_expr" => {
                let value = self.value(field(node, "variant")?)?;
                self.require(value, Requirement::Variant, node)?;
                if self.types.get(value) == R::Unknown {
                    let tag = field(node, "name")?;
                    let (_, ty) = self
                        .lookup_member(tag)
                        .filter(|(m, _)| m.is_variant())
                        .ok_or_else(|| {
                            error(tag, format!("Unknown alternative '{}'", self.name(tag)))
                        })?;
                    self.same(ty, value, tag)?;
                }
                R::Bool
            }
            "flatten" => {
                let matrix =
                    self.expect(field(node, "expression")?, R::Matrix(Box::new(R::Unknown)))?;
                let depth = node
                    .child_by_field_name("depth")
                    .and_then(|n| self.ctx.source_code[n.byte_range()].parse::<u32>().ok())
                    .map(|n| n as usize);
                if depth == Some(0) {
                    return Ok(matrix);
                }
                let element = self.types.fresh();
                let index = self.types.known(R::Int);
                self.operations.push(Operation::Flatten {
                    matrix,
                    depth,
                    element,
                });
                self.resolve_operations(node)?;
                return Ok(self.types.construct(C::Matrix, vec![element, index]));
            }
            "all_different_comparison" => {
                self.expect(field(node, "arg")?, R::Matrix(Box::new(R::Unknown)))?;
                R::Bool
            }
            "sum_expr" | "product_expr" | "exponent" => {
                let op = field(node, "operator")?;
                if &self.ctx.source_code[op.byte_range()] == "-" {
                    // Subtraction and set difference have the same spelling.
                    let left = self.value(field(node, "left")?)?;
                    let right = self.value(field(node, "right")?)?;
                    self.same(left, right, node)?;
                    self.require(left, Requirement::Difference, node)?;
                    return Ok(left);
                }
                self.expect(field(node, "left")?, R::Int)?;
                self.expect(field(node, "right")?, R::Int)?;
                R::Int
            }
            "arithmetic_comparison"
            | "equality_comparison"
            | "set_comparison"
            | "sequence_comparison"
            | "set_operation" => {
                let left = self.value(field(node, "left")?)?;
                let right = field(node, "right")?;
                if field(node, "operator")?.kind() == "in" {
                    let source = self.argument(right, None, true)?;
                    self.require_member(left, source, right)?;
                } else {
                    let other = self.value(right)?;
                    self.same(left, other, right)?;
                    if matches!(node.kind(), "set_operation" | "set_comparison") {
                        self.require(left, Requirement::SetOperation, node)?;
                    }
                    if node.kind() == "sequence_comparison" {
                        let element = self.types.fresh();
                        let sequence = self.types.construct(C::Sequence, vec![element]);
                        self.same(sequence, left, node)?;
                    }
                    if node.kind() == "set_operation" {
                        return Ok(left);
                    }
                }
                R::Bool
            }
            "if_expr" => {
                self.expect(field(node, "condition")?, R::Bool)?;
                let yes = self.value(field(node, "consequence")?)?;
                let no = self.value(field(node, "alternative")?)?;
                self.same(yes, no, node)?;
                return Ok(yes);
            }
            "match_expr" => {
                use crate::parser::matching;
                let subject = self.value(field(node, "subject")?)?;
                let result = self.types.fresh();
                for arm in named_children(&node).filter(|n| n.kind() == "match_arm") {
                    let original = self.locals.len();
                    let at = field(arm, "pattern")?;
                    let (pattern, _) = matching::pattern(
                        self.ctx,
                        &self.locals,
                        at,
                        &[],
                        matching::Head::Alternative,
                    )?;
                    let names = matching::bindings(
                        self.ctx,
                        &self.locals,
                        &pattern,
                        subject,
                        &mut self.types,
                        &mut self.operations,
                        at,
                    )?;
                    self.locals
                        .extend(names.into_iter().map(|(name, ty)| (name, Local::Value(ty))));
                    if let Some(test) = matching::guard(arm) {
                        self.expect(test, R::Bool)?;
                    }
                    let body = self.value(field(arm, "body")?)?;
                    self.same(result, body, arm)?;
                    self.locals.truncate(original);
                }
                return Ok(result);
            }
            "catch_undefined_expr" => {
                let value = self.value(field(node, "expression")?)?;
                let default = self.value(field(node, "default")?)?;
                self.same(value, default, node)?;
                return Ok(value);
            }
            "record" | "variant" => return self.named_literal(node, node.kind() == "variant"),
            "partition_literal" | "permutation_literal" => {
                let element = self.types.fresh();
                for group in named_children(&node).filter(|n| !n.is_extra()) {
                    for item in named_children(&group).filter(|n| !n.is_extra()) {
                        let value = self.value(item)?;
                        self.same(element, value, item)?;
                    }
                }
                let head = if node.kind() == "partition_literal" {
                    C::Partition
                } else {
                    C::Permutation
                };
                return Ok(self.types.construct(head, vec![element]));
            }
            "relation_literal" => {
                let row = self.types.fresh();
                for tuple in named_children(&node).filter(|n| !n.is_extra()) {
                    let next = self.value(tuple)?;
                    self.same(row, next, tuple)?;
                }
                if let Some((C::Tuple, columns)) = self.types.components(row) {
                    return Ok(self.types.construct(C::Relation, columns.to_vec()));
                }
                R::Relation(vec![R::Unknown])
            }
            "function_literal" => {
                let key = self.types.fresh();
                let value = self.types.fresh();
                for pair in named_children(&node).filter(|n| !n.is_extra()) {
                    let k = self.value(field(pair, "key")?)?;
                    let v = self.value(field(pair, "value")?)?;
                    self.same(key, k, pair)?;
                    self.same(value, v, pair)?;
                }
                return Ok(self.types.construct(C::Function, vec![key, value]));
            }
            "tuple"
            | "function_literal_pair"
            | "relation_literal_tuple"
            | "permutation_literal_cycle" => {
                let fields = named_children(&node)
                    .filter(|n| !n.is_extra())
                    .map(|n| self.value(n))
                    .collect::<Check<_>>()?;
                return Ok(self.types.construct(C::Tuple, fields));
            }
            "matrix" | "sequence_literal" | "set_literal" | "mset_literal" => {
                let element = self.types.fresh();
                let axis = node.child_by_field_name("domain");
                let mut index = self.types.known(R::Int);
                for item in named_children(&node).filter(|n| !n.is_extra()) {
                    if Some(item) == axis {
                        index = self.domain(item)?;
                    } else {
                        let value = self.value(item)?;
                        self.same(element, value, item)?;
                    }
                }
                let head = match node.kind() {
                    "matrix" => return Ok(self.types.construct(C::Matrix, vec![element, index])),
                    "sequence_literal" => C::Sequence,
                    "set_literal" => C::Set,
                    _ => C::MSet,
                };
                return Ok(self.types.construct(head, vec![element]));
            }
            "comprehension" | "quantifier_expr" | "aggregate_expr" => {
                let previous = self.locals.len();
                let result = self.comprehension(node);
                self.locals.truncate(previous);
                return result;
            }
            "index_or_slice" => return self.index(node),
            // Other built-ins resolve all operands now. Their concrete
            // overloads are checked by the normal expression parser.
            _ => {
                for child in named_children(&node).filter(|n| !n.is_extra()) {
                    if node.child_by_field_name("name") == Some(child)
                        || node.child_by_field_name("operator") == Some(child)
                    {
                        continue;
                    }
                    if child.kind() == "domain" {
                        self.domain(child)?;
                    } else {
                        self.value(child)?;
                    }
                }
                match node.kind() {
                    "element_id" => R::Int,
                    "table"
                    | "short_table"
                    | "negative_table"
                    | "all_different_except_comparison"
                    | "global_cardinality_comparison"
                    | "attribute_as_constraint_expr" => R::Bool,
                    _ => R::Unknown,
                }
            }
        };
        Ok(self.types.known(ty))
    }

    fn index(&mut self, node: Node) -> Check<Var> {
        let mut collection = self.value(field(node, "collection")?)?;
        self.require(collection, Requirement::Indexable, node)?;
        let indices = node.child_by_field_name("indices");
        let mut selectors = indices
            .iter()
            .flat_map(named_children)
            .filter(|n| !n.is_extra())
            .peekable();
        let selection = node.child_by_field_name("selection");
        let first = selection
            .or_else(|| selectors.peek().copied())
            .ok_or_else(|| error(node, "Missing index"))?;
        let name = Name::user(self.ctx.source_code[first.byte_range()].trim_start_matches('.'));
        let ty = self.types.get(collection);
        // Both r.v and r[v] select the field v. An unbound name in the
        // latter spelling can only be a label, never a caller's variable.
        let member = (ty == R::Unknown)
            .then(|| Member::in_scope(self.ctx, &mut self.types, &self.locals, &name))
            .flatten();
        let label = selection.is_some()
            || matches!(ty, R::Record(_) | R::Variant(_))
            || (member.is_some() && first.child_by_field_name("variable").is_some());
        if label {
            let result = if ty == R::Unknown {
                let Some((member, owner)) = member else {
                    return Err(error(first, format!("Unknown field '{name}'")));
                };
                if member.is_variant() {
                    self.same(owner, collection, first)?;
                } else {
                    self.require(collection, Requirement::Record, first)?;
                }
                self.types.field(owner, &name).expect("declared field")
            } else {
                self.types.fresh()
            };
            self.require(collection, Requirement::NamedFields, first)?;
            if selection.is_none() {
                selectors.next();
            }
            // Even an alternative known to be inactive has a payload type.
            if matches!(ty, R::Variant(_))
                && self.types.field(collection, &name).is_none()
                && let Some((member, owner)) =
                    Member::in_scope(self.ctx, &mut self.types, &self.locals, &name)
                && member.is_variant()
            {
                collection = self
                    .types
                    .field(owner, &name)
                    .expect("declared alternative");
            } else {
                self.operations.push(Operation::Field {
                    record: collection,
                    name,
                    result,
                });
                collection = result;
            }
        }
        let mut retained = 0;
        for index in selectors {
            let ty = self.value(index)?;
            if index.kind() == "int_range" {
                retained += 1;
            }
            let result = self.types.fresh();
            let position = index_position(self.ctx, &self.locals, index);
            self.operations.push(Operation::Index {
                collection,
                index: ty,
                position,
                result,
            });
            collection = result;
        }
        self.resolve_operations(node)?;
        for _ in 0..retained {
            collection = self.types.construct(C::Matrix, vec![collection]);
        }
        Ok(collection)
    }

    fn require(&mut self, var: Var, constraint: Requirement, node: Node) -> Check<()> {
        if !self.types.require(var, constraint) {
            return Err(error(
                node,
                format!(
                    "Expected {}, got {}",
                    constraint.description(),
                    self.types.expected(var)
                ),
            ));
        }
        Ok(())
    }

    fn require_member(&mut self, member: Var, source: Var, right: Node) -> Check<()> {
        let node = if right.kind() == "atom" {
            inner(right)?
        } else {
            right
        };
        let kind = match node.kind() {
            "membership_domain" | "tuple" => Kind::Domain,
            "apply_expr" | "identifier" => {
                let name = self.name(node.child_by_field_name("function").unwrap_or(node));
                if let Some(Local::Parameter(i)) = self.local(&name) {
                    if node.kind() == "identifier" {
                        if let Some(previous) = self.formals[i].member.replace(member) {
                            self.same(previous, member, right)?;
                        }
                        return Ok(());
                    }
                    Kind::Value
                } else if self.local(&name).is_none()
                    && super::domain_argument(self.ctx, node, false).is_some()
                {
                    Kind::Domain
                } else {
                    Kind::Value
                }
            }
            _ => Kind::Value,
        };
        self.membership(member, source, kind, right)
    }

    fn membership(&mut self, member: Var, source: Var, kind: Kind, node: Node) -> Check<()> {
        if kind == Kind::Domain {
            return self.same(source, member, node);
        }
        self.require(source, Requirement::Collection, node)?;
        if member == source {
            return Err(error(node, "A collection cannot contain itself"));
        }
        self.operations.push(Operation::Element {
            source,
            element: member,
            generator: false,
        });
        self.resolve_operations(node)
    }

    fn generator(&mut self, node: Node) -> Check<()> {
        use crate::parser::{comprehension::generator_heads, matching};
        let (guards, variables) = generator_heads(self.ctx, node, |callee| {
            let name = self.name(callee);
            match self.local(&name) {
                Some(Local::Member(_)) => false,
                Some(_) => true,
                None => {
                    self.ctx.declaration(callee).is_some() || self.ctx.definition(callee).is_some()
                }
            }
        });
        for guard in guards {
            self.expect(guard, R::Bool)?;
        }
        let ty = if let Some(domain) = node.child_by_field_name("domain") {
            self.domain_type(domain, true)?
        } else {
            let collection = self.value(field(node, "collection")?)?;
            self.require(collection, Requirement::Collection, node)?;
            let element = self.types.fresh();
            self.operations.push(Operation::Element {
                source: collection,
                element,
                generator: true,
            });
            self.resolve_operations(node)?;
            element
        };
        for var in variables {
            let element = self.types.get(ty);
            let head = matching::Head::generator(self.ctx, var, &element, |_| {
                self.lookup_member(var).map(|(m, _)| m)
            });
            let (pattern, _) = matching::pattern(self.ctx, &self.locals, var, &[], head)?;
            let names = matching::bindings(
                self.ctx,
                &self.locals,
                &pattern,
                ty,
                &mut self.types,
                &mut self.operations,
                var,
            )?;
            self.locals
                .extend(names.into_iter().map(|(name, ty)| (name, Local::Value(ty))));
        }
        Ok(())
    }

    fn comprehension(&mut self, node: Node) -> Check<Var> {
        let expression = field(node, "expression")?;
        if node.kind() != "comprehension" {
            self.generator(node)?;
            if let Some(guard) = node.child_by_field_name("guard") {
                self.expect(guard, R::Bool)?;
            }
            let result = if node.kind() == "aggregate_expr" {
                R::Int
            } else {
                R::Bool
            };
            return self.expect(expression, result);
        }
        for q in named_children(&node).filter(|n| !n.is_extra() && *n != expression) {
            if q.kind() == "generator" {
                self.generator(q)?;
                continue;
            }
            for guard in q
                .children_by_field_name("prefix", &mut q.walk())
                .chain(q.child_by_field_name("expression"))
            {
                self.expect(guard, R::Bool)?;
            }
            if q.kind() == "comprehension_letting" {
                let value = self.value(field(q, "value")?)?;
                let name = self.name(field(q, "name")?);
                if name != Name::user("_") {
                    self.locals.push((name, Local::Value(value)));
                }
            }
        }
        let value = self.value(expression)?;
        let head = match node.child(0).map(|n| n.kind()) {
            Some("[") => C::Matrix,
            Some("{") => C::Set,
            Some("mset") => C::MSet,
            Some("sequence") => C::Sequence,
            Some("function" | "relation") => {
                let head = if node.child(0).unwrap().kind() == "function" {
                    C::Function
                } else {
                    C::Relation
                };
                if let Some((C::Tuple, fields)) = self.types.components(value) {
                    return Ok(self.types.construct(head, fields.to_vec()));
                }
                return Ok(self.types.fresh());
            }
            Some("partition") => {
                let element = self.types.fresh();
                let part = self.types.construct(C::Set, vec![element]);
                self.same(part, value, node)?;
                return Ok(self.types.construct(C::Partition, vec![element]));
            }
            Some("permutation") => {
                let element = self.types.fresh();
                if let Some((C::Tuple, fields)) = self.types.components(value) {
                    // Unification can change the type links in the tuple.
                    let members = fields.to_vec();
                    for ty in members {
                        self.same(element, ty, node)?;
                    }
                }
                return Ok(self.types.construct(C::Permutation, vec![element]));
            }
            _ => return Ok(self.types.fresh()),
        };
        Ok(self.types.construct(head, vec![value]))
    }
}
