use crate::RecoverableParseError;
use crate::errors::FatalParseError;
use crate::expression::parse_expression;
use crate::field;
use crate::parser::ParseContext;
use crate::parser::domain::parse_domain;
use crate::util::{TypecheckingContext, named_children};
use conjure_cp_core::ast::ac_operators::ACOperatorKind;
use conjure_cp_core::ast::comprehension::{ComprehensionBuilder, ComprehensionKind};
use conjure_cp_core::ast::serde::HasId as _;
use conjure_cp_core::ast::{
    Atom, DeclarationPtr, DomainPtr, Expression, Literal, Metadata, Moo, Name, Reference,
    SymbolTablePtr,
};
use tree_sitter::Node;
use uniplate::Uniplate as _;

/// Collects the names a generator pattern binds, each with its index path into the generator
/// variable: `(i, _)` binds `i` at path `[1]`, and `(i, (j, k))` binds `k` at path `[2, 2]`.
///
/// Patterns are written as tuples, so an element arrives wrapped in whatever expression nodes a
/// tuple element goes through; only the identifiers at the bottom matter here.
///
/// Returns false for a pattern this cannot read, having recorded an error.
fn collect_pattern_bindings(
    ctx: &mut ParseContext,
    node: &Node,
    path: &mut Vec<i32>,
    bindings: &mut Vec<(Name, Vec<i32>)>,
) -> bool {
    match node.kind() {
        "identifier" => {
            let name = &ctx.source_code[node.start_byte()..node.end_byte()];
            // `_` names a component the pattern discards.
            if name != "_" {
                bindings.push((Name::user(name), path.clone()));
            }
            true
        }
        "tuple" => {
            for (position, element) in named_children(node).enumerate() {
                path.push(position as i32 + 1);
                let bound = collect_pattern_bindings(ctx, &element, path, bindings);
                path.pop();
                if !bound {
                    return false;
                }
            }
            true
        }
        // A tuple element is wrapped in expression nodes; unwrap to what it actually holds.
        _ => match named_children(node).collect::<Vec<_>>().as_slice() {
            [inner] => collect_pattern_bindings(ctx, inner, path, bindings),
            _ => {
                ctx.record_error(RecoverableParseError::new(
                    format!(
                        "Expected a name or `_` in a generator pattern, got '{}'",
                        &ctx.source_code[node.start_byte()..node.end_byte()]
                    ),
                    Some(node.range()),
                ));
                false
            }
        },
    }
}

/// Source names used while parsing a comprehension. Shadowed names can refer to a
/// new generator while earlier qualifiers still refer to the original declaration.
struct GeneratorBindings {
    generators: SymbolTablePtr,
    shadowing_scope: Option<SymbolTablePtr>,
    projections: Vec<(DeclarationPtr, Expression)>,
}

