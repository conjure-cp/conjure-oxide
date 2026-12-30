use crate::errors::RecoverableParseError;
use crate::parser::traversal::WalkDFS;
use capitalize::Capitalize;
use conjure_cp_core::collections::{HashSet, HashSetExt};
use tree_sitter::Node;

/// Returns the absolute byte offset of the start of `row` in `source`.
/// TODO: move to a separate module like utils, we don't want semantic tokens to depend on parser internals
pub fn line_start_byte(source: &[u8], row: usize) -> usize {
    let mut current_row = 0usize;
    let mut line_start = 0usize;
    for (idx, b) in source.iter().enumerate() {
        if current_row == row {
            break;
        }
        if *b == b'\n' {
            current_row += 1;
            line_start = idx + 1;
        }
    }
    line_start
}

fn point_range_at(source: &str, row: usize, column: usize) -> tree_sitter::Range {
    let line_start = line_start_byte(source.as_bytes(), row);
    let byte = line_start + column;
    tree_sitter::Range {
        start_byte: byte,
        end_byte: byte,
        start_point: tree_sitter::Point { row, column },
        end_point: tree_sitter::Point { row, column },
    }
}

fn is_int_keyword_suffix(prefix: &str) -> bool {
    let prefix = prefix.trim_end();
    if !prefix.ends_with("int") {
        return false;
    }
    let bytes = prefix.as_bytes();
    bytes.len() == 3 || {
        let b = bytes[bytes.len() - 4];
        !(b.is_ascii_alphanumeric() || b == b'_')
    }
}

fn int_domain_missing_rparen_line(line: &str, start_col: usize, end_col: usize) -> bool {
    line.as_bytes().get(start_col) == Some(&b'(')
        && line[end_col..].trim().is_empty()
        && !line[start_col..].contains(')')
        && is_int_keyword_suffix(&line[..start_col])
}

/// tree-sitter `ERROR` node spans can overlap bytes during recovery.
/// Need to clamp to the end of the non-comment prefix so diagnostics don't include comment
/// contents.
fn clamp_range_before_line_comment(range: &mut tree_sitter::Range, source: &str) {
    let Some(line) = source.lines().nth(range.start_point.row) else {
        return;
    };
    let Some(dollar_idx) = line.find('$') else {
        return;
    };

    let prefix = &line[..dollar_idx];
    let clamped_col = prefix.trim_end().len();

    if range.start_point.column > clamped_col {
        range.start_point.column = clamped_col;
    }
    if range.end_point.row == range.start_point.row && range.end_point.column > clamped_col {
        range.end_point.column = clamped_col;
    }
    if range.end_point.row > range.start_point.row {
        range.end_point.row = range.start_point.row;
        range.end_point.column = clamped_col;
    }

    let line_start = line_start_byte(source.as_bytes(), range.start_point.row);
    range.start_byte = line_start + range.start_point.column;
    range.end_byte = line_start + range.end_point.column;
}

/// Explain how to separate the body of a quantifier or aggregate from
/// a collection that can itself end in a field selection.
pub(super) fn separator_error(range: tree_sitter::Range) -> RecoverableParseError {
    RecoverableParseError::new(
        "Put a space on at least one side of the separator dot, as in `forAll x in xs . P(x)`. A dot in `xs.P` selects a field.".to_owned(), Some(range))
}

// A missing separator often leaves the entire quantified expression
// in one ERROR node. Tree-sitter has already recognised the tight dots
// as selectors. Look at its tokens so comments cannot trigger this hint.
fn missing_separator(error: &Node<'_>) -> Option<tree_sitter::Range> {
    let mut quantified = false;
    let mut collection = false;
    let mut selection = None;
    for child in error.children(&mut error.walk()) {
        match child.kind() {
            "forAll" | "exists" | "sum" | "min" | "max" => quantified = true,
            "in" if quantified => collection = true,
            "." => return None,
            _ if collection => {
                if let Some(field) = WalkDFS::new(&child).find(|n| n.kind() == "field_selector") {
                    selection = Some(field.range());
                }
            }
            _ => {}
        }
    }
    selection
}

