//! File selection and import search paths are independent. A whole-project scan
//! can include modules outside the caller's requested report scope.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
};

use camino::{Utf8Path, Utf8PathBuf};
use globset::GlobSet;
use ignore::gitignore::{Gitignore, GitignoreBuilder};

use super::{DiscoverError, StratoConfig, compile_excludes, config_error, dotted_name};
use crate::types::{AnalysisWarning, FileKind};

#[derive(Default)]
pub(super) struct Inventory {
    pub files: BTreeMap<Utf8PathBuf, (FileKind, bool)>,
    pub selected_paths: BTreeSet<Utf8PathBuf>,
    pub skipped: BTreeMap<Utf8PathBuf, String>,
    pub warnings: Vec<AnalysisWarning>,
}

impl Inventory {
    pub fn collect(
        config: &StratoConfig,
        selections: &[Utf8PathBuf],
        roots: &[Utf8PathBuf],
        graph_root: Option<&Utf8Path>,
        modules: Option<&[String]>,
    ) -> Result<Self, DiscoverError> {
        // A nested project can inherit repository rules even when its
        // configuration and source roots live below the repository root.
        let git_root = config
            .respect_gitignore
            .then(|| {
                config
                    .root
                    .ancestors()
                    .find(|path| path.join(".git").exists())
            })
            .flatten();
        let mut scan = Scan {
            config,
            git_root,
            excludes: compile_excludes(&config.exclude)?,
            ignore: BTreeMap::new(),
            inventory: Self::default(),
        };
        // Never scan the parent of a selected package merely because it is
        // needed on the Python import path. Configured roots can be siblings.
        let starts: BTreeSet<_> = match graph_root {
            Some(_) if config.src_roots.is_some() => {
                roots.iter().map(Utf8PathBuf::as_path).collect()
            }
            Some(project) => BTreeSet::from([project]),
            None => selections
                .iter()
                .flat_map(|selection| {
                    roots.iter().filter_map(move |root| {
                        if selection.starts_with(root) {
                            Some(selection.as_path())
                        } else if root.starts_with(selection) {
                            Some(root.as_path())
                        } else {
                            None
                        }
                    })
                })
                .collect(),
        };
        for path in starts {
            scan.walk(path, true)?;
        }
        if let Some(modules) = modules {
            scan.inventory.filter_modules(modules, roots)?;
        }
        for path in &config.stub_paths {
            scan.walk(path, false)?;
        }
        let mut inventory = scan.inventory;
        for (path, (kind, first_party)) in &inventory.files {
            if *first_party
                && *kind == FileKind::Source
                && selections
                    .iter()
                    .any(|selection| path.starts_with(selection))
            {
                inventory.selected_paths.insert(path.clone());
            }
        }
        if inventory.selected_paths.is_empty() {
            return Err(DiscoverError::NoAnalyzableSourceFiles);
        }
        for selection in selections {
            if inventory
                .selected_paths
                .iter()
                .any(|file| file.starts_with(selection))
                || inventory.files.contains_key(selection)
            {
                continue;
            }
            let reason = selection
                .ancestors()
                .find_map(|ancestor| inventory.skipped.get(ancestor))
                .cloned()
                .unwrap_or_else(|| {
                    if config.src_roots.is_some()
                        && roots.iter().all(|root| {
                            !selection.starts_with(root) && !root.starts_with(selection)
                        })
                    {
                        "outside configured src_roots".into()
                    } else {
                        "no selected Python sources".into()
                    }
                });
            inventory.skipped.insert(selection.clone(), reason.clone());
            inventory.warnings.push(AnalysisWarning::SkippedInput {
                path: selection.clone(),
                reason,
            });
        }
        Ok(inventory)
    }

    fn filter_modules(
        &mut self,
        modules: &[String],
        roots: &[Utf8PathBuf],
    ) -> Result<(), DiscoverError> {
        if modules.is_empty() || modules.iter().any(|module| !dotted_name(module)) {
            return config_error("Expected a comma-separated list of first-party module names");
        }
        self.files.retain(|path, _| {
            let keep = roots.iter().any(|root| {
                let Ok(relative) = path.strip_prefix(root) else {
                    return false;
                };
                let dotted = relative
                    .with_extension("")
                    .as_str()
                    .replace(['/', '\\'], ".");
                modules.iter().any(|module| {
                    dotted == *module
                        || dotted
                            .strip_prefix(module)
                            .is_some_and(|tail| tail.starts_with('.'))
                })
            });
            if !keep {
                self.skipped
                    .insert(path.clone(), "filtered by --first-party".into());
            }
            keep
        });
        Ok(())
    }
}

