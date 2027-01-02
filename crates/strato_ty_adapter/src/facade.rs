//! Stable semantic query facade exposed to `strato_core`.

mod branches;
mod caches;
pub use caches::CacheFacts;
mod completion;
mod constructors;
mod consumers;
mod enrollment;
pub(crate) use enrollment::FactMemo;
pub use enrollment::{Dependency, Enrollment, ProjectSemantics};
mod execution;
mod hooks;
mod imports;
mod members;
pub(crate) mod objects;
mod operations;
mod references;
mod sockets;
mod sqlite;
mod streams;
mod syntax;
mod tls;
mod warmup;
use syntax::SyntaxCollector;

use std::collections::{BTreeMap, BTreeSet};
use std::panic::{AssertUnwindSafe, catch_unwind};

use crate::project::StratoProject;
use crate::targets::{
    AdapterCallSemantic, AdapterFileSemantics, AdapterFileSyntax, CallableInfo, DefinitionKey,
    DunderOperation, FileId, FileInfo, ResolvedTarget, SourceLocation, UnresolvedSite,
};

use crate::callbacks::{self, Use};
use crate::targets::AdapterCallKind;
use ruff_db::files::File;
use ruff_db::parsed::{ParsedModuleRef, parsed_module};
use ruff_db::source::source_text;
use ruff_python_ast as ast;
use ruff_python_ast::visitor::source_order::SourceOrderVisitor;
use ruff_python_ast::visitor::source_order::{walk_expr, walk_stmt};
use ruff_python_ast::{Expr, Stmt};
use ruff_text_size::Ranged;
use thiserror::Error;
use ty_python_core::definition::{Definition, DefinitionKind};
use ty_python_semantic::types::Type;
use ty_python_semantic::types::ide_support::{
    ImportAliasResolution, ResolvedDefinition, definitions_for_attribute, definitions_for_bin_op,
    definitions_for_name, definitions_for_unary_op,
};
use ty_python_semantic::types::ide_support::{UnreachableRange, unreachable_ranges};
use ty_python_semantic::{Db as _, types::TypeDefinition};
use ty_python_semantic::{HasType, SemanticModel};

/// Recoverable facade result.
pub type FacadeResult<T> = Result<T, FacadeError>;

/// Recoverable facade errors that later analysis phases can convert into warnings.
#[derive(Clone, Debug, Error, Eq, PartialEq)]
pub enum FacadeError {
    /// Project database setup failed.
    #[error("project setup failed: {0}")]
    ProjectSetup(String),
    /// File loading or synchronization failed.
    #[error("file load failed: {0}")]
    FileLoad(String),
    /// The caller supplied an unknown facade file identifier.
    #[error("unknown file id: {0:?}")]
    UnknownFile(FileId),
    /// Ruff or ty panicked while answering a semantic query.
    #[error("ty query panicked: {0}")]
    VendoredPanic(String),
}

/// Facade entry point for normalized semantic queries.
#[derive(Clone, Debug)]
pub struct StratoTyFacade {
    project: StratoProject,
    self_returning: BTreeSet<String>,
    graph_only: bool,
}

/// Compatibility alias for the original adapter name.
pub type TyFacade = StratoTyFacade;

impl StratoTyFacade {
    /// Creates a facade around a ty-backed Strato project handle.
    #[must_use]
    pub const fn new(project: StratoProject) -> Self {
        Self {
            project,
            self_returning: BTreeSet::new(),
            graph_only: false,
        }
    }

    /// Collect call ranges without duplicating expression text in every
    /// tracked and dispatched call. Graph consumers keep a source snapshot.
    pub fn use_graph_facts(&mut self) {
        self.graph_only = true;
    }

    /// Replace the known self-returning context managers for one import root.
    pub fn set_context_managers(&mut self, module: &str, classes: &[String]) {
        self.self_returning
            .retain(|name| name.split('.').next() != Some(module));
        self.self_returning.extend(classes.iter().cloned());
    }

    /// Enroll a resolver-selected dependency in this run's frozen database.
    pub fn include_dependency(
        &mut self,
        path: &camino::Utf8Path,
    ) -> FacadeResult<(FileId, String)> {
        recover(|| {
            let id = self.project.include(path)?;
            let file = self
                .project
                .project_file(id)
                .ok_or(FacadeError::UnknownFile(id))?;
            let source = source_text(self.project.db(), file.raw).as_str().to_owned();
            self.project.set_source_size(id, source.len());
            Ok((id, source))
        })?
    }

    /// Returns the project handle currently owned by this facade.
    #[must_use]
    pub const fn project(&self) -> &StratoProject {
        &self.project
    }

    /// Installed distribution roots from the same environment ty used for imports.
    pub fn site_packages(&self) -> FacadeResult<Vec<camino::Utf8PathBuf>> {
        use ty_module_resolver::{ModuleResolveMode, search_paths};
        use ty_project::Db as _;
        recover(|| {
            let db = self.project.db();
            let env = db.project().program(db).resolver_environment(db);
            search_paths(db, env, ModuleResolveMode::Typing)
                .filter(|p| p.is_site_packages())
                .filter_map(|p| {
                    p.as_system_path()
                        .map(|path| path.as_utf8_path().to_owned())
                })
                .collect()
        })
    }

    /// Returns deterministic file metadata for all project Python files.
    #[must_use]
    pub fn files(&self) -> Vec<FileInfo> {
        self.project.files()
    }

    /// Returns Ruff's parsed module for a facade file.
    pub fn parsed_module(&self, file: FileId) -> FacadeResult<Option<ParsedModuleRef>> {
        let Some(file) = self.project.project_file(file) else {
            return Err(FacadeError::UnknownFile(file));
        };
        recover(|| Some(self.load_module(file.raw)))
    }

