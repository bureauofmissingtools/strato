//! Per-call branch summaries shared by semantic extraction and graph traversal.
//!
//! The first word always names a Python parameter. The remainder distinguishes
//! truthiness, None checks and type predicates. A complete nominal ancestry
//! list is evidence from an actual constructor or literal, never an annotation.

const TYPES: &str = " types ";
const TEST: &str = " isinstance ";

pub(crate) fn type_test(parameter: &str, classes: &[String]) -> String {
    format!("{parameter}{TEST}{}", classes.join("|"))
}

pub(crate) fn concrete(parameter: &str, classes: &[String]) -> (String, bool) {
    (format!("{parameter}{TYPES}{}", classes.join("|")), true)
}

// A mutable container can change truthiness after a guard returns.
pub(crate) fn stable_guard(key: &str) -> bool {
    key.contains(TEST) || key.ends_with(" is None")
}

/// Rename a predicate when an argument passes unchanged across a call.
#[must_use]
pub fn forward(key: &str, source: &str, target: &str) -> Option<String> {
    let suffix = key.strip_prefix(source)?;
    (suffix.is_empty() || suffix.starts_with(' ')).then(|| format!("{target}{suffix}"))
}

fn proves_type(key: &str, fact: &str) -> Option<bool> {
    let (param, classes) = key.split_once(TEST)?;
    let types = fact.strip_prefix(param)?.strip_prefix(TYPES)?;
    if classes
        .split('|')
        .any(|class| types.split('|').any(|ty| ty == class))
    {
        return Some(true);
    }
    // IO ABCs allow virtual subclasses. The absence of a declared base
    // does not prove a negative in that case.
    (!classes.split('|').any(|class| class.starts_with("io."))).then_some(false)
}

/// Is an edge unreachable for the current argument values? With no proof
/// either way, both branches remain possible.
#[must_use]
pub fn contradicts(facts: &[(String, bool)], conditions: &[(String, bool)]) -> bool {
    conditions.iter().any(|(key, expected)| {
        facts.iter().any(|(name, value)| {
            if name == key {
                value != expected
            } else {
                proves_type(key, name).is_some_and(|v| v != *expected)
            }
        })
    })
}
