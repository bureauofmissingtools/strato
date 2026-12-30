//! Per-call branch summaries shared by semantic extraction and graph traversal.
//!
//! Forwardable facts begin with a Python parameter. The remainder distinguishes
//! truthiness, None checks and type predicates. A complete nominal ancestry
//! list is evidence from an actual constructor or literal, never an annotation.

const TYPES: &str = " types ";
const TEST: &str = " isinstance ";
const EXACT: &str = " type is ";
/// A concrete subclass inherits this async entry. An explicit call must
/// use only the receiver provided by that invocation.
pub const ENTRY_ONLY: &str = " inherited entry";
/// A registered callback in a memoized lookup needs evidence of first use.
pub const COLD_FACTORY: &str = " cold factory";
pub(crate) const CURRENT_THREAD: &str = " current thread";
/// Ambient fact supplied only for Home Assistant event-loop entries.
pub const HOME_ASSISTANT_LOOP: &str = " homeassistant loop";
/// A concurrent future cannot wait here because it has already completed.
pub const FUTURE_READY: &str = " future ready";
/// This invocation only inspects or changes local SQLite state.
pub const SQLITE_LOCAL: &str = " sqlite local";
/// The argument identifies a filesystem path.
pub const DISK_PATH: &str = " disk path";
/// Receiver of a generic read or cast that requires proven file backing.
pub const BUFFERED_INPUT: &str = " buffered input";
/// A generic stream operation requiring a concrete unbuffered file.
pub const RAW_FILE: &str = " raw file";
/// A previous call may have closed or taken ownership of a stream.
pub const STREAM_PASSED: &str = " stream passed";
const OPAQUE: &str = " opaque";
const ANY: &str = " any ";

/// A branch is feasible if any of these alternative predicates holds.
#[must_use]
pub fn any(terms: &[(String, bool)]) -> (String, bool) {
    let terms = terms
        .iter()
        .map(|(key, positive)| format!("{}{key}", if *positive { '+' } else { '-' }))
        .collect::<Vec<_>>();
    (format!("{ANY}{}", terms.join("\u{1f}")), true)
}

// A guard can be feasible without being proven. This marker has no parameter
// prefix, cannot be forwarded and affects confidence only. It is a semantic
// edge condition, never part of a cached syntax artifact.
pub(crate) fn opaque() -> (String, bool) {
    (OPAQUE.into(), true)
}

/// These markers affect reachability confidence, never target selection.
/// An empty guard list also allows unconditional dispatch.
#[must_use]
pub fn only_opaque(conditions: &[(String, bool)]) -> bool {
    conditions.iter().all(|(key, _)| key == OPAQUE)
}

pub(crate) fn exact_test(parameter: &str, class: &str) -> String {
    format!("{parameter}{EXACT}{class}")
}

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

// Inherited dispatch can be known even when the full ancestry is not.
// Never use a dispatch-only fact for type tests or coverage reconciliation.
pub(crate) fn dispatch_class(parameter: &str, class: &str) -> (String, bool) {
    (format!("{parameter} receiver direct:{class}"), true)
}

pub(crate) fn receiver(key: &str) -> Option<(&str, &str)> {
    exact(key).or_else(|| key.split_once(" receiver "))
}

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

/// A capability required for an operation, forwarded with its parameter.
/// Like dispatch, an unproven capability never enables a speculative call.
#[must_use]
pub fn evidence(parameter: &str, kind: &str) -> (String, bool) {
    (format!("{parameter} evidence {kind}"), true)
}

pub(crate) fn dispatch(receiver: &str, class: &str) -> String {
    format!("{DISPATCH}{receiver} {class}")
}

/// Rename a predicate when an argument passes unchanged across a call.
#[must_use]
pub fn forward(key: &str, source: &str, target: &str) -> Option<String> {
    if key == OPAQUE {
        return None;
    }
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
    if let Some((param, class)) = key.split_once(EXACT) {
        let (path, ty) = exact(fact)?;
        return (path == param).then_some(class == ty);
    }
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
    conditions
        .iter()
        .any(|(key, expected)| contradicts_one(facts, key, *expected))
}

/// An explicit positive class test supports this route for the current input.
#[must_use]
pub fn proven_type_guard(facts: &[(String, bool)], conditions: &[(String, bool)]) -> bool {
    conditions
        .iter()
        .any(|(key, yes)| *yes && key.contains(TEST))
        && entails(facts, conditions)
}