    /// Returns normalized callable declarations in a file.
    pub fn callables_in_file(&self, file: FileId) -> FacadeResult<Vec<CallableInfo>> {
        let syntax = self.syntax_in_file(file)?;
        Ok(syntax
            .functions
            .into_iter()
            .map(|function| {
                let location = function.location;
                let path = syntax.path.display();
                let name = function.qualified_name;
                let key = if function.name.starts_with("<lambda>") {
                    format!("{path}:{name}")
                } else {
                    format!("{path}:{name}@{}", location.start)
                };
                CallableInfo::new(
                    DefinitionKey::new(key),
                    function.name,
                    ruff_text_size::TextRange::new(location.start.into(), location.end.into()),
                )
            })
            .collect())
    }

    /// Extracts Strato-owned syntax facts for a file without exposing parser nodes.
    pub fn syntax_in_file(&self, file: FileId) -> FacadeResult<AdapterFileSyntax> {
        self.syntax_for_check(file, true)
    }

    /// Skip copying call expressions when the report does not need origins.
    /// This does not affect semantic collection or module initialization.
    pub fn syntax_for_check(
        &self,
        file: FileId,
        collect_sites: bool,
    ) -> FacadeResult<AdapterFileSyntax> {
        let Some(project_file) = self.project.project_file(file) else {
            return Err(FacadeError::UnknownFile(file));
        };
        recover(|| {
            let parsed = self.load_module(project_file.raw);
            let source = source_text(self.project.db(), project_file.raw);
            let file_info = self.project.file_info(file).expect("file id was checked");
            let mut collector =
                SyntaxCollector::new(source.as_str(), file_info.is_stub(), collect_sites);
            collector.collect(parsed.suite());
            collector.finish(&file_info)
        })
    }

    /// Actual Python comment tokens, excluding strings that look like directives.
    pub fn comments_in_file(&self, file: FileId) -> FacadeResult<Vec<SourceLocation>> {
        let Some(project_file) = self.project.project_file(file) else {
            return Err(FacadeError::UnknownFile(file));
        };
        recover(|| {
            self.load_module(project_file.raw)
                .tokens(self.project.db())
                .iter()
                .filter(|token| token.kind() == ast::token::TokenKind::Comment)
                .map(|token| SourceLocation::from_range(token.range()))
                .collect()
        })
    }

    /// Returns syntax error messages for a file as recoverable warning text.
    pub fn syntax_errors_in_file(&self, file: FileId) -> FacadeResult<Vec<String>> {
        let Some(project_file) = self.project.project_file(file) else {
            return Err(FacadeError::UnknownFile(file));
        };
        recover(|| {
            let parsed = self.load_module(project_file.raw);
            parsed
                .errors()
                .iter()
                .map(std::string::ToString::to_string)
                .collect()
        })
    }

    /// Resolve calls across the complete set of successfully collected files.
    /// The dispatch pass uses only owned, run-local facts.
    pub fn project_semantics(&self) -> ProjectSemantics {
        enrollment::resolve(
            self.map_files(|facade, file| (file.clone(), facade.semantic_facts_in_file(file.id()))),
        )
    }

    /// Extracts normalized semantic facts for a file without exposing parser nodes.
    pub fn semantic_facts_in_file(&self, file: FileId) -> FacadeResult<AdapterFileSemantics> {
        self.collect_semantics(file, &references::References::new())
    }

    fn collect_semantics(
        &self,
        file: FileId,
        references: &references::References,
    ) -> FacadeResult<AdapterFileSemantics> {
        let Some(project_file) = self.project.project_file(file) else {
            return Err(FacadeError::UnknownFile(file));
        };
        recover(|| {
            let parsed = self.load_module(project_file.raw);
            let source = source_text(self.project.db(), project_file.raw);
            let file_info = self.project.file_info(file).expect("file id was checked");
            let db = self.project.db();
            let program = db.program_file(project_file.raw);
            let model = SemanticModel::new(db, program);
            let mut collector = SemanticCollector {
                modules: BTreeMap::new(),
                references,
                facade: self,
                model: &model,
                source: source.as_str(),
                is_stub: file_info.is_stub(),
                scope: None,
                execution_scope: Some("<module>@0".into()),
                caches: CacheFacts::default(),
                submitted: BTreeSet::new(),
                raw_tables: BTreeSet::new(),
                thread_apis: source.contains("get_ident") || source.contains("get_running_loop"),
                objects: objects::Locals::default(),
                dispatch: objects::Dispatch::new(source.as_str()),
                imports: imports::Imports::new(&model, parsed.suite()),
                resuming: BTreeSet::new(),
                // No statements can be unreachable in an empty module.
                // Avoid building its full semantic index just for this check.
                unreachable: if parsed.suite().is_empty() {
                    &[]
                } else {
                    unreachable_ranges(db, program)
                },
                conditions: vec![],
                nonblocking: if source.contains("setblocking") || source.contains("settimeout") {
                    sockets::sites(parsed.suite())
                } else {
                    BTreeSet::new()
                },
                deferred_annotations: matches!(self.project.python_version(), "3.14" | "3.15")
                    || parsed.suite().iter().any(|s| {
                        matches!(s, Stmt::ImportFrom(i)
                        if i.module.as_ref().is_some_and(|name| name.as_str() == "__future__")
                        && i.names.iter().any(|a| a.name.as_str() == "annotations"))
                    }),
                unselected_definitions: BTreeSet::new(),
                unresolved_sites: vec![],
                calls: Vec::new(),
                unresolved_imports: BTreeSet::new(),
                bindings: BTreeMap::new(),
                deferred: Vec::new(),
            };
            collector.index_registries(parsed.suite());
            collector.visit_body(parsed.suite());
            collector.finish();
            // Only the working copy can grow during receiver dispatch.
            if self.project.memo.is_some() {
                collector.calls.shrink_to_fit();
            }
            AdapterFileSemantics {
                file,
                module_name: module_name(db, program),
                path: file_info.path().to_path_buf(),
                caches: collector.caches,
                submitted: collector.submitted,
                calls: collector.calls,
                dispatch: collector.dispatch,
                unresolved_calls: collector.unresolved_sites.len(),
                unresolved_sites: collector.unresolved_sites,
                unselected_definitions: collector.unselected_definitions,
                startup_imports: collector.imports.required,
                unresolved_imports: collector.unresolved_imports,
            }
        })
    }

