//! Distinguish modules required by startup from imports that might execute.
//! Only direct, eager statements in the file suite guarantee an import.
//! A try, loop or conditional at module scope is insufficient.

use std::collections::BTreeSet;
use std::path::PathBuf;

use ruff_db::files::File;
use ruff_python_ast::{self as ast, Stmt};
use ruff_text_size::{Ranged, TextRange, TextSize};
use ty_module_resolver::Module;
use ty_python_semantic::{
    HasType, SemanticModel,
    types::{
        Type,
        ide_support::{ImportAliasResolution, ResolvedDefinition, definitions_for_imported_symbol},
    },
};

use super::{SemanticCollector, module_name};
use crate::targets::{AdapterCallKind, DefinitionKey, ResolvedTarget};

pub(super) struct Imports {
    pub(super) frame: ImportFrame,
    parents: BTreeSet<File>,
    pub(super) required: BTreeSet<PathBuf>,
}

fn packages(model: &SemanticModel<'_>, name: &str) -> Vec<File> {
    name.match_indices('.')
        .filter_map(|(end, _)| {
            model
                .resolve_module(Some(&name[..end]), 0)?
                .file(model.db())
        })
        .collect()
}

/// Imports earlier in this function are local to this invocation. Never
/// leak them to a sibling or nested function, or to the module's startup set.
pub(super) struct ImportFrame {
    unconditional: BTreeSet<TextSize>,
    loaded: BTreeSet<File>,
}

impl ImportFrame {
    pub(super) fn new(suite: &[Stmt]) -> Self {
        let unconditional = suite
            .iter()
            .filter_map(|stmt| match stmt {
                Stmt::Import(i) if !i.is_lazy => Some(i.start()),
                Stmt::ImportFrom(i) if !i.is_lazy => Some(i.start()),
                _ => None,
            })
            .collect();
        Self {
            unconditional,
            loaded: BTreeSet::new(),
        }
    }
}

impl Imports {
    pub(super) fn new(model: &SemanticModel<'_>, suite: &[Stmt]) -> Self {
        // Importing a package member puts its parents in sys.modules before
        // running that member. Re-entering the package won't run it again.
        let parents: BTreeSet<_> = module_name(model.db(), model.program_file())
            .map_or_default(|name| packages(model, &name))
            .into_iter()
            .collect();
        let required = parents
            .iter()
            .filter_map(|file| {
                Some(
                    file.path(model.db())
                        .as_system_path()?
                        .as_std_path()
                        .to_owned(),
                )
            })
            .collect();
        Self {
            frame: ImportFrame::new(suite),
            parents,
            required,
        }
    }
}

impl<'db> SemanticCollector<'_, 'db> {
    pub(super) fn import(&mut self, import: &ast::StmtImport) {
        for alias in &import.names {
            let Some(module) = self.model.resolve_module(Some(alias.name.as_str()), 0) else {
                self.unresolved_imports.insert(alias.name.to_string());
                continue;
            };
            if !import.is_lazy {
                self.import_module(module, import.start(), alias.range());
            }
        }
    }

    pub(super) fn import_from(&mut self, import: &ast::StmtImportFrom) {
        let name = import.module.as_ref().map(ast::Identifier::as_str);
        let Some(module) = self.model.resolve_module(name, import.level) else {
            self.unresolved_imports.insert(format!(
                "{}{}",
                ".".repeat(import.level as usize),
                name.unwrap_or_default()
            ));
            return;
        };
        let db = self.model.db();
        if !import.is_lazy {
            self.import_module(module, import.start(), import.range());
        }
        for alias in &import.names {
            let symbol = alias.name.as_str();
            if symbol == "*" {
                continue;
            }
            let defs = definitions_for_imported_symbol(
                self.model,
                import,
                symbol,
                ImportAliasResolution::ResolveAliases,
            );
            // A package attribute or a re-export can shadow a submodule
            // of the same name. Require a unique matching module from ty.
            if let [ResolvedDefinition::Module(child)] = &defs[..]
                && !import.is_lazy
                && module_name(db, *child).as_deref()
                    == Some(&format!("{}.{symbol}", module.name(db)))
            {
                self.import_file(child.file(db), import.start(), import.range());
            } else if defs.is_empty()
                && !module.file(db).is_some_and(|file| {
                    crate::identity::import_binding(self.model, file, symbol).is_some()
                })
            {
                self.unresolved_imports
                    .insert(format!("{}.{symbol}", module.name(db)));
            }
        }
    }

    fn import_module(&mut self, module: Module<'db>, start: TextSize, range: TextRange) {
        let db = self.model.db();
        if self.is_stub {
            return;
        }
        for parent in packages(self.model, module.name(db).as_str()) {
            if self.facade.project.contains_raw_file(parent) {
                self.import_file(parent, start, range);
            }
        }
        if let Some(file) = module.file(db) {
            self.import_file(file, start, range);
        }
    }

    fn import_file(&mut self, file: File, start: TextSize, range: TextRange) {
        let db = self.model.db();
        if file.is_stub(db)
            || self.is_stub
            || file == self.model.file()
            || self.imports.parents.contains(&file)
            || self.imports.frame.loaded.contains(&file)
        {
            return;
        }
        let selected = self.facade.project.contains_raw_file(file);
        if let Some(path) = file.path(db).as_system_path() {
            if !selected {
                self.unselected_definitions
                    .insert(path.as_std_path().to_owned());
            } else if self.imports.required.contains(path.as_std_path()) {
                return;
            } else if self.execution_scope.as_deref() == Some("<module>@0")
                && self.imports.frame.unconditional.contains(&start)
            {
                self.imports.required.insert(path.as_std_path().to_owned());
            }
        }
        if selected {
            if self.imports.frame.unconditional.contains(&start) {
                self.imports.frame.loaded.insert(file);
            }
            self.module_body(file, range).kind = AdapterCallKind::ModuleImport;
        }
    }

    // A reload is an explicit execution, even if this module was required
    // at startup. Keep a direct edge so cache filtering cannot remove it.
    pub(super) fn reload(&mut self, call: &ast::ExprCall) {
        let db = self.model.db();
        if let Some(arg) = call.arguments.find_argument_value("module", 0)
            && let Some(Type::ModuleLiteral(literal)) = arg.inferred_type(self.model)
            && let Some(file) = literal.module(db).file(db)
            && !file.is_stub(db)
            && self.facade.project.contains_raw_file(file)
        {
            self.module_body(file, call.range());
        }
    }

    fn module_body(&mut self, file: File, range: TextRange) -> &mut super::AdapterCallSemantic {
        let path = file.path(self.model.db());
        self.push(
            range,
            ResolvedTarget::new(DefinitionKey::new(format!("{path}:<module>@0"))),
        )
    }
}
