//! Annotation classification over Strato-owned syntax and semantic facts.

use std::collections::{BTreeMap, BTreeSet};

use camino::Utf8Path;

use crate::{
    graph::BlockingStatus,
    types::{CallableParam, ExecutorWrapperConfig, FileSyntax, SemanticFacts, SemanticTarget},
};

/// Resolved annotation effects for graph construction.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AnnotationEffects {
    /// Blocking status overrides by first-party definition key.
    pub statuses: BTreeMap<String, BlockingStatus>,
    /// First-party executor wrappers declared with `@unblocker`.
    pub executor_wrappers: BTreeMap<String, ExecutorWrapperConfig>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum AnnotationKind {
    Blocking,
    NonBlocking,
    Unblocker { callable_param: CallableParam },
}

/// Classify resolved Strato annotations from syntax plus facade-normalized call facts.
#[must_use]
pub fn classify_annotations(
    syntax_by_path: &BTreeMap<camino::Utf8PathBuf, FileSyntax>,
    semantic_facts: &SemanticFacts,
) -> AnnotationEffects {
    let decorators_by_function = syntax_by_path
        .iter()
        .flat_map(|(path, syntax)| {
            syntax
                .functions
                .iter()
                .map(move |function| (path, function))
        })
        .map(|(path, function)| {
            (
                definition_key(path, &function.qualified_name),
                function
                    .decorators
                    .iter()
                    .map(|decorator| normalize_decorator_expression(decorator))
                    .collect::<BTreeSet<_>>(),
            )
        })
        .collect::<BTreeMap<_, _>>();

    let mut effects = AnnotationEffects::default();

    for (path, calls) in &semantic_facts.calls_by_path {
        for call in calls {
            let Some(enclosing) = call.enclosing_qualified_name.as_deref() else {
                continue;
            };
            let enclosing_key = definition_key(path, enclosing);
            let Some(decorators) = decorators_by_function.get(&enclosing_key) else {
                continue;
            };
            let expression = normalize_decorator_expression(call.expression.as_str());
            if !decorators.contains(&expression) {
                continue;
            }
            let Some(annotation) = annotation_kind(&call.target, call.callable_param.as_ref())
            else {
                continue;
            };
            match annotation {
                AnnotationKind::Blocking => {
                    effects
                        .statuses
                        .entry(enclosing_key.clone())
                        .or_insert(BlockingStatus::KnownBlocking);
                }
                AnnotationKind::NonBlocking => {
                    effects
                        .statuses
                        .insert(enclosing_key.clone(), BlockingStatus::KnownNonBlocking);
                }
                AnnotationKind::Unblocker { callable_param } => {
                    effects
                        .executor_wrappers
                        .insert(enclosing_key, ExecutorWrapperConfig { callable_param });
                }
            }
        }
    }

    effects
}

fn definition_key(path: &Utf8Path, qualified_name: &str) -> String {
    format!("{path}:{qualified_name}")
}

fn annotation_kind(
    target: &SemanticTarget,
    param: Option<&CallableParam>,
) -> Option<AnnotationKind> {
    let annotation_name = match target {
        SemanticTarget::ExternalQualifiedNames(names) => names.iter().find_map(|name| {
            ["blocking", "non_blocking", "unblocker"]
                .into_iter()
                .find(|annotation| is_strato_annotation(name, annotation))
        })?,
        SemanticTarget::FirstPartyDefinition(_) | SemanticTarget::Unknown => return None,
    };

    match annotation_name {
        "blocking" => Some(AnnotationKind::Blocking),
        "non_blocking" => Some(AnnotationKind::NonBlocking),
        "unblocker" => Some(AnnotationKind::Unblocker {
            callable_param: param.cloned().unwrap_or(CallableParam::Position(0)),
        }),
        _ => None,
    }
}

fn is_strato_annotation(name: &str, annotation: &str) -> bool {
    name == format!("strato.{annotation}") || name == format!("strato._annotations.{annotation}")
}

fn normalize_decorator_expression(expression: &str) -> String {
    expression.trim().trim_start_matches('@').trim().to_string()
}