    pub(crate) fn load_module(&self, file: File) -> ParsedModuleRef {
        let db = self.project.db();
        parsed_module(db, db.program_file(file).python_file(db)).load(db)
    }

    /// Resolves a call target using ty facts where they are publicly exposed.
    pub fn resolve_call_target(
        &self,
        file: FileId,
        call: &ast::ExprCall,
    ) -> FacadeResult<ResolvedTarget> {
        self.resolve_callable_reference(file, &call.func)
    }

    /// Resolves a callable reference using ty facts where they are publicly exposed.
    pub fn resolve_callable_reference(
        &self,
        file: FileId,
        expr: &Expr,
    ) -> FacadeResult<ResolvedTarget> {
        self.with_model(file, |facade, model| facade.reference(model, expr))
    }

    /// Resolves an attribute target using ty attribute definition facts.
    pub fn resolve_attribute_target(
        &self,
        file: FileId,
        attr: &ast::ExprAttribute,
    ) -> FacadeResult<ResolvedTarget> {
        self.with_model(file, |facade, model| {
            facade.target_for_definitions(definitions_for_attribute(model, attr))
        })
    }

    /// Resolves a property getter target when ty exposes the descriptor fact; otherwise unknown.
    pub fn resolve_property_getter(
        &self,
        file: FileId,
        attr: &ast::ExprAttribute,
    ) -> FacadeResult<ResolvedTarget> {
        self.with_model(file, |facade, model| {
            facade
                .property_accessor(model, attr)
                .unwrap_or(ResolvedTarget::Unknown)
        })
    }

    /// Resolves a dunder target using public ty operator definition helpers.
    pub fn resolve_dunder_target(
        &self,
        file: FileId,
        operation: DunderOperation<'_>,
    ) -> FacadeResult<Vec<ResolvedTarget>> {
        self.with_model(file, |facade, model| facade.dunder(model, operation))
    }

    fn dunder(
        &self,
        model: &SemanticModel<'_>,
        operation: DunderOperation<'_>,
    ) -> Vec<ResolvedTarget> {
        let definitions = match operation {
            DunderOperation::Binary(binary) => definitions_for_bin_op(model, binary),
            DunderOperation::Unary(unary) => definitions_for_unary_op(model, unary),
        };
        definitions
            .map(|(defs, _)| self.target_for_definitions(defs))
            .filter(|target| !target.is_unknown())
            .into_iter()
            .collect()
    }

    /// Returns true only when ty can identify the call as event-loop `run_in_executor`.
    pub fn resolves_to_event_loop_run_in_executor(
        &self,
        file: FileId,
        call: &ast::ExprCall,
    ) -> FacadeResult<bool> {
        self.resolve_call_target(file, call)
            .map(|target| is_executor(&target))
    }

