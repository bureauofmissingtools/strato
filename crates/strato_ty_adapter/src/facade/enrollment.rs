//! Incremental collection within one frozen database and one set of overrides.
//! Only project membership can change as dependency sources are admitted.
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    sync::{Arc, Mutex},
};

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
#[derive(Debug, Clone)]
struct Collected {
    facts: AdapterFileSemantics,
    external: HashSet<File>,
}

/// Keys for Strato's own tracked queries in this project's Salsa database.
#[derive(Default, Debug)]
pub(crate) struct FactMemo {
    state: Mutex<Generation>,
}

#[derive(Default, Debug)]
struct Generation {
    managers: BTreeSet<String>,
    graph_only: bool,
    // One entry per ordinal, with the entire dependency prefix on which
    // membership decisions depended. A changed prefix gets a new key.
    rows: HashMap<usize, (Vec<File>, Collection)>,
    // The same source can have different targets at final membership.
    final_rows: HashMap<usize, (Vec<File>, Collection)>,
}

#[salsa::input(debug)]
struct Collection {
    ordinal: usize,
    split: bool,
}

// Only this module can start a collection. Scope the facade to that call:
// ty owns the concrete database, and cloning its handle would detach reads
// from the current Salsa query. Each key fixes the file, membership prefix
// and override set. All source/type dependencies are tracked by Salsa.
scoped_tls::scoped_thread_local!(static ACTIVE: StratoTyFacade);

// Partition only inside an admitted file. The coordinator reads the same
// queries back inside collect_file so Salsa records *all* type dependencies.
const PARTS: usize = 16;

#[salsa::tracked(no_eq)]
fn reference_part(
    db: &dyn ty_project::Db,
    key: Collection,
    part: usize,
) -> (super::references::References, HashSet<File>) {
    ACTIVE.with(|facade| {
        let id = crate::targets::FileId::new(*key.ordinal(db));
        super::recover(|| facade.reference_part(id, part, PARTS)).unwrap_or_default()
    })
}

#[salsa::tracked(no_eq)]
fn collect_file(db: &dyn ty_project::Db, key: Collection) -> FacadeResult<Arc<Collected>> {
    ACTIVE.with(|facade| {
        let id = crate::targets::FileId::new(*key.ordinal(db));
        let mut references = super::references::References::new();
        let mut consulted = HashSet::new();
        if *key.split(db) {
            for part in 0..PARTS {
                let (batch, external) = reference_part(db, key, part);
                references.extend(batch.clone());
                consulted.extend(external.iter().copied());
            }
        }
        let (facts, mut external) = facade
            .project
            .track_external(|| facade.collect_semantics(id, &references));
        external.extend(consulted);
        if facts.is_err() {
            db.report_untracked_read();
        }
        Ok(Arc::new(Collected {
            facts: facts?,
            external,
        }))
    })
}

/// A private snapshot of the facade for a single dependency traversal.
pub struct Enrollment {
    facade: StratoTyFacade,
    collected: HashMap<usize, Arc<Collected>>,
    prefix: Vec<File>,
    prepared: HashMap<File, (Vec<File>, Arc<Collected>)>,
    cold: bool,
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
    /// True when this snapshot reused the previous tracked project.
    #[must_use]
    pub fn has_prior_collection(&self) -> bool {
        self.project
            .memo
            .as_ref()
            .is_some_and(|memo| !memo.state.lock().unwrap().rows.is_empty())
    }

    /// Collect project coverage before adding dependencies. Dispatch mutates
    /// calls and consumes class tables, so retain only pre-dispatch facts.
    pub fn begin_enrollment(&self, roots: &[Utf8PathBuf]) -> (ProjectSemantics, Enrollment) {
        self.begin_enrollment_with(roots, |_, _| {})
    }