// If the first arm uses the implication arrow, recovery can leave
// "match" as the final identifier of the previous statement. For a
// later arm the error is usually inside an otherwise complete match.
fn implication_instead_of_arm(error: &Node<'_>, source: &str) -> Option<tree_sitter::Range> {
    // A guard can swallow the result as an implication. In that case
    // the error starts at the comma before the next arm.
    if let Some(guard) = error.prev_sibling().filter(|p| p.kind() == "match_guard")
        && error.child(0).is_some_and(|n| n.kind() == ",")
    {
        return WalkDFS::new(&guard)
            .filter(|n| n.kind() == "->")
            .last()
            .map(|n| n.range());
    }
    // A trailing implication after a complete arm is in its result.
    if error
        .prev_sibling()
        .is_some_and(|prev| prev.kind() == "match_arm")
    {
        return None;
    }
    // The parser can use the *next* arm's separator to finish this
    // one, leaving an error between the pattern and the separator.
    let mut in_arm = error.parent().is_some_and(|p| match p.kind() {
        "match_expr" => true,
        "match_arm" => error.next_sibling().is_some_and(|n| n.kind() == "-->"),
        _ => false,
    });
    let mut after_match = error.prev_named_sibling().is_some_and(|prev| {
        WalkDFS::new(&prev)
            .last()
            .is_some_and(|last| source.get(last.byte_range()) == Some("match"))
    });
    let mut arrow = None;
    for node in WalkDFS::new(error) {
        match node.kind() {
            "match" => after_match = true,
            "{" if after_match => in_arm = true,
            // An arm with its own separator can use implication on either side.
            // Function patterns also contain mapping arrows.
            "-->"
                if in_arm
                    && !node
                        .parent()
                        .is_some_and(|p| p.kind() == "function_literal_pair") =>
            {
                return None;
            }
            "->" if in_arm => arrow = Some(node.range()),
            "," if arrow.is_some() => break,
            _ => {}
        }
    }
    arrow
}

// An unfinished conditional can leave the entire enclosing match or
// declaration in one ERROR node. Completed inner conditionals are already
// grouped into their own nodes.
fn missing_else(error: &Node<'_>) -> Option<tree_sitter::Range> {
    let mut cursor = error.walk();
    let mut tokens = error.children(&mut cursor);
    let start = tokens.find(|n| n.kind() == "if")?;
    tokens.find(|n| n.kind() == "then")?;
    (!tokens.any(|n| n.kind() == "else")).then(|| start.range())
}

pub fn detect_syntactic_errors(
    source: &str,
    tree: &tree_sitter::Tree,
    errors: &mut Vec<RecoverableParseError>,
) {
    let mut malformed_lines_reported = HashSet::new();

    let root_node = tree.root_node();
    let retract: &dyn Fn(&tree_sitter::Node) -> bool = &|node: &tree_sitter::Node| {
        node.is_missing() || node.is_error() || node.start_position() == node.end_position()
    };

    for node in WalkDFS::with_retract(&root_node, &retract) {
        if node.start_position() == node.end_position() {
            if node.kind() == "."
                && node
                    .parent()
                    .is_some_and(|p| matches!(p.kind(), "quantifier_expr" | "aggregate_expr"))
            {
                errors.push(separator_error(node.range()));
            } else {
                errors.push(classify_missing_token(node, source));
            }
            continue;
        }
        if node.is_error() {
            let line = node.start_position().row;
            // If this line has already been reported as malformed, skip all error nodes on this line
            if malformed_lines_reported.contains(&line) {
                continue;
            }
            // Ignore error nodes that start inside a single-line comment.
            if let Some(line_str) = source.lines().nth(line)
                && let Some(dollar_idx) = line_str.find('$')
                && node.start_position().column >= dollar_idx
            {
                continue;
            }

            // With an unrecognised quantifier the parser can consume
            // "for" as a variable before recovering at the separator.
            if let Some(word) = node.prev_named_sibling()
                && source.get(word.byte_range()) == Some("for")
                && node.children(&mut node.walk()).any(|n| n.kind() == "in")
                && node.children(&mut node.walk()).any(|n| n.kind() == ".")
            {
                errors.push(RecoverableParseError::new(
                    "Use `forAll` or `exists` to quantify over a collection.".to_owned(),
                    Some(word.range()),
                ));
                continue;
            }
            if let Some(range) = implication_instead_of_arm(&node, source) {
                errors.push(RecoverableParseError::new(
                    "Use `-->` between a match pattern and its result. `->` is implication."
                        .to_owned(),
                    Some(range),
                ));
                continue;
            }
            if let Some(range) = missing_else(&node) {
                errors.push(RecoverableParseError::new(
                    "An `if` expression also needs an `else` branch.".to_owned(),
                    Some(range),
                ));
                continue;
            }
            if let Some(range) = missing_separator(&node) {
                errors.push(separator_error(range));
                continue;
            }

            if let Some(missing_expression) = classify_such_that_missing_expression(&node, source) {
                errors.push(missing_expression);
                continue;
            }

            if is_malformed_line_error(&node, source) {
                malformed_lines_reported.insert(line);
                let start_byte = node.start_byte();
                let end_byte = node.end_byte();

                let last_char = source.lines().nth(line).map_or(0, |l| l.len());
                errors.push(RecoverableParseError::new(
                    generate_malformed_line_message(line, source),
                    Some(tree_sitter::Range {
                        start_byte,
                        end_byte,
                        start_point: tree_sitter::Point {
                            row: line,
                            column: 0,
                        },
                        end_point: tree_sitter::Point {
                            row: line,
                            column: last_char,
                        },
                    }),
                ));
                continue;
            } else {
                if let Some(missing_rparen) = classify_int_domain_missing_rparen(&node, source) {
                    errors.push(missing_rparen);
                    continue;
                }
                errors.push(classify_unexpected_token_error(node, source));
            }
            continue;
        }
    }
}