    fn with_model<T>(
        &self,
        file: FileId,
        query: impl FnOnce(&Self, &SemanticModel<'_>) -> T,
    ) -> FacadeResult<T> {
        let Some(project_file) = self.project.project_file(file) else {
            return Err(FacadeError::UnknownFile(file));
        };
        recover(|| {
            let model = SemanticModel::new(
                self.project.db(),
                self.project.db().program_file(project_file.raw),
            );
            query(self, &model)
        })
    }

    fn reference(&self, model: &SemanticModel<'_>, expr: &Expr) -> ResolvedTarget {
        let db = model.db();
        let mut resolved = match expr {
            Expr::Name(name) => self.target_for_definitions(definitions_for_name(
                model,
                name.id.as_str(),
                name.into(),
                ImportAliasResolution::ResolveAliases,
            )),
            Expr::Attribute(attr) => {
                self.target_for_definitions(definitions_for_attribute(model, attr))
            }
            _ => ResolvedTarget::Unknown,
        };
        if matches!(resolved, ResolvedTarget::FirstPartyDefinition(_)) {
            return resolved;
        }
        if resolved.is_unknown()
            && let Some(ty) = expr.inferred_type(model)
        {
            if let Some(TypeDefinition::Function(def)) =
                ty.definition(db, &model.program_environment())
            {
                resolved = self.definition_target(def);
            } else if matches!(ty, Type::NominalInstance(_)) {
                resolved = self.member(model, ty, "__call__");
            }
        }
        if matches!(resolved, ResolvedTarget::FirstPartyDefinition(_)) {
            return resolved;
        }
        if resolved.is_unknown()
            && let Some(alias) = crate::instance::task_method(self, model, expr)
        {
            return external(alias);
        }
        if resolved.is_unknown()
            && let Expr::Attribute(attr) = expr
            && let Some(path) = crate::instance::property_path(model, attr)
            && let Some(TypeDefinition::Function(method)) = member_types(db, model.program(), path)
                .get(attr.attr.as_str())
                .and_then(|member| member.definition(db, &model.program_environment()))
        {
            return self.definition_target(method);
        }
        // Typeshed exposes inherited methods via the private C base for
        // inferred contexts, but via SSLContext for annotated receivers.
        if let ResolvedTarget::ExternalQualifiedNames(names) = &mut resolved
            && names.contains("_ssl._SSLContext.load_cert_chain")
        {
            names.insert("ssl.SSLContext.load_cert_chain".into());
        }
        // Public library names govern database overrides (io.open and
        // builtins.open may be configured independently). For project exports
        // keep the target that ty resolved through the forwarding module.
        let imported = imported_origin(model, expr, expr.is_attribute_expr());
        if let Some(Imported {
            name: public,
            instance: false,
        }) = imported
        {
            if let Some((module, symbol)) = public.rsplit_once('.')
                && let Some(file) = model
                    .resolve_module(Some(module), 0)
                    .and_then(|m| m.file(db))
                && self.project.contains_raw_file(file)
            {
                if !resolved.is_unknown() {
                    return resolved;
                }
                if let Some(alias) = crate::identity::import_binding(model, file, symbol) {
                    return external(alias);
                }
            }
            return external(public);
        }
        if expr.is_attribute_expr()
            && let Some(alias) = imported
                .map(|origin| origin.name)
                .or_else(|| crate::instance::instance_alias(model, expr, &self.self_returning))
        {
            add_alias(&mut resolved, alias);
        }
        if let ResolvedTarget::ExternalQualifiedNames(names) = &mut resolved
            && let Some(alias) = crate::nonblocking::file_alias(self, model, expr, names)
        {
            names.insert(alias);
        }
        if resolved.is_unknown()
            && let Expr::Attribute(attr) = expr
            && let Some(path) = crate::instance::joined_path(model, &attr.value)
            && let Some(TypeDefinition::Function(method)) = member_types(db, model.program(), path)
                .get(attr.attr.as_str())
                .and_then(|member| member.definition(db, &model.program_environment()))
        {
            return self.definition_target(method);
        }
        if let Some(method) = self.tls_method(model, expr) {
            add_alias(&mut resolved, method);
        }
        resolved
    }

    fn member(&self, model: &SemanticModel<'_>, ty: Type<'_>, name: &str) -> ResolvedTarget {
        let db = model.db();
        let env = model.program_environment();
        if !matches!(
            ty,
            Type::NominalInstance(_) | Type::ClassLiteral(_) | Type::GenericAlias(_)
        ) {
            return ResolvedTarget::Unknown;
        }
        let Some(TypeDefinition::StaticClass(def)) = ty.definition(db, &env) else {
            return ResolvedTarget::Unknown;
        };
        if !self.project.contains_raw_file(def.file(db)) {
            return ResolvedTarget::Unknown;
        }
        if let Some(method) = members::method(model, ty, def, name) {
            return self.definition_target(method);
        }
        // Descriptor access exposes the return type. Inspect only the exact
        // class selected by ty, never an unrelated same-named declaration.
        let DefinitionKind::Class(class) = def.kind(db) else {
            return ResolvedTarget::Unknown;
        };
        let module = self.load_module(def.file(db));
        if let Some(function) = class
            .node(&module)
            .body
            .iter()
            .rev()
            .filter_map(Stmt::as_function_def_stmt)
            .find(|f| f.name.as_str() == name)
        {
            let scope = self.function_scope(def.file(db), Some(&qualified_name(db, def)), function);
            return self.qualified_target(def, &scope);
        }
        ResolvedTarget::Unknown
    }

    pub(crate) fn target_for_definitions(
        &self,
        definitions: Vec<ResolvedDefinition<'_>>,
    ) -> ResolvedTarget {
        let mut target = None;
        for def in definitions {
            let ResolvedDefinition::Definition(def) = def else {
                return ResolvedTarget::Unknown;
            };
            let candidate = self.definition_target(def);
            if target.as_ref().is_some_and(|prev| *prev != candidate) {
                return ResolvedTarget::Unknown;
            }
            target = Some(candidate);
        }
        target.unwrap_or(ResolvedTarget::Unknown)
    }

    pub(crate) fn definition_target(&self, definition: Definition<'_>) -> ResolvedTarget {
        let db = self.project.db();
        match definition.kind(db) {
            DefinitionKind::Function(_) => {
                let file = definition.file(db);
                named_target(
                    db,
                    definition,
                    self.project.contains_raw_file(file) && !file.is_stub(db),
                )
            }
            DefinitionKind::Class(_) if !self.project.contains_raw_file(definition.file(db)) => {
                named_target(db, definition, false)
            }
            DefinitionKind::Class(class) => {
                let file = definition.file(db);
                let module = self.load_module(file);
                let model = SemanticModel::new(db, definition.program_file(db));
                let Some(ty) = class.node(&module).inferred_type(&model) else {
                    return ResolvedTarget::Unknown;
                };
                self.member(&model, ty, "__init__")
            }
            _ => ResolvedTarget::Unknown,
        }
    }

    fn qualified_target(&self, definition: Definition<'_>, name: &str) -> ResolvedTarget {
        let db = self.project.db();
        let file = definition.file(db);
        if self.project.contains_raw_file(file) && !file.is_stub(db) {
            ResolvedTarget::new(DefinitionKey::new(format!("{}:{name}", file.path(db))))
        } else {
            module_name(db, definition.program_file(db)).map_or(ResolvedTarget::Unknown, |module| {
                external(format!("{module}.{name}"))
            })
        }
    }
}

// ty's public member enumeration resolves the entire MRO. Share that work
// across constructor hooks, attributes and implicit protocol lookups. Keep
// project membership and target classification outside the tracked query:
// they can change during enrollment even within one Salsa revision.
#[salsa::tracked(returns(ref), no_eq)]
pub(crate) fn member_types<'db>(
    db: &'db dyn ty_python_semantic::Db,
    program: ty_python_semantic::Program<'db>,
    receiver: Type<'db>,
) -> std::collections::HashMap<ast::name::Name, Type<'db>> {
    let env = ty_python_semantic::types::ProgramEnvironment::from_program(program);
    ty_python_semantic::types::list_members::all_members(db, &env, receiver)
        .into_iter()
        .map(|member| (member.name, member.ty))
        .collect()
}

