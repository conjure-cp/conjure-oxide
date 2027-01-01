use crate::RecoverableParseError;
use crate::errors::FatalParseError;
use crate::expression::parse_expression;
use crate::field;
use crate::parser::ParseContext;
use crate::parser::domain::domain_definition;
use crate::parser::matching::{self, Head};
use crate::parser::members::Declaration;
use crate::util::{TypecheckingContext, named_children};
use conjure_cp_core::ast::ac_operators::ACOperatorKind;
use conjure_cp_core::ast::comprehension::{Comprehension, ComprehensionBuilder, ComprehensionKind};
use conjure_cp_core::ast::serde::HasId as _;
use conjure_cp_core::ast::{
    Atom, DeclarationPtr, DomainPtr, Expression, Metadata, Moo, Name, Reference, ReturnType,
    SymbolTablePtr, Typeable, matching::Pattern,
};
use tree_sitter::Node;
use uniplate::Uniplate as _;

/// Source names used while parsing a comprehension. Shadowed names can refer to a
/// new generator while earlier qualifiers still refer to the original declaration.
pub(super) struct GeneratorBindings {
    generators: SymbolTablePtr,
    shadowing_scope: Option<SymbolTablePtr>,
    projections: Vec<(DeclarationPtr, Expression)>,
}

impl ParseContext<'_> {
    pub(super) fn pattern_bindings(&self) -> &[(DeclarationPtr, Expression)] {
        self.generators.map_or(&[], |g| g.projections.as_slice())
    }
}

impl GeneratorBindings {
    /// Inherit pattern names from the surrounding comprehension.
    fn new(generators: SymbolTablePtr, outer: &ParseContext) -> Self {
        Self {
            generators,
            shadowing_scope: None,
            projections: outer.pattern_bindings().to_vec(),
        }
    }

    fn scope(&self) -> SymbolTablePtr {
        self.shadowing_scope
            .as_ref()
            .unwrap_or(&self.generators)
            .clone()
    }

    /// Look up names in the scope established by earlier qualifiers.
    fn context<'a>(&'a self, outer: &'a mut ParseContext) -> ParseContext<'a> {
        let mut ctx = outer.with_new_symbols(Some(self.scope()));
        ctx.generators = Some(self);
        ctx
    }

    fn finish(
        self,
        outer: &ParseContext,
        builder: ComprehensionBuilder,
        value: Expression,
    ) -> Comprehension {
        // An enclosing generator can use a temporary scope for shadowing.
        // Once its names have been substituted, the nested comprehension
        // belongs to the real scope that will be stored in the model.
        if let Some(parent) = outer.generators
            && parent.shadowing_scope.is_some()
            && parent.shadowing_scope == outer.symbols
        {
            *self.generators.write().parent_mut_unchecked() = Some(parent.generators.clone());
        }
        builder.with_return_value(substitute_patterns(value, &self.projections))
    }

    /// A qualifier can introduce both a domain's members and pattern
    /// bindings. Keep them in one scope, inside the preceding qualifiers.
    /// Ordinary generators can share the builder's table until a name
    /// needs shadowing or a member is introduced.
    fn begin_qualifier(&mut self, ctx: &mut ParseContext, members: Vec<Declaration>) {
        if self.shadowing_scope.is_some() || !members.is_empty() {
            self.shadowing_scope = Some(SymbolTablePtr::with_parent(self.scope()));
        }
        if !members.is_empty() {
            let mut local = self.context(ctx);
            local.declare_members(members);
            (ctx.members, ctx.sites) = (local.members, local.sites);
        }
    }

    /// Expose the builder's declaration in the current source scope too.
    /// An older field with this spelling may be hiding it in a parent.
    fn added(&self, name: &Name) -> DeclarationPtr {
        let decl = self
            .generators
            .read()
            .lookup_local(name)
            .expect("just inserted");
        if let Some(scope) = &self.shadowing_scope {
            scope.write().insert(decl.clone());
        }
        decl
    }