/// Tree-sitter recovery sometimes reduces `int_domain` to bare `int` and then wraps the following
/// `(` and range text in an `ERROR` node (especially at EOF).
/// This function detects this specific pattern and reports  "Missing )" error
fn classify_int_domain_missing_rparen(
    node: &tree_sitter::Node,
    source: &str,
) -> Option<RecoverableParseError> {
    let start = node.start_position();
    let end = node.end_position();
    let line = source.lines().nth(start.row)?;
    let comment_col = line.find('$').unwrap_or(line.len());
    let line = &line[..comment_col];
    let start_col = start.column.min(line.len());
    let end_col = end.column.min(line.len());
    if !int_domain_missing_rparen_line(line, start_col, end_col) {
        return None;
    }
    let insertion_col = line.trim_end().len();
    Some(RecoverableParseError::new(
        "Missing )".to_string(),
        Some(point_range_at(source, start.row, insertion_col)),
    ))
}

fn classify_such_that_missing_expression(
    node: &tree_sitter::Node,
    source: &str,
) -> Option<RecoverableParseError> {
    let line = source.lines().nth(node.start_position().row)?;
    if source[node.start_byte()..node.end_byte()].trim() != "such that" {
        return None;
    }
    Some(RecoverableParseError::new(
        "Missing Expression".to_string(),
        Some(point_range_at(
            source,
            node.start_position().row,
            line.trim_end().len(),
        )),
    ))
}

/// Classifies a missing token node and generates a diagnostic with a context-aware message.
fn classify_missing_token(node: Node, source: &str) -> RecoverableParseError {
    let mut range = tree_sitter::Range {
        start_byte: node.start_byte(),
        end_byte: node.end_byte(),
        start_point: node.start_position(),
        end_point: node.end_position(),
    };
    clamp_range_before_line_comment(&mut range, source);

    let message = if let Some(parent) = node.parent() {
        match parent.kind() {
            "letting_variable_declaration" => "Missing Expression or Domain".to_string(),
            _ => format!("Missing {}", user_friendly_token_name(node.kind(), false)),
        }
    } else {
        format!("Missing {}", user_friendly_token_name(node.kind(), false))
    };

    RecoverableParseError::new(message, Some(range))
}