    /// Offer cold per-file results to a prefetcher while other project
    /// modules are still resolving. These calls precede receiver dispatch.
    /// The callback cannot affect authoritative project membership.
    pub fn begin_enrollment_with(
        &self,
        roots: &[Utf8PathBuf],
        prefetch: impl Fn(&Self, &[AdapterCallSemantic]) + Sync,
    ) -> (ProjectSemantics, Enrollment) {
        let mut enrollment = Enrollment {
            facade: self.clone(),
            collected: HashMap::new(),
            prefix: Vec::new(),
            prepared: HashMap::new(),
            cold: !self.has_prior_collection(),
        };
        if roots.is_empty() && self.project.memo.is_none() {
            return (self.project_semantics(), enrollment);
        }
        let raw = self.map_first_party(enrollment.cold, |facade, file| {
            let result = facade.collect_tracked(file.id(), &[], false, false);
            if enrollment.cold
                && !roots.is_empty()
                && let Ok(row) = &result
            {
                prefetch(facade, &row.facts.calls);
            }
            (file.clone(), result)
        });
        let has_candidates = raw.iter().any(|(_, result)| {
            result.as_ref().is_ok_and(|facts| {
                facts.facts.calls.iter().any(|call| {
                    call.definition_path
                        .as_ref()
                        .is_some_and(|path| roots.iter().any(|r| path.starts_with(r)))
                })
            })
        });
        if has_candidates {
            for (file, result) in &raw {
                if let Ok(row) = result {
                    enrollment
                        .collected
                        .insert(file.id().index(), Arc::clone(row));
                }
            }
        }
        let order: Vec<_> = (0..raw.len()).collect();
        let copies = self.map_ordered(&order, raw.len() / 8, |facade, i| {
            // After all first-party visitors finish, release their ASTs before
            // dispatch. Tracked calls remain valid. Ruff can reload the module
            // from this same snapshot if a later query needs it.
            if enrollment.cold && raw[i].1.is_ok() {
                let _ = super::recover(|| {
                    use ty_python_semantic::Db as _;
                    let db = facade.project.db();
                    if let Some(file) = facade.project.project_file(raw[i].0.id()) {
                        ruff_db::parsed::parsed_module(
                            db,
                            db.program_file(file.raw).python_file(db),
                        )
                        .clear();
                    }
                });
            }
            raw[i]
                .1
                .as_ref()
                .ok()
                .filter(|r| Arc::strong_count(r) > 1)
                .map(|r| r.facts.clone())
        });
        let files = raw
            .into_iter()
            .zip(copies)
            .map(|((file, row), copy)| {
                (
                    file,
                    row.map(|r| copy.unwrap_or_else(|| Arc::unwrap_or_clone(r).facts)),
                )
            })
            .collect();
        (resolve(files), enrollment)
    }

    fn collect_tracked(
        &self,
        id: crate::targets::FileId,
        prefix: &[File],
        parallel: bool,
        finalized: bool,
    ) -> FacadeResult<Arc<Collected>> {
        if let Some(memo) = &self.project.memo {
            let db = self.project.db();
            let (key, first) = {
                let mut state = memo.state.lock().unwrap();
                // Cloned facades can interleave include and finish calls.
                // Check the generation under the same lock as the key lookup.
                if state.graph_only != self.graph_only || state.managers != self.self_returning {
                    state.graph_only = self.graph_only;
                    state.rows.clear();
                    state.final_rows.clear();
                    state.managers.clone_from(&self.self_returning);
                }
                let rows = if finalized {
                    &mut state.final_rows
                } else {
                    &mut state.rows
                };
                if let Some((prior, key)) = rows.get(&id.index())
                    && prior == prefix
                {
                    (*key, false)
                } else {
                    let key = Collection::new(db, id.index(), parallel);
                    rows.insert(id.index(), (prefix.to_owned(), key));
                    (key, true)
                }
            };
            if parallel && first {
                let order: Vec<_> = (0..PARTS).collect();
                self.map_ordered(&order, 8, |facade, part| {
                    ACTIVE.set(facade, || {
                        reference_part(facade.project.db(), key, part);
                    });
                });
            }
            let result = ACTIVE.set(self, || collect_file(db, key).clone());
            if result.is_err() {
                // Retry recoverable facade failures even without a new revision.
                let mut state = memo.state.lock().unwrap();
                state.rows.remove(&id.index());
                state.final_rows.remove(&id.index());
            }
            return result;
        }
        let (references, consulted) = if parallel {
            super::recover(|| self.dependency_references(id)).unwrap_or_default()
        } else {
            Default::default()
        };
        let (result, mut external) = self
            .project
            .track_external(|| self.collect_semantics(id, &references));
        external.extend(consulted);
        let row = Arc::new(Collected {
            facts: result?,
            external,
        });
        Ok(row)
    }
}