impl GeneratorBindings {
    /// Inherit pattern names from the surrounding comprehension.
    fn new(generators: SymbolTablePtr, outer: &ParseContext) -> Self {
        Self {
            generators,
            shadowing_scope: None,
            projections: outer.pattern_bindings.to_vec(),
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
        ctx.pattern_bindings = &self.projections;
        ctx
    }

    /// Choose a printable binding that cannot capture a name in the original source.
    fn generator_name(&self, ctx: &ParseContext, node: &Node) -> Name {
        let source = &ctx.source_code[node.byte_range()];
        let name = Name::user(source);
        if node.kind() == "tuple"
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

    fn add_generators(
        &mut self,
        ctx: &mut ParseContext,
        mut builder: ComprehensionBuilder,
        variables: &[Node],
        add: impl Fn(ComprehensionBuilder, Name) -> ComprehensionBuilder,
    ) -> Option<ComprehensionBuilder> {
        for node in variables {
            let name = self.generator_name(ctx, node);
            builder = add(builder, name.clone());
            if !self.bind_pattern(ctx, node, &name) {
                return None;
            }
        }
        Some(builder)
    }

    /// Binds the source pattern to the generator stored under `var_name`.
    ///
    /// Project tuple fields and redirect shadowed names to their fresh declarations.
    fn bind_pattern(&mut self, ctx: &mut ParseContext, var_node: &Node, var_name: &Name) -> bool {
        if var_node.kind() == "identifier"
            && *var_name == Name::user(&ctx.source_code[var_node.byte_range()])
        {
            return true;
        }

        let mut projections = Vec::new();
        if !collect_pattern_bindings(ctx, var_node, &mut Vec::new(), &mut projections) {
            return false;
        }

        let Some(generator_decl) = self.generators.read().lookup_local(var_name) else {
            ctx.record_error(RecoverableParseError::new(
                format!("Generator pattern variable {var_name} is not in scope"),
                Some(var_node.range()),
            ));
            return false;
        };

        for (name, path) in projections {
            let mut value = Expression::from(Reference::new(generator_decl.clone()));
            for index in path {
                value = Expression::UnsafeIndex(
                    Metadata::new(),
                    Moo::new(value),
                    vec![Expression::from(Literal::Int(index))],
                );
            }
            self.bind(name, value);
        }

        true
    }
}

/// Check ground generators now. Bounds that use a decision are checked after tightening.
fn parse_generator_domain(
    ctx: &mut ParseContext,
    node: Node,
) -> Result<Option<DomainPtr>, FatalParseError> {
    let Some(domain) = parse_domain(ctx, node)? else {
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

fn parse_generator(
    ctx: &mut ParseContext,
    builder: ComprehensionBuilder,
    generator_node: &Node,
    bindings: &mut GeneratorBindings,
) -> Result<Option<ComprehensionBuilder>, FatalParseError> {
    let Some(variables) = generator_variables(ctx, generator_node, "variable") else {
        return Ok(None);
    };

    if let Some(domain_node) = generator_node.child_by_field_name("domain") {
        let mut domain_ctx = bindings.context(ctx);
        let Some(var_domain) = parse_generator_domain(&mut domain_ctx, domain_node)? else {
            return Ok(None);
        };
        let modules = ctx.modules.in_scope();
        return Ok(
            bindings.add_generators(ctx, builder, &variables, |builder, name| {
                domain_generator(builder, name, &var_domain, modules)
            }),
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

fn generator_variables<'a>(
    ctx: &mut ParseContext,
    node: &Node<'a>,
    field: &str,
) -> Option<Vec<Node<'a>>> {
    let mut prefixes = node.walk();
    let mut cursor = node.walk();
    let variables = node
        .children_by_field_name("prefix", &mut prefixes)
        .chain(node.children_by_field_name(field, &mut cursor))
        .filter(|child| matches!(child.kind(), "identifier" | "tuple"))
        .collect::<Vec<_>>();

    if variables.is_empty() {
        ctx.record_error(RecoverableParseError::new(
            "Expected at least one generator variable".to_owned(),
            Some(node.range()),
        ));
        return None;
    }

    Some(variables)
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
    Ok(
        bindings.add_generators(ctx, builder, variables, |builder, name| {
            builder.expression_generator(name, collection_expr.clone())
        }),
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
        Expression::Atomic(_, Atom::Reference(reference)) => projections
            .iter()
            .find(|(decl, _)| decl.id() == reference.id())
            .map(|(_, value)| value.clone())
            .unwrap_or(expr),
        _ => expr,
    })
}

/// Parse a collection comprehension in its generator scope.
pub fn parse_comprehension(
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
            let mut guard_ctx = bindings.context(ctx);
            guard_ctx.typechecking_context = TypecheckingContext::Boolean;
            guard_ctx.inner_typechecking_context = TypecheckingContext::Unknown;
            for node in guards {
                let Some(guard) = parse_expression(&mut guard_ctx, node)? else {
                    return Ok(None);
                };
                builder = builder.guard(substitute_patterns(guard, &bindings.projections));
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

                let name = bindings.generator_name(ctx, &name_node);
                builder = builder.letting(name.clone(), value);
                if !bindings.bind_pattern(ctx, &name_node, &name) {
                    return Ok(None);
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
    let mut comprehension =
        builder.with_return_value(substitute_patterns(return_expr, &bindings.projections));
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
pub fn parse_quantifier_or_aggregate_expr(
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

    let Some(variables) = generator_variables(ctx, node, "variables") else {
        return Ok(None);
    };

    let domain_node = node.child_by_field_name("domain");
    let collection_node = node.child_by_field_name("collection");

    if domain_node.is_none() && collection_node.is_none() {
        ctx.record_error(RecoverableParseError::new(
            "Quantifier and aggregate expressions require a domain or collection".to_string(),
            Some(node.range()),
        ));
        return Ok(None);
    }

    if domain_node.is_some() && collection_node.is_some() {
        ctx.record_error(RecoverableParseError::new(
            "Quantifier and aggregate expressions cannot have both a domain and a collection"
                .to_string(),
            Some(node.range()),
        ));
        return Ok(None);
    }

    // Get the operator type
    let Some(operator_node) = field!(recover, ctx, node, "operator") else {
        return Ok(None);
    };
    let operator_str = &ctx.source_code[operator_node.start_byte()..operator_node.end_byte()];

    let (ac_operator_kind, wrapper) = match operator_str {
        "forAll" => (ACOperatorKind::And, "And"),
        "exists" => (ACOperatorKind::Or, "Or"),
        "sum" => (ACOperatorKind::Sum, "Sum"),
        // min/max are not true AC operators, but still need their own skip-operator tag so a
        // symbolic guard lowers correctly instead of silently substituting Sum's identity (0).
        "min" => (ACOperatorKind::Min, "Min"),
        "max" => (ACOperatorKind::Max, "Max"),
        _ => {
            ctx.record_error(RecoverableParseError::new(
                format!("Unknown operator: {}", operator_str),
                Some(operator_node.range()),
            ));
            return Ok(None);
        }
    };

    // Add variables as generators
    if let Some(domain_node) = domain_node {
        let saved_ctx = ctx.typechecking_context;
        let saved_inner_ctx = ctx.inner_typechecking_context;
        ctx.typechecking_context = TypecheckingContext::Unknown;
        ctx.inner_typechecking_context = TypecheckingContext::Unknown;

        let Some(domain) = parse_generator_domain(ctx, domain_node)? else {
            ctx.typechecking_context = saved_ctx;
            ctx.inner_typechecking_context = saved_inner_ctx;
            return Ok(None);
        };

        ctx.typechecking_context = saved_ctx;
        ctx.inner_typechecking_context = saved_inner_ctx;

        let modules = ctx.modules.in_scope();
        let Some(updated_builder) =
            bindings.add_generators(ctx, builder, &variables, |builder, name| {
                domain_generator(builder, name, &domain, modules)
            })
        else {
            return Ok(None);
        };
        builder = updated_builder;
    } else if let Some(collection_node) = collection_node {
        let Some(updated_builder) = add_generators_from_collection(
            ctx,
            builder,
            &variables,
            collection_node,
            &mut bindings,
        )?
        else {
            return Ok(None);
        };
        builder = updated_builder;
    }

    // A guard written between the generator and the `.`, e.g. `forAll (i, _) in s, i > 1 . ...`.
    if let Some(guard_node) = node.child_by_field_name("guard") {
        let mut guard_ctx = bindings.context(ctx);
        guard_ctx.typechecking_context = TypecheckingContext::Unknown;
        guard_ctx.inner_typechecking_context = TypecheckingContext::Unknown;
        let Some(guard) = parse_expression(&mut guard_ctx, guard_node)? else {
            return Ok(None);
        };
        builder = builder.guard(substitute_patterns(guard, &bindings.projections));
    }

    // Parse the expression (after variables are in the symbol table)
    let Some(expression_node) = field!(recover, ctx, node, "expression") else {
        return Ok(None);
    };

    // Parse with a new context using the return expression symbol table
    // Prase using the inner typechecking context
    let saved_inner_ctx = ctx.inner_typechecking_context;
    let mut expr_ctx = bindings.context(ctx);
    expr_ctx.typechecking_context = saved_inner_ctx;
    expr_ctx.inner_typechecking_context = TypecheckingContext::Unknown;
    let Some(expression) = parse_expression(&mut expr_ctx, expression_node)? else {
        return Ok(None);
    };

    // Build the comprehension
    let mut comprehension =
        builder.with_return_value(substitute_patterns(expression, &bindings.projections));
    ctx.modules.quantify_checks(checks, &comprehension);
    comprehension.skip_operator = Some(ac_operator_kind);
    let wrapped_comprehension = Expression::Comprehension(Metadata::new(), Moo::new(comprehension));

    // Wrap in the appropriate expression type
    match wrapper {
        "And" => Ok(Some(Expression::And(
            Metadata::new(),
            Moo::new(wrapped_comprehension),
        ))),
        "Or" => Ok(Some(Expression::Or(
            Metadata::new(),
            Moo::new(wrapped_comprehension),
        ))),
        "Sum" => Ok(Some(Expression::Sum(
            Metadata::new(),
            Moo::new(wrapped_comprehension),
        ))),
        "Min" => Ok(Some(Expression::Min(
            Metadata::new(),
            Moo::new(wrapped_comprehension),
        ))),
        "Max" => Ok(Some(Expression::Max(
            Metadata::new(),
            Moo::new(wrapped_comprehension),
        ))),
        _ => conjure_cp_core::bug!("unexpected quantifier or aggregate wrapper {wrapper}"),
    }
}