// A reused callee has the same scope chain, module and source location at
// every call site. Keep the enrollment check in the caller so external file
// tracking still runs, even on a cache hit.
#[salsa::tracked(returns(clone), no_eq)]
fn named_target<'db>(
    db: &'db dyn ty_python_semantic::Db,
    def: Definition<'db>,
    local_function: bool,
) -> ResolvedTarget {
    let name = qualified_name(db, def);
    if local_function && let DefinitionKind::Function(function) = def.kind(db) {
        let file = def.file(db);
        let parsed = parsed_module(db, db.program_file(file).python_file(db)).load(db);
        let start = u32::from(function.node(&parsed).name.start());
        ResolvedTarget::new(DefinitionKey::new(format!(
            "{}:{name}@{start}",
            file.path(db)
        )))
    } else {
        module_name(db, def.program_file(db)).map_or(ResolvedTarget::Unknown, |module| {
            external(format!("{module}.{name}"))
        })
    }
}

pub(crate) fn qualified_name<'db>(
    db: &'db dyn ty_python_semantic::Db,
    def: Definition<'db>,
) -> String {
    use ty_python_core::scope::ScopeKind;
    let mut parts = vec![def.name(db).unwrap_or_default()];
    let mut scope = def.scope(db);
    let parsed = parsed_module(db, def.python_file(db)).load(db);
    while let Some(parent) = scope.scope(db).parent() {
        if matches!(
            scope.scope(db).kind(),
            ScopeKind::Class | ScopeKind::Function
        ) {
            parts.push(scope.name(db, &parsed).to_owned());
        }
        scope = parent.to_scope_id(db, def.program_file(db));
    }
    parts.reverse();
    parts.join(".")
}

pub(crate) fn module_name<'db>(
    db: &'db dyn ty_python_semantic::Db,
    file: ty_python_core::ProgramFile<'db>,
) -> Option<String> {
    ty_module_resolver::file_to_module(db, file.resolver_file(db))
        .map(|module| module.name(db).to_string())
}

fn add_alias(target: &mut ResolvedTarget, alias: String) {
    match target {
        ResolvedTarget::FirstPartyDefinition(_) => {}
        ResolvedTarget::ExternalQualifiedNames(names) => {
            names.insert(alias);
        }
        ResolvedTarget::Unknown => *target = external(alias),
    }
}

fn external(name: String) -> ResolvedTarget {
    ResolvedTarget::ExternalQualifiedNames(BTreeSet::from([name]))
}

fn is_executor(target: &ResolvedTarget) -> bool {
    let ResolvedTarget::ExternalQualifiedNames(names) = target else {
        return false;
    };
    names.iter().any(|name| {
        matches!(
            name.as_str(),
            "asyncio.events.AbstractEventLoop.run_in_executor"
                | "asyncio.base_events.BaseEventLoop.run_in_executor"
                | "asyncio.AbstractEventLoop.run_in_executor"
                | "asyncio.BaseEventLoop.run_in_executor"
        )
    })
}

pub(crate) fn imported_symbol(
    model: &SemanticModel<'_>,
    expr: &Expr,
    allow_instance: bool,
) -> Option<String> {
    imported_origin(model, expr, allow_instance).map(|origin| origin.name)
}

// Recover the import and whether it crossed a constructor in a single walk.
// Direct imports take priority, while constructed receivers add an alias to
// ty's result. A second constructor must still invalidate the chain.
struct Imported {
    name: String,
    instance: bool,
}

fn imported_origin(
    model: &SemanticModel<'_>,
    expr: &Expr,
    allow_instance: bool,
) -> Option<Imported> {
    let db = model.db();
    let constructor = |call: &ast::ExprCall| {
        Some(Imported {
            name: imported_symbol(model, &call.func, false)?,
            instance: true,
        })
    };
    let name = match expr {
        Expr::Call(call) if allow_instance => return constructor(call),
        Expr::Attribute(attr) => {
            let mut prefix =
                if let Some(Type::ModuleLiteral(module)) = attr.value.inferred_type(model) {
                    Imported {
                        name: module.module(db).name(db).to_string(),
                        instance: false,
                    }
                } else {
                    imported_origin(model, &attr.value, allow_instance)?
                };
            prefix.name.push('.');
            prefix.name.push_str(attr.attr.as_str());
            return Some(prefix);
        }
        Expr::Name(name) => {
            let reaching = model.reaching_definitions(name)?;
            let [def] = reaching.definitions() else {
                // Multiple unaliased imports of a package and its submodules
                // all bind the same top-level package when stubs are absent.
                if !reaching.identifies_all_bindings() || reaching.definitions().is_empty() {
                    return None;
                }
                for binding in reaching.definitions() {
                    let DefinitionKind::Import(import) = binding.kind(db) else {
                        return None;
                    };
                    let parsed = parsed_module(db, binding.python_file(db)).load(db);
                    let alias = import.alias(&parsed);
                    if alias.asname.is_some()
                        || alias.name.as_str().split('.').next()? != name.id.as_str()
                    {
                        return None;
                    }
                }
                return Some(Imported {
                    name: name.id.to_string(),
                    instance: false,
                });
            };
            let parsed = || parsed_module(db, def.python_file(db)).load(db);
            match def.kind(db) {
                DefinitionKind::Assignment(assignment)
                    if allow_instance && def.file(db) == model.file() =>
                {
                    return constructor(assignment.value(&parsed()).as_call_expr()?);
                }
                DefinitionKind::Import(import) => {
                    let parsed = parsed();
                    let alias = import.alias(&parsed);
                    if alias.asname.is_some() {
                        alias.name.to_string()
                    } else {
                        name.id.to_string()
                    }
                }
                DefinitionKind::ImportFrom(import) => {
                    let parsed = parsed();
                    let from = import.import(&parsed);
                    if from.level != 0 {
                        return None;
                    }
                    format!("{}.{}", from.module.as_ref()?, import.alias(&parsed).name)
                }
                _ => return None,
            }
        }
        _ => return None,
    };
    Some(Imported {
        name,
        instance: false,
    })
}