    /// Choose a printable binding that cannot capture a name in the original source.
    fn generator_name(&self, ctx: &ParseContext, node: &Node, binds_name: bool) -> Name {
        let source = &ctx.source_code[node.byte_range()];
        let name = Name::user(source);
        if !binds_name
            || source == "_"
            || self.generators.read().lookup_local(&name).is_some()
            // An expansion can refer to both a shadowed name and its new
            // binding. They must still be distinct when we print the model.
            || ctx.may_capture(*node, &name)
            || self
                .shadowing_scope
                .as_ref()
                .is_some_and(|scope| scope.read().lookup_local(&name).is_some())
        {
            loop {
                let fresh = self.generators.write().gen_sym();
                if !ctx.source_code.contains(&fresh.to_string()) && !ctx.is_declared(&fresh) {
                    return fresh;
                }
            }
        }
        name
    }

    /// Record a projection or the fresh name used for a shadowed binding.
    fn bind(&mut self, name: Name, value: Expression) {
        // Keep every generator in the AST's symbol table. Rebinding a source name
        // only changes lookup for the qualifiers and return expression still to parse.
        if self.generators.read().lookup_local(&name).is_some() && self.shadowing_scope.is_none() {
            self.shadowing_scope = Some(SymbolTablePtr::with_parent(self.generators.clone()));
        }
        let decl = DeclarationPtr::new_value_letting(name, value.clone());
        self.scope().write().update_insert(decl.clone());
        self.projections.push((decl, value));
    }

    fn guard(
        &self,
        ctx: &mut ParseContext,
        node: Node,
    ) -> Result<Option<Expression>, FatalParseError> {
        let mut inner = self.context(ctx);
        inner.typechecking_context = TypecheckingContext::Boolean;
        inner.inner_typechecking_context = TypecheckingContext::Unknown;
        Ok(parse_expression(&mut inner, node)?
            .map(|guard| substitute_patterns(guard, &self.projections)))
    }

    /// A pattern filters the generator's elements. Its names are available
    /// in subsequent qualifiers, including any bounds, and in the result.
    fn add_generators(
        &mut self,
        ctx: &mut ParseContext,
        mut builder: ComprehensionBuilder,
        variables: &[Node],
        element: ReturnType,
        members: Vec<Declaration>,
        add: impl Fn(ComprehensionBuilder, Name) -> ComprehensionBuilder,
    ) -> Result<Option<ComprehensionBuilder>, FatalParseError> {
        self.begin_qualifier(ctx, members);
        // Each qualifier introduces a scope. The names in a single
        // grouped generator are declared together.
        let mut group = std::collections::BTreeSet::new();
        for node in variables {
            let mut inner = self.context(ctx);
            let head = Head::generator(&inner, *node, &element, |name| inner.member(name).cloned());
            let Some(checked) = matching::checked_pattern(&mut inner, *node, &element, head)?
            else {
                return Ok(None);
            };
            for binding in &checked.bindings {
                let name = binding.name().clone();
                if !group.insert(name.clone())
                    || ctx.members.contains_local(&name, &Some(self.scope()))
                {
                    ctx.record_error(RecoverableParseError::new(
                        format!("'{name}' is already declared in this generator"),
                        Some(node.range()),
                    ));
                    return Ok(None);
                }
            }
            checked.record_spans(ctx);
            let name = self.generator_name(ctx, node, matches!(checked.pattern, Pattern::Bind(_)));
            builder = add(builder, name.clone());
            let declaration = self.added(&name);
            if matches!(&checked.pattern, Pattern::Bind(source) if *source == name) {
                continue;
            }
            let (guard, bindings) = checked
                .pattern
                .generator(Reference::new(declaration).into(), checked.bindings);
            if let Some(guard) = guard {
                builder = builder.guard(guard);
            }
            for (name, value) in bindings {
                self.bind(name, value);
            }
        }
        Ok(Some(builder))
    }
}

/// Check ground generators now. Bounds that use a decision are checked after tightening.
fn parse_generator_domain(
    ctx: &mut ParseContext,
    node: Node,
    members: &mut Vec<Declaration>,
) -> Result<Option<DomainPtr>, FatalParseError> {
    let Some(domain) = domain_definition(ctx, node, members)? else {
        return Ok(None);
    };
    // A parameter may force a collection to be empty. Check symbolic
    // domains after instantiation, with the decision declarations.
    if !domain.depends_on_application() && !domain.has_finite_bounds() && domain.resolve().is_ok() {
        ctx.record_error(RecoverableParseError::new(
            format!(
                "Generator domain must be finite: {}",
                &ctx.source_code[node.byte_range()]
            ),
            Some(node.range()),
        ));
        return Ok(None);
    }
    Ok(Some(domain))
}

