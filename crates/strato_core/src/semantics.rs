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

/// Query normalized semantic facts through the adapter facade.
pub fn analyze_semantics(parsed: &ParsedProject) -> Result<SemanticFacts, SemanticError> {
    let database = crate::database::effective_database(&crate::types::BlockingConfig::default());
    analyze_with_database(parsed, &database)
}

/// Query semantic facts against the effective project blocking database.
pub fn analyze_with_database(
    parsed: &ParsedProject,
    database: &crate::types::BlockingDatabase,
) -> Result<SemanticFacts, SemanticError> {
    let mut unresolved_calls = 0;
    let mut module_names = BTreeMap::new();
    let mut stub_annotations = BTreeMap::new();
    let mut calls_by_path = BTreeMap::new();
    let mut warnings = Vec::new();

    for (file, facts) in parsed
        .facade
        .map_files(|facade, file| (file.clone(), facade.semantic_facts_in_file(file.id())))
    {
        let path = utf8_path(file.path());
        match facts {
            Ok(semantics) => {
                unresolved_calls += semantics.unresolved_calls;
                let path = utf8_path(&semantics.path);
                if let Some(module) = semantics.module_name {
                    module_names.insert(path.clone(), module);
                }
                let calls = semantics
                    .calls
                    .into_iter()
                    .map(convert_call)
                    .collect::<Vec<_>>();
                let is_stub = parsed
                    .syntax_by_path
                    .get(&path)
                    .is_some_and(|syntax| syntax.kind == FileKind::Stub);
                if !is_stub {
                    for module in semantics.unresolved_imports {
                        let prefix = format!("{module}.");
                        let known = calls.iter().any(|call| {
                            let SemanticTarget::ExternalQualifiedNames(names) = &call.target else {
                                return false;
                            };
                            names.iter().any(|name| {
                                name.starts_with(&prefix) && database.matches_blocking_target(name)
                            })
                        });
                        if !known && !matches!(module.as_str(), "strato" | "strato._annotations") {
                            warnings.push(AnalysisWarning::General {
                                path: Some(path.clone()),
                                message: format!("Unresolvable import: {module}"),
                            });
                        }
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
                path: Some(path),
                error: error.to_string(),
            }),
        }
    }

    Ok(SemanticFacts {
        unresolved_calls,
        stub_annotations,
        module_names,
        calls_by_path,
        warnings,
    })
}

fn convert_call(call: adapter::AdapterCallSemantic) -> SemanticCall {
    SemanticCall {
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
            .map(|(param, loc)| (convert_param(param), convert_location(loc)))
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
                SemanticTarget::FirstPartyDefinition(definition.as_str().to_owned())
            }
        }
        adapter::ResolvedTarget::ExternalQualifiedNames(names) => {
            SemanticTarget::ExternalQualifiedNames(names.into_iter().collect::<BTreeSet<_>>())
        }
        adapter::ResolvedTarget::Unknown => SemanticTarget::Unknown,
    }
}