fn recover<T>(query: impl FnOnce() -> T) -> FacadeResult<T> {
    catch_unwind(AssertUnwindSafe(query)).map_err(|payload| {
        let message = payload.downcast_ref::<&str>().map_or_else(
            || "non-string panic payload".to_owned(),
            |message| (*message).to_owned(),
        );
        FacadeError::VendoredPanic(message)
    })
}

fn lambda_name(lambda: &ast::ExprLambda) -> String {
    format!("<lambda>@{}", u32::from(lambda.start()))
}

type ParameterKey = (String, String);

#[derive(PartialEq, Eq)]
enum LocalArgument<'db> {
    Concrete(Type<'db>),
    Literal,
    Forwarded(ParameterKey),
    Unknown,
}

struct DeferredMember {
    index: usize,
    key: ParameterKey,
    member: String,
    unknown_receiver: bool,
}

struct SemanticCollector<'s, 'db> {
    modules: BTreeMap<String, Option<String>>,
    references: &'s references::References,
    facade: &'db StratoTyFacade,
    model: &'s SemanticModel<'db>,
    source: &'s str,
    is_stub: bool,
    scope: Option<String>,
    execution_scope: Option<String>,
    caches: CacheFacts,
    submitted: BTreeSet<DefinitionKey>,
    thread_apis: bool,
    raw_tables: BTreeSet<String>,
    objects: objects::Locals,
    dispatch: objects::Dispatch,
    imports: imports::Imports,
    resuming: BTreeSet<ruff_text_size::TextSize>,
    unreachable: &'db [UnreachableRange],
    conditions: Vec<(String, bool)>,
    deferred_annotations: bool,
    nonblocking: BTreeSet<ruff_text_size::TextSize>,
    unselected_definitions: BTreeSet<std::path::PathBuf>,
    unresolved_sites: Vec<UnresolvedSite>,
    calls: Vec<AdapterCallSemantic>,
    unresolved_imports: BTreeSet<String>,
    bindings: BTreeMap<ParameterKey, LocalArgument<'db>>,
    deferred: Vec<DeferredMember>,
}