/// A module may need each generator value before rewriting, for example
/// to determine a matrix axis. Keep the decision-dependent membership
/// condition in the enclosing model.
fn domain_generator(
    mut builder: ComprehensionBuilder,
    name: Name,
    domain: &DomainPtr,
    modules: bool,
) -> ComprehensionBuilder {
    use conjure_cp_core::domain_tightening::candidates::{IntegerBounds, integer_membership};
    if modules
        && domain.decision_dependency().is_some()
        && let Some(candidates) = IntegerBounds::default().candidates(domain)
        && let Some(ranges) = domain.as_int()
    {
        builder = builder.generator(DeclarationPtr::new_find(name.clone(), candidates));
        let ptr = builder
            .generator_symboltable()
            .read()
            .lookup_local(&name)
            .expect("just inserted");
        builder.guard(integer_membership(Reference::new(ptr).into(), ranges))
    } else {
        builder.generator(DeclarationPtr::new_find(name, domain.clone()))
    }
}

/// Before a comma, a predicate call and a variant pattern look alike.
/// In [x | p(i), A(x) <- ts], keep p(i) as a guard if p is already
/// in scope. In [x+y | A(x), A(y) <- ts], both patterns are generators.
/// Quantified expressions start with a list of generators unambiguously.
pub(super) fn generator_heads<'a>(
    ctx: &ParseContext,
    node: Node<'a>,
    known: impl Fn(Node) -> bool,
) -> (Vec<Node<'a>>, Vec<Node<'a>>) {
    let field = if node.kind() == "generator" {
        "variable"
    } else {
        "variables"
    };
    let mut heads = node
        .children_by_field_name("prefix", &mut node.walk())
        .chain(node.children_by_field_name(field, &mut node.walk()))
        .filter(|n| n.is_named() && !n.is_extra())
        .collect::<Vec<_>>();
    let mut split = 0;
    if node.kind() == "generator" && heads.len() > 1 {
        for (i, head) in heads[..heads.len() - 1].iter().enumerate() {
            let guard = match head.kind() {
                "constant" => head.child_by_field_name("integer").is_none(),
                "apply_expr" => head.child_by_field_name("function").is_some_and(|f| {
                    f.kind() != "identifier"
                        || super::keyword_checks::is_builtin_operator(
                            &ctx.source_code[f.byte_range()],
                        )
                        || known(f)
                }),
                _ => false,
            };
            if guard {
                split = i + 1;
            }
        }
    }
    let variables = heads.split_off(split);
    (heads, variables)
}

fn parse_generator(
    ctx: &mut ParseContext,
    mut builder: ComprehensionBuilder,
    generator_node: &Node,
    bindings: &mut GeneratorBindings,
) -> Result<Option<ComprehensionBuilder>, FatalParseError> {
    let current = bindings.context(ctx);
    let (guards, variables) = generator_heads(&current, *generator_node, |callee| {
        current.declaration(callee).is_some() || current.definition(callee).is_some()
    });
    if variables.is_empty() {
        ctx.record_error(RecoverableParseError::new(
            "Expected at least one generator variable".to_owned(),
            Some(generator_node.range()),
        ));
        return Ok(None);
    }
    for guard in guards {
        let Some(guard) = bindings.guard(ctx, guard)? else {
            return Ok(None);
        };
        builder = builder.guard(guard);
    }
    if let Some(domain_node) = generator_node.child_by_field_name("domain") {
        let mut domain_ctx = bindings.context(ctx);
        domain_ctx.typechecking_context = TypecheckingContext::Unknown;
        domain_ctx.inner_typechecking_context = TypecheckingContext::Unknown;
        let mut members = Vec::new();
        let Some(var_domain) = parse_generator_domain(&mut domain_ctx, domain_node, &mut members)?
        else {
            return Ok(None);
        };
        let modules = ctx.modules.in_scope();
        return bindings.add_generators(
            ctx,
            builder,
            &variables,
            var_domain.return_type(),
            members,
            |builder, name| domain_generator(builder, name, &var_domain, modules),
        );
    }

    if let Some(collection_node) = generator_node.child_by_field_name("collection") {
        return add_generators_from_collection(ctx, builder, &variables, collection_node, bindings);
    }

    ctx.record_error(RecoverableParseError::new(
        "Generator requires either a domain or collection (e.g. `i : domain` or `i <- expr`)"
            .to_string(),
        Some(generator_node.range()),
    ));
    Ok(None)
}

