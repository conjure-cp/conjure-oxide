const KEYWORDS: &[&str] = &[
    "true",
    "false",
    "forall",
    "exists",
    "such",
    "that",
    "letting",
    "find",
    "findAux",
    "minimise",
    "maximise",
    "subject",
    "to",
    "where",
    "and",
    "or",
    "not",
    "if",
    "then",
    "else",
    "in",
    "sum",
    "product",
    "bool",
    "pareto",
    "minimising",
    "maximising",
];

pub fn is_keyword_identifier(identifier: &str) -> bool {
    KEYWORDS.contains(&identifier)
}

/// Built-in operators have literal tokens even where the lexer accepts
/// a name in a declaration. `match` is contextual and can still be a callee.
pub(super) fn is_builtin_operator(name: &str) -> bool {
    name == "solve"
        || (name != "match"
            && tree_sitter::Language::from(tree_sitter_essence::LANGUAGE)
                .id_for_node_kind(name, false)
                != 0)
}
