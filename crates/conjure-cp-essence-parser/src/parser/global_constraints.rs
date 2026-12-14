//! Essence names for global constraints and diagnostics for retired operators.

/// Canonical Essence name for the all-different global constraint.
pub const ALL_DIFFERENT: &str = "allDifferent";

/// Canonical Essence name for the all-different-except global constraint.
pub const ALL_DIFFERENT_EXCEPT: &str = "allDifferentExcept";

/// Canonical Essence name for the global cardinality constraint.
pub const GLOBAL_CARDINALITY: &str = "globalCardinality";

/// Canonical Essence name for at-least global cardinality.
pub const AT_LEAST: &str = "atLeast";

/// Canonical Essence name for at-most global cardinality.
pub const AT_MOST: &str = "atMost";

/// Canonical Essence name for element-id lookup.
pub const ELEMENT_ID: &str = "elementId";

/// Suggest the Essence spelling when a retired name parses as a function call.
pub(super) fn replacement_for(operator: &str) -> Option<&'static str> {
    match operator {
        "allDiff" => Some(ALL_DIFFERENT),
        "alldifferent_except" | "alldiff_except" | "allDiffExcept" => Some(ALL_DIFFERENT_EXCEPT),
        "atleast" => Some(AT_LEAST),
        "atmost" => Some(AT_MOST),
        "catchUndef" => Some("catchUndefined"),
        "gcc" | "gccweak" => Some(GLOBAL_CARDINALITY),
        "negative_table" => Some("negativeTable"),
        _ => None,
    }
}