/// Parse the source before introducing the names it binds.
fn add_generators_from_collection(
    ctx: &mut ParseContext,
    builder: ComprehensionBuilder,
    variables: &[Node],
    collection_node: Node,
    bindings: &mut GeneratorBindings,
) -> Result<Option<ComprehensionBuilder>, FatalParseError> {
    let mut collection_ctx = bindings.context(ctx);
    collection_ctx.typechecking_context = TypecheckingContext::Unknown;
    collection_ctx.inner_typechecking_context = TypecheckingContext::Unknown;
    let Some(collection_expr) = parse_expression(&mut collection_ctx, collection_node)? else {
        return Ok(None);
    };

    let collection_expr = substitute_patterns(collection_expr, &bindings.projections);
    let element = collection_expr
        .try_return_type()
        .unwrap_or(ReturnType::Unknown)
        .generator_item();
    bindings.add_generators(
        ctx,
        builder,
        variables,
        element,
        Vec::new(),
        |builder, name| builder.expression_generator(name, collection_expr.clone()),
    )
}

/// Replace pattern names with projections. Explicit lettings keep their own declarations.
pub(super) fn substitute_patterns(
    expr: Expression,
    projections: &[(DeclarationPtr, Expression)],
) -> Expression {
    if projections.is_empty() {
        return expr;
    }

    expr.transform(&|expr| match &expr {
        Expression::LettingApplication(meta, call) => Expression::LettingApplication(
            meta.clone(),
            call.map_values(|arg| substitute_patterns(arg, projections)),
        ),
        Expression::Match(meta, subject, arms) => Expression::Match(
            meta.clone(),
            subject.clone(),
            arms.iter().map(|arm| arm.substitute(projections)).collect(),
        ),
        Expression::Atomic(_, Atom::Reference(reference)) => projections
            .iter()
            .find(|(decl, _)| decl.id() == reference.id())
            .map(|(_, value)| value.clone())
            .unwrap_or(expr),
        _ => expr,
    })
}

/// Both forms introduce declarations for a single expression. Preserve
/// outer editor links when a pattern shadows a name in the enclosing model.
pub fn parse_comprehension(
    ctx: &mut ParseContext,
    node: &Node,
) -> Result<Option<Expression>, FatalParseError> {
    let mut local = ctx.with_new_symbols(ctx.symbols.clone());
    match node.kind() {
        "comprehension" => parse_collection(&mut local, node),
        "quantifier_expr" | "aggregate_expr" => {
            parse_quantifier_or_aggregate_expr(&mut local, node)
        }
        _ => conjure_cp_core::bug!("expected a comprehension or quantified expression"),
    }
}

