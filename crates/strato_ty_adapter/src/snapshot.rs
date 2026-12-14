//! Let ty see the exact bytes hashed by discovery, even during concurrent edits.
//! All other paths (including imported dependencies) use the real OS as usual.
use std::{any::Any, collections::BTreeMap, sync::Arc};

use camino::Utf8PathBuf;
use ruff_db::system::{
    CommandExecutor, DirectoryEntry, Metadata, OsSystem, Result, System, SystemPath, SystemPathBuf,
    SystemVirtualPath, WhichResult, WritableSystem, walk_directory::WalkDirectoryBuilder,
};
use ruff_notebook::{Notebook, NotebookError};

#[derive(Clone, Debug)]
pub(crate) struct SnapshotSystem {
    pub(crate) os: OsSystem,
    pub(crate) sources: BTreeMap<Utf8PathBuf, Arc<String>>,
}

impl System for SnapshotSystem {
    fn read_to_string(&self, path: &SystemPath) -> Result<String> {
        match self.sources.get(path.as_utf8_path()) {
            Some(source) => Ok((**source).clone()),
            None => self.os.read_to_string(path),
        }
    }

    fn path_metadata(&self, path: &SystemPath) -> Result<Metadata> {
        self.os.path_metadata(path)
    }
    fn canonicalize_path(&self, path: &SystemPath) -> Result<SystemPathBuf> {
        self.os.canonicalize_path(path)
    }
    fn is_same_file(&self, first: &SystemPath, second: &SystemPath) -> Result<bool> {
        self.os.is_same_file(first, second)
    }
    fn which(&self, name: &str) -> WhichResult {
        self.os.which(name)
    }
    fn command_executor(&self) -> Option<&dyn CommandExecutor> {
        self.os.command_executor()
    }
    fn read_to_notebook(&self, path: &SystemPath) -> std::result::Result<Notebook, NotebookError> {
        self.os.read_to_notebook(path)
    }
    fn read_virtual_path_to_string(&self, path: &SystemVirtualPath) -> Result<String> {
        self.os.read_virtual_path_to_string(path)
    }
    fn read_virtual_path_to_notebook(
        &self,
        path: &SystemVirtualPath,
    ) -> std::result::Result<Notebook, NotebookError> {
        self.os.read_virtual_path_to_notebook(path)
    }
    fn current_directory(&self) -> &SystemPath {
        self.os.current_directory()
    }
    fn user_config_directory(&self) -> Option<SystemPathBuf> {
        self.os.user_config_directory()
    }
    fn cache_dir(&self) -> Option<SystemPathBuf> {
        self.os.cache_dir()
    }
    fn read_directory(
        &self,
        path: &SystemPath,
    ) -> Result<Box<dyn Iterator<Item = Result<DirectoryEntry>> + '_>> {
        self.os.read_directory(path)
    }
    fn walk_directory(&self, path: &SystemPath) -> WalkDirectoryBuilder {
        self.os.walk_directory(path)
    }
    fn env_var(&self, name: &str) -> std::result::Result<String, std::env::VarError> {
        self.os.env_var(name)
    }
    fn as_writable(&self) -> Option<&dyn WritableSystem> {
        self.os.as_writable()
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
    fn dyn_clone(&self) -> Box<dyn System> {
        Box::new(self.clone())
    }
}
