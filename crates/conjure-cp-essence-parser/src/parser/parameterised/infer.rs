//! Check a definition in its lexical scope. Concrete operands are checked
//! again by the normal parser when an overload (e.g. membership or lookup)
//! can only be selected after substitution.

use super::types::{Constructor as C, Requirement, Types, Var};
use super::{Argument, Binding, Check, Definition, Formal, Kind, ParseContext, error, field};
use crate::parser::atom::type_accepts;
use crate::parser::util::named_children;
use conjure_cp_core::ast::{DeclarationKind, Field, Name, ReturnType as R, Typeable};
use std::collections::BTreeMap;
use tree_sitter::Node;

#[derive(Clone, Copy)]
struct Parameter {
    kind: Option<Kind>,
    ty: Var,
    // If this is the source of a membership test, the member's type
    // constrains either the whole domain or the entries of a collection.
    member: Option<Var>,
}

/// For `f(x)`, the link between x and the result depends on whether f
/// is a function, sequence, permutation or relation. Keep it until then.
struct Lookup {
    function: Var,
    arguments: Vec<Var>,
    result: Var,
}

/// Type variables shared by the formals and result of one definition.
pub(super) struct Signature {
    types: Types,
    parameters: Vec<Parameter>,
    result: Var,
    lookups: Vec<Lookup>,
}

impl Signature {
    /// The source of a membership test can also be a collection. A tuple,
    /// record or variant in this position can only denote a domain.
    pub(super) fn expects_domain(&self, i: usize) -> bool {
        self.parameters[i].kind == Some(Kind::Domain) || self.parameters[i].member.is_some()
    }

    fn fresh_parameters(&self, mut fresh: impl FnMut(Var) -> Var) -> Vec<Parameter> {
        self.parameters
            .iter()
            .map(|p| Parameter {
                kind: p.kind,
                ty: fresh(p.ty),
                member: p.member.map(&mut fresh),
            })
            .collect()
    }

    fn specialise(&self, types: &mut Types) -> (Vec<Parameter>, Var, Vec<Lookup>) {
        let mut fresh = types.specialise(&self.types);
        let parameters = self.fresh_parameters(&mut fresh);
        let lookups = self
            .lookups
            .iter()
            .map(|lookup| Lookup {
                function: fresh(lookup.function),
                arguments: lookup.arguments.iter().copied().map(&mut fresh).collect(),
                result: fresh(lookup.result),
            })
            .collect();
        (parameters, fresh(self.result), lookups)
    }

    pub(super) fn check(
        &self,
        def: &Definition,
        nodes: &[Node],
        actuals: &[Argument],
    ) -> Check<()> {
        let mut types = Types::default();
        // The ordinary expression parser checks concrete lookups in the
        // expansion, including relation arities and projection patterns.
        let fresh = self.fresh_parameters(types.specialise(&self.types));
        for (i, arg) in actuals.iter().enumerate() {
            let parameter = &def.parameters[i].name;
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
            let actual = types.known(arg.ty());
            if !types.unify(fresh[i].ty, actual) {
                return Err(error(
                    nodes[i],
                    format!(
                        "Type error in argument '{parameter}' of '{}': expected {}, got {}",
                        def.name,
                        types.expected(fresh[i].ty),
                        arg.ty()
                    ),
                ));
            }
        }
        Ok(())
    }
}

/// Resolve the definition and collect the type requirements imposed by its uses.
pub(super) fn signature(
    ctx: &ParseContext,
    name: &Name,
    parameters: &[Formal],
    body: Node,
    annotation: Option<(Node, Node)>,
    captures: &mut BTreeMap<usize, Binding>,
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
        captures,
        locals: Vec::new(),
        formals: variables,
        lookups: Vec::new(),
        types,
    };
    for (i, formal) in parameters.iter().enumerate() {
        if let Some(ty) = formal.annotation() {
            check.require_kind(i, Kind::Value, formal.node)?;
            let expected = check.domain(ty)?;
            check.same(expected, check.formals[i].ty, ty)?;
        }
    }
    let result = if body.kind() == "domain" {
        check.domain(body)?
    } else {
        check.value(body)?
    };
    if let Some((_, annotation)) = annotation {
        let expected = check.domain(annotation)?;
        check.annotated(expected, result, annotation)?;
    }
    // Later operands can determine an earlier lookup's target type.
    check.resolve_lookups(body)?;
    for (i, formal) in parameters.iter().enumerate() {
        let param = check.formals[i];
        if let (Some(kind), Some(member)) = (param.kind, param.member) {
            check.membership(member, param.ty, kind, formal.node)?;
            check.formals[i].member = None;
        }
    }
    Ok(Signature {
        types: check.types,
        parameters: check.formals,
        result,
        lookups: check.lookups,
    })
}

