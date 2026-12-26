//! Project database for the ty integration boundary.

use std::{
    cell::RefCell,
    collections::{BTreeMap, HashSet},
    path::{Path, PathBuf},
    sync::Arc,
};

use camino::Utf8PathBuf;
use ruff_db::files::{File, system_path_to_file};
use ruff_db::system::{OsSystem, SystemPathBuf};
use ruff_ranged_value::RangedValue;
use ty_project::metadata::{
    Options,
    options::{EnvironmentOptions, SrcOptions},
    python_version::SupportedPythonVersion,
    value::RelativePathBuf,
};
use ty_project::{ProjectDatabase, ProjectMetadata};

use crate::facade::{FacadeError, FacadeResult};
use crate::targets::{FileId, FileInfo};

/// Strato-owned project handle around a ty project database.
#[derive(Clone, Debug)]
pub struct StratoProject {
    root: PathBuf,
    inference_only: bool,
    settings: (Vec<Utf8PathBuf>, Vec<Utf8PathBuf>),
    db: ProjectDatabase,
    files: Arc<Vec<ProjectFile>>,
    raw_files: Arc<HashSet<File>>,
    pub(crate) memo: Option<Arc<crate::facade::FactMemo>>,
    external: RefCell<Option<HashSet<File>>>,
    python_version: String,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct ProjectFile {
    pub(crate) id: FileId,
    pub(crate) raw: File,
    bytes: usize,
}

impl StratoProject {
    /// Creates a ty-backed Strato project for the Python files under `root`.
    pub fn from_root(root: impl AsRef<Path>) -> FacadeResult<Self> {
        let root = root.as_ref().to_path_buf();
        let paths = collect_python_files(&root)?;
        Self::from_paths(root, paths)
    }

    /// Creates a ty-backed Strato project from an explicit discovery manifest path list.
    pub fn from_paths(
        root: impl AsRef<Path>,
        paths: impl IntoIterator<Item = impl AsRef<Path>>,
    ) -> FacadeResult<Self> {
        Self::from_paths_with_settings(root, paths, &[], &[], "3.9")
    }

    /// Pass discovery's import search paths and target interpreter to ty.
    pub fn from_paths_with_settings(
        root: impl AsRef<Path>,
        paths: impl IntoIterator<Item = impl AsRef<Path>>,
        source_roots: &[Utf8PathBuf],
        stub_paths: &[Utf8PathBuf],
        python_version: &str,
    ) -> FacadeResult<Self> {
        let paths = paths
            .into_iter()
            .map(|p| system_path(p.as_ref()))
            .collect::<FacadeResult<Vec<_>>>()?;
        Self::initialize(
            root.as_ref(),
            paths,
            BTreeMap::new(),
            source_roots,
            stub_paths,
            python_version,
            false,
        )
    }

    /// Build a project from canonical paths and immutable, run-local sources.
    pub fn from_snapshot(
        root: &Path,
        sources: BTreeMap<Utf8PathBuf, Arc<String>>,
        source_roots: &[Utf8PathBuf],
        stub_paths: &[Utf8PathBuf],
        python_version: &str,
    ) -> FacadeResult<Self> {
        let paths = sources
            .keys()
            .cloned()
            .map(SystemPathBuf::from_utf8_path_buf)
            .collect();
        Self::initialize(
            root,
            paths,
            sources,
            source_roots,
            stub_paths,
            python_version,
            false,
        )
    }

    /// Open or update a mutable ty database after all prior workers have joined.
    /// Rebuild if the project shape, import environment or external inputs changed.
    pub fn resume(
        previous: Option<Self>,
        root: &Path,
        sources: &BTreeMap<Utf8PathBuf, Arc<String>>,
        source_roots: &[Utf8PathBuf],
        stub_paths: &[Utf8PathBuf],
        python_version: &str,
    ) -> FacadeResult<Self> {
        use ty_project::Db as _;
        let paths = sources
            .keys()
            .cloned()
            .map(SystemPathBuf::from_utf8_path_buf)
            .collect();
        let fresh = Self::initialize(
            root,
            paths,
            sources.clone(),
            source_roots,
            stub_paths,
            python_version,
            true,
        )?;
        // ty discovers PEP 723 scripts through a separate, lazy project
        // index. Never carry that index across a script environment change.
        if let Some(mut project) = previous
            && project.root == root
            && project.python_version == python_version
            && project.settings == fresh.settings
            && project.inference_only == fresh.inference_only
            && project
                .memo
                .as_ref()
                .is_some_and(|m| Arc::strong_count(m) == 1)
            && project.files.len() == sources.len()
            && (project.inference_only
                || (project
                    .db
                    .project()
                    .script_files(&project.db)
                    .iter()
                    .next()
                    .is_none()
                    && fresh
                        .db
                        .project()
                        .script_files(&fresh.db)
                        .iter()
                        .next()
                        .is_none()))
            && project.refresh(sources)
        {
            return Ok(project);
        }
        Ok(fresh)
    }

