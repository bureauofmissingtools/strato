//! Large modules can outlast the rest of a file queue. Use the same worker
//! budget to warm independent ty scopes alongside the ordered Strato visitor.

use super::{FileId, FileInfo, StratoTyFacade, recover};
use std::cmp::Reverse;
use ty_python_core::{FileScopeId, semantic_index};
use ty_python_semantic::{Db as _, types::infer_complete_scope_types};

impl StratoTyFacade {
    pub(super) fn map_first_party<T: Send>(
        &self,
        cold: bool,
        query: impl Fn(&Self, &FileInfo) -> T + Sync,
    ) -> Vec<T> {
        if !cold {
            return self.map_files(query);
        }

        let files = self.files();
        let workers = std::thread::available_parallelism()
            .map_or(1, usize::from)
            .min(16);
        let size = |file: &FileInfo| self.project.source_size(file.id());
        let share = files
            .iter()
            .map(size)
            .sum::<usize>()
            .div_ceil(workers * 3)
            .max(32 * 1024);
        let mut jobs = Vec::new();
        for (i, file) in files.iter().enumerate() {
            // At most one helper per worker's share of the whole project.
            if !file.is_stub() && size(file) >= share {
                let parts = (size(file) / share).min(workers - 1);
                jobs.extend((0..parts).map(|part| (i, part, parts)));
            }
        }
        if jobs.is_empty() {
            return self.map_files(query);
        }

        let mut order: Vec<_> = (0..files.len() + jobs.len()).collect();
        order.sort_by_key(|&k| {
            let i = if k < files.len() {
                k
            } else {
                jobs[k - files.len()].0
            };
            Reverse(size(&files[i]))
        });
        let mut rows = self.map_ordered(&order, workers, |facade, k| {
            if let Some(file) = files.get(k) {
                return Some(query(facade, file));
            }
            let (i, part, parts) = jobs[k - files.len()];
            // Only prefetch. A cache miss or recoverable failure is handled
            // by the authoritative traversal, which records all Salsa reads.
            let _ = recover(|| facade.warm_scopes(files[i].id(), part, parts));
            None
        });
        rows.truncate(files.len());
        rows.into_iter()
            .map(|r| r.expect("one query per file"))
            .collect()
    }

    /// Warm independent function bodies while waiting for more modules.
    pub fn prefetch_scopes(&self, id: FileId, part: usize, parts: usize) {
        let _ = recover(|| self.warm_scopes(id, part, parts));
    }

    fn warm_scopes(&self, id: FileId, part: usize, parts: usize) {
        let db = self.project.db();
        let raw = self.project.project_file(id).expect("first-party file").raw;
        let index = semantic_index(db, db.program_file(raw));
        // Follow ty's parent-first prefetch order to avoid introducing
        // additional inference cycles. Leave nested scopes to their owner.
        let module = FileScopeId::global();
        infer_complete_scope_types(db, index.scope_id(module));
        let mut next = 0;
        for scope in index.independent_child_scopes(module) {
            if index.scope(scope).kind().is_class() {
                infer_complete_scope_types(db, index.scope_id(scope));
                for method in index.independent_child_scopes(scope) {
                    if next % parts == part && index.scope(method).node().as_function().is_some() {
                        infer_complete_scope_types(db, index.scope_id(method));
                    }
                    next += 1;
                }
            } else if index.scope(scope).node().as_function().is_some() {
                if next % parts == part {
                    infer_complete_scope_types(db, index.scope_id(scope));
                }
                next += 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::StratoTyFacade;
    use crate::project::StratoProject;
    use camino::Utf8PathBuf;
    use std::{collections::BTreeMap, fs, sync::Arc};

    #[test]
    fn large_module_matches_serial_lookup_after_inherited_member_change() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let mut previous = None;
        for member in ["__len__", "__str__", "__len__"] {
            let mut sources = BTreeMap::new();
            for (filename, source) in [
                (
                    "a.py",
                    format!("class Base:\n    def {member}(self): return 1\n"),
                ),
                (
                    "b.py",
                    format!(
                        "from a import Base\nclass Child(Base):\n    def size(self): return len(self)\nasync def main(): return len(Child())\n#{}\n",
                        "x".repeat(100_000)
                    ),
                ),
                ("c.pyi", "def foo() -> None: ...\n".to_owned()),
            ] {
                let path = Utf8PathBuf::from_path_buf(root.join(filename)).unwrap();
                fs::write(&path, &source).unwrap();
                sources.insert(path, Arc::new(source));
            }
            let project =
                StratoProject::resume(previous, &root, &sources, &[], &[], "3.12").unwrap();
            let facade = StratoTyFacade::new(project);
            let (actual, enrollment) = facade.begin_enrollment(&[]);
            drop(enrollment);
            let control = StratoTyFacade::new(
                StratoProject::from_snapshot(&root, sources, &[], &[], "3.12").unwrap(),
            );
            let expected = control.project_semantics();
            assert_eq!(actual, expected);
            let facts = actual[1].1.as_ref().unwrap();
            assert_eq!(
                facts.calls.iter().any(|call| call
                    .target
                    .definition()
                    .is_some_and(|key| key.as_str().contains("Base.__len__"))),
                member == "__len__"
            );
            previous = Some(facade.project);
        }
    }
}
