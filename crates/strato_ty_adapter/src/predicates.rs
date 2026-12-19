//! Per-call branch summaries shared by semantic extraction and graph traversal.
//!
//! Forwardable facts begin with a Python parameter. The remainder distinguishes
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
pub(crate) fn stable_guard(key: &str) -> String {
    if key.contains(' ') {
        key.to_owned()
    } else {
        format!(" literal {key}")
    }
}

// Field paths are local to a single argument. Bound their depth so that
// recursive wrapping (f(Box(x))) has a finite set of traversal states.
pub(crate) const MAX_FIELDS: usize = 3;

pub(crate) fn exact(key: &str) -> Option<(&str, &str)> {
    let (path, types) = key.split_once(TYPES)?;
    Some((path, types.split('|').next()?))
}

// A property can be overridden on a subclass. These local conditions
// apply only when a direct constructor call chose this initializer.
pub(crate) fn initializer(class: &str) -> String {
    format!(" init {class}")
}

pub(crate) fn property_guard(class: &str, parameter: &str) -> String {
    format!("{} {parameter}", initializer(class))
}

// Dispatch differs from an isinstance guard. Missing evidence must never
// enable a speculative edge. A leading space prevents argument forwarding.
const DISPATCH: &str = " dispatch ";

pub(crate) fn dispatch(receiver: &str, class: &str) -> String {
    format!("{DISPATCH}{receiver} {class}")
}

/// Rename a predicate when an argument passes unchanged across a call.
#[must_use]
pub fn forward(key: &str, source: &str, target: &str) -> Option<String> {
    let suffix = key.strip_prefix(source.trim_end_matches('!'))?;
    let field = suffix.starts_with('.') && !source.ends_with('!');
    if !(field || suffix.is_empty() || suffix.starts_with(' ')) {
        return None;
    }
    let path = suffix.split_once(' ').map_or(suffix, |(p, _)| p);
    (target.matches('.').count() + path.matches('.').count() <= MAX_FIELDS)
        .then(|| format!("{target}{suffix}"))
}

fn proves_type(key: &str, fact: &str) -> Option<bool> {
    let (param, classes) = key.split_once(TEST)?;
    let types = fact.strip_prefix(param)?.strip_prefix(TYPES)?;
    if classes.split('|').any(|class| {
        types
            .split('|')
            .any(|ty| ty == class.trim_start_matches('?'))
    }) {
        return Some(true);
    }
    // IO and project ABCs allow virtual subclasses. The absence of a declared base
    // does not prove a negative in that case.
    (!classes
        .split('|')
        .any(|class| class.starts_with("io.") || class.starts_with('?')))
    .then_some(false)
}

/// Is an edge unreachable for the current argument values? With no proof
/// either way, both branches remain possible.
#[must_use]
pub fn contradicts(facts: &[(String, bool)], conditions: &[(String, bool)]) -> bool {
    conditions.iter().any(|(key, expected)| {
        if let Some(pair) = key.strip_prefix(DISPATCH).and_then(|s| s.split_once(' ')) {
            return *expected != facts.iter().any(|(k, _)| exact(k) == Some(pair));
        }
        if key.starts_with(" init ") {
            return key.rsplit_once(' ').is_some_and(|(init, param)| {
                facts.iter().any(|(name, _)| name == init)
                    && facts.iter().any(|(name, value)| {
                        name.strip_suffix(" truth") == Some(param) && value != expected
                    })
            });
        }
        let literal = key.strip_prefix(" literal ");
        let key = literal.unwrap_or(key);
        for (suffix, identity) in [(" is True", true), (" is False", false)] {
            if let Some(param) = key.strip_suffix(suffix)
                && let Some((_, class)) = facts
                    .iter()
                    .find_map(|(k, _)| exact(k).filter(|(p, _)| *p == param))
            {
                if class != "builtins.bool" {
                    return *expected;
                }
                return facts.iter().any(|(k, v)| {
                    k.strip_suffix(" truth") == Some(param) && (*v == identity) != *expected
                });
            }
        }
        facts.iter().any(|(name, value)| {
            if (name == key && literal.is_none()) || name.strip_suffix(" truth") == Some(key) {
                value != expected
            } else {
                proves_type(key, name).is_some_and(|v| v != *expected)
            }
        })
    })
}