struct Scan<'a> {
    config: &'a StratoConfig,
    git_root: Option<&'a Utf8Path>,
    excludes: GlobSet,
    ignore: BTreeMap<Utf8PathBuf, Gitignore>,
    inventory: Inventory,
}

impl Scan<'_> {
    fn walk(&mut self, root: &Utf8Path, first_party: bool) -> Result<(), DiscoverError> {
        // Explicit paths may start below an ignored directory. Test each
        // ancestor before processing descendants, just like a top-down walk.
        let base = if let Some(repo) = self.git_root.filter(|repo| root.starts_with(repo)) {
            repo
        } else if root.starts_with(&self.config.root) {
            self.config.root.as_path()
        } else {
            root
        };
        for parent in root
            .ancestors()
            .skip(1)
            .take_while(|path| path.starts_with(base))
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
        {
            if parent != base && self.prune(parent, true) {
                return Ok(());
            }
            self.load_ignore(parent)?;
        }
        let mut stack = vec![root.to_owned()];
        while let Some(path) = stack.pop() {
            let meta = fs::symlink_metadata(&path)?;
            if !meta.is_dir() && !matches!(path.extension(), Some("py" | "pyi")) {
                continue;
            }
            if self.prune(&path, meta.is_dir()) {
                continue;
            }
            if meta.is_dir() {
                self.load_ignore(&path)?;
                let mut children = fs::read_dir(&path)?.collect::<Result<Vec<_>, _>>()?;
                children.sort_by_key(std::fs::DirEntry::file_name);
                for child in children.into_iter().rev() {
                    stack.push(Utf8PathBuf::from_path_buf(child.path()).map_err(|path| {
                        DiscoverError::Config {
                            message: format!("Path is not valid UTF-8: {}", path.display()),
                        }
                    })?);
                }
                continue;
            }
            if !meta.is_file() {
                self.inventory
                    .skipped
                    .insert(path, "symlink or special file".into());
                continue;
            }
            let kind = match path.extension() {
                Some("py") if first_party => FileKind::Source,
                Some("pyi") => FileKind::Stub,
                _ => continue,
            };
            self.inventory.files.insert(path, (kind, first_party));
        }
        Ok(())
    }

    fn load_ignore(&mut self, dir: &Utf8Path) -> Result<(), DiscoverError> {
        if !self.config.respect_gitignore || self.ignore.contains_key(dir) {
            return Ok(());
        }
        let path = dir.join(".gitignore");
        if !path.try_exists()? || !fs::symlink_metadata(&path)?.is_file() {
            return Ok(());
        }
        let mut builder = GitignoreBuilder::new(dir);
        if let Some(error) = builder.add(&path) {
            return config_error(&format!("{path}: {error}"));
        }
        self.ignore.insert(
            dir.to_owned(),
            builder.build().map_err(|error| DiscoverError::Config {
                message: format!("{path}: {error}"),
            })?,
        );
        Ok(())
    }

    fn prune(&mut self, path: &Utf8Path, is_dir: bool) -> bool {
        let relative = path.strip_prefix(&self.config.root).unwrap_or(path);
        if is_dir
            && matches!(
                path.file_name(),
                Some(".git" | ".hg" | ".svn" | "__pycache__" | ".strato_cache")
            )
        {
            return true;
        }
        let reason = if self.excludes.is_match(relative) {
            "excluded by tool.strato.exclude"
        } else if is_dir
            && (matches!(
                path.file_name(),
                Some(".venv" | "venv" | ".tox" | ".nox" | "site-packages")
            ) || path.join("pyvenv.cfg").is_file())
        {
            "Python environment"
        } else if path
            .ancestors()
            .skip(1)
            .filter_map(|dir| self.ignore.get(dir))
            .map(|matcher| matcher.matched(path, is_dir))
            .find(|matched| !matched.is_none())
            .is_some_and(|matched| matched.is_ignore())
        {
            "excluded by .gitignore"
        } else {
            return false;
        };
        self.inventory
            .skipped
            .insert(path.to_owned(), reason.into());
        true
    }
}