/// Parse a collection comprehension in its generator scope.
fn parse_collection(
    ctx: &mut ParseContext,
    node: &Node,
) -> Result<Option<Expression>, FatalParseError> {
    let kind = match node.child(0).map(|n| n.kind()) {
        Some("[") => ComprehensionKind::Matrix,
        Some("sequence") => ComprehensionKind::Sequence,
        Some("{") => ComprehensionKind::Set,
        Some("mset") => ComprehensionKind::MSet,
        Some("function") => ComprehensionKind::Function,
        Some("relation") => ComprehensionKind::Relation,
        Some("partition") => ComprehensionKind::Partition,
        Some("permutation") => ComprehensionKind::Permutation,
        _ => conjure_cp_core::bug!("grammar restricts collection constructors"),
    };
    if ctx.typechecking_context == TypecheckingContext::Set && kind != ComprehensionKind::Set {
        ctx.record_error(crate::errors::RecoverableParseError::new(
            format!(
                "Type error: {}\n\tExpected: set\n\tGot: comprehension",
                ctx.source_code[node.start_byte()..node.end_byte()].trim()
            ),
            Some(node.range()),
        ));
    }

    // Comprehensions require a symbol table passed in
    let symbols_ptr = match ctx.symbols.clone() {
        Some(s) => s,
        None => {
            ctx.record_error(RecoverableParseError::new(
                "Comprehensions require a symbol table".to_string(),
                Some(node.range()),
            ));
            return Ok(None);
        }
    };

    let checks = ctx.modules.check_count();
    let mut builder = ComprehensionBuilder::new(symbols_ptr);

    // We need to track the return expression node separately since it appears first in syntax
    // but we need to parse generators first (to get variables in scope)
    let mut return_expr_node: Option<Node> = None;

    // Resolve each qualifier before extending the scope for the next one.
    let mut bindings = GeneratorBindings::new(builder.generator_symboltable(), ctx);

    // set return expression node and parse generators/conditions
    for child in named_children(node) {
        // Bare patterns before a condition or letting are guards. Before a domain
        // or collection generator the same prefix binds variables instead.
        if matches!(child.kind(), "condition" | "comprehension_letting") {
            let mut cursor = child.walk();
            let guards = child
                .children_by_field_name("prefix", &mut cursor)
                .chain(child.child_by_field_name("expression"));
            for node in guards {
                let Some(guard) = bindings.guard(ctx, node)? else {
                    return Ok(None);
                };
                builder = builder.guard(guard);
            }
        }

        match child.kind() {
            "arithmetic_expr"
            | "bool_expr"
            | "comparison_expr"
            | "atom"
            | "function_literal_pair"
            | "relation_literal_tuple"
            | "permutation_literal_cycle" => {
                // Store the return expression node to parse later
                return_expr_node = Some(child);
            }
            "generator" => {
                let Some(updated_builder) = parse_generator(ctx, builder, &child, &mut bindings)?
                else {
                    return Ok(None);
                };
                builder = updated_builder;
            }
            "comprehension_letting" => {
                let Some(name_node) = field!(recover, ctx, child, "name") else {
                    return Ok(None);
                };
                let Some(value_node) = field!(recover, ctx, child, "value") else {
                    return Ok(None);
                };

                let mut letting_ctx = bindings.context(ctx);
                letting_ctx.typechecking_context = TypecheckingContext::Unknown;
                letting_ctx.inner_typechecking_context = TypecheckingContext::Unknown;
                let Some(value) = parse_expression(&mut letting_ctx, value_node)? else {
                    return Ok(None);
                };
                let value = substitute_patterns(value, &bindings.projections);

                bindings.begin_qualifier(ctx, Vec::new());
                let name = bindings.generator_name(ctx, &name_node, true);
                builder = builder.letting(name.clone(), value);
                let ptr = bindings.added(&name);
                let source = &ctx.source_code[name_node.byte_range()];
                if source != "_" {
                    let spelling = Name::user(source);
                    ctx.sites
                        .declare(spelling.clone(), name_node.start_position(), None);
                    if name != spelling {
                        bindings.bind(spelling, Reference::new(ptr).into());
                    }
                }
            }
            _ => {
                // Skip other nodes (like punctuation)
            }
        }
    }

    // parse the return expression
    let return_expr_node = match return_expr_node {
        Some(node) => node,
        None => {
            ctx.record_error(RecoverableParseError::new(
                "Comprehension missing return expression".to_string(),
                Some(node.range()),
            ));
            return Ok(None);
        }
    };

    // Use the return expression symbol table which already has quantified variables (as Given) and parent as parent
    // Parse using the inner typechecking context
    let saved_inner_ctx = ctx.inner_typechecking_context;
    let mut return_ctx = bindings.context(ctx);
    return_ctx.typechecking_context = saved_inner_ctx;
    return_ctx.inner_typechecking_context = TypecheckingContext::Unknown;
    let return_expr = if return_expr_node.kind() == "function_literal_pair" {
        let Some(key) = field!(recover, return_ctx, return_expr_node, "key") else {
            return Ok(None);
        };
        let Some(image) = field!(recover, return_ctx, return_expr_node, "value") else {
            return Ok(None);
        };
        let Some(key) = parse_expression(&mut return_ctx, key)? else {
            return Ok(None);
        };
        let Some(image) = parse_expression(&mut return_ctx, image)? else {
            return Ok(None);
        };
        conjure_cp_core::ast::AbstractLiteral::Tuple(vec![key, image]).into()
    } else if matches!(
        return_expr_node.kind(),
        "relation_literal_tuple" | "permutation_literal_cycle"
    ) {
        let mut fields = Vec::new();
        for node in named_children(&return_expr_node) {
            let Some(field) = parse_expression(&mut return_ctx, node)? else {
                return Ok(None);
            };
            fields.push(field);
        }
        conjure_cp_core::ast::AbstractLiteral::Tuple(fields).into()
    } else {
        let Some(value) = parse_expression(&mut return_ctx, return_expr_node)? else {
            return Ok(None);
        };
        value
    };
    let mut comprehension = bindings.finish(ctx, builder, return_expr);
    ctx.modules.quantify_checks(checks, &comprehension);
    comprehension.kind = kind;
    if matches!(
        kind,
        ComprehensionKind::Function
            | ComprehensionKind::Relation
            | ComprehensionKind::Partition
            | ComprehensionKind::Permutation
    ) && let Some(ty) = comprehension.return_expression.try_return_type()
        && let Err(message) = kind.result_type(ty)
    {
        ctx.record_error(RecoverableParseError::new(
            message.to_owned(),
            Some(return_expr_node.range()),
        ));
        return Ok(None);
    }

    Ok(Some(Expression::Comprehension(
        Metadata::new(),
        Moo::new(comprehension),
    )))
}