/// Classifies an unexpected token error node and generates a diagnostic.
fn classify_unexpected_token_error(node: Node, source_code: &str) -> RecoverableParseError {
    let mut range = tree_sitter::Range {
        start_byte: node.start_byte().min(source_code.len()),
        end_byte: node.end_byte().min(source_code.len()),
        start_point: node.start_position(),
        end_point: node.end_position(),
    };
    clamp_range_before_line_comment(&mut range, source_code);

    let message = if let Some(parent) = node.parent() {
        // Extract the unexpected token text, handling out-of-range indices safely.
        // NOTE: tree-sitter byte offsets can land inside UTF-8 codepoints; decoding lossily avoids panics.
        let src_token: std::borrow::Cow<'_, str> = source_code
            .as_bytes()
            .get(range.start_byte..range.end_byte)
            .map(String::from_utf8_lossy)
            .unwrap_or_else(|| std::borrow::Cow::Borrowed("<unknown>"));
        let src_token = src_token.trim_end();

        if parent.kind() == "program" {
            format!("Unexpected {}", src_token)
        } else {
            format!(
                "Unexpected {} inside {}",
                src_token,
                user_friendly_token_name(parent.kind(), true)
            )
        }
    } else {
        "Unexpected token".to_string()
    };

    RecoverableParseError::new(message, Some(range))
}

/// Determines if an error node represents a malformed line error.
pub fn is_malformed_line_error(node: &tree_sitter::Node, source: &str) -> bool {
    let parent = node.parent();
    let grandparent = parent.and_then(|n| n.parent());
    let root = grandparent.and_then(|n| n.parent());

    if let (Some(parent), Some(grandparent), Some(root)) = (parent, grandparent, root)
        && parent.kind() == "set_comparison"
        && grandparent.kind() == "comparison_expr"
        && root.kind() == "program"
    {
        return true;
    }

    // check parent kinds to see if the error is a constraint continuation
    let mut curr = node.parent();
    while let Some(n) = curr {
        let kind = n.kind();
        if matches!(
            kind,
            "find_statement"
                | "given_statement"
                | "letting_statement"
                | "dominance_relation"
                | "bool_expr"
                | "comparison_expr"
                | "arithmetic_expr"
                | "atom"
        ) {
            return false;
        }
        curr = n.parent();
    }

    // check for the first non-whitespace character on the line before the error node
    let line = source.lines().nth(node.start_position().row).unwrap_or("");
    let first_non_witespace = line
        .as_bytes()
        .iter()
        .take_while(|b| b.is_ascii_whitespace())
        .count();

    // if the error node is before or at the first non-whitespace character, it's a malformed line error
    // if the first non-whitespace character is after the error node, it could be a constraint continuation
    if node.start_position().column <= first_non_witespace || error_node_out_of_range(node, source)
    {
        if first_non_witespace > 0 && is_constraint_continuation(source, node.start_position().row)
        {
            return false;
        }
        return true;
    }
    false
}

/// Checks if a line is a continuation of a constraint (i.e., it ends with a comma or has "such that" at the start).
fn is_constraint_continuation(source: &str, row: usize) -> bool {
    let lines: Vec<&str> = source.lines().collect();
    if row == 0 {
        return false;
    }

    let mut r = row;
    while r > 0 {
        r -= 1;
        let line = lines.get(r).copied().unwrap_or("");
        let line = line.split('$').next().unwrap_or("").trim_end();
        if line.trim().is_empty() {
            continue;
        }
        let lower = line.trim_start().to_ascii_lowercase();
        return lower.starts_with("such that") || line.ends_with(',');
    }
    false
}

/// Coverts a token name into a more user-friendly format for error messages.
/// Removes underscores, replaces certain keywords with more natural language, and adds appropriate articles.
fn user_friendly_token_name(token: &str, article: bool) -> String {
    let capitalized = if token.contains("atom") {
        "Expression".to_string()
    } else if token == "COLON" {
        ":".to_string()
    } else {
        let friendly_name = token
            .replace("literal", "")
            .replace("int", "Integer")
            .replace("expr", "Expression")
            .replace('_', " ");
        friendly_name
            .split_whitespace()
            .map(|word| word.capitalize())
            .collect::<Vec<_>>()
            .join(" ")
    };

    if !article {
        return capitalized;
    }
    let first_char = capitalized.chars().next().unwrap();
    let article = match first_char.to_ascii_lowercase() {
        'a' | 'e' | 'i' | 'o' | 'u' => "an",
        _ => "a",
    };
    format!("{} {}", article, capitalized)
}

