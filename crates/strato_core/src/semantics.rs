//! Phase 3 semantic fact normalization through the adapter boundary.

use std::collections::{BTreeMap, BTreeSet};

use strato_ty_adapter::{facade::FacadeError, targets as adapter};
use thiserror::Error;

use crate::{
    parser::{ParsedProject, convert_location, utf8_path},
    types::{AnalysisWarning, FileKind, SemanticCall, SemanticFacts, SemanticTarget},
};

/// Fatal semantic setup errors.
#[derive(Debug, Error)]
pub enum SemanticError {
    /// Reserved for future fatal semantic setup failures.
    #[error(transparent)]
    Adapter(#[from] FacadeError),
}

/// Compatibility entry point. All unresolved imports remain visible even
/// when the database recognizes a particular call in the missing module.
pub fn analyze_with_database(
    parsed: &ParsedProject,
    _database: &crate::types::BlockingDatabase,
) -> Result<SemanticFacts, SemanticError> {
    analyze_semantics(parsed)
}

/// Query normalized semantic facts through the adapter facade.
pub fn analyze_semantics(parsed: &ParsedProject) -> Result<SemanticFacts, SemanticError> {
    Ok(normalize(parsed, parsed.facade.project_semantics(), false))
}

// Unknown receiver placeholders are needed during dispatch, but cannot
// add edges afterwards. Unresolved-site coverage is tracked separately.
// Keep the full public facts API, including every placeholder.
pub(crate) fn graph_call(call: &adapter::AdapterCallSemantic) -> bool {
    !call.target.is_unknown()
        || call.is_to_thread
        || call.is_event_loop_run_in_executor
        || call.kind == adapter::AdapterCallKind::Annotation
}

pub(crate) fn normalize_graph(
    parsed: &ParsedProject,
    files: strato_ty_adapter::facade::ProjectSemantics,
) -> SemanticFacts {
    normalize(parsed, files, true)
}

fn normalize(
    parsed: &ParsedProject,
    files: strato_ty_adapter::facade::ProjectSemantics,
    graph_only: bool,
) -> SemanticFacts {
    let mut caches = BTreeMap::new();
    let mut submitted = BTreeSet::new();
    let mut unresolved_calls = 0;
    let mut unselected_definitions = BTreeMap::new();
    let mut unresolved_sites = BTreeMap::new();
    let mut startup_imports = BTreeMap::new();
    let mut unresolved_imports = BTreeMap::new();
    let mut module_names = BTreeMap::new();
    let mut stub_annotations = BTreeMap::new();
    let mut calls_by_path = BTreeMap::new();
    let mut warnings = Vec::new();

    for (file, facts) in files {
        match facts {
            Ok(semantics) => {
                unresolved_calls += semantics.unresolved_calls;
                let path = owned_path(semantics.path);
                if let Some(module) = semantics.module_name {
                    module_names.insert(path.clone(), module);
                }
                let calls = semantics
                    .calls
                    .into_iter()
                    .filter(|call| !graph_only || graph_call(call))
                    .map(convert_call)
                    .collect::<Vec<_>>();
                let is_stub = parsed
                    .syntax_by_path
                    .get(&path)
                    .is_some_and(|syntax| syntax.kind == FileKind::Stub);
                if !is_stub {
                    if semantics.caches != strato_ty_adapter::facade::CacheFacts::default() {
                        caches.insert(path.clone(), semantics.caches);
                    }
                    submitted.extend(semantics.submitted.into_iter().map(String::from));
                    if !semantics.startup_imports.is_empty() {
                        startup_imports.insert(
                            path.clone(),
                            semantics
                                .startup_imports
                                .into_iter()
                                .map(owned_path)
                                .collect(),
                        );
                    }
                    if !semantics.unresolved_sites.is_empty() {
                        unresolved_sites.insert(path.clone(), semantics.unresolved_sites);
                    }
                    if !semantics.unselected_definitions.is_empty() {
                        unselected_definitions.insert(
                            path.clone(),
                            semantics
                                .unselected_definitions
                                .into_iter()
                                .map(owned_path)
                                .collect(),
                        );
                    }
                    for module in semantics.unresolved_imports {
                        if matches!(module.as_str(), "strato" | "strato._annotations") {
                            continue;
                        }
                        unresolved_imports
                            .entry(path.clone())
                            .or_insert_with(BTreeSet::new)
                            .insert(module.clone());
                        // Modeling one public API does not resolve other imported symbols.
                        warnings.push(AnalysisWarning::Import {
                            path: Some(path.clone()),
                            message: format!("Unresolvable import: {module}"),
                        });
                    }
                }
                if !calls.is_empty() {
                    if is_stub {
                        stub_annotations.insert(path, calls);
                    } else {
                        calls_by_path.insert(path, calls);
                    }
                }
            }
            Err(error) => warnings.push(AnalysisWarning::Adapter {
                path: Some(utf8_path(file.path())),
                error: error.to_string(),
            }),
        }
    }

    SemanticFacts {
        caches,
        submitted,
        unselected_definitions,
        unresolved_sites,
        startup_imports,
        unresolved_imports,
        unresolved_calls,
        stub_annotations,
        module_names,
        calls_by_path,
        warnings,
    }
}

fn owned_path(path: std::path::PathBuf) -> camino::Utf8PathBuf {
    camino::Utf8PathBuf::from_path_buf(path).expect("adapter paths are valid UTF-8")
}

pub(crate) fn convert_call(call: adapter::AdapterCallSemantic) -> SemanticCall {
    SemanticCall {
        conditions: call.conditions,
        bindings: call.bindings,
        forwarded: call.forwarded,
        poll_arguments: call.poll_arguments.into_iter().map(convert_param).collect(),
        nonblocking_socket: call.nonblocking_socket,
        definition_path: call.definition_path.map(owned_path),
        reason: call.reason,
        enclosing_qualified_name: call.enclosing_qualified_name,
        expression: call.expression,
        kind: call.kind,
        module_name: call.module_name,
        arguments: call
            .arguments
            .into_iter()
            .map(|(param, target)| (convert_param(param), convert_target(target)))
            .collect(),
        invoked: call
            .invoked
            .into_iter()
            .map(|invocation| crate::types::CallbackInvocation {
                selector: convert_param(invocation.selector),
                site: convert_location(invocation.site),
                bindings: invocation.bindings,
                forwarded: invocation.forwarded,
            })
            .collect(),
        callable_param: call.callable_param.map(convert_param),
        is_to_thread: call.is_to_thread,
        target: convert_target(call.target),
        is_event_loop_run_in_executor: call.is_event_loop_run_in_executor,
        location: convert_location(call.location),
    }
}

fn convert_param(param: adapter::CallableParam) -> crate::types::CallableParam {
    match param {
        adapter::CallableParam::Position(index) => crate::types::CallableParam::Position(index),
        adapter::CallableParam::Keyword(name) => crate::types::CallableParam::Keyword(name),
    }
}

fn convert_target(target: adapter::ResolvedTarget) -> SemanticTarget {
    match target {
        adapter::ResolvedTarget::FirstPartyDefinition(definition) => {
            if definition.as_str().ends_with(":<anonymous>") {
                SemanticTarget::Unknown
            } else {
                SemanticTarget::FirstPartyDefinition(definition.into())
            }
        }
        adapter::ResolvedTarget::ExternalQualifiedNames(names) => {
            SemanticTarget::ExternalQualifiedNames(names)
        }
        adapter::ResolvedTarget::Unknown => SemanticTarget::Unknown,
    }
}