impl<'db> SemanticCollector<'_, 'db> {
    fn call_expression(&self, range: ruff_text_size::TextRange) -> String {
        if self.facade.graph_only {
            String::new()
        } else {
            snippet(self.source, range)
        }
    }

    fn push(
        &mut self,
        range: ruff_text_size::TextRange,
        target: ResolvedTarget,
    ) -> &mut AdapterCallSemantic {
        let expression = self.call_expression(range);
        let is_to_thread = !matches!(self.facade.project.python_version(), "3.7" | "3.8")
            && matches!(&target,ResolvedTarget::ExternalQualifiedNames(names) if names.contains("asyncio.to_thread"));
        let is_event_loop_run_in_executor = is_executor(&target);
        let module_name = target.definition().and_then(|def| {
            let (path, _) = def.as_str().rsplit_once(':')?;
            if let Some(module) = self.modules.get(path) {
                return module.clone();
            }
            let db = self.model.db();
            let file =
                ruff_db::files::system_path_to_file(db, ruff_db::system::SystemPath::new(path))
                    .ok()?;
            let module = module_name(db, db.program_file(file));
            self.modules.insert(path.to_owned(), module.clone());
            module
        });
        self.calls.push(AdapterCallSemantic {
            conditions: self.conditions.clone(),
            bindings: vec![],
            forwarded: vec![],
            nonblocking_socket: false,
            poll_arguments: vec![],
            definition_path: None,
            reason: None,
            enclosing_qualified_name: self.execution_scope.clone(),
            expression,
            target,
            module_name,
            is_event_loop_run_in_executor,
            is_to_thread,
            invoked: vec![],
            kind: AdapterCallKind::DirectCall,
            arguments: vec![],
            callable_param: None,
            location: SourceLocation::from_range(range),
        });
        self.calls.last_mut().expect("just pushed")
    }

    // Resolve an unannotated parameter only if every concrete local invocation
    // supplies the same type. Conflicting or unknown arguments cancel the fact.
    fn bind_local_arguments(&mut self, call: &ast::ExprCall, target: &ResolvedTarget) {
        if target.definition().is_none() {
            return;
        }
        let Expr::Name(name) = &*call.func else {
            return;
        };
        let db = self.model.db();
        let defs = definitions_for_name(
            self.model,
            name.id.as_str(),
            name.into(),
            ImportAliasResolution::ResolveAliases,
        );
        let [ResolvedDefinition::Definition(def)] = defs.as_slice() else {
            return;
        };
        if def.file(db) != self.model.file() {
            return;
        }
        let DefinitionKind::Function(f) = def.kind(db) else {
            return;
        };
        let parsed = self.facade.load_module(self.model.file());
        let f = f.node(&parsed);
        let qualified = self.facade.definition_name(*def);
        for (index, param) in f.parameters.iter_non_variadic_params().enumerate() {
            if param.parameter.annotation.is_some() {
                continue;
            }
            let parameter = param.parameter.name.to_string();
            let arg = call
                .arguments
                .find_keyword(&parameter)
                .map(|kw| &kw.value)
                .or_else(|| call.arguments.find_positional(index));
            let input = match arg.and_then(|arg| arg.inferred_type(self.model)) {
                Some(Type::LiteralValue(_)) => LocalArgument::Literal,
                Some(ty) if !self.unknown_receiver(Some(ty)) => LocalArgument::Concrete(ty),
                _ => match (&self.scope, arg.and_then(|arg| self.parameter_path(arg))) {
                    (Some(scope), Some(name)) => LocalArgument::Forwarded((scope.clone(), name)),
                    _ => LocalArgument::Unknown,
                },
            };
            self.bindings
                .entry((qualified.clone(), parameter))
                .and_modify(|previous| {
                    if *previous != input {
                        *previous = LocalArgument::Unknown;
                    }
                })
                .or_insert(input);
        }
    }

    // Different literals (e.g. True and False) can pass through the same
    // forwarder. They need no project dispatch. Never use this coverage
    // proof to select an implementation or follow cyclic forwarding.
    fn receives_literals<'a>(&'a self, mut key: &'a ParameterKey) -> bool {
        for _ in 0..32 {
            match self.bindings.get(key) {
                Some(LocalArgument::Literal) => return true,
                Some(LocalArgument::Forwarded(source)) => key = source,
                _ => return false,
            }
        }
        false
    }

    fn finish(&mut self) {
        for DeferredMember {
            index,
            key,
            member,
            unknown_receiver,
        } in &self.deferred
        {
            // Explicit reads and calls are resolved per invocation by
            // project_semantics. The local hint is only for implicit protocols.
            let call = &self.calls[*index];
            if call.kind == AdapterCallKind::ImplicitDunder {
                if let Some(LocalArgument::Concrete(ty)) = self.bindings.get(key) {
                    self.calls[*index].target = self.facade.member(self.model, *ty, member);
                } else if *unknown_receiver && !self.receives_literals(key) {
                    self.unresolved_sites
                        .push(UnresolvedSite::implicit(call.location, member));
                }
                continue;
            }
            if call.target.is_unknown()
                && matches!(
                    call.kind,
                    AdapterCallKind::MethodCall | AdapterCallKind::SuperCall
                )
            {
                self.unresolved_sites
                    .push(UnresolvedSite::explicit(call.location));
            }
        }
    }

    fn emit_member(
        &mut self,
        receiver: &Expr,
        member: &str,
        range: ruff_text_size::TextRange,
        inferred: Option<Type<'db>>,
    ) {
        let target = inferred.map_or(ResolvedTarget::Unknown, |ty| {
            self.facade.member(self.model, ty, member)
        });
        if target.is_unknown() {
            let (Expr::Name(name), Some(scope)) = (receiver, &self.scope) else {
                return;
            };
            let defs = definitions_for_name(
                self.model,
                name.id.as_str(),
                name.into(),
                ImportAliasResolution::PreserveAliases,
            );
            if !matches!(defs.as_slice(),[ResolvedDefinition::Definition(def)] if matches!(def.kind(self.model.db()),DefinitionKind::Parameter(_)))
            {
                return;
            }
            self.deferred.push(DeferredMember {
                index: self.calls.len(),
                key: (scope.clone(), name.id.to_string()),
                member: member.to_owned(),
                unknown_receiver: self.unknown_receiver(inferred),
            });
        }
        self.push(range, target).kind = AdapterCallKind::ImplicitDunder;
    }
}

impl<'a> SourceOrderVisitor<'a> for SemanticCollector<'_, '_> {
    fn visit_body(&mut self, body: &'a [Stmt]) {
        self.objects.depth += 1;
        // A guard clause constrains subsequent statements in this suite only.
        let base = self.conditions.len();
        for (i, stmt) in body.iter().enumerate() {
            let first = self.calls.len();
            self.visit_stmt(stmt);
            if i > 0 && self.calls.len() != first {
                self.awaited_result(&body[i - 1], stmt, first);
                self.guarded_file(&body[i - 1], stmt, first);
            }
        }
        self.conditions.truncate(base);
        self.objects.depth -= 1;
    }

