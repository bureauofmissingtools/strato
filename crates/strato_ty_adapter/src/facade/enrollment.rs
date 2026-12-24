//! Incremental collection within one frozen database and one set of overrides.
//! Only project membership can change as dependency sources are admitted.
use std::collections::{HashMap, HashSet};

use camino::{Utf8Path, Utf8PathBuf};
use ruff_db::files::File;

use super::{
    AdapterFileSemantics, AdapterFileSyntax, FacadeResult, FileInfo, StratoTyFacade, objects,
};
use crate::targets::AdapterCallSemantic;

/// Per-file results in manifest order, after cross-file dispatch.
pub type ProjectSemantics = Vec<(FileInfo, FacadeResult<AdapterFileSemantics>)>;

/// Raw facts and every negative membership test that contributed to them.
/// Positive tests remain true because enrollment is append-only.
struct Collected {
    facts: AdapterFileSemantics,
    external: HashSet<File>,
}

/// A private snapshot of the facade for a single dependency traversal.
pub struct Enrollment {
    facade: StratoTyFacade,
    collected: HashMap<usize, Collected>,
}

/// One dependency, before cross-file dispatch.
pub struct Dependency<'a> {
    /// Text from the same frozen database as the syntax and calls.
    pub source: String,
    /// Owned declarations and call sites.
    pub syntax: AdapterFileSyntax,
    /// Current parser diagnostics.
    pub errors: Vec<String>,
    /// Candidate calls in this file, with membership as of admission.
    pub calls: &'a [AdapterCallSemantic],
}

pub(super) fn resolve(mut files: ProjectSemantics) -> ProjectSemantics {
    let mut sources = files
        .iter_mut()
        .filter_map(|(_, result)| result.as_mut().ok())
        .collect::<Vec<_>>();
    objects::resolve(&mut sources);
    files
}

impl StratoTyFacade {
    /// Collect project coverage before adding dependencies. Dispatch mutates
    /// calls and consumes class tables, so retain only pre-dispatch facts.
    pub fn begin_enrollment(&self, roots: &[Utf8PathBuf]) -> (ProjectSemantics, Enrollment) {
        let mut enrollment = Enrollment {
            facade: self.clone(),
            collected: HashMap::new(),
        };
        if roots.is_empty() {
            return (self.project_semantics(), enrollment);
        }
        let mut raw = self.map_files(|facade, file| {
            let (result, external) = facade
                .project
                .track_external(|| facade.semantic_facts_in_file(file.id()));
            (file.clone(), result, external)
        });
        let has_candidates = raw.iter().any(|(_, result, _)| {
            result.as_ref().is_ok_and(|facts| {
                facts.calls.iter().any(|call| {
                    call.definition_path
                        .as_ref()
                        .is_some_and(|path| roots.iter().any(|r| path.starts_with(r)))
                })
            })
        });
        if has_candidates {
            let order: Vec<_> = (0..raw.len()).collect();
            let copies = self.map_ordered(&order, raw.len() / 8, |_, i| {
                raw[i].1.as_ref().ok().cloned()
            });
            for ((file, _, external), facts) in raw.iter_mut().zip(copies) {
                if let Some(facts) = facts {
                    enrollment.collected.insert(
                        file.id().index(),
                        Collected {
                            facts,
                            external: std::mem::take(external),
                        },
                    );
                }
            }
        }
        (
            resolve(
                raw.into_iter()
                    .map(|(file, facts, _)| (file, facts))
                    .collect(),
            ),
            enrollment,
        )
    }
}

impl Enrollment {
    /// Call only after the resolver root, source type and budgets are checked.
    pub fn include(&mut self, path: &Utf8Path) -> FacadeResult<Dependency<'_>> {
        let (id, source) = self.facade.include_dependency(path)?;
        let syntax = self.facade.syntax_in_file(id)?;
        let errors = self.facade.syntax_errors_in_file(id)?;
        let (references, consulted) = if source.len() >= 8192 && errors.is_empty() {
            super::recover(|| self.facade.dependency_references(id)).unwrap_or_default()
        } else {
            Default::default()
        };
        let (result, mut external) = self
            .facade
            .project
            .track_external(|| self.facade.collect_semantics(id, &references));
        external.extend(consulted);
        let facts = result?;
        let row = self
            .collected
            .entry(id.index())
            .or_insert(Collected { facts, external });
        Ok(Dependency {
            source,
            syntax,
            errors,
            calls: &row.facts.calls,
        })
    }

    /// Re-query only affected files and previous failures. Always recompute
    /// receiver dispatch over the entire final set, including reused files.
    pub fn finish(mut self) -> ProjectSemantics {
        self.collected.retain(|_, row| {
            !row.external
                .iter()
                .any(|f| self.facade.project.contains_raw_file(*f))
        });
        let retained = &self.collected;
        let files = self.facade.map_files(|facade, file| {
            let result = (!retained.contains_key(&file.id().index()))
                .then(|| facade.semantic_facts_in_file(file.id()));
            (file.clone(), result)
        });
        let results = files
            .into_iter()
            .map(|(file, result)| {
                let facts = result.unwrap_or_else(|| {
                    Ok(self
                        .collected
                        .remove(&file.id().index())
                        .expect("retained file")
                        .facts)
                });
                (file, facts)
            })
            .collect();
        resolve(results)
    }
}