/// Parse comprehension-style expressions
/// - `forAll vars : domain . expr` → `And(Comprehension(...))`
/// - `sum vars : domain . expr` → `Sum(Comprehension(...))`
fn parse_quantifier_or_aggregate_expr(
    ctx: &mut ParseContext,
    node: &Node,
) -> Result<Option<Expression>, FatalParseError> {
    // A separator needs a gap on at least one side, even if the body
    // starts with punctuation and cannot be mistaken for a field name.
    if let Some(dot) = node.child_by_field_name("separator")
        && !ctx.source_code[..dot.start_byte()].ends_with(char::is_whitespace)
        && !ctx.source_code[dot.end_byte()..].starts_with(char::is_whitespace)
        && !ctx.source_code[dot.end_byte()..].starts_with('$')
    {
        ctx.record_error(super::syntax_errors::separator_error(dot.range()));
        return Ok(None);
    }

    // Quantifier and aggregate expressions require a symbol table
    let symbols_ptr = match ctx.symbols.clone() {
        Some(s) => s,
        None => {
            ctx.record_error(RecoverableParseError::new(
                "Quantifier and aggregate expressions require a symbol table".to_string(),
                Some(node.range()),
            ));
            return Ok(None);
        }
    };

    // Create the comprehension builder
    let checks = ctx.modules.check_count();
    let mut builder = ComprehensionBuilder::new(symbols_ptr);

    // Names bound by generator patterns, substituted back into everything that follows.
    let mut bindings = GeneratorBindings::new(builder.generator_symboltable(), ctx);

    // Get the operator type
    let Some(operator_node) = field!(recover, ctx, node, "operator") else {
        return Ok(None);
    };
    let operator_str = &ctx.source_code[operator_node.start_byte()..operator_node.end_byte()];

    let op = match operator_str {
        "forAll" => ACOperatorKind::And,
        "exists" => ACOperatorKind::Or,
        "sum" => ACOperatorKind::Sum,
        // min/max are not true AC operators, but still need their own skip-operator tag so a
        // symbolic guard lowers correctly instead of silently substituting Sum's identity (0).
        "min" => ACOperatorKind::Min,
        "max" => ACOperatorKind::Max,
        _ => {
            ctx.record_error(RecoverableParseError::new(
                format!("Unknown operator: {}", operator_str),
                Some(operator_node.range()),
            ));
            return Ok(None);
        }
    };

    let Some(mut builder) = parse_generator(ctx, builder, node, &mut bindings)? else {
        return Ok(None);
    };
    if let Some(guard_node) = node.child_by_field_name("guard") {
        let Some(guard) = bindings.guard(ctx, guard_node)? else {
            return Ok(None);
        };
        builder = builder.guard(guard);
    }

    // Parse the expression (after variables are in the symbol table)
    let Some(expression_node) = field!(recover, ctx, node, "expression") else {
        return Ok(None);
    };

    let saved_inner_ctx = ctx.inner_typechecking_context;
    let mut expr_ctx = bindings.context(ctx);
    expr_ctx.typechecking_context = saved_inner_ctx;
    expr_ctx.inner_typechecking_context = TypecheckingContext::Unknown;
    let Some(expression) = parse_expression(&mut expr_ctx, expression_node)? else {
        return Ok(None);
    };

    // Build the comprehension
    let mut comprehension = bindings.finish(ctx, builder, expression);
    ctx.modules.quantify_checks(checks, &comprehension);
    comprehension.skip_operator = Some(op);
    Ok(Some(op.as_expression(Expression::Comprehension(
        Metadata::new(),
        Moo::new(comprehension),
    ))))
}