// Generates an informative error message for malformed lines
fn generate_malformed_line_message(line: usize, source: &str) -> String {
    let got = source.lines().nth(line).unwrap_or("").trim();
    let got = got.split('$').next().unwrap_or("").trim_end();
    let got = got.replace('"', "\\\"");
    let mut words = got.split_whitespace();
    let first = words.next().unwrap_or("").to_ascii_lowercase();
    let second = words.next().unwrap_or("").to_ascii_lowercase();

    let expected = match first.as_str() {
        "find" => "a find declaration statement",
        "findAux" => "a findAux declaration statement",
        "letting" => "a letting declaration statement",
        "given" => "a given declaration statement",
        "where" => "an instantiation condition",
        "minimising" | "maximising" => "an objective statement",
        // Check for invalid constraint statement
        "such" if second == "that" => "a constraint statement",
        "such" => "a valid top-level statement",
        _ => {
            // Default case for unrecognized starting tokens
            "a valid top-level statement"
        }
    };
    format!("Expected {}, but got '{}'", expected, got)
}

/// Returns true if the node's start or end column is out of range for its line in the source.
fn error_node_out_of_range(node: &tree_sitter::Node, source: &str) -> bool {
    let lines: Vec<&str> = source.lines().collect();
    let start = node.start_position();
    let end = node.end_position();

    let start_line_len = lines.get(start.row).map_or(0, |l| l.len());
    let end_line_len = lines.get(end.row).map_or(0, |l| l.len());

    (start.column > start_line_len) || (end.column > end_line_len)
}

#[cfg(test)]
mod test {

    use super::{
        clamp_range_before_line_comment, detect_syntactic_errors, int_domain_missing_rparen_line,
        is_int_keyword_suffix, is_malformed_line_error, line_start_byte, point_range_at,
        user_friendly_token_name,
    };
    use crate::errors::RecoverableParseError;
    use crate::{parser::traversal::WalkDFS, util::get_tree};

    /// Helper function for tests to compare the actual error with the expected one.
    fn assert_essence_parse_error_eq(a: &RecoverableParseError, b: &RecoverableParseError) {
        assert_eq!(a.msg, b.msg, "error messages differ");
        assert_eq!(a.range, b.range, "error ranges differ");
    }

    #[test]
    fn malformed_line() {
        let source = " a,a,b: int(1..3)";
        let (tree, _) = get_tree(source).expect("Should parse");
        let root_node = tree.root_node();

        let error_node = WalkDFS::with_retract(&root_node, &|_node| false)
            .find(|node| node.is_error())
            .expect("Should find an error node");

        assert!(is_malformed_line_error(&error_node, source));
    }

    #[test]
    fn malformed_find_message() {
        let source = "find >=,b,c: int(1..3)";
        let message = super::generate_malformed_line_message(0, source);
        assert_eq!(
            message,
            "Expected a find declaration statement, but got 'find >=,b,c: int(1..3)'"
        );
    }

    #[test]
    fn malformed_top_level_message() {
        let source = "a >=,b,c: int(1..3)";
        let message = super::generate_malformed_line_message(0, source);
        assert_eq!(
            message,
            "Expected a valid top-level statement, but got 'a >=,b,c: int(1..3)'"
        );
    }

    #[test]
    fn malformed_objective_message() {
        let source = "maximising %x";
        let message = super::generate_malformed_line_message(0, source);
        assert_eq!(
            message,
            "Expected an objective statement, but got 'maximising %x'"
        );
    }

    #[test]
    fn malformed_letting_message() {
        let source = "letting % A be 3";
        let message = super::generate_malformed_line_message(0, source);
        assert_eq!(
            message,
            "Expected a letting declaration statement, but got 'letting % A be 3'"
        );
    }

    #[test]
    fn malformed_constraint_message() {
        let source = "such that % A > 3";
        let message = super::generate_malformed_line_message(0, source);
        assert_eq!(
            message,
            "Expected a constraint statement, but got 'such that % A > 3'"
        );
    }

    #[test]
    fn malformed_top_level_message_2() {
        let source = "such % A > 3";
        let message = super::generate_malformed_line_message(0, source);
        assert_eq!(
            message,
            "Expected a valid top-level statement, but got 'such % A > 3'"
        );
    }

