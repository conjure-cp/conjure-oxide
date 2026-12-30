module.exports = grammar ({
  name: 'essence',

  conflicts: $ => [
    // In "match [i]", look for arms before deciding whether this is an index.
    [$._match_name, $.match_expr],
    // While reading a parenthesised tuple after "in", a name can still be
    // either a field domain (including a restricted enum) or an expression.
    [$.enum_domain, $.apply_expr],
    [$.domain, $.atom],
    // "mset (size (n) ...)" can start a literal or a domain.
    [$.attribute_as_constraint_expr, $.sub_arith_expr],
    [$.attribute_as_constraint_expr, $.sub_atom_expr],
  ],

  extras: $ => [
    $.single_line_comment,
    /\s/,
    $.language_declaration
  ],

  rules: {
    // Top-level statements
    program: $ => repeat(choice(
      seq(
        // Single Essence expression.
        // Not part of Essence syntax but used to parse Essence fragments outside a full Essence file.
        "_FRAGMENT_EXPRESSION",
        commaSep1(choice(
          field("atom", $.atom),
          field("bool_expr", $.bool_expr),
          field("comparison_expr", $.comparison_expr),
          field("arithmetic_expr", $.arithmetic_expr),
          field("annotation_expr", $.annotation_expr)
        ))
      ),
      $._statement,
    )),

    _statement: $ => choice(
      $.import_statement,
      $.choice_statement,
      field("find_statement", $.find_statement),
      field("given_statement", $.given_statement),
      seq(
        field("such_that_keyword", "such that"),
        commaSep1($._constraint_expression),
      ),
      field("where_statement", $.where_statement),
      field("letting_statement", $.letting_statement),
      field("branching_statement", $.branching_statement),
      field("objective_statement", $.objective_statement),
      field("dominance_relation", $.dominance_relation),
    ),

    module_literal: $ => seq("module", "{", repeat($._statement), "}"),

    import_path: $ => /"[^"\n]+"/,

    import_statement: $ => seq(
      "import", field("path", $.import_path), "as", field("name", $.identifier)
    ),

    choice_statement: $ => seq(
      field("find_keyword", choice("findAux", "find")),
      field("name", $.identifier), "be", field("module", $.atom)
    ),

    single_line_comment: $ => token(seq('$', /.*/)),

    language_declaration: $ => token(seq("language", /.*/)),

    // Arithmetic expressions are accepted here even though a constraint must be
    // boolean, so that `such that 2 / 0` is reported by the type checker as
    // "expected bool, got int" rather than as a malformed line by the parser.
    _constraint_expression: $ => choice(
      field("bool_expr", $.bool_expr),
      field("atom", $.atom),
      field("comparison_expr", $.comparison_expr),
      field("arithmetic_expr", $.arithmetic_expr)
    ),

    branching_statement: $ => seq(
      "branching on", "[", optional(commaSep1($._constraint_expression)), "]"
    ),

    where_statement: $ => seq(
      field("where_keyword", "where"),
      commaSep1($._constraint_expression)
    ),

    //general
    constant: $ => choice(
      field("integer", $.integer),
      field("true", $.TRUE),
      field("false", $.FALSE)
    ),

    integer: $ => /[0-9]+/,

    TRUE: $ => "true",

    FALSE: $ => "false",

    identifier: $ => identifierPattern(),
    _match_name: $ => "match",

    // A selection dot touches both operands. A single immediate token
    // distinguishes `xs.p` from either `xs .p` or `xs. p` in a quantifier.
    field_selector: $ => token.immediate(seq(".", identifierPattern())),

    //meta-variable (aka template argument)
    metavar: $ => seq("&", field("identifier", $.identifier)),

    //find / findAux statements (findAux before find so the longer keyword wins)
    find_statement: $ => seq(
      field("find_keyword", choice("findAux", "find")),
      field("variable_declaration", commaSep1($.variable_declaration))
    ),

    //given statements
    given_statement: $ => seq(
      field("given_keyword", "given"),
      commaSep1(choice(
        seq(field("enum_name", $.identifier), "new", "type", "enum"),
        field("variable_declaration", $.variable_declaration)
      ))
    ),

    COLON: $ => ":",
    
    variable_declaration: $ => seq(
      field("variables", $.variable_list), 
      field("colon", $.COLON), 
      field("domain", $.domain)
    ),

    variable_list: $ => commaSep1($.identifier),

    domain: $ => choice(
      field("variable_domain", prec(-1, $.identifier)),
      field("member_domain", prec(-1, $.index_or_slice)),
      field("enum_domain", $.enum_domain),
      ...inlineDomains($)
    ),
    // A restricted enumeration and a domain letting have the same call syntax.
    enum_domain: $ => seq(
      field("function", $.identifier),
      applicationArguments($)
    ),

    bool_domain: $ => "bool",

    // `int(1..4)`, or with a representation preference first: `int(representation order, 1..4)`.
    // Attributes cannot go after the keyword as for `set (...) of`, since the parentheses already
    // hold the ranges.
    int_domain: $ => seq(
      "int",
      optional(seq(
        "(",
        choice(
          seq(
            field("representation", $.representation_attribute),
            optional(seq(",", field("ranges", $.range_list))),
          ),
          optional(field("ranges", $.range_list)),
        ),
        ")"
      ))
    ),

    representation_attribute: $ => seq(
      field("attribute", "representation"),
      field("value", $.identifier)
    ),

    range_list: $ => prec(2, commaSep1(choice($.int_range, $.atom, $.arithmetic_expr))),

    int_range: $ => seq(
      optional(field("lower", choice($.atom, $.arithmetic_expr))), 
      "..", 
      optional(field("upper", choice($.atom, $.arithmetic_expr)))
    ),

    tuple_domain: $ => choice(
      // explicit 'tuple' form: allows empty, singleton, or multi-arity
      seq(
        "tuple",
        "(",
        choice(
          seq(
            field("representation", $.representation_attribute),
            optional(seq(",", commaSep1($.domain))),
          ),
          optional(commaSep1($.domain)),
        ),
        ")"
      ),
      // parenthesized form without 'tuple' is allowed only for arity >= 2
      seq(
        "(",
        $.domain,
        ",",
        commaSep1($.domain),
        ")"
      )
    ),

    matrix_domain: $ => seq(
      "matrix",
      optional(seq("(", field("representation", $.representation_attribute), ")")),
      optional("indexed"),
      optional("by"),
      optional("indexed"),
      optional("by"),
      "[",
      field("index_domain_list", $.index_domain_list),
      "]",
      "of",
      field("value_domain", $.domain)
    ),

    // After "in", record {} and variant { None } denote domains.
    record_domain: $ => prec(1, seq(
      "record",
      optional(seq("(", field("representation", $.representation_attribute), ")")),
      "{",
      optional(commaSep1(field("name_domain_pair", $.name_domain_pair))),
      "}"
    )),

    variant_domain: $ => prec(1, seq(
      "variant",
      optional(seq("(", field("representation", $.representation_attribute), ")")),
      "{",
      commaSep1(choice(field("name_domain_pair", $.name_domain_pair), $.unit_variant)),
      "}"
    )),

    // A bare variant alternative has the empty tuple as its domain or value.
    unit_variant: $ => field("name", $.identifier),

    set_domain: $ => seq(
        "set",
        optional(seq("(", $.set_attributes, ")")),
        "of",
        field("value_domain", $.domain)
    ),

    set_attributes: $ => commaSep1($.set_attribute),

    set_attribute: $ => choice(
      seq(field("attribute", "size"), field("value", $._domain_attribute_value)),
      seq(field("attribute", "minSize"), field("value", $._domain_attribute_value)),
      seq(field("attribute", "maxSize"), field("value", $._domain_attribute_value)),
      seq(field("attribute", "representation"), field("value", $.identifier))
    ),

    // Attribute values may be expressions, e.g. `maxSize |nums|` or `maxSize n`, not only
    // literals. Note the absence of $.integer: it would be ambiguous with $.atom's constant.
    _domain_attribute_value: $ => choice($.arithmetic_expr, $.atom),

    mset_domain: $ => seq(
      "mset",
      optional(seq("(", $.mset_attributes, ")")),
      "of",
      field("value_domain", $.domain)
    ),

    mset_attributes: $ => commaSep1($.mset_attribute),

    mset_attribute: $ => choice(
      seq(field("attribute", "size"), field("value", $._domain_attribute_value)),
      seq(field("attribute", "minSize"), field("value", $._domain_attribute_value)),
      seq(field("attribute", "maxSize"), field("value", $._domain_attribute_value)),
      seq(field("attribute", "minOccur"), field("value", $._domain_attribute_value)),
      seq(field("attribute", "maxOccur"), field("value", $._domain_attribute_value)),
      seq(field("attribute", "representation"), field("value", $.identifier))
    ),

    // e.g. sequence (size 2) of int(1..3), sequence (maxSize 3) of int(0..2),
    // sequence (minSize 1, maxSize 2) of int(1..3), or bare sequence of int(1..3).
    // Note: the grammar itself does not require a size bound here; that is
    // enforced downstream by domain-construction logic, mirroring set/mset.
    sequence_domain: $ => seq(
      "sequence",
      optional(seq("(", $.sequence_attributes, ")")),
      "of",
      field("value_domain", $.domain)
    ),

    sequence_attributes: $ => commaSep1($.sequence_attribute),

    sequence_attribute: $ => choice(
      seq(field("attribute", "size"), field("value", $._domain_attribute_value)),
      seq(field("attribute", "minSize"), field("value", $._domain_attribute_value)),
      seq(field("attribute", "maxSize"), field("value", $._domain_attribute_value)),
      field("attribute", "injective"),
      field("attribute", "surjective"),
      field("attribute", "bijective"),
      seq(field("attribute", "representation"), field("value", $.identifier))
    ),

    // e.g. function int(1..3) --> int(1..3), function (total) bool --> int(13,17),
    // function (minSize 1) int(1..2) --> set (size 1) of int(1..2). Attribute values may
    // optionally be parenthesised (e.g. `size(2)`, `minSize(1)`), matching Conjure's own
    // grammar where the attribute value is just an integer expression.
    function_domain: $ => seq(
      "function",
      optional(seq("(", $.function_attributes, ")")),
      field("domain_from", $.domain),
      "-->",
      field("domain_to", $.domain)
    ),

    function_attributes: $ => commaSep1($.function_attribute),

    function_attribute: $ => choice(
      seq(field("attribute", "size"), field("value", $._domain_attribute_value)),
      seq(field("attribute", "minSize"), field("value", $._domain_attribute_value)),
      seq(field("attribute", "maxSize"), field("value", $._domain_attribute_value)),
      field("attribute", "total"),
      field("attribute", "injective"),
      field("attribute", "surjective"),
      field("attribute", "bijective"),
      seq(field("attribute", "representation"), field("value", $.identifier))
    ),

    // e.g. relation of (int(1..3) * bool), relation (size 2, irreflexive) of (int(0..5) * int(0..5)),
    // relation of (int(1..3) * int(1..5) * bool). Columns are separated by "*", matching Conjure's
    // own relation-domain syntax; unlike matrix's index_domain_list this is not comma-separated.
    relation_domain: $ => seq(
      "relation",
      optional(seq("(", $.relation_attributes, ")")),
      "of",
      "(",
      field("relation_domain_list", $.relation_domain_list),
      ")"
    ),

    relation_domain_list: $ => starSep1($.domain),

    relation_attributes: $ => commaSep1($.relation_attribute),

    relation_attribute: $ => choice(
      seq(field("attribute", "size"), field("value", $._domain_attribute_value)),
      seq(field("attribute", "minSize"), field("value", $._domain_attribute_value)),
      seq(field("attribute", "maxSize"), field("value", $._domain_attribute_value)),
      field("attribute", "reflexive"),
      field("attribute", "irreflexive"),
      field("attribute", "coreflexive"),
      field("attribute", "symmetric"),
      field("attribute", "antiSymmetric"),
      field("attribute", "aSymmetric"),
      field("attribute", "transitive"),
      field("attribute", "total"),
      field("attribute", "connex"),
      field("attribute", "Euclidean"),
      field("attribute", "serial"),
      field("attribute", "equivalence"),
      field("attribute", "partialOrder"),
      field("attribute", "leftTotal"),
      field("attribute", "rightTotal"),
      field("attribute", "linearOrder"),
      field("attribute", "weakOrder"),
      field("attribute", "preOrder"),
      field("attribute", "strictPartialOrder"),
      seq(field("attribute", "representation"), field("value", $.identifier))
    ),

    // e.g. partition from int(1..3), partition (regular) from int(1..4),
    // partition (numParts 2, partSize 3) from int(3..8).
    partition_domain: $ => seq(
      "partition",
      optional(seq("(", $.partition_attributes, ")")),
      "from",
      field("value_domain", $.domain)
    ),

    partition_attributes: $ => commaSep1($.partition_attribute),

    partition_attribute: $ => choice(
      seq(field("attribute", "numParts"), field("value", $._domain_attribute_value)),
      seq(field("attribute", "minNumParts"), field("value", $._domain_attribute_value)),
      seq(field("attribute", "maxNumParts"), field("value", $._domain_attribute_value)),
      seq(field("attribute", "partSize"), field("value", $._domain_attribute_value)),
      seq(field("attribute", "minPartSize"), field("value", $._domain_attribute_value)),
      seq(field("attribute", "maxPartSize"), field("value", $._domain_attribute_value)),
      field("attribute", "regular"),
      seq(field("attribute", "representation"), field("value", $.identifier))
    ),

    // e.g. permutation of int(1..3), permutation (numMoved 2) of int(1..4),
    // permutation (minNumMoved 1, maxNumMoved 3) of int(3..8). A permutation is inherently total
    // and bijective, so its only attribute is a size constraint on the number of moved points
    // (real Conjure's own keyword is `numMoved`, not `size`).
    permutation_domain: $ => seq(
      "permutation",
      optional(seq("(", $.permutation_attributes, ")")),
      "of",
      field("value_domain", $.domain)
    ),

    permutation_attributes: $ => commaSep1($.permutation_attribute),

    permutation_attribute: $ => choice(
      seq(field("attribute", "numMoved"), field("value", $._domain_attribute_value)),
      seq(field("attribute", "minNumMoved"), field("value", $._domain_attribute_value)),
      seq(field("attribute", "maxNumMoved"), field("value", $._domain_attribute_value)),
      seq(field("attribute", "representation"), field("value", $.identifier))
    ),

    set_literal: $ => seq(
      "{",
      optional(field("element", commaSep1(choice($.bool_expr, $.arithmetic_expr, $.comparison_expr, $.annotation_expr, $.atom)))),
      "}"
    ),

    mset_literal: $ => seq(
      "mset",
      "(",
      optional(field("element", commaSep1(choice($.bool_expr, $.arithmetic_expr, $.comparison_expr, $.atom)))),
      ")"
    ),

    sequence_literal: $ => seq(
      "sequence",
      "(",
      optional(field("element", commaSep1(choice($.bool_expr, $.arithmetic_expr, $.comparison_expr, $.atom)))),
      ")"
    ),

    // e.g. function(), function(0-->1,1-->0), function(false --> 5, true --> x)
    function_literal: $ => seq(
      "function",
      "(",
      optional(field("pair", commaSep1($.function_literal_pair))),
      ")"
    ),

    function_literal_pair: $ => seq(
      field("key", choice($.bool_expr, $.arithmetic_expr, $.atom)),
      "-->",
      field("value", choice($.bool_expr, $.arithmetic_expr, $.atom))
    ),

    // e.g. relation(), relation((2,6),(1,4)), relation((1,false,true),(2,false,false)).
    // Each element is itself a parenthesised tuple of >= 2 values, one per column.
    relation_literal: $ => seq(
      "relation",
      "(",
      optional(field("tuple", commaSep1($.relation_literal_tuple))),
      ")"
    ),

    relation_literal_tuple: $ => prec(5, seq(
      "(",
      field("element", commaSep1(choice($.bool_expr, $.arithmetic_expr, $.comparison_expr, $.atom))),
      ")"
    )),

    // e.g. partition(), partition({1}), partition({1,3},{6}). Each part is itself a set literal.
    partition_literal: $ => seq(
      "partition",
      "(",
      optional(field("part", commaSep1($.set_literal))),
      ")"
    ),

    // e.g. permutation(), permutation((1,2,3)), permutation((1,2),(4,5)). Cycle notation: each
    // cycle is a parenthesised list of elements; any domain element not mentioned in any cycle is
    // an implicit fixed point.
    permutation_literal: $ => seq(
      "permutation",
      "(",
      optional(field("cycle", commaSep1($.permutation_literal_cycle))),
      ")"
    ),

    permutation_literal_cycle: $ => prec(5, seq(
      "(",
      field("element", commaSep1(choice($.bool_expr, $.arithmetic_expr, $.comparison_expr, $.atom))),
      ")"
    )),

    // Partition operators, all function-call style: keyword immediately followed by a
    // parenthesised, comma-separated argument list (not infix operators).
    together_expr: $ => seq(
      "together",
      "(",
      field("elements", choice($.arithmetic_expr, $.atom)),
      ",",
      field("partition", choice($.arithmetic_expr, $.annotation_expr, $.atom)),
      ")"
    ),

    apart_expr: $ => seq(
      "apart",
      "(",
      field("elements", choice($.arithmetic_expr, $.atom)),
      ",",
      field("partition", choice($.arithmetic_expr, $.annotation_expr, $.atom)),
      ")"
    ),

    party_expr: $ => seq(
      "party",
      "(",
      field("element", choice($.arithmetic_expr, $.atom)),
      ",",
      field("partition", choice($.arithmetic_expr, $.annotation_expr, $.atom)),
      ")"
    ),

    parts_expr: $ => seq(
      "parts",
      "(",
      field("partition", choice($.arithmetic_expr, $.annotation_expr, $.atom)),
      ")"
    ),

    participants_expr: $ => seq(
      "participants",
      "(",
      field("partition", choice($.arithmetic_expr, $.annotation_expr, $.atom)),
      ")"
    ),

    // Function operators, all function-call style: keyword immediately followed by a
    // parenthesised, comma-separated argument list (not infix operators).
    image_expr: $ => seq(
      "image",
      "(",
      field("function", choice($.arithmetic_expr, $.annotation_expr, $.atom)),
      ",",
      field("argument", choice($.arithmetic_expr, $.atom)),
      ")"
    ),

    // Resolve the callee before deciding whether this is a letting or a lookup.
    apply_expr: $ => prec.left(seq(
      field("function", choice(
        valueName($), $.from_solution, $.index_or_slice, $.apply_expr, $.sub_atom_expr, $.match_expr, $.comprehension,
        $.function_literal, $.sequence_literal, $.relation_literal, $.permutation_literal,
        $.perm_inverse_expr, $.compose_expr,
      )),
      applicationArguments($)
    )),

    named_argument: $ => seq(
      field("name", $.identifier), "be", field("value", argumentValue($))
    ),

    image_set_expr: $ => seq(
      "imageSet",
      "(",
      field("function", choice($.arithmetic_expr, $.annotation_expr, $.atom)),
      ",",
      field("argument", choice($.arithmetic_expr, $.atom)),
      ")"
    ),

    pre_image_expr: $ => seq(
      "preImage",
      "(",
      field("function", choice($.arithmetic_expr, $.annotation_expr, $.atom)),
      ",",
      field("argument", choice($.arithmetic_expr, $.atom)),
      ")"
    ),

    inverse_expr: $ => seq(
      "inverse",
      "(",
      field("left", choice($.arithmetic_expr, $.atom)),
      ",",
      field("right", choice($.arithmetic_expr, $.atom)),
      ")"
    ),

    perm_inverse_expr: $ => seq(
      "permInverse",
      "(",
      field("permutation", choice($.arithmetic_expr, $.annotation_expr, $.atom)),
      ")"
    ),

    compose_expr: $ => seq(
      "compose",
      "(",
      field("left", choice($.arithmetic_expr, $.atom)),
      ",",
      field("right", choice($.arithmetic_expr, $.atom)),
      ")"
    ),

    // restrict's second argument is a domain, not an expression.
    restrict_expr: $ => seq(
      "restrict",
      "(",
      field("function", choice($.arithmetic_expr, $.annotation_expr, $.atom)),
      ",",
      field("domain", $.domain),
      ")"
    ),

    defined_expr: $ => seq(
      "defined",
      "(",
      field("function", choice($.arithmetic_expr, $.annotation_expr, $.atom)),
      ")"
    ),

    range_expr: $ => seq(
      "range",
      "(",
      field("function", choice($.arithmetic_expr, $.annotation_expr, $.atom)),
      ")"
    ),

    to_set_expr: $ => seq(
      "toSet",
      "(",
      field("function", choice($.arithmetic_expr, $.annotation_expr, $.atom)),
      ")"
    ),

    to_mset_expr: $ => seq(
      "toMSet",
      "(",
      field("function", choice($.arithmetic_expr, $.annotation_expr, $.atom)),
      ")"
    ),

    to_relation_expr: $ => seq(
      "toRelation",
      "(",
      field("function", choice($.arithmetic_expr, $.annotation_expr, $.atom)),
      ")"
    ),

    // An attribute predicate used as a constraint, e.g. `reflexive(r)` or `size(s, 3)`. Arity
    // (whether a value argument is required/allowed for a given attribute name) is not enforced
    // by the grammar, matching Conjure's own parser; it is checked during semantic validation.
    attribute_as_constraint_expr: $ => seq(
      field("attribute", choice(
        "size", "minSize", "maxSize", "minOccur", "maxOccur",
        "total", "injective", "surjective", "bijective",
        "reflexive", "irreflexive", "coreflexive", "symmetric", "antiSymmetric", "aSymmetric",
        "transitive", "connex", "Euclidean", "serial", "equivalence", "partialOrder",
        "leftTotal", "rightTotal", "linearOrder", "weakOrder", "preOrder", "strictPartialOrder"
      )),
      "(",
      field("target", choice($.arithmetic_expr, $.annotation_expr, $.atom)),
      optional(seq(",", field("value", choice($.arithmetic_expr, $.annotation_expr, $.atom)))),
      ")"
    ),

    name_domain_pair: $ => seq(
      field("name", $.identifier),
      ":",
      field("domain", $.domain)
    ),

    index_domain_list: $ => commaSep1($.domain),

    //letting statements
    letting_statement: $ => seq(
      field("letting_keyword", "letting"),
      commaSep1(choice(
        field("letting_variable_declaration", $.letting_variable_declaration),
        field("parameterised_letting", $.parameterised_letting)
      ))
    ),

    parameterised_letting: $ => seq(
      field("name", $.identifier),
      "(", commaSep1(field("parameter", $.formal_parameter)), ")",
      optional(seq(field("operator", choice("::", ":")), field("annotation", $.annotation_domain))),
      "be",
      choice(
        field("body", choice($.module_literal, $.bool_expr, $.arithmetic_expr, $.comparison_expr, $.annotation_expr, $.atom)),
        seq("domain", field("body", $.domain))
      )
    ),

    // Keep ':' so we can point to a domain annotation on a formal parameter.
    formal_parameter: $ => seq(
      field("name", $.identifier),
      optional(seq(field("operator", choice("::", ":")), field("annotation", $.annotation_domain)))
    ),

    letting_variable_declaration: $ => seq(
      field("variable_list", $.variable_list), 
      field("be", "be"), 
      choice(
        field("expr_or_domain", $.module_literal),
        field("expr_or_domain", $.enum_type_declaration),
        field("expr_or_domain", $.unnamed_type_declaration),
        field("expr_or_domain", choice($.bool_expr, $.arithmetic_expr, $.comparison_expr, $.atom)),
        seq(
          field("domain", "domain"),
          field("expr_or_domain", $.domain)
        )
      )
    ),

    unnamed_type_declaration: $ => seq(
      "new", "type", "of", "size",
      field("size", choice($.arithmetic_expr, $.atom))
    ),

    enum_type_declaration: $ => seq(
      "new", "type", "enum", "{",
      field("members", $.variable_list), "}"
    ),

    enum_operator: $ => seq(
      field("operator", choice("pred", "succ")),
      "(", field("argument", choice($.arithmetic_expr, $.atom)), ")"
    ),

    // Constraints
    // boolean expressions require the operands to be boolean and return a boolean
    bool_expr: $ => prec(2, choice(
      field("not_expression", $.not_expr),
      field("and_expression", $.and_expr),
      field("or_expression", $.or_expr),
      field("implication", $.implication),
      field("iff_expr", $.iff_expr),
      field("list_combining_expression_bool", $.list_combining_expr_bool),
      field("sub_bool_expression", $.sub_bool_expr),
      field("quantifier_expression", $.quantifier_expr),
      field("active_expression", $.active_expr),
    )),

    active_expr: $ => seq(
      "active",
      "(",
      field("variant", $.atom),
      ",",
      field("name", $.identifier),
      ")"
    ),

    not_expr: $ => prec(20, seq("!", field("expression", choice($.bool_expr, $.comparison_expr, $.atom)))),
    
    and_expr: $ => prec(-1, prec.left(seq(
      field("left", choice($.bool_expr, $.comparison_expr, $.atom)), 
      field("operator", "/\\"),
      field("right", choice($.bool_expr, $.comparison_expr, $.atom))
    ))),
    
    or_expr: $ => prec(-2, prec.left(seq(
      field("left", choice($.bool_expr, $.comparison_expr, $.atom)), 
      field("operator", "\\/"),
      field("right", choice($.bool_expr, $.comparison_expr, $.atom))
    ))),
    
    implication: $ => prec(-4, prec.left(seq(
      field("left", choice($.bool_expr, $.comparison_expr, $.atom)), 
      field("operator", "->"), 
      field("right", choice($.bool_expr, $.comparison_expr, $.atom))
    ))),

    iff_expr: $ => prec(-4, prec.left(seq(
      field("left", choice($.bool_expr, $.comparison_expr, $.atom)), 
      field("operator", "<->"), 
      field("right", choice($.bool_expr, $.comparison_expr, $.atom))
    ))),

    toInt_expr: $ => seq("toInt","(", field("expression", choice($.bool_expr, $.comparison_expr, $.atom)), ")"),

    freq_expr: $ => seq(
      "freq", "(",
      field("multiset", choice($.arithmetic_expr, $.annotation_expr, $.atom)),
      ",",
      field("member", choice($.arithmetic_expr, $.bool_expr, $.comparison_expr, $.atom)),
      ")"
    ),

    // The last branch extends as far as the surrounding expression allows.
    if_expr: $ => prec.right(-20, seq(
      "if", field("condition", valueExpression($)),
      "then", field("consequence", valueExpression($)),
      "else", field("alternative", valueExpression($))
    )),

    match_expr: $ => seq(
      "match", field("subject", valueExpression($)),
      "{", commaSep1($.match_arm), "}"
    ),

    match_arm: $ => seq(
      field("pattern", $._pattern), optional($.match_guard),
      $._arm_arrow, field("body", valueExpression($))
    ),

    // Once the guard can end, the first top-level arrow separates
    // the arm, even after an if or a quantifier. Inside parentheses
    // only the ordinary implication token is available.
    _arm_arrow: $ => token(prec(1, "->")),
    match_guard: $ => seq("where", field("condition", valueExpression($))),

    _pattern: $ => choice(
      $.identifier, $.constant, $.negative_pattern, $.alternative_pattern,
      $.tuple_pattern, $.record_pattern, $.variant_pattern, $.matrix_pattern,
      $.set_pattern, $.mset_pattern, $.sequence_pattern, $.function_pattern,
      $.relation_pattern, $.partition_pattern, $.permutation_pattern
    ),

    negative_pattern: $ => seq("-", $.integer),
    alternative_pattern: $ => seq(field("name", $.identifier), "(", field("value", $._pattern), ")"),
    tuple_pattern: $ => choice(
      seq("tuple", "(", optional(commaSep1($._pattern)), ")"),
      seq("(", $._pattern, ",", commaSep1($._pattern), ")")
    ),
    field_pattern: $ => seq(field("name", $.identifier), "=", field("value", $._pattern)),
    record_pattern: $ => seq("record", "{", optional(commaSep1($.field_pattern)), "}"),
    variant_pattern: $ => seq("variant", "{", choice($.field_pattern, $.unit_variant), "}"),
    matrix_pattern: $ => seq(
      "[", optional(commaSep1($._pattern)),
      optional(seq(";", field("domain", choice($.int_domain, $.bool_domain, $.identifier, $.enum_domain)))), "]"
    ),
    set_pattern: $ => seq("{", optional(commaSep1($._pattern)), "}"),
    mset_pattern: $ => seq("mset", "(", optional(commaSep1($._pattern)), ")"),
    sequence_pattern: $ => seq("sequence", "(", optional(commaSep1($._pattern)), ")"),
    function_pattern: $ => seq("function", "(", optional(commaSep1($.mapping_pattern)), ")"),
    mapping_pattern: $ => seq($._pattern, "-->", $._pattern),
    relation_pattern: $ => seq("relation", "(", optional(commaSep1($.row_pattern)), ")"),
    row_pattern: $ => seq("(", commaSep1($._pattern), ")"),
    partition_pattern: $ => seq("partition", "(", optional(commaSep1($.set_pattern)), ")"),
    permutation_pattern: $ => seq("permutation", "(", optional(commaSep1($.row_pattern)), ")"),

    // catchUndefined(e, d): e when e is defined, d when it is not.
    catch_undefined_expr: $ => seq(
      "catchUndefined",
      "(",
      field("expression", choice($.arithmetic_expr, $.bool_expr, $.comparison_expr, $.atom)),
      ",",
      field("default", choice($.arithmetic_expr, $.bool_expr, $.comparison_expr, $.atom)),
      ")"
    ),

    list_combining_expr_bool: $ => prec(-10, seq(
      field("operator", choice("and", "or")),
      "(",
      field("arg", $.atom),
      ")"
    )),

    quantifier_expr: $ => prec(-5, seq(
      field("operator", choice("forAll", "exists")),
      // A tuple here is a destructuring pattern, e.g. `forAll (i, j) in pairs`; `_` discards
      // that component.
      field("variables", commaSep1(choice($.identifier, $.tuple))),
      choice(
        seq("in", field("collection", quantifierCollection($))),
        seq(":", field("domain", $.domain))
      ),
      // A comma here is unambiguous: the variable list has already ended at `in` or `:`.
      optional(seq(",", field("guard", choice($.bool_expr, $.comparison_expr, $.atom)))),
      field("separator", "."),
      field("expression", choice($.bool_expr, $.comparison_expr, $.atom))
    )),

    // Destructuring pattern for a generator variable, e.g. `(i, j)` over a set of pairs or
    // `(index, _)` over a sequence. `_` discards that component.

    aggregate_expr: $ => prec(-5, seq(
      field("operator", choice("sum", "min", "max")),
      field("variables", commaSep1($.identifier)),
      choice(
        seq("in", field("collection", quantifierCollection($))),
        seq(":", field("domain", $.domain))
      ),
      field("separator", "."),
      field("expression", choice($.arithmetic_expr, $.atom))
    )),

    from_solution: $ => seq(
      "fromSolution",
      "(",
      field("variable", $.identifier),
      ")"
    ),

    // comparison expressions - split by operand types for type checking
    comparison_expr: $ => prec(5, choice(
      $.arithmetic_comparison,
      $.equality_comparison,
      $.set_comparison,
      $.sequence_comparison,
      $.all_different_comparison,
      $.all_different_except_comparison,
      $.global_cardinality_comparison
    )),

    // Ordering comparisons also cover matrices and other ordered types.
    arithmetic_comparison: $ => prec.left(seq(
      field("left", choice($.arithmetic_expr, $.annotation_expr, $.atom)),
      field("operator", choice("<=", ">=", "<", ">")),
      field("right", choice($.arithmetic_expr, $.annotation_expr, $.atom))
    )),

    // Equality comparisons: work on any type, return boolean
    equality_comparison: $ => {
      const operand = choice(
        $.bool_expr, $.arithmetic_expr, $.all_different_comparison,
        $.all_different_except_comparison, $.global_cardinality_comparison,
        $.annotation_expr, $.atom
      );
      return prec.left(seq(
        field("left", operand),
        field("operator", choice("=", "!=")),
        field("right", operand)
      ));
    },

    // A bare name after "in" can denote a collection or a domain. Resolve it
    // using the declaration. Only membership accepts an inline domain.
    set_comparison: $ => seq(
      field("left", choice($.arithmetic_expr, $.annotation_expr, $.atom)),
      choice(
        seq(field("operator", "in"), field("right", choice($.annotation_expr, $.atom, $.membership_domain))),
        seq(
          field("operator", choice("subset", "subsetEq", "supset", "supsetEq")),
          field("right", choice($.annotation_expr, $.atom))
        )
      )
    ),

    membership_domain: $ => choice(...inlineDomains($)),

    // Sequence comparisons: 's substring t' / 's subsequence t', return boolean
    sequence_comparison: $ => seq(
      field("left", choice($.arithmetic_expr, $.annotation_expr, $.atom)),
      field("operator", choice("substring", "subsequence")),
      field("right", choice($.annotation_expr, $.atom))
    ),

    all_different_comparison: $ => prec(-10, seq(
      field("operator", "allDifferent"),
      "(",
      field("arg", choice($.bool_expr, $.arithmetic_expr, $.atom)),
      ")"
    )),

    all_different_except_comparison: $ => prec(-10, seq(
      field("operator", "allDifferentExcept"),
      "(",
      field("matrix", choice($.matrix, $.identifier, $.index_or_slice, $.flatten, $.bool_expr, $.arithmetic_expr, $.atom)),
      ",",
      field("except", choice($.identifier, $.constant, $.index_or_slice, $.sub_arith_expr, $.negative_expr, $.arithmetic_expr, $.atom)),
      ")"
    )),

    global_cardinality_comparison: $ => prec(-10, seq(
      field("operator", choice("globalCardinality", "atLeast", "atMost")),
      "(",
      field("variables", choice($.arithmetic_expr, $.atom)),
      ",",
      field("arg2", choice($.arithmetic_expr, $.atom)),
      // Check arity in the parser so the old three-argument form gets a migration hint.
      optional(seq(",", field("arg3", choice($.arithmetic_expr, $.atom)))),
      ")"
    )),

    sub_bool_expr: $ => seq("(", field("expression", choice($.bool_expr, $.comparison_expr)), ")"),
    
    arithmetic_expr: $ => prec(3, choice(
      field("toInt_expr", $.toInt_expr),
      field("freq_expr", $.freq_expr),
      field("negative_expression", $.negative_expr),
      field("absolute_value", $.abs_value),
      field("factorial_expression", $.factorial_expr),
      field("exponentiation", $.exponent),
      field("product_expression", $.product_expr),
      field("sum_expression", $.sum_expr),
      field("list_combining_expression_arith", $.list_combining_expr_arith),
      field("aggregate_expression", $.aggregate_expr),
      field("sub_arith_expression", $.sub_arith_expr)
    )),

    atom: $ => prec(-1, choice(
      $.enum_operator,
      $.if_expr, $.match_expr,
      field("sub_atom_expression", $.sub_atom_expr),
      field("constant", $.constant),
      field("variable", valueName($)),
      field("metavar", $.metavar),
      field("tuple", prec.dynamic(1, $.tuple)),
      field("matrix", $.matrix),
      field("comprehension", $.comprehension),
      field("record", $.record),
      field("variant", $.variant),
      field("from_solution", $.from_solution),
      field("index_or_slice", $.index_or_slice),
      field("set_literal", $.set_literal),
      field("mset_literal", $.mset_literal),
      field("sequence_literal", $.sequence_literal),
      field("function_literal", $.function_literal),
      field("relation_literal", $.relation_literal),
      field("partition_literal", $.partition_literal),
      field("permutation_literal", $.permutation_literal),
      field("set_operation", $.set_operation),
      field("flatten", $.flatten),
      field("catch_undefined_expr", $.catch_undefined_expr),
      field("element_id", $.element_id),
      field("table", $.table),
      field("negative_table", $.negative_table),
      field("short_table", $.short_table),
      field("pareto_expression", $.pareto_expression),
      field("apply_expr", $.apply_expr),
      field("image_expr", $.image_expr),
      field("image_set_expr", $.image_set_expr),
      field("pre_image_expr", $.pre_image_expr),
      field("inverse_expr", $.inverse_expr),
      field("perm_inverse_expr", $.perm_inverse_expr),
      field("compose_expr", $.compose_expr),
      field("restrict_expr", $.restrict_expr),
      field("defined_expr", $.defined_expr),
      field("range_expr", $.range_expr),
      field("to_set_expr", $.to_set_expr),
      field("to_mset_expr", $.to_mset_expr),
      field("to_relation_expr", $.to_relation_expr),
      field("attribute_as_constraint_expr", $.attribute_as_constraint_expr),
      field("together_expr", $.together_expr),
      field("apart_expr", $.apart_expr),
      field("party_expr", $.party_expr),
      field("parts_expr", $.parts_expr),
      field("participants_expr", $.participants_expr)
    )),

    sub_atom_expr: $ => seq("(", field("expression", choice($.annotation_expr, $.atom)), ")"),

    tuple: $ => prec(-5,choice(
      // explicit tuple value using the 'tuple' keyword (allows empty, singleton, multi-arity)
      seq(
        "tuple",
        "(",
        optional(commaSep1(choice($.arithmetic_expr, $.atom))),
        ")"
      ),
      // parenthesized tuple value without keyword (arity >= 2)
      seq(
        "(",
        field("element", choice($.arithmetic_expr, $.atom)),
        ",",
        field("element", commaSep1(choice($.arithmetic_expr, $.atom))),
        ")"
      ))
    ),

    matrix: $ => seq(
      "[",
      optional(field("elements", commaSep1(choice($.bool_expr, $.arithmetic_expr, $.comparison_expr, $.atom)))),
      optional(seq(
        ";",
        field("domain", choice($.int_domain, $.bool_domain, $.identifier, $.enum_domain))
      )),
      "]"
    ),

    // A name bound for the rest of the comprehension, e.g.
    // `[ x[i] | i : int(1..3), letting j be i + 1, x[j] > 0 ]`.
    comprehension_letting: $ => seq(
      repeat($._qualifier_prefix),
      "letting",
      field("name", $.identifier),
      "be",
      field("value", choice($.arithmetic_expr, $.bool_expr, $.comparison_expr, $.atom))
    ),

    comprehension: $ => {
      const value = choice($.arithmetic_expr, $.bool_expr, $.comparison_expr, $.atom);
      const build = (open, expression, close) => seq(
        open, field("expression", expression), "|", $._comprehension_qualifiers, close
      );
      return prec(1, choice(
        build("[", value, "]"),
        build("{", value, "}"),
        build(seq(choice("sequence", "mset", "partition"), "("), value, ")"),
        build(seq("function", "("), choice($.function_literal_pair, value), ")"),
        build(seq("relation", "("), choice($.relation_literal_tuple, value), ")"),
        build(seq("permutation", "("), choice($.permutation_literal_cycle, value), ")")
      ));
    },

    _comprehension_qualifiers: $ => field("generator_or_condition", seq(
      repeat(seq($._comprehension_qualifier, ",")),
      choice(
        seq($._comprehension_qualifier, optional(",")),
        alias($._trailing_guards, $.condition)
      )
    )),

    _comprehension_qualifier: $ => choice($.generator, $.condition, $.comprehension_letting),
    _trailing_guards: $ => prec(-1, repeat1($._qualifier_prefix)),

    // Consume the full run of bare patterns before deciding whether they are
    // generator variables or Boolean guards, according to the qualifier that follows.
    _qualifier_prefix: $ => seq(field("prefix", choice($.identifier, $.tuple)), ","),

    generator: $ => prec(30, seq(
      choice(
        seq(repeat($._qualifier_prefix), field("variable", choice($.identifier, $.tuple))),
        repeat1($._qualifier_prefix)
      ),
      choice(
        seq(":", field("domain", $.domain)),
        seq("<-", field("collection", choice($.arithmetic_expr, $.bool_expr, $.comparison_expr, $.atom, $.annotation_expr)))
      )
    )),

    condition: $ => seq(
      repeat($._qualifier_prefix),
      field("expression", choice($.bool_expr, $.comparison_expr, $.atom))
    ),

    record: $ => seq(
      "record",
      "{",
      optional(commaSep1(field("name_value_pair", $.name_value_pair))),
      "}"
    ),

    variant: $ => seq(
      "variant",
      "{",
      field("name_value_pair", choice($.name_value_pair, $.unit_variant)),
      "}"
    ),

    name_value_pair: $ => seq(
      field("name", $.identifier),
      "=",
      field("value", choice($.arithmetic_expr, $.bool_expr, $.comparison_expr, $.atom))
    ),

    index_or_slice: $ => prec.left(seq(
      field("collection", choice(valueName($), $.from_solution, $.sub_atom_expr, $.match_expr, $.catch_undefined_expr, $.tuple, $.matrix, $.comprehension, $.record, $.variant, $.flatten, $.index_or_slice, $.apply_expr, $.image_expr)),
      choice(
        seq("[", field("indices", $.indices), "]"),
        field("selection", $.field_selector)
      )
    )),

    // TODO: add unary set operation support (powerSet)
    set_operation: $ => prec.left(1, seq(
      field("left", $.atom),
      field("operator", choice("union", "intersect")),
      field("right", $.atom)
    )),

    annotation_expr: $ => prec(25, choice(
      $.type_annotation,
      $.domain_annotation
    )),

    type_annotation: $ => prec(25, seq(
      field("left", $.annotation_subject),
      field("operator", token("::")),
      field("type", $.annotation_domain)
    )),

    domain_annotation: $ => prec(25, seq(
      field("left", $.annotation_subject),
      field("operator", token(":")),
      field("domain", $.annotation_domain)
    )),

    annotation_subject: $ => choice(
      $.sub_arith_expr,
      $.sub_bool_expr,
      $.sub_atom_expr,
      $.constant,
      $.identifier,
      $.apply_expr,
      $.metavar,
      $.matrix,
      $.comprehension,
      $.tuple,
      $.record,
      $.variant,
      $.set_literal,
      $.mset_literal,
      $.sequence_literal,
      $.function_literal,
      $.relation_literal,
      $.partition_literal,
      $.permutation_literal,
      $.index_or_slice,
      $.flatten,
      $.element_id
    ),

    annotation_domain: $ => choice(
      field("bool_domain", $.bool_domain),
      field("int_domain", $.annotation_int_domain),
      field("variable_domain", $.identifier),
      field("enum_domain", $.enum_domain),
      field("tuple_domain", $.annotation_tuple_domain),
      field("matrix_domain", $.annotation_matrix_domain),
      field("record_domain", $.annotation_record_domain),
      field("variant_domain", $.annotation_variant_domain),
      field("set_domain", $.annotation_set_domain),
      field("mset_domain", $.annotation_mset_domain),
      field("sequence_domain", $.annotation_sequence_domain),
      field("function_domain", $.annotation_function_domain),
      field("relation_domain", $.relation_domain),
      field("partition_domain", $.partition_domain),
      field("permutation_domain", $.permutation_domain),
    ),

    annotation_int_domain: $ => seq(
      "int",
      optional(seq(
        "(",
        choice(
          seq(
            field("representation", $.representation_attribute),
            optional(seq(",", field("ranges", $.range_list))),
          ),
          optional(field("ranges", $.range_list)),
        ),
        ")"
      ))
    ),

    annotation_tuple_domain: $ => choice(
      seq(
        "tuple",
        "(",
        choice(
          seq(
            field("representation", $.representation_attribute),
            optional(seq(",", commaSep1($.annotation_domain))),
          ),
          optional(commaSep1($.annotation_domain)),
        ),
        ")"
      ),
      seq(
        "(",
        $.annotation_domain,
        ",",
        commaSep1($.annotation_domain),
        ")"
      )
    ),

    annotation_matrix_domain: $ => seq(
      "matrix",
      optional(seq("(", field("representation", $.representation_attribute), ")")),
      optional("indexed"),
      optional("by"),
      optional("indexed"),
      optional("by"),
      "[",
      field("index_domain_list", commaSep1($.annotation_domain)),
      "]",
      "of",
      field("value_domain", $.annotation_domain)
    ),

    annotation_record_domain: $ => seq(
      "record",
      optional(seq("(", field("representation", $.representation_attribute), ")")),
      "{",
      optional(commaSep1(field("name_domain_pair", $.annotation_name_domain_pair))),
      "}"
    ),

    annotation_variant_domain: $ => seq(
      "variant",
      optional(seq("(", field("representation", $.representation_attribute), ")")),
      "{",
      commaSep1(choice(field("name_domain_pair", $.annotation_name_domain_pair), $.unit_variant)),
      "}"
    ),

    annotation_name_domain_pair: $ => seq(
      field("name", $.identifier),
      ":",
      field("domain", $.annotation_domain)
    ),

    annotation_set_domain: $ => seq(
      "set",
      optional(seq("(", $.set_attributes, ")")),
      "of",
      field("value_domain", $.annotation_domain)
    ),

    annotation_mset_domain: $ => seq(
      "mset",
      optional(seq("(", $.mset_attributes, ")")),
      "of",
      field("value_domain", $.annotation_domain)
    ),

    annotation_sequence_domain: $ => seq(
      "sequence",
      optional(seq("(", $.sequence_attributes, ")")),
      "of",
      field("value_domain", $.annotation_domain)
    ),

    annotation_function_domain: $ => seq(
      "function",
      optional(seq("(", $.function_attributes, ")")),
      field("domain_from", $.annotation_domain),
      "-->",
      field("domain_to", $.annotation_domain)
    ),

    // binary_set_operation: $ => prec.left(seq(
    //   field("left", $.atom),
    //   choice("union", "intersect"),
    //   field("right", $.atom)
    // )),

    // unary_set_operation: $ => prec(1,seq(
    //   "powerSet",
    //   field("argument", $.atom)
    // )),

    flatten: $ => seq(
      "flatten",
      "(",
      optional(field("depth", seq($.integer, ","))),
      field("expression", $.atom),
      ")"
    ),

    element_id: $ => seq(
      "elementId",
      "(",
      field("matrix", choice($.matrix, $.identifier, $.index_or_slice, $.apply_expr, $.flatten)),
      ",",
      field("value", choice($.identifier, $.index_or_slice, $.apply_expr, $.constant, $.sub_arith_expr, $.negative_expr, $.abs_value, $.factorial_expr)),
      ")"
    ),

    table: $ => seq(
      "table",
      "(",
      field("variables", choice($.sequence_literal, $.matrix, $.identifier, $.index_or_slice, $.apply_expr, $.flatten)),
      ",",
      field("rows", choice($.set_literal, $.matrix, $.identifier, $.index_or_slice, $.apply_expr, $.flatten)),
      ")"
    ),

    short_table: $ => seq(
      "shortTable",
      "(",
      field("variables", choice($.sequence_literal, $.matrix, $.identifier, $.index_or_slice, $.apply_expr, $.flatten)),
      ",",
      field("rows", choice($.set_literal, $.matrix, $.identifier, $.index_or_slice, $.apply_expr, $.flatten)),
      ")"
    ),

    negative_table: $ => seq(
      "negativeTable",
      "(",
      field("variables", choice($.sequence_literal, $.matrix, $.identifier, $.index_or_slice, $.apply_expr, $.flatten)),
      ",",
      field("rows", choice($.set_literal, $.matrix, $.identifier, $.index_or_slice, $.apply_expr, $.flatten)),
      ")"
    ),

    indices: $ => commaSep1(choice(field("index", choice($.arithmetic_expr, $.atom)), field("range", $.int_range))),

    sub_arith_expr: $ => seq("(", field("expression", $.arithmetic_expr), ")"),

    negative_expr: $ => prec(15, prec.left(seq("-", field("expression", choice($.arithmetic_expr, $.atom))))),
    
    abs_value: $ => prec(20, seq("|", field("expression", choice($.arithmetic_expr, $.atom)), "|")),

    factorial_expr: $ => prec(19, choice(
      seq(field("expression", choice($.arithmetic_expr, $.atom)), "!"),
      seq("factorial", "(", field("expression", choice($.arithmetic_expr, $.atom)), ")")
    )),
    
    exponent: $ => prec(18, prec.right(seq(
      field("left", choice($.arithmetic_expr, $.annotation_expr, $.atom)), 
      field("operator", "**"),
      field("right", choice($.arithmetic_expr, $.annotation_expr, $.atom))
    ))),

    product_expr: $ => prec(10, prec.left(seq(
      field("left", choice($.arithmetic_expr, $.annotation_expr, $.atom)), 
      field("operator", $.mulitcative_op), 
      field("right", choice($.arithmetic_expr, $.annotation_expr, $.atom))
    ))),
    
    mulitcative_op: $ => choice("*", "/", "%"),
    
    sum_expr: $ => prec(1, prec.left(seq(
      field("left", choice($.arithmetic_expr, $.annotation_expr, $.atom)), 
      field("operator", $.additive_op), 
      field("right", choice($.arithmetic_expr, $.annotation_expr, $.atom))
    ))),

    additive_op: $ => choice("+", "-"),

    list_combining_expr_arith: $ => prec(-10, seq(
      field("operator", choice("min", "max", "sum", "product")),
      "(",
      field("arg", choice($.bool_expr, $.comparison_expr, $.arithmetic_expr, $.annotation_expr, $.atom)),
      ")"
    )),

    pareto_expression: $ => seq(
      "pareto",
      "(",
      field("components", $.pareto_items),
      ")"
    ),

    pareto_items: $ => commaSep1($.pareto_item),

    pareto_item: $ => seq(
      field("direction", choice("minimising", "maximising")),
      field("expression", choice($.bool_expr, $.comparison_expr, $.arithmetic_expr, $.atom))
    ),

    objective_statement: $ => seq(
      field("direction", choice("minimising", "maximising")),
      field("expression", choice($.bool_expr, $.comparison_expr, $.arithmetic_expr, $.atom))
    ),

    dominance_relation: $ => seq(
      "dominance relation",
      field("expression", choice($.bool_expr, $.comparison_expr, $.arithmetic_expr, $.atom)),
    )
  }
});

