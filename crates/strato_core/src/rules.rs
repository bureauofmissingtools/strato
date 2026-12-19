//! Convert user and package declarations into predicates on individual calls.
use crate::{
    discovery::dotted_name,
    types::{BlockingCategory, BlockingDatabase, BlockingEntry, SemanticCall},
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use strato_ty_adapter::predicates::{contradicts, entails};

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Library {
    pub distribution: Option<String>,
    pub version: Option<String>,
    pub rules: Vec<Rule>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Rule {
    pub entry: BlockingEntry,
    pub unless: Option<(String, String)>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    schema: u32,
    distribution: Option<String>,
    version: Option<String>,
    rules: toml::Value,
}

impl Library {
    pub fn parse(source: &str, explicit: bool) -> Result<Self, String> {
        let file: File = toml::from_str(source).map_err(|e| e.to_string())?;
        if file.schema != 1
            || file.distribution.is_some() != file.version.is_some()
            || (explicit && file.distribution.is_none())
            || file
                .distribution
                .as_ref()
                .is_some_and(|s| s.trim().is_empty())
            || file
                .version
                .as_ref()
                .is_some_and(|s| s.parse::<pep440_rs::Version>().is_err())
        {
            return Err(
                "Expected schema = 1 and a distribution with an exact version for external files"
                    .into(),
            );
        }
        Ok(Self {
            distribution: file.distribution,
            version: file.version,
            rules: parse_rules(file.rules)?,
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Declaration {
    name: String,
    category: Option<BlockingCategory>,
    reason: Option<String>,
    help: Option<String>,
    unless: Option<BTreeMap<String, toml::Value>>,
}

pub fn parse_rules(value: toml::Value) -> Result<Vec<Rule>, String> {
    let entries: Vec<Declaration> = value
        .try_into()
        .map_err(|e: toml::de::Error| e.to_string())?;
    let mut seen = BTreeSet::new();
    entries
        .into_iter()
        .map(|d| {
            if !dotted_name(&d.name) || !d.name.contains('.') || !seen.insert(d.name.clone()) {
                return Err(format!("Invalid or duplicate blocking rule '{}'", d.name));
            }
            let mut help = d.help.unwrap_or_else(|| "Use an async alternative".into());
            if let Some(reason) = d.reason {
                help = format!("{reason}. {help}");
            }
            let unless = if let Some(map) = d.unless {
                let mut items = map.into_iter();
                let Some((key, value)) = items.next() else {
                    return Err("Empty unless".into());
                };
                if items.next().is_some() || !dotted_name(&key) || key.contains('.') {
                    return Err("Expected one parameter in unless".into());
                }
                help = format!("{help} (unless {key} = {value})");
                let scalar = match value {
                    toml::Value::Boolean(v) => u8::from(v).to_string(),
                    toml::Value::String(v) => format!("{v:?}"),
                    toml::Value::Integer(v) => v.to_string(),
                    toml::Value::Float(v) if v.is_finite() => v.to_string(),
                    _ => return Err("Expected one scalar literal in unless".into()),
                };
                Some((key, scalar))
            } else {
                None
            };
            Ok(Rule {
                entry: BlockingEntry {
                    name: d.name,
                    help,
                    category: d.category.unwrap_or(BlockingCategory::Other),
                },
                unless,
            })
        })
        .collect()
}

impl Rule {
    pub fn install(&self, db: &mut BlockingDatabase) {
        let name = &self.entry.name;
        db.entries.insert(name.clone(), self.entry.clone());
        db.rules.insert(name.clone(), self.clone());
    }
}

pub type Conditions = Vec<(String, bool)>;

// Translate a predicate on the callee's parameter into a predicate on its
// caller. Only a contradiction rules the wait out.
pub fn require_difference(
    call: &SemanticCall,
    param: &str,
    value: &str,
    conditions: &mut Conditions,
) -> bool {
    let test = [(format!("{param} equals {value}"), false)];
    if contradicts(&call.bindings, &test) {
        return false;
    }
    if entails(&call.bindings, &test) {
        return true;
    }
    if let Some((_, source)) = call.forwarded.iter().find(|(key, _)| key == param) {
        let source = source.trim_end_matches('!');
        if let Some(inner) = source.strip_prefix('!') {
            if matches!(value, "0" | "1") {
                conditions.push((inner.to_owned(), value == "1"));
            }
        } else {
            let guard = (format!("{source} equals {value}"), false);
            if contradicts(&call.conditions, std::slice::from_ref(&guard)) {
                return false;
            }
            conditions.push(guard);
        }
    } else {
        conditions.push((" opaque".into(), true));
    }
    true
}