impl Enrollment {
    /// Whether to prepare independent work on a cold frontier.
    #[must_use]
    pub fn needs_batch(&self) -> bool {
        self.cold
            && self.prepared.is_empty()
            && std::thread::available_parallelism().is_ok_and(|n| n.get() > 1)
    }

    /// Warm ty across candidate files. Give each job only its expected
    /// membership prefix. Ordered admission may insert a new file ahead of
    /// a job, in which case its row cannot be used. ty can still reuse
    /// membership-independent queries. Never publish speculative warnings.
    pub fn prepare(&mut self, paths: &[Utf8PathBuf]) {
        if paths.len() < 2 {
            return;
        }
        let order: Vec<_> = (0..paths.len()).collect();
        let prefix = &self.prefix;
        let rows = self.facade.map_ordered(&order, paths.len(), |facade, i| {
            let mut snapshot = facade.clone();
            let mut members = prefix.clone();
            let mut last = None;
            for path in &paths[..=i] {
                let (id, _) = snapshot.include_dependency(path).ok()?;
                members.push(snapshot.project.project_file(id)?.raw);
                last = Some(id);
            }
            let id = last?;
            let row = snapshot.collect_tracked(id, &members, false, false).ok()?;
            Some((*members.last()?, (members, row)))
        });
        self.prepared.extend(rows.into_iter().flatten());
    }

    /// Call only after the resolver root, source type and budgets are checked.
    pub fn include(&mut self, path: &Utf8Path) -> FacadeResult<Dependency<'_>> {
        let (id, source) = self.facade.include_dependency(path)?;
        self.prefix.push(
            self.facade
                .project
                .project_file(id)
                .expect("admitted file")
                .raw,
        );
        let syntax = self.facade.syntax_in_file(id)?;
        let errors = self.facade.syntax_errors_in_file(id)?;
        let raw = *self.prefix.last().expect("just admitted");
        let row = match self.prepared.remove(&raw) {
            Some((members, row)) if members == self.prefix => row,
            _ => {
                self.prepared.clear();
                self.facade.collect_tracked(
                    id,
                    &self.prefix,
                    source.len() >= 8192 && errors.is_empty(),
                    false,
                )?
            }
        };
        let row = self.collected.entry(id.index()).or_insert(row);
        Ok(Dependency {
            source,
            syntax,
            errors,
            calls: &row.facts.calls,
        })
    }

    /// Re-query only affected files and previous failures. Always recompute
    /// receiver dispatch over the entire final set, including reused files.
    pub fn finish(self) -> ProjectSemantics {
        self.finish_with(|_| {})
    }

    /// Give the caller a chance to release superseded data before making
    /// working copies for dispatch. Only notify it about successful retained
    /// rows. A re-query can still fail and may need the original calls.
    pub fn finish_with(self, mut release: impl FnMut(&FileInfo)) -> ProjectSemantics {
        self.finish_inner(|file, row| {
            release(file);
            row
        })
    }

    /// Perform final dispatch using the working calls from the unmodified
    /// project-only result of this enrollment. Keep its original coverage and
    /// any calls the caller needs to compare against the final result. Rows
    /// that require a re-query keep all calls in case that query fails.
    pub fn finish_reusing(
        self,
        initial: &mut ProjectSemantics,
        eligible: impl Fn(&FileInfo) -> bool,
        mut preserve: impl FnMut(&FileInfo, &AdapterCallSemantic) -> bool,
    ) -> ProjectSemantics {
        self.finish_inner(|file, row| {
            let Some((previous, Ok(project))) = initial.get_mut(file.id().index()) else {
                return row;
            };
            if previous != file || !eligible(file) {
                return row;
            }
            if Arc::strong_count(&row) == 1 {
                // A one-shot query already owns the pristine calls.
                project.calls.retain(|call| preserve(file, call));
                project.calls.shrink_to_fit();
                return row;
            }
            let mut calls = std::mem::take(&mut project.calls);
            project
                .calls
                .extend(calls.iter().filter(|call| preserve(file, call)).cloned());
            let original = &row.facts;
            project.dispatch.restore_calls(&mut calls, &original.calls);
            // Salsa keeps the pristine row. Reconstruct its metadata around
            // the existing call buffer rather than cloning every argument,
            // target, binding, predicate and expression a second time.
            let facts = AdapterFileSemantics {
                caches: original.caches.clone(),
                submitted: original.submitted.clone(),
                dispatch: original.dispatch.clone(),
                unselected_definitions: original.unselected_definitions.clone(),
                unresolved_sites: original.unresolved_sites.clone(),
                unresolved_calls: original.unresolved_calls,
                module_name: original.module_name.clone(),
                startup_imports: original.startup_imports.clone(),
                unresolved_imports: original.unresolved_imports.clone(),
                file: original.file,
                path: original.path.clone(),
                calls,
            };
            Arc::new(Collected {
                facts,
                external: HashSet::new(),
            })
        })
    }

    fn finish_inner(
        mut self,
        mut retained_row: impl FnMut(&FileInfo, Arc<Collected>) -> Arc<Collected>,
    ) -> ProjectSemantics {
        self.collected.retain(|_, row| {
            !row.external
                .iter()
                .any(|f| self.facade.project.contains_raw_file(*f))
        });
        let mut retained = self.collected;
        let rows = self
            .facade
            .files()
            .into_iter()
            .map(|f| {
                retained
                    .remove(&f.id().index())
                    .map(|row| retained_row(&f, row))
            })
            .collect::<Vec<_>>();
        let files = self.facade.map_files(|facade, file| {
            let result = match &rows[file.id().index()] {
                Some(row) if Arc::strong_count(row) > 1 => Some(Ok(row.facts.clone())),
                Some(_) => None,
                None if facade.project.memo.is_some() => Some(
                    facade
                        .collect_tracked(file.id(), &self.prefix, false, true)
                        .map(|row| row.facts.clone()),
                ),
                None => Some(facade.semantic_facts_in_file(file.id())),
            };
            (file.clone(), result)
        });
        let results = files
            .into_iter()
            .zip(rows)
            .map(|((file, result), row)| {
                (
                    file,
                    result.unwrap_or_else(|| {
                        Ok(Arc::unwrap_or_clone(row.expect("retained file")).facts)
                    }),
                )
            })
            .collect();
        resolve(results)
    }
}