// Named domains after "in" share the syntax for variables and applications.
// Resolve those by declaration. Other domains are recognisable by syntax.
function inlineDomains($) {
  return [
    field("bool_domain", $.bool_domain),
    field("int_domain", $.int_domain),
    field("tuple_domain", $.tuple_domain),
    field("matrix_domain", $.matrix_domain),
    field("record_domain", $.record_domain),
    field("variant_domain", $.variant_domain),
    field("set_domain", $.set_domain),
    field("mset_domain", $.mset_domain),
    field("sequence_domain", $.sequence_domain),
    field("function_domain", $.function_domain),
    field("relation_domain", $.relation_domain),
    field("partition_domain", $.partition_domain),
    field("permutation_domain", $.permutation_domain),
  ];
}

function identifierPattern() {
  const emoji =
    "\\p{Extended_Pictographic}[\\p{Emoji_Modifier}\\uFE0F]?(\\u200D\\p{Extended_Pictographic}[\\p{Emoji_Modifier}\\uFE0F]?)*";
  return new RegExp(`([a-zA-Z_]|${emoji})([a-zA-Z0-9_]|${emoji})*'*`, "u");
}

function quantifierCollection($) {
  return choice(
    $.set_literal, $.matrix, $.tuple, $.record, valueName($), $.index_or_slice, $.apply_expr,
    $.comprehension, $.flatten, $.match_expr, $.if_expr, $.sub_atom_expr,
    $.parts_expr, $.party_expr, $.participants_expr
  );
}

// Existing models use "match" as a name. Allow it where the keyword
// and a variable can both start an expression.
function valueName($) {
  return choice($.identifier, alias($._match_name, $.identifier));
}

function valueExpression($) {
  return choice($.arithmetic_expr, $.bool_expr, $.comparison_expr, $.annotation_expr, $.atom);
}

// As after 'in', a name or an application can denote a value or a domain.
function argumentValue($) {
  return choice($.arithmetic_expr, $.bool_expr, $.comparison_expr, $.annotation_expr, $.atom, $.membership_domain);
}

function applicationArguments($) {
  // Only a restricted enum can take a range.
  return seq("(", optional(commaSep1(field("argument", choice(argumentValue($), $.named_argument, $.int_range)))), ")");
}

function commaSep1(rule) {
  return seq(rule, optional(repeat(seq(",", rule))), optional(","));
}

function starSep1(rule) {
  return seq(rule, optional(repeat(seq("*", rule))));
}