/// All tracked predicates are supported by positive evidence. An unresolved
/// receiver leaves the fallback dispatch feasible, but does not prove it.
#[must_use]
pub fn entails(facts: &[(String, bool)], conditions: &[(String, bool)]) -> bool {
    conditions.iter().all(|(key, expected)| {
        if let Some((path, class)) = key.strip_prefix(DISPATCH).and_then(|s| s.split_once(' ')) {
            return facts
                .iter()
                .filter_map(|(k, _)| receiver(k))
                .any(|(p, ty)| p == path && (ty == class) == *expected);
        }
        contradicts_one(facts, key, !*expected)
    })
}

fn contradicts_one(facts: &[(String, bool)], key: &str, expected: bool) -> bool {
    if key
        .split_once(' ')
        .is_some_and(|(_, rest)| rest.starts_with("evidence "))
    {
        return expected != facts.iter().any(|(k, v)| *v && k == key);
    }
    if let Some(group) = key.strip_prefix(ANY) {
        let mut alternatives = group
            .split('\u{1f}')
            .filter_map(|term| term.split_at_checked(1));
        return if expected {
            alternatives.all(|(sign, inner)| contradicts_one(facts, inner, sign == "+"))
        } else {
            alternatives.any(|(sign, inner)| contradicts_one(facts, inner, sign != "+"))
        };
    }
    if key == CURRENT_THREAD {
        return !expected;
    }
    if key == OPAQUE {
        return false;
    }
    if let Some(pair) = key.strip_prefix(DISPATCH).and_then(|s| s.split_once(' ')) {
        return expected != facts.iter().any(|(k, _)| receiver(k) == Some(pair));
    }
    if key.starts_with(" init ") {
        return key.rsplit_once(' ').is_some_and(|(init, param)| {
            facts.iter().any(|(name, _)| name == init)
                && facts.iter().any(|(name, value)| {
                    name.strip_suffix(" truth") == Some(param) && *value != expected
                })
        });
    }
    // Literal strings use the same escaped, quoted representation on both
    // sides. Drop just the final quote of the prefix, not the opening quote.
    if let Some((path, prefix)) = key.split_once(" startswith ")
        && let Some(prefix) = prefix.strip_suffix('"')
        && let Some((_, actual)) = facts
            .iter()
            .filter(|(_, yes)| *yes)
            .filter_map(|(k, _)| k.split_once(" equals "))
            .find(|(p, v)| *p == path && v.starts_with('"'))
    {
        return actual.starts_with(prefix) != expected;
    }
    if let Some((path, value)) = key.split_once(" equals ")
        && let Some((_, actual)) = facts
            .iter()
            .filter(|(_, yes)| *yes)
            .filter_map(|(name, _)| name.split_once(" equals "))
            .find(|(p, _)| *p == path)
    {
        return (actual == value) != expected;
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
                return expected;
            }
            return facts.iter().any(|(k, v)| {
                k.strip_suffix(" truth") == Some(param) && (*v == identity) != expected
            });
        }
    }
    facts.iter().any(|(name, value)| {
        if (name == key && literal.is_none()) || name.strip_suffix(" truth") == Some(key) {
            *value != expected
        } else {
            proves_type(key, name).is_some_and(|v| v != expected)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::{concrete, contradicts, dispatch, entails, exact_test, forward, opaque, type_test};

    #[test]
    fn a_feasible_partial_condition_is_not_proven() {
        let facts = [("opt truth".to_owned(), true)];
        let mut conditions = vec![("opt".to_owned(), true)];
        assert!(entails(&facts, &conditions));
        assert!(!entails(&[], &conditions));
        conditions.push(opaque());
        assert!(!entails(&facts, &conditions));
        assert!(!contradicts(&facts, &conditions));
        assert!(contradicts(&[("opt truth".to_owned(), false)], &conditions));
        assert_eq!(forward(&opaque().0, "opt", "flag"), None);
    }

    #[test]
    fn exact_type_evidence_distinguishes_the_declared_base_and_actual_dispatch() {
        let facts = [concrete("item", &["Child".into(), "Base".into()])];
        let conditions = [
            (type_test("item", &["Base".into()]), true),
            (exact_test("item", "Base"), false),
            (dispatch("item", "Child"), true),
        ];
        assert!(entails(&facts, &conditions));
        assert!(!contradicts(&facts, &conditions));
        let fallback = [(dispatch("item", "Other"), false)];
        assert!(!contradicts(&[], &fallback));
        assert!(!entails(&[], &fallback));
        assert!(entails(&facts, &fallback));
    }
}