    fn visit_stmt(&mut self, stmt: &'a Stmt) {
        if callbacks::unreachable(self.unreachable, stmt.range()) {
            return;
        }
        match stmt {
            Stmt::FunctionDef(function) => self.function(function),
            Stmt::ClassDef(class) => self.class(class),
            Stmt::Import(import) => self.import(import),
            Stmt::ImportFrom(import) => self.import_from(import),
            _ if self.is_stub => {}
            _ => {
                match stmt {
                    Stmt::With(w) => {
                        if w.is_async {
                            self.context_call(w);
                        }
                        for item in &w.items {
                            self.consume(&item.context_expr, Use::Context);
                            if let Some(target) = &item.optional_vars {
                                self.visit_expr(target);
                            }
                            if w.is_async {
                                self.async_context_hooks(&item.context_expr);
                                continue;
                            }
                            for member in ["__enter__", "__exit__"] {
                                self.implicit(&item.context_expr, member, w.range());
                            }
                        }
                        self.visit_body(&w.body);
                        return;
                    }
                    Stmt::For(f) => {
                        if f.is_async {
                            self.async_iterator(&f.iter);
                        } else {
                            self.iteration(&f.iter, f.range(), operations::Iteration::Both);
                        }
                        self.consume(&f.iter, Use::Iterate);
                        self.visit_expr(&f.target);
                        self.visit_body(&f.body);
                        self.visit_body(&f.orelse);
                        return;
                    }
                    Stmt::If(branch) => return self.branch(branch),
                    // Every inline path from an asyncio entry already has a
                    // running loop. Keep the success and cleanup suites.
                    Stmt::Try(t) if self.only_running_loop_probe(&t.body) => {
                        self.visit_body(&t.body);
                        self.visit_body(&t.orelse);
                        self.visit_body(&t.finalbody);
                        return;
                    }
                    Stmt::AnnAssign(a)
                        if self
                            .scope
                            .as_ref()
                            .is_some_and(|scope| self.execution_scope.as_ref() == Some(scope)) =>
                    {
                        // Function-local variable annotations are never evaluated.
                        self.visit_expr(&a.target);
                        if let Some(value) = &a.value {
                            self.visit_expr(value);
                            self.write_field(&a.target, Some(value));
                        }
                        return;
                    }
                    Stmt::While(branch) => {
                        self.implicit(&branch.test, "__bool__", branch.test.range());
                    }
                    _ => {}
                }
                walk_stmt(self, stmt);
                match stmt {
                    Stmt::Assign(a) => {
                        for target in &a.targets {
                            self.write_field(target, Some(&a.value));
                        }
                    }
                    Stmt::AugAssign(a) => self.write_field(&a.target, None),
                    Stmt::Delete(d) => {
                        for target in &d.targets {
                            self.write_field(target, None);
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    fn visit_annotation(&mut self, expr: &'a Expr) {
        if !self.deferred_annotations {
            self.visit_expr(expr);
        }
    }

    fn visit_expr(&mut self, expr: &'a Expr) {
        if self.is_stub || callbacks::unreachable(self.unreachable, expr.range()) {
            return;
        }
        match expr {
            Expr::If(branch) => return self.conditional(branch, Use::Value),
            Expr::BoolOp(op) => return self.short_circuit(op),
            Expr::Lambda(lambda) => {
                if let Some(params) = &lambda.parameters {
                    self.visit_parameters(params);
                }
                let old = self
                    .scope
                    .replace(qualify(self.scope.as_deref(), &lambda_name(lambda)));
                let previous = std::mem::replace(&mut self.execution_scope, self.scope.clone());
                let conditions = std::mem::take(&mut self.conditions);
                self.visit_expr(&lambda.body);
                self.conditions = conditions;
                self.execution_scope = previous;
                self.scope = old;
                return;
            }
            Expr::YieldFrom(delegated) => {
                let start = self.calls.len();
                self.consume(&delegated.value, Use::Iterate);
                self.forward_stream(&delegated.value, start);
                return;
            }
            Expr::Starred(starred) if starred.ctx == ast::ExprContext::Load => {
                self.iteration(&starred.value, starred.range(), operations::Iteration::Both);
                self.consume(&starred.value, Use::Iterate);
                return;
            }
            Expr::Call(call) => {
                self.call(call, Use::Value);
                return;
            }
            Expr::Await(awaited) => {
                self.consume(&awaited.value, Use::Await);
                return;
            }
            Expr::Generator(generator) => {
                self.create_generator(generator);
                return;
            }
            Expr::Attribute(attr) => {
                if attr.attr.as_str() == "cache_clear" {
                    self.cache_clear(&attr.value);
                }
                let start_index = self.calls.len();
                let receiver = attr.value.inferred_type(self.model);
                if let Some(target) = receiver
                    .and_then(|ty| self.facade.property_accessor_for_type(self.model, attr, ty))
                {
                    if !target.is_unknown() {
                        let expression = self.call_expression(attr.range());
                        let fact = self.push(attr.attr.range(), target);
                        fact.expression = expression;
                        fact.kind = if attr.ctx == ast::ExprContext::Load {
                            AdapterCallKind::DescriptorRead
                        } else {
                            AdapterCallKind::AttributeWrite
                        };
                    }
                } else if attr.ctx == ast::ExprContext::Load
                    && !matches!(receiver, None | Some(Type::Dynamic(_)))
                {
                    // A dynamic type has no class to search for declarations.
                    // Concrete receiver overrides still reach member_site.
                    // Only a decorated function can produce a property edge
                    // here (e.g. cached_property). An ordinary field read
                    // needs neither a constructor nor a full member table.
                    let defs = definitions_for_attribute(self.model, attr);
                    let decorated = defs.iter().any(|definition| {
                        let ResolvedDefinition::Definition(def) = definition else {
                            return false;
                        };
                        matches!(def.kind(self.model.db()), DefinitionKind::Function(f) if f.has_decorators())
                    });
                    if decorated {
                        let target = self.facade.target_for_definitions(defs);
                        if !target.is_unknown() {
                            let expression = self.call_expression(attr.range());
                            let fact = self.push(attr.attr.range(), target);
                            fact.kind = AdapterCallKind::AttributeRead;
                            fact.expression = expression;
                        }
                    }
                }
                if attr.ctx == ast::ExprContext::Load {
                    self.member_site(attr, start_index, None);
                }
            }
            _ => self.operation(expr),
        }
        walk_expr(self, expr);
    }

    fn visit_comprehension(&mut self, comp: &'a ast::Comprehension) {
        if !comp.is_async {
            self.iteration(&comp.iter, comp.iter.range(), operations::Iteration::Both);
        }
        self.consume(&comp.iter, Use::Iterate);
        self.visit_expr(&comp.target);
        for condition in &comp.ifs {
            self.visit_expr(condition);
        }
    }
}

pub(crate) fn qualify(scope: Option<&str>, name: &str) -> String {
    scope.map_or_else(
        || name.to_owned(),
        |scope| {
            let parent = scope
                .rsplit_once('@')
                .filter(|(prefix, _)| !prefix.ends_with("<lambda>"))
                .map_or(scope, |(prefix, _)| prefix);
            format!("{parent}.{name}")
        },
    )
}

fn snippet(source: &str, range: ruff_text_size::TextRange) -> String {
    source[usize::from(range.start())..usize::from(range.end())]
        .trim()
        .to_owned()
}

#[cfg(test)]
mod tests;