struct Inference<'a, 'tree> {
    ctx: &'a ParseContext<'tree>,
    name: &'a Name,
    parameters: &'a [Formal<'tree>],
    captures: &'a mut BTreeMap<usize, Binding>,
    locals: Vec<(Name, Var)>,
    formals: Vec<Parameter>,
    lookups: Vec<Lookup>,
    types: Types,
}

fn inner(node: Node) -> Check<Node> {
    named_children(&node)
        .find(|n| !n.is_extra())
        .ok_or_else(|| error(node, "Missing expression or domain"))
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

    // Literal variants can be combined, but an explicit type restricts
    // the alternatives which may be supplied.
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

    fn local(&self, name: &Name) -> Option<Var> {
        self.locals
            .iter()
            .rev()
            .find(|(n, _)| n == name)
            .map(|(_, v)| *v)
    }

    fn reference(&mut self, node: Node, expected: Option<Kind>) -> Check<Var> {
        let name = self.name(node);
        let (kind, var) = if let Some(local) = self.local(&name) {
            (Kind::Value, local)
        } else if let Some(i) = self.parameters.iter().position(|p| p.name == name) {
            self.captures.insert(node.start_byte(), Binding::Formal(i));
            if let Some(kind) = expected {
                self.require_kind(i, kind, node)?;
            }
            return Ok(self.formals[i].ty);
        } else if let Some(decl) = self.ctx.declaration(node) {
            let kind = match &*decl.kind() {
                DeclarationKind::DomainLetting(_)
                | DeclarationKind::EnumeratedType(_)
                | DeclarationKind::UnnamedType(_) => Kind::Domain,
                _ => Kind::Value,
            };
            let ty = decl.return_type();
            self.captures
                .insert(node.start_byte(), Binding::Outer(decl));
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
                _ => return self.named_fields(literal, true),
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
        if self.local(&name).is_some() {
            return false;
        }
        if let Some(i) = self.parameters.iter().position(|p| p.name == name) {
            return self.formals[i].kind == Some(Kind::Domain);
        }
        super::domain_argument(self.ctx, first, false).is_some()
    }

    fn application(&mut self, node: Node, required: Option<Kind>) -> Check<Var> {
        let callee = field(node, "function")?;
        let name = self.name(callee);
        if callee.kind() == "identifier"
            && self.local(&name).is_none()
            && !self.parameters.iter().any(|p| p.name == name)
        {
            if let Some(def) = self.ctx.definition(callee) {
                self.captures.insert(callee.start_byte(), Binding::Letting);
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
                let (fresh, result, lookups) = sig.specialise(&mut self.types);
                for ((param, formal), arg) in fresh.iter().zip(&def.parameters).zip(args) {
                    let actual = self.argument(arg, param.kind, param.member.is_some())?;
                    if formal.annotation().is_some() {
                        self.annotated(param.ty, actual, arg)?;
                    } else {
                        self.same(param.ty, actual, arg)?;
                    }
                    if let Some(member) = param.member {
                        self.require_member(member, actual, arg)?;
                    }
                }
                if !lookups.is_empty() {
                    self.lookups.extend(lookups);
                    self.resolve_lookups(node)?;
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
        self.lookups.push(Lookup {
            function,
            arguments: args,
            result,
        });
        if self.types.components(function).is_some() {
            self.resolve_lookups(node)?;
        }
        if node.kind() == "image_set_expr" {
            Ok(self.types.construct(C::Set, vec![result]))
        } else {
            Ok(result)
        }
    }

    fn resolve_lookups(&mut self, node: Node) -> Check<()> {
        loop {
            let old = std::mem::take(&mut self.lookups);
            let count = old.len();
            for lookup in old {
                let Some((head, fields)) = self.types.components(lookup.function) else {
                    self.lookups.push(lookup);
                    continue;
                };
                let (key, value) = match (head, fields) {
                    (C::Function, &[key, value]) => (key, value),
                    (C::Permutation, &[t]) => (t, t),
                    (C::Sequence, &[value]) => (self.types.known(R::Int), value),
                    (C::Relation, fields) => {
                        let key = self.types.construct(C::Tuple, fields.to_vec());
                        (key, self.types.known(R::Bool))
                    }
                    _ => {
                        return Err(error(
                            node,
                            "Expected a function, sequence, permutation or relation",
                        ));
                    }
                };
                let actual = match lookup.arguments.as_slice() {
                    [arg] if head != C::Relation => *arg,
                    _ => self.types.construct(C::Tuple, lookup.arguments),
                };
                self.same(key, actual, node)?;
                self.same(value, lookup.result, node)?;
            }
            if self.lookups.is_empty() || self.lookups.len() == count {
                return Ok(());
            }
        }
    }

    fn domain(&mut self, node: Node) -> Check<Var> {
        let kind = node
            .kind()
            .strip_prefix("annotation_")
            .unwrap_or(node.kind());
        match kind {
            "domain" | "membership_domain" | "atom" => return self.domain(inner(node)?),
            "identifier" => return self.reference(node, Some(Kind::Domain)),
            "enum_domain" | "apply_expr" => return self.application(node, Some(Kind::Domain)),
            "record_domain" | "variant_domain" => {
                return self.named_fields(node, kind == "variant_domain");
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
                        fields.push(self.domain(d)?);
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
                _ => fields.push(self.domain(child)?),
            }
        }
        let head = match kind {
            "tuple_domain" | "tuple" => C::Tuple,
            "matrix_domain" => {
                let mut element = fields
                    .pop()
                    .ok_or_else(|| error(node, "Missing matrix element domain"))?;
                for _ in fields {
                    element = self.types.construct(C::Matrix, vec![element]);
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

    fn named_fields(&mut self, node: Node, variant: bool) -> Check<Var> {
        let mut fields = Vec::new();
        for entry in named_children(&node)
            .filter(|n| !n.is_extra() && n.kind() != "representation_attribute")
        {
            let name = self.name(field(entry, "name")?);
            let value = if entry.kind() == "unit_variant" {
                R::Tuple(Vec::new())
            } else if let Some(domain) = entry.child_by_field_name("domain") {
                let ty = self.domain(domain)?;
                self.types.get(ty)
            } else {
                let ty = self.value(field(entry, "value")?)?;
                self.types.get(ty)
            };
            fields.push(Field { name, value });
        }
        Ok(self.types.known(if variant {
            R::Variant(fields)
        } else {
            R::Record(fields)
        }))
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
                self.expect(field(node, "variant")?, R::Variant(Vec::new()))?;
                R::Bool
            }
            "flatten" => {
                self.expect(field(node, "expression")?, R::Matrix(Box::new(R::Unknown)))?;
                R::Matrix(Box::new(R::Unknown))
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
            "catch_undefined_expr" => {
                let value = self.value(field(node, "expression")?)?;
                let default = self.value(field(node, "default")?)?;
                self.same(value, default, node)?;
                return Ok(value);
            }
            "record" | "variant" => return self.named_fields(node, node.kind() == "variant"),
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
                for item in named_children(&node).filter(|n| !n.is_extra()) {
                    if Some(item) == axis {
                        self.domain(item)?;
                    } else {
                        let value = self.value(item)?;
                        self.same(element, value, item)?;
                    }
                }
                let head = match node.kind() {
                    "matrix" => C::Matrix,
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
                    "all_different_except_comparison"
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
        let label = selection.is_some()
            || matches!(ty, R::Record(_) | R::Variant(_))
            || (ty == R::Unknown
                && first.child_by_field_name("variable").is_some()
                && self.local(&name).is_none()
                && !self.parameters.iter().any(|p| p.name == name)
                && !self.ctx.is_declared(&name));
        if label {
            self.require(collection, Requirement::NamedFields, first)?;
            if selection.is_none() {
                selectors.next();
            }
            collection = if let R::Record(fields) | R::Variant(fields) = ty {
                let field = fields
                    .into_iter()
                    .find(|f| f.name == name)
                    .ok_or_else(|| error(first, format!("Unknown field '{name}'")))?;
                self.types.known(field.value)
            } else {
                self.types.fresh()
            };
        }
        let mut retained = 0;
        for index in selectors {
            self.value(index)?;
            if index.kind() == "int_range" {
                retained += 1;
            }
            collection = match self.types.components(collection) {
                Some((C::Matrix, &[element])) => element,
                _ => self.types.fresh(),
            };
        }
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
                let name = node.child_by_field_name("function").unwrap_or(node);
                match self.captures.get(&name.start_byte()) {
                    Some(Binding::Formal(i)) if node.kind() == "identifier" => {
                        if let Some(previous) = self.formals[*i].member.replace(member) {
                            self.same(previous, member, right)?;
                        }
                        return Ok(());
                    }
                    Some(Binding::Outer(d))
                        if matches!(
                            &*d.kind(),
                            DeclarationKind::DomainLetting(_)
                                | DeclarationKind::EnumeratedType(_)
                                | DeclarationKind::UnnamedType(_)
                        ) =>
                    {
                        Kind::Domain
                    }
                    Some(Binding::Letting)
                        if self.ctx.definition(name).is_some_and(|d| d.is_domain()) =>
                    {
                        Kind::Domain
                    }
                    _ => Kind::Value,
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
        if let Some(element) = self.element(source, false) {
            self.same(element, member, node)?;
        } else if member == source {
            return Err(error(node, "A collection cannot contain itself"));
        }
        Ok(())
    }

    fn element(&mut self, source: Var, generator: bool) -> Option<Var> {
        match self.types.components(source)? {
            (C::Set | C::MSet, &[t]) => Some(t),
            (C::Matrix, &[t]) if generator => Some(t),
            (C::Relation | C::Function, fields) => {
                Some(self.types.construct(C::Tuple, fields.to_vec()))
            }
            (C::Partition, &[t]) => Some(self.types.construct(C::Set, vec![t])),
            (C::Sequence, &[t]) if generator => {
                let index = self.types.known(R::Int);
                Some(self.types.construct(C::Tuple, vec![index, t]))
            }
            _ => None,
        }
    }

    fn pattern(&mut self, node: Node, ty: Var) -> Check<()> {
        match node.kind() {
            "identifier" => {
                let name = self.name(node);
                if name != Name::user("_") {
                    self.locals.push((name, ty));
                }
            }
            "tuple" => {
                let mut fields = Vec::new();
                for item in named_children(&node).filter(|n| !n.is_extra()) {
                    let field = self.types.fresh();
                    self.pattern(item, field)?;
                    fields.push(field);
                }
                let tuple = self.types.construct(C::Tuple, fields);
                self.same(tuple, ty, node)?;
            }
            "atom" => self.pattern(inner(node)?, ty)?,
            _ => return Err(error(node, "Expected a name or tuple pattern")),
        }
        Ok(())
    }

    fn generator(&mut self, node: Node, variable: &str) -> Check<()> {
        let ty = if let Some(domain) = node.child_by_field_name("domain") {
            self.domain(domain)?
        } else {
            let collection = self.value(field(node, "collection")?)?;
            self.require(collection, Requirement::Collection, node)?;
            self.element(collection, true)
                .unwrap_or_else(|| self.types.fresh())
        };
        for var in node
            .children_by_field_name("prefix", &mut node.walk())
            .chain(node.children_by_field_name(variable, &mut node.walk()))
        {
            self.pattern(var, ty)?;
        }
        Ok(())
    }

    fn comprehension(&mut self, node: Node) -> Check<Var> {
        let expression = field(node, "expression")?;
        if node.kind() != "comprehension" {
            self.generator(node, "variables")?;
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
                self.generator(q, "variable")?;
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
                self.pattern(field(q, "name")?, value)?;
            }
        }
        let value = self.value(expression)?;
        let head = match node.child(0).map(|n| n.kind()) {
            Some("[") => C::Matrix,
            Some("{") => C::Set,
            Some("mset") => C::MSet,
            Some("sequence") => C::Sequence,
            _ => return Ok(self.types.fresh()),
        };
        Ok(self.types.construct(head, vec![value]))
    }
}