    #[test]
    fn malformed_given_message() {
        let source = "given 1..3)";
        let message = super::generate_malformed_line_message(0, source);
        assert_eq!(
            message,
            "Expected a given declaration statement, but got 'given 1..3)'"
        );
    }

    #[test]
    fn malformed_where_message() {
        let source = "where x>6";
        let message = super::generate_malformed_line_message(0, source);
        assert_eq!(
            message,
            "Expected an instantiation condition, but got 'where x>6'"
        );
    }

    #[test]
    fn user_friendly_token_name_article() {
        assert_eq!(
            user_friendly_token_name("int_domain", false),
            "Integer Domain"
        );
        assert_eq!(
            user_friendly_token_name("int_domain", true),
            "an Integer Domain"
        );
        // assert_eq!(user_friendly_token_name("atom", true), "an Expression");
        assert_eq!(user_friendly_token_name("COLON", false), ":");
    }

    #[test]
    fn missing_domain() {
        let source = "find x:";
        let (tree, _) = get_tree(source).expect("Should parse");
        let mut errors = vec![];
        detect_syntactic_errors(source, &tree, &mut errors);
        assert_eq!(errors.len(), 1, "Expected exactly one diagnostic");

        let error = &errors[0];

        assert_essence_parse_error_eq(
            error,
            &RecoverableParseError::new(
                "Missing Domain".to_string(),
                Some(tree_sitter::Range {
                    start_byte: 7,
                    end_byte: 7,
                    start_point: tree_sitter::Point { row: 0, column: 7 },
                    end_point: tree_sitter::Point { row: 0, column: 7 },
                }),
            ),
        );
    }

    #[test]
    fn line_start_byte_returns_correct_offsets() {
        let source = "a\nbc\ndef";
        let bytes = source.as_bytes();
        assert_eq!(line_start_byte(bytes, 0), 0);
        assert_eq!(line_start_byte(bytes, 1), 2);
        assert_eq!(line_start_byte(bytes, 2), 5);
    }

    #[test]
    fn point_range_at_returns_correct_zero_length_range() {
        let source = "a\nbc\ndef";
        let range = point_range_at(source, 1, 1); // points to 'c'
        assert_eq!(range.start_point.row, 1);
        assert_eq!(range.start_point.column, 1);
        assert_eq!(range.end_point, range.start_point);
        assert_eq!(range.start_byte, 3);
        assert_eq!(range.end_byte, 3);
    }

    #[test]
    fn clamp_range_before_line_comment_clamps_end_to_before_dollar() {
        let source = "find x: int(1..3 $comment";
        let mut range = tree_sitter::Range {
            start_byte: 0,
            end_byte: source.len(),
            start_point: tree_sitter::Point { row: 0, column: 0 },
            end_point: tree_sitter::Point {
                row: 0,
                column: source.len(),
            },
        };

        clamp_range_before_line_comment(&mut range, source);

        // "find x: int(1..3" ends at byte/column 16; the `$comment` suffix must be excluded.
        assert_eq!(range.end_point.row, 0);
        assert_eq!(range.end_point.column, 16);
        assert_eq!(range.end_byte, 16);
    }

    #[test]
    fn int_keyword_suffix_checks_word_boundary() {
        assert!(is_int_keyword_suffix("find x: int"));
        assert!(!is_int_keyword_suffix("foo"));
        assert!(!is_int_keyword_suffix("mint"));
    }

    #[test]
    fn int_domain_missing_rparen_line_positive_and_negative_cases() {
        let ok = "find x: int(1..2";
        let start = ok.find('(').unwrap();
        assert!(int_domain_missing_rparen_line(ok, start, ok.len()));

        let has_rparen = "find x: int(1..2)";
        let start = has_rparen.find('(').unwrap();
        assert!(!int_domain_missing_rparen_line(
            has_rparen,
            start,
            has_rparen.len()
        ));

        let trailing = "find x: int(1..2 foo";
        let start = trailing.find('(').unwrap();
        let end = trailing.find(" foo").unwrap();
        assert!(!int_domain_missing_rparen_line(trailing, start, end));

        let print_like = "find x: print(1..2";
        let start = print_like.find('(').unwrap();
        assert!(!int_domain_missing_rparen_line(
            print_like,
            start,
            print_like.len()
        ));
    }
}