#[cfg(test)]
mod tests {
    use super::{Arc, StratoTyFacade};
    use crate::{project::StratoProject, targets::FileId};
    use camino::Utf8PathBuf;
    use std::{collections::BTreeMap, fs};

    #[test]
    fn releases_only_rows_guaranteed_to_be_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let root = Utf8PathBuf::from_path_buf(dir.path().canonicalize().unwrap()).unwrap();
        let caller = root.join("app.py");
        let stable = root.join("stable.py");
        let imported = root.join("worker.py");
        fs::write(
            &caller,
            "from worker import wait\nasync def run(): wait()\n",
        )
        .unwrap();
        fs::write(&stable, "import time\ndef slow(): time.sleep(1)\n").unwrap();
        fs::write(&imported, "from stable import slow\ndef wait(): slow()\n").unwrap();
        let project = StratoProject::from_paths(&root, [&caller, &stable]).unwrap();
        let mut facade = StratoTyFacade::new(project);
        let (_, mut enrollment) = facade.begin_enrollment(std::slice::from_ref(&root));
        enrollment.include(&imported).unwrap();
        facade.include_dependency(&imported).unwrap();
        let mut released = Vec::new();
        let files = enrollment.finish_with(|file| released.push(file.path().to_owned()));
        assert!(released.contains(&stable.into_std_path_buf()));
        // The imported function has changed from an external target to a
        // project member. Keep the caller's original calls in case of error.
        assert!(!released.contains(&caller.into_std_path_buf()));
        assert_eq!(files, facade.project_semantics());
    }

    #[test]
    fn reusing_working_calls_replays_dispatch_without_doubling_specializations() {
        let dir = tempfile::tempdir().unwrap();
        let root = Utf8PathBuf::from_path_buf(dir.path().canonicalize().unwrap()).unwrap();
        let caller = root.join("app.py");
        let stable = root.join("stable.py");
        let dependency = root.join("worker.py");
        // The call with concrete evidence precedes the forwarding edge.
        // Registration must handle forwarders encountered later in the file.
        let code = "class Reader:\n    def read(self): return 1\n\ndef use(): return relay(Reader())\ndef relay(reader): return helper(reader)\ndef helper(reader): return reader.read()\n";
        let source = "from worker import work\nasync def main(): work()\n";
        fs::write(&caller, source).unwrap();
        fs::write(&stable, code).unwrap();
        fs::write(&dependency, "from stable import helper\nclass Other:\n    def read(self): return 2\ndef work(): helper(Other())\n").unwrap();
        let sources = BTreeMap::from([
            (caller.clone(), Arc::new(source.to_owned())),
            (stable.clone(), Arc::new(code.to_owned())),
        ]);
        let project =
            StratoProject::resume(None, root.as_std_path(), &sources, &[], &[], "3.12").unwrap();
        let mut facade = StratoTyFacade::new(project);
        let (mut initial, mut enrollment) = facade.begin_enrollment(std::slice::from_ref(&root));
        let stable_before = initial[1].1.as_ref().unwrap().clone();
        let raw = &enrollment.collected[&1].facts;
        assert!(stable_before.calls.len() > raw.calls.len());
        let mut restored = stable_before.calls.clone();
        stable_before
            .dispatch
            .restore_calls(&mut restored, &raw.calls);
        assert_eq!(restored, raw.calls);
        let original_caller = initial[0].clone();
        enrollment.include(&dependency).unwrap();
        facade.include_dependency(&dependency).unwrap();
        let final_rows = enrollment.finish_reusing(&mut initial, |_| true, |_, _| false);
        assert_eq!(initial[0], original_caller);
        let kept = initial[1].1.as_ref().unwrap();
        assert_eq!(kept.calls, []);
        assert_eq!(kept.unresolved_sites, stable_before.unresolved_sites);
        assert_eq!(final_rows, facade.project_semantics());
    }

    #[test]
    fn reuse_queries_until_their_inputs_change() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let path = Utf8PathBuf::from_path_buf(root.join("app.py")).unwrap();
        let open = |previous, source: &str| {
            fs::write(&path, source).unwrap();
            let sources = BTreeMap::from([(path.clone(), Arc::new(source.to_owned()))]);
            let project =
                StratoProject::resume(previous, &root, &sources, &[], &[], "3.12").unwrap();
            let facade = StratoTyFacade::new(project);
            let row = facade
                .collect_tracked(FileId::new(0), &[], false, false)
                .unwrap();
            (facade.project().clone(), row)
        };
        let source = "import time\nasync def main(): time.sleep(1)\n";
        let (project, first) = open(None, source);
        let (project, same) = open(Some(project), source);
        assert!(Arc::ptr_eq(&first, &same));
        let (_, edited) = open(Some(project), "async def main(): pass\n");
        assert!(!Arc::ptr_eq(&first, &edited));
        assert_eq!(edited.facts.calls, []);
    }

    #[test]
    fn cached_caller_tracks_edits_to_local_and_external_imports() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let caller = Utf8PathBuf::from_path_buf(root.join("app.py")).unwrap();
        let helper = Utf8PathBuf::from_path_buf(root.join("helper.py")).unwrap();
        let external = root.join("external.py");
        let source = Arc::new("from helper import run\nasync def main(): run(1)\n".to_owned());
        fs::write(&caller, source.as_str()).unwrap();

        let scan = |previous, body: &str| {
            fs::write(&helper, body).unwrap();
            let sources = BTreeMap::from([
                (caller.clone(), Arc::clone(&source)),
                (helper.clone(), Arc::new(body.to_owned())),
            ]);
            let project =
                StratoProject::resume(previous, &root, &sources, &[], &[], "3.12").unwrap();
            let facade = StratoTyFacade::new(project);
            let (files, _) = facade.begin_enrollment(&[]);
            let facts = files.into_iter().next().unwrap().1.unwrap();
            (facade.project().clone(), facts.calls)
        };

        fs::write(&external, "from time import sleep as run\n").unwrap();
        let (project, first) = scan(None, "def run(n): pass\n");
        let reexport = "from external import run\n";
        let (project, second) = scan(Some(project), reexport);
        assert_ne!(first, second);
        assert_eq!(second, scan(None, reexport).1);
        fs::write(&external, "from builtins import print as run\n").unwrap();
        let (_, third) = scan(Some(project), reexport);
        assert_ne!(second, third);
        assert_eq!(third, scan(None, reexport).1);
    }
}
