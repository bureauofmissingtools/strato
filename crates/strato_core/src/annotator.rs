//! Annotation classification over Strato-owned syntax and semantic facts.

use std::collections::{BTreeMap, BTreeSet};

use crate::{
    graph::{BlockingStatus, CallableKind},
    types::{
        CallableParam, ExecutorWrapperConfig, FileSyntax, SemanticCallKind, SemanticFacts,
        SemanticTarget,
    },
};

/// Resolved annotation effects for graph construction.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AnnotationEffects {
    /// Descriptor and method categories from resolved decorators.
    pub kinds: BTreeMap<String, CallableKind>,
    /// Blocking status overrides by first-party definition key.
    pub statuses: BTreeMap<String, BlockingStatus>,
    /// Optional explanation supplied by the author.
    pub reasons: BTreeMap<String, String>,
    /// First-party executor wrappers declared with `@unblocker`.
    pub executor_wrappers: BTreeMap<String, ExecutorWrapperConfig>,
    /// Decorated sync callables that run on a worker by default.
    pub offloaded: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum AnnotationKind {
    Blocking,
    NonBlocking,
    Unblocker { callable_param: CallableParam },
}

/// These adapters replace a decorated synchronous callable with an awaitable
/// that runs the original body in a worker. They can also wrap a callback inline.
pub(crate) fn is_sync_adapter(name: &str) -> bool {
    matches!(
        name,
        "asgiref.sync.sync_to_async"
            | "asgiref.sync.SyncToAsync"
            | "channels.db.database_sync_to_async"
            | "channels.db.DatabaseSyncToAsync"
    )
}

/// Classify resolved Strato annotations from syntax plus facade-normalized call facts.
#[must_use]
pub fn classify_annotations(
    syntax_by_path: &BTreeMap<camino::Utf8PathBuf, FileSyntax>,
    semantic_facts: &SemanticFacts,
) -> AnnotationEffects {
    let mut effects = AnnotationEffects::default();
    for (path, calls) in semantic_facts
        .calls_by_path
        .iter()
        .chain(&semantic_facts.stub_annotations)
    {
        if !syntax_by_path.contains_key(path) {
            continue;
        }
        for call in calls {
            if call.kind != SemanticCallKind::Annotation {
                continue;
            }
            let Some(enclosing) = call.enclosing_qualified_name.as_deref() else {
                continue;
            };
            let enclosing_key = format!("{path}:{enclosing}");
            if let SemanticTarget::ExternalQualifiedNames(names) = &call.target
                && names.iter().any(|name| {
                    is_sync_adapter(name) || name == "tornado.concurrent.run_on_executor"
                })
            {
                effects.offloaded.insert(enclosing_key);
                continue;
            }
            if let SemanticTarget::ExternalQualifiedNames(names) = &call.target
                && let Some(kind) = names.iter().find_map(|name| match name.as_str() {
                    "builtins.property"
                    | "builtins.property.getter"
                    | "functools.cached_property" => Some(CallableKind::Property),
                    "builtins.property.setter" => Some(CallableKind::PropertySetter),
                    "builtins.property.deleter" => Some(CallableKind::PropertyDeleter),
                    "builtins.staticmethod" => Some(CallableKind::StaticMethod),
                    "builtins.classmethod" => Some(CallableKind::ClassMethod),
                    _ => None,
                })
            {
                effects.kinds.insert(enclosing_key, kind);
                continue;
            }
            let Some(annotation) = annotation_kind(&call.target, call.callable_param.as_ref())
            else {
                continue;
            };
            match annotation {
                AnnotationKind::Blocking => {
                    if let Some(reason) = &call.reason {
                        effects
                            .reasons
                            .insert(enclosing_key.clone(), reason.clone());
                    }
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