    /// Check the resolver's external inputs, including missing imports.
    /// The caller must separately validate the entire discovery manifest.
    #[must_use]
    pub fn external_inputs_valid(&self) -> bool {
        use ruff_db::Db as _;
        let Some(system) = self
            .db
            .system()
            .as_any()
            .downcast_ref::<crate::snapshot::SnapshotSystem>()
        else {
            return false;
        };
        // An ignore-file change could expose a previously unindexed script.
        self.inference_only
            && system
                .observations
                .as_ref()
                .is_some_and(|log| log.valid(&system.os))
            && Self::all_scripts_accounted_for(&self.root, &system.sources).unwrap_or(false)
    }

    // Prove a fresh ty index would still contain no PEP 723 scripts. A
    // changed or omitted Python file (e.g. an ignored .pyw) forces the full
    // index comparison in resume. Only skip ty default excluded directories.
    fn all_scripts_accounted_for(
        root: &Path,
        sources: &BTreeMap<Utf8PathBuf, Arc<String>>,
    ) -> std::io::Result<bool> {
        let mut dirs = vec![root.to_path_buf()];
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(dir)? {
                let entry = entry?;
                let kind = entry.file_type()?;
                let path = entry.path();
                if kind.is_dir() {
                    if !matches!(
                        path.file_name().and_then(|s| s.to_str()),
                        Some(
                            ".venv"
                                | "venv"
                                | ".git"
                                | ".hg"
                                | ".svn"
                                | ".tox"
                                | ".nox"
                                | "node_modules"
                        )
                    ) {
                        dirs.push(path);
                    }
                } else if matches!(
                    path.extension().and_then(|s| s.to_str()),
                    Some("py" | "pyi" | "pyw")
                ) && !path
                    .to_str()
                    .is_some_and(|p| sources.contains_key(camino::Utf8Path::new(p)))
                {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }

    fn refresh(&mut self, sources: &BTreeMap<Utf8PathBuf, Arc<String>>) -> bool {
        use crate::snapshot::SnapshotSystem;
        use ruff_db::Db as _;
        let Some(system) = self.db.system().as_any().downcast_ref::<SnapshotSystem>() else {
            return false;
        };
        if !system.sources.keys().eq(sources.keys())
            || !system
                .observations
                .as_ref()
                .is_some_and(|log| log.valid(&system.os))
        {
            return false;
        }
        let changed = sources
            .iter()
            .enumerate()
            .filter(|(_, (path, source))| system.sources[*path] != **source)
            .collect::<Vec<_>>();
        if changed.is_empty() {
            return true;
        }
        let system = self
            .db
            .system_mut()
            .as_any_mut()
            .downcast_mut::<SnapshotSystem>()
            .expect("checked system");
        for (_, (path, source)) in &changed {
            system.sources.insert((*path).clone(), (*source).clone());
            *system.revisions.entry((*path).clone()).or_default() += 1;
        }
        for (i, (_, source)) in changed {
            let file = &mut Arc::make_mut(&mut self.files)[i];
            file.bytes = source.len();
            file.raw.sync(&mut self.db);
        }
        true
    }

    fn initialize(
        root: &Path,
        mut paths: Vec<SystemPathBuf>,
        sources: BTreeMap<Utf8PathBuf, Arc<String>>,
        source_roots: &[Utf8PathBuf],
        stub_paths: &[Utf8PathBuf],
        python_version: &str,
        incremental: bool,
    ) -> FacadeResult<Self> {
        let system_root = system_path(root)?;
        let mut metadata = ProjectMetadata::new("strato", system_root.clone());
        let as_paths = |paths: &[Utf8PathBuf]| {
            paths
                .iter()
                .map(|path| system_path(path.as_std_path()).map(RelativePathBuf::cli))
                .collect::<FacadeResult<Vec<_>>>()
        };
        let version = python_version
            .parse::<SupportedPythonVersion>()
            .map_err(|error| FacadeError::ProjectSetup(error.to_string()))?;
        // Strato registers every file below and queries inference directly.
        // Avoid collecting ty lint diagnostics which we never present. ty also
        // uses the check index for PEP 723 environments, so preserve its full
        // index whenever there could be scripts outside this snapshot.
        let inference_only = !sources.is_empty()
            && sources.values().all(|text| !text.contains("/// script"))
            && Self::all_scripts_accounted_for(root, &sources).unwrap_or(false);
        metadata.set_override_options(Options {
            src: inference_only.then(|| SrcOptions {
                include: Some(RangedValue::cli(vec![])),
                ..SrcOptions::default()
            }),
            environment: Some(EnvironmentOptions {
                root: if source_roots.is_empty() {
                    None
                } else {
                    Some(as_paths(source_roots)?)
                },
                extra_paths: Some(as_paths(stub_paths)?),
                python_version: Some(RangedValue::cli(version)),
                ..EnvironmentOptions::default()
            }),
            ..Options::default()
        });
        paths.sort();
        let sizes: Vec<_> = paths
            .iter()
            .map(|path| sources.get(path.as_utf8_path()).map_or(0, |s| s.len()))
            .collect();
        let system = crate::snapshot::SnapshotSystem {
            revisions: BTreeMap::new(),
            observations: incremental.then(Arc::default),
            os: OsSystem::new(&system_root),
            sources,
        };
        let mut db = ProjectDatabase::fallible(metadata, system)
            .map_err(|error| FacadeError::ProjectSetup(error.to_string()))?;

        // A one-shot analysis never mutates a file or adds editor buffers.
        // Freeze file inputs before concurrent read-only queries.
        if !incremental {
            db.freeze();
        }
        db.freeze_open_files();
        let mut files = Vec::with_capacity(paths.len());
        for (index, path) in paths.into_iter().enumerate() {
            let raw = system_path_to_file(&db, &path)
                .map_err(|error| FacadeError::FileLoad(format!("{path}: {error}")))?;
            files.push(ProjectFile {
                id: FileId::new(index),
                raw,
                bytes: sizes[index],
            });
        }

        // Only the registered snapshot files can be edited in place. Settings
        // and later imports are immutable for this database: resume rebuilds
        // it if the environment, script membership or observations change.
        // Freeze *after* registration so File::sync still invalidates every
        // query that depends on a project file.
        if incremental && inference_only {
            db.freeze();
        }
        let raw_files = files.iter().map(|file| file.raw).collect();
        Ok(Self {
            root: root.to_owned(),
            inference_only,
            settings: (source_roots.to_vec(), stub_paths.to_vec()),
            db,
            files: files.into(),
            raw_files: Arc::new(raw_files),
            memo: incremental.then(Arc::default),
            external: RefCell::default(),
            python_version: python_version.to_owned(),
        })
    }

    pub(crate) fn include(&mut self, path: &camino::Utf8Path) -> FacadeResult<FileId> {
        let raw = system_path_to_file(&self.db, ruff_db::system::SystemPath::new(path.as_str()))
            .map_err(|err| FacadeError::FileLoad(format!("{path}: {err}")))?;
        let id = FileId::new(self.files.len());
        Arc::make_mut(&mut self.files).push(ProjectFile { id, raw, bytes: 0 });
        Arc::make_mut(&mut self.raw_files).insert(raw);
        Ok(id)
    }

    /// Configured Python target.
    #[must_use]
    pub fn python_version(&self) -> &str {
        &self.python_version
    }

    /// Get metadata without rebuilding the entire project inventory.
    #[must_use]
    pub fn file_info(&self, id: FileId) -> Option<FileInfo> {
        let file = self.project_file(id)?;
        Some(FileInfo::new(
            id,
            PathBuf::from(file.raw.path(&self.db).to_string()),
            file.raw.is_stub(&self.db),
        ))
    }

    /// Returns the project root.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    pub(crate) const fn db(&self) -> &ProjectDatabase {
        &self.db
    }

    pub(crate) fn project_file(&self, id: FileId) -> Option<ProjectFile> {
        self.files
            .get(id.index())
            .copied()
            .filter(|file| file.id == id)
    }

    pub(crate) fn source_size(&self, id: FileId) -> usize {
        self.files[id.index()].bytes
    }

    pub(crate) fn set_source_size(&mut self, id: FileId, bytes: usize) {
        Arc::make_mut(&mut self.files)[id.index()].bytes = bytes;
    }

    pub(crate) fn contains_raw_file(&self, file: File) -> bool {
        if self.raw_files.contains(&file) {
            return true;
        }
        if let Some(external) = self.external.borrow_mut().as_mut() {
            external.insert(file);
        }
        false
    }

    pub(crate) fn track_external<T>(&self, collect: impl FnOnce() -> T) -> (T, HashSet<File>) {
        self.external.replace(Some(HashSet::new()));
        let result = collect();
        (result, self.external.take().expect("tracking active"))
    }

    /// Returns deterministic file metadata for all project Python files.
    #[must_use]
    pub fn files(&self) -> Vec<FileInfo> {
        self.files
            .iter()
            .map(|file| {
                let path = file.raw.path(&self.db).to_string();
                FileInfo::new(file.id, PathBuf::from(path), file.raw.is_stub(&self.db))
            })
            .collect()
    }
}

fn system_path(path: &Path) -> FacadeResult<SystemPathBuf> {
    let absolute = path
        .canonicalize()
        .map_err(|error| FacadeError::FileLoad(format!("{}: {error}", path.display())))?;
    let utf8 = Utf8PathBuf::from_path_buf(absolute).map_err(|path| {
        FacadeError::FileLoad(format!("path is not valid UTF-8: {}", path.display()))
    })?;
    Ok(SystemPathBuf::from_utf8_path_buf(utf8))
}

fn collect_python_files(root: &Path) -> FacadeResult<Vec<PathBuf>> {
    let mut files = Vec::new();
    collect_python_files_impl(root, &mut files)?;
    Ok(files)
}

fn collect_python_files_impl(path: &Path, files: &mut Vec<PathBuf>) -> FacadeResult<()> {
    let entries = std::fs::read_dir(path)
        .map_err(|error| FacadeError::FileLoad(format!("{}: {error}", path.display())))?;
    for entry in entries {
        let entry = entry.map_err(|error| FacadeError::FileLoad(error.to_string()))?;
        let path = entry.path();
        let file_type = entry
            .file_type()
            .map_err(|error| FacadeError::FileLoad(format!("{}: {error}", path.display())))?;
        if file_type.is_dir() {
            collect_python_files_impl(&path, files)?;
        } else if matches!(
            path.extension().and_then(|ext| ext.to_str()),
            Some("py" | "pyi")
        ) {
            files.push(path);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{Arc, BTreeMap, Path, StratoProject, Utf8PathBuf};
    use std::fs;
    use ty_project::Db as _;
    use ty_python_core::Db as _;

    const SCRIPT: &str = "# /// script\n# requires-python = '>=3.11'\n# ///\nprint(1)\n";

    fn resume(root: &Path, previous: Option<StratoProject>, text: &str) -> StratoProject {
        let path = Utf8PathBuf::from_path_buf(root.join("app.py")).unwrap();
        fs::write(&path, text).unwrap();
        let sources = BTreeMap::from([(path, Arc::new(text.to_owned()))]);
        StratoProject::resume(previous, root, &sources, &[], &[], "3.12").unwrap()
    }

    fn script_count(project: &StratoProject) -> usize {
        let db = project.db();
        db.project().script_files(db).iter().count()
    }

    #[test]
    fn entering_and_leaving_a_script_rebuilds_the_project() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let plain = resume(&root, None, "print(1)\n");
        assert!(plain.inference_only);
        assert!(!plain.db().should_check_file(plain.files[0].raw));
        let memo = Arc::downgrade(plain.memo.as_ref().unwrap());
        let edited = resume(&root, Some(plain), "print(2)\n");
        assert!(memo.upgrade().is_some());

        let script = resume(&root, Some(edited), SCRIPT);
        assert!(memo.upgrade().is_none());
        assert!(!script.inference_only);
        assert_eq!(script_count(&script), 1);
        assert!(!script.external_inputs_valid());

        let plain = resume(&root, Some(script), "print(1)\n");
        assert!(plain.inference_only);
        assert_eq!(script_count(&plain), 0);
    }

    #[test]
    fn an_unselected_python_file_restores_the_full_script_index() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let app = "print(1)\n";
        let plain = resume(&root, None, app);
        let other = root.join("other.pyw");
        fs::write(&other, app).unwrap();
        assert!(!plain.external_inputs_valid());

        // Both script sets are empty, but the index modes differ.
        let full = resume(&root, Some(plain), app);
        assert!(!full.inference_only);
        assert_eq!(script_count(&full), 0);
        fs::write(&other, SCRIPT).unwrap();
        let script = resume(&root, Some(full), app);
        assert_eq!(script_count(&script), 1);
        fs::remove_file(other).unwrap();
        let restored = resume(&root, Some(script), app);
        assert!(restored.inference_only);
        assert_eq!(script_count(&restored), 0);
    }
}
