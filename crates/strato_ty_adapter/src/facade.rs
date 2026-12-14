//! Stable semantic query facade exposed to `strato_core`.

use std::collections::{BTreeMap, BTreeSet};
use std::panic::{AssertUnwindSafe, catch_unwind};

use crate::project::StratoProject;
use crate::targets::{
    AdapterCallSemantic, AdapterCallSiteSyntax, AdapterClassSyntax, AdapterFileSemantics,
    AdapterFileSyntax, AdapterFunctionSyntax, AdapterImportSyntax, CallableInfo, DefinitionKey,
    DunderOperation, FileId, FileInfo, ResolvedTarget, SourceLocation,
};

use crate::targets::CallableParam;
use ruff_db::files::File;
use ruff_db::parsed::{ParsedModuleRef, parsed_module};
use ruff_db::source::source_text;
use ruff_python_ast as ast;
use ruff_python_ast::visitor::source_order::{SourceOrderVisitor, TraversalSignal};
use ruff_python_ast::visitor::source_order::{walk_expr, walk_stmt};
use ruff_python_ast::{AnyNodeRef, Expr, Stmt};
use ruff_text_size::Ranged;
use thiserror::Error;
use ty_python_core::definition::{Definition, DefinitionKind};
use ty_python_semantic::types::Type;
use ty_python_semantic::types::ide_support::{
    ImportAliasResolution, ResolvedDefinition, definitions_for_attribute, definitions_for_bin_op,
    definitions_for_name, definitions_for_unary_op,
};
use ty_python_semantic::{Db as _, types::TypeDefinition};
use ty_python_semantic::{HasType, SemanticModel};

/// Recoverable facade result.
pub type FacadeResult<T> = Result<T, FacadeError>;

/// Recoverable facade errors that later analysis phases can convert into warnings.
#[derive(Debug, Error, Eq, PartialEq)]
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
    /// Vendored Ruff/ty panicked while answering a semantic query.
    #[error("vendored ty query panicked: {0}")]
    VendoredPanic(String),
}

/// Facade entry point for normalized semantic queries.
#[derive(Debug)]
pub struct StratoTyFacade {
    project: StratoProject,
}

/// Compatibility alias for the original adapter name.
pub type TyFacade = StratoTyFacade;

impl StratoTyFacade {
    /// Creates a facade around a ty-backed Strato project handle.
    #[must_use]
    pub const fn new(project: StratoProject) -> Self {
        Self { project }
    }

    /// Returns the project handle currently owned by this facade.
    #[must_use]
    pub const fn project(&self) -> &StratoProject {
        &self.project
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
        let Some(project_file) = self.project.project_file(file) else {
            return Err(FacadeError::UnknownFile(file));
        };
        recover(|| {
            let module = self.load_module(project_file.raw);
            let mut visitor = CallableCollector {
                db: self.project.db(),
                file: project_file.raw,
                callables: Vec::new(),
            };
            for statement in module.suite() {
                visitor.visit_stmt(statement);
            }
            visitor.callables.sort_by(|left, right| {
                left.definition()
                    .as_str()
                    .cmp(right.definition().as_str())
                    .then_with(|| left.range().start().cmp(&right.range().start()))
            });
            visitor.callables
        })
    }

    /// Extracts Strato-owned syntax facts for a file without exposing parser nodes.
    pub fn syntax_in_file(&self, file: FileId) -> FacadeResult<AdapterFileSyntax> {
        let Some(project_file) = self.project.project_file(file) else {
            return Err(FacadeError::UnknownFile(file));
        };
        recover(|| {
            let parsed = self.load_module(project_file.raw);
            let source = source_text(self.project.db(), project_file.raw);
            let file_info = self.project.file_info(file).expect("file id was checked");
            let mut collector = SyntaxCollector::new(source.as_str(), file_info.is_stub());
            collector.visit_body(parsed.suite());
            collector.finish(&file_info)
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

    /// Extracts normalized semantic facts for a file without exposing parser nodes.
    pub fn semantic_facts_in_file(&self, file: FileId) -> FacadeResult<AdapterFileSemantics> {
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
                facade: self,
                model: &model,
                source: source.as_str(),
                is_stub: file_info.is_stub(),
                scope: None,
                calls: Vec::new(),
                unresolved_imports: BTreeSet::new(),
                bindings: BTreeMap::new(),
                deferred: Vec::new(),
            };
            collector.visit_body(parsed.suite());
            collector.finish();
            AdapterFileSemantics {
                file,
                module_name: module_name(db, program),
                path: file_info.path().to_path_buf(),
                calls: collector.calls,
                unresolved_imports: collector.unresolved_imports,
            }
        })
    }

    fn load_module(&self, file: File) -> ParsedModuleRef {
        let db = self.project.db();
        parsed_module(db, db.program_file(file).python_file(db)).load(db)
    }

    /// Resolves a call target using vendored ty facts where they are publicly exposed.
    pub fn resolve_call_target(
        &self,
        file: FileId,
        call: &ast::ExprCall,
    ) -> FacadeResult<ResolvedTarget> {
        self.resolve_callable_reference(file, &call.func)
    }

    /// Resolves a callable reference using vendored ty facts where they are publicly exposed.
    pub fn resolve_callable_reference(
        &self,
        file: FileId,
        expr: &Expr,
    ) -> FacadeResult<ResolvedTarget> {
        self.with_model(file, |facade, model| facade.reference(model, expr))
    }

    /// Resolves an attribute target using vendored ty attribute definition facts.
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
        self.resolve_attribute_target(file, attr)
    }

    /// Resolves a dunder target using public vendored ty operator definition helpers.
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

    /// Returns true only when vendored ty can identify the call as event-loop `run_in_executor`.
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
        // Public import identities take precedence over implementation detail
        // re-exports. For instance methods prefer the actual receiver type.
        if let Some(public) = imported_symbol(model, expr, false) {
            return external(public);
        }
        // Re-exported constructors may expose a class through a different
        // module than the one defining its methods. Preserve both identities.
        if expr.is_attribute_expr()
            && let Some(alias) = imported_symbol(model, expr, true)
        {
            if let ResolvedTarget::ExternalQualifiedNames(names) = &mut resolved {
                names.insert(alias);
            } else {
                return external(alias);
            }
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
        if let Some(TypeDefinition::Function(method)) =
            ty_python_semantic::types::list_members::all_members(db, &env, ty)
                .into_iter()
                .find(|member| member.name.as_str() == name)
                .and_then(|member| member.ty.definition(db, &env))
        {
            return self.definition_target(method);
        }
        // Descriptor access exposes the return type. Inspect only the exact
        // class selected by ty, never an unrelated same-named declaration.
        let DefinitionKind::Class(class) = def.kind(db) else {
            return ResolvedTarget::Unknown;
        };
        let module = self.load_module(def.file(db));
        if class
            .node(&module)
            .body
            .iter()
            .any(|s| matches!(s,Stmt::FunctionDef(f) if f.name.as_str()==name))
        {
            return self.qualified_target(def, &format!("{}.{name}", qualified_name(db, def)));
        }
        ResolvedTarget::Unknown
    }

    fn target_for_definitions(&self, definitions: Vec<ResolvedDefinition<'_>>) -> ResolvedTarget {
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

    fn definition_target(&self, definition: Definition<'_>) -> ResolvedTarget {
        let db = self.project.db();
        match definition.kind(db) {
            DefinitionKind::Function(_) => {
                self.qualified_target(definition, &qualified_name(db, definition))
            }
            DefinitionKind::Class(_) if !self.project.contains_raw_file(definition.file(db)) => {
                self.qualified_target(definition, &qualified_name(db, definition))
            }
            DefinitionKind::Class(class) if self.project.contains_raw_file(definition.file(db)) => {
                let module = self.load_module(definition.file(db));
                if class
                    .node(&module)
                    .body
                    .iter()
                    .any(|s| matches!(s,Stmt::FunctionDef(f) if f.name.as_str()=="__init__"))
                {
                    self.qualified_target(
                        definition,
                        &format!("{}.__init__", qualified_name(db, definition)),
                    )
                } else {
                    ResolvedTarget::Unknown
                }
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

fn qualified_name<'db>(db: &'db dyn ty_python_semantic::Db, def: Definition<'db>) -> String {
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

fn module_name<'db>(
    db: &'db dyn ty_python_semantic::Db,
    file: ty_python_core::ProgramFile<'db>,
) -> Option<String> {
    ty_module_resolver::file_to_module(db, file.resolver_file(db))
        .map(|module| module.name(db).to_string())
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

fn imported_symbol(model: &SemanticModel<'_>, expr: &Expr, allow_instance: bool) -> Option<String> {
    let db = model.db();
    match expr {
        Expr::Call(constructor) if allow_instance => {
            imported_symbol(model, &constructor.func, false)
        }
        Expr::Attribute(attr) => {
            let prefix = if let Some(Type::ModuleLiteral(module)) = attr.value.inferred_type(model)
            {
                let module = module.module(db);
                module.name(db).to_string()
            } else {
                imported_symbol(model, &attr.value, allow_instance)?
            };
            Some(format!("{prefix}.{}", attr.attr))
        }
        Expr::Name(name) => {
            let reaching = model.reaching_definitions(name)?;
            let [def] = reaching.definitions() else {
                return None;
            };
            let parsed = parsed_module(db, def.python_file(db)).load(db);
            match def.kind(db) {
                DefinitionKind::Assignment(assignment)
                    if allow_instance && def.file(db) == model.file() =>
                {
                    let Expr::Call(constructor) = assignment.value(&parsed) else {
                        return None;
                    };
                    imported_symbol(model, &constructor.func, false)
                }
                DefinitionKind::Import(import) => {
                    let alias = import.alias(&parsed);
                    Some(if alias.asname.is_some() {
                        alias.name.to_string()
                    } else {
                        name.id.to_string()
                    })
                }
                DefinitionKind::ImportFrom(import) if import.import(&parsed).level == 0 => {
                    Some(format!(
                        "{}.{}",
                        import.import(&parsed).module.as_ref()?,
                        import.alias(&parsed).name
                    ))
                }
                _ => None,
            }
        }
        _ => None,
    }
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

struct CallableCollector<'db> {
    db: &'db ty_project::ProjectDatabase,
    file: File,
    callables: Vec<CallableInfo>,
}

impl<'a> SourceOrderVisitor<'a> for CallableCollector<'_> {
    fn enter_node(&mut self, node: AnyNodeRef<'a>) -> TraversalSignal {
        if let AnyNodeRef::StmtFunctionDef(function) = node {
            let path = self.file.path(self.db).to_string();
            let name = function.name.as_str().to_owned();
            self.callables.push(CallableInfo::new(
                DefinitionKey::new(format!("{path}:{name}")),
                name,
                function.range(),
            ));
        }
        TraversalSignal::Traverse
    }
}

struct SyntaxCollector<'s> {
    source: &'s str,
    is_stub: bool,
    scope: Option<String>,
    functions: Vec<AdapterFunctionSyntax>,
    classes: Vec<AdapterClassSyntax>,
    imports: Vec<AdapterImportSyntax>,
    call_sites: Vec<AdapterCallSiteSyntax>,
}

impl<'s> SyntaxCollector<'s> {
    fn new(source: &'s str, is_stub: bool) -> Self {
        Self {
            source,
            is_stub,
            scope: None,
            functions: vec![],
            classes: vec![],
            imports: vec![],
            call_sites: vec![],
        }
    }
    fn finish(mut self, file: &FileInfo) -> AdapterFileSyntax {
        self.functions
            .sort_by(|a, b| a.qualified_name.cmp(&b.qualified_name));
        self.classes
            .sort_by(|a, b| a.qualified_name.cmp(&b.qualified_name));
        AdapterFileSyntax {
            file: file.id(),
            path: file.path().to_path_buf(),
            is_stub: self.is_stub,
            functions: self.functions,
            classes: self.classes,
            imports: self.imports,
            call_sites: self.call_sites,
        }
    }
}

fn lambda_name(lambda: &ast::ExprLambda) -> String {
    format!("<lambda>@{}", u32::from(lambda.start()))
}
impl<'a> SourceOrderVisitor<'a> for SyntaxCollector<'_> {
    fn visit_stmt(&mut self, stmt: &'a Stmt) {
        match stmt {
            Stmt::FunctionDef(f) => {
                let name = qualify(self.scope.as_deref(), f.name.as_str());
                self.functions.push(AdapterFunctionSyntax {
                    name: f.name.to_string(),
                    qualified_name: name.clone(),
                    is_async: f.is_async,
                    decorators: decorators(self.source, &f.decorator_list),
                    location: SourceLocation::from_range(f.name.range()),
                });
                if !self.is_stub {
                    self.visit_parameters(&f.parameters);
                    let old = self.scope.replace(name);
                    self.visit_body(&f.body);
                    self.scope = old;
                }
            }
            Stmt::ClassDef(c) => {
                let name = qualify(self.scope.as_deref(), c.name.as_str());
                let bases = c
                    .arguments
                    .iter()
                    .flat_map(|a| a.args.iter())
                    .map(|e| snippet(self.source, e.range()))
                    .collect();
                self.classes.push(AdapterClassSyntax {
                    name: c.name.to_string(),
                    qualified_name: name.clone(),
                    bases,
                    decorators: decorators(self.source, &c.decorator_list),
                    location: SourceLocation::from_range(c.range()),
                });
                let old = self.scope.replace(name);
                self.visit_body(&c.body);
                self.scope = old;
            }
            Stmt::Import(i) => {
                self.imports
                    .extend(i.names.iter().map(|alias| AdapterImportSyntax {
                        module: Some(alias.name.to_string()),
                        name: None,
                        alias: alias.asname.as_ref().map(ToString::to_string),
                        level: 0,
                        location: SourceLocation::from_range(alias.range()),
                    }));
            }
            Stmt::ImportFrom(i) => {
                self.imports
                    .extend(i.names.iter().map(|alias| AdapterImportSyntax {
                        module: i.module.as_ref().map(ToString::to_string),
                        name: Some(alias.name.to_string()),
                        alias: alias.asname.as_ref().map(ToString::to_string),
                        level: i.level,
                        location: SourceLocation::from_range(alias.range()),
                    }));
            }
            _ => walk_stmt(self, stmt),
        }
    }
    fn visit_expr(&mut self, expr: &'a Expr) {
        if self.is_stub {
            return;
        }
        if let Expr::Lambda(lambda) = expr {
            if let Some(params) = &lambda.parameters {
                self.visit_parameters(params);
            }
            let name = lambda_name(lambda);
            let qualified_name = qualify(self.scope.as_deref(), &name);
            self.functions.push(AdapterFunctionSyntax {
                name,
                qualified_name: qualified_name.clone(),
                is_async: false,
                decorators: vec![],
                location: SourceLocation::from_range(lambda.range()),
            });
            let old = self.scope.replace(qualified_name);
            self.visit_expr(&lambda.body);
            self.scope = old;
            return;
        }
        if expr.is_call_expr() {
            self.call_sites.push(AdapterCallSiteSyntax {
                enclosing_qualified_name: self.scope.clone(),
                expression: snippet(self.source, expr.range()),
                location: SourceLocation::from_range(expr.range()),
            });
        }
        walk_expr(self, expr);
    }
}

struct SemanticCollector<'s, 'db> {
    facade: &'db StratoTyFacade,
    model: &'s SemanticModel<'db>,
    source: &'s str,
    is_stub: bool,
    scope: Option<String>,
    calls: Vec<AdapterCallSemantic>,
    unresolved_imports: BTreeSet<String>,
    bindings: BTreeMap<(String, String), Option<Type<'db>>>,
    deferred: Vec<(usize, (String, String), String)>,
}

impl SemanticCollector<'_, '_> {
    fn target(&self, expr: &Expr) -> ResolvedTarget {
        if let Expr::Lambda(lambda) = expr {
            return ResolvedTarget::new(DefinitionKey::new(format!(
                "{}:{}",
                self.model.file_path(),
                qualify(self.scope.as_deref(), &lambda_name(lambda))
            )));
        }
        self.facade.reference(self.model, expr)
    }
    fn push(
        &mut self,
        range: ruff_text_size::TextRange,
        target: ResolvedTarget,
    ) -> &mut AdapterCallSemantic {
        let expression = snippet(self.source, range);
        let is_to_thread = !matches!(self.facade.project.python_version(), "3.7" | "3.8")
            && matches!(&target,ResolvedTarget::ExternalQualifiedNames(names) if names.contains("asyncio.to_thread"));
        let is_event_loop_run_in_executor = is_executor(&target);
        let module_name = target.definition().and_then(|def| {
            let (path, _) = def.as_str().rsplit_once(':')?;
            let db = self.model.db();
            let file =
                ruff_db::files::system_path_to_file(db, ruff_db::system::SystemPath::new(path))
                    .ok()?;
            module_name(db, db.program_file(file))
        });
        self.calls.push(AdapterCallSemantic {
            enclosing_qualified_name: self.scope.clone(),
            expression,
            target,
            module_name,
            is_event_loop_run_in_executor,
            is_to_thread,
            invoked: vec![],
            attribute_read: false,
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
        let qualified = qualified_name(db, *def);
        for (index, param) in f.parameters.iter_non_variadic_params().enumerate() {
            if param.parameter.annotation.is_some() {
                continue;
            }
            let parameter = param.parameter.name.to_string();
            let ty = call
                .arguments
                .find_keyword(&parameter)
                .map(|kw| &kw.value)
                .or_else(|| call.arguments.find_positional(index))
                .and_then(|arg| arg.inferred_type(self.model));
            self.bindings
                .entry((qualified.clone(), parameter))
                .and_modify(|previous| {
                    if *previous != ty {
                        *previous = None;
                    }
                })
                .or_insert(ty);
        }
    }

    fn finish(&mut self) {
        for (index, key, member) in &self.deferred {
            if let Some(Some(ty)) = self.bindings.get(key) {
                self.calls[*index].target = self.facade.member(self.model, *ty, member);
            }
        }
    }

    fn emit_member(
        &mut self,
        receiver: &Expr,
        member: &str,
        range: ruff_text_size::TextRange,
        known: ResolvedTarget,
    ) {
        let target = if known.is_unknown() {
            receiver
                .inferred_type(self.model)
                .map_or(ResolvedTarget::Unknown, |ty| {
                    self.facade.member(self.model, ty, member)
                })
        } else {
            known
        };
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
            self.deferred.push((
                self.calls.len(),
                (scope.clone(), name.id.to_string()),
                member.to_owned(),
            ));
        }
        self.push(range, target);
    }
    fn callback(&self, arg: &Expr) -> ResolvedTarget {
        match arg {
            Expr::Name(_) | Expr::Lambda(_) | Expr::Attribute(_) => self.target(arg),
            Expr::Call(partial) if matches!(self.target(&partial.func),ResolvedTarget::ExternalQualifiedNames(names) if names.contains("functools.partial")) => {
                partial
                    .arguments
                    .find_positional(0)
                    .map_or(ResolvedTarget::Unknown, |func| self.target(func))
            }
            _ => ResolvedTarget::Unknown,
        }
    }
    fn call(&mut self, call: &ast::ExprCall) {
        let target = self.target(&call.func);
        self.bind_local_arguments(call, &target);
        if matches!(&target,ResolvedTarget::ExternalQualifiedNames(names) if names.contains("builtins.str"))
            && let Some(receiver) = call.arguments.find_positional(0)
        {
            self.emit_member(receiver, "__str__", call.range(), ResolvedTarget::Unknown);
        }
        if target.is_unknown() {
            return;
        }
        let mut args = vec![];
        for (i, arg) in call.arguments.args.iter().enumerate() {
            if arg.is_starred_expr() {
                break;
            }
            let value = self.callback(arg);
            if !value.is_unknown() {
                args.push((CallableParam::Position(i as u64), value));
            }
        }
        for kw in &call.arguments.keywords {
            if let Some(name) = &kw.arg {
                let value = self.callback(&kw.value);
                if !value.is_unknown() {
                    args.push((CallableParam::Keyword(name.to_string()), value));
                }
            }
        }
        let invoked = if args.is_empty() || target.definition().is_none() {
            Vec::new()
        } else {
            crate::callbacks::invoked(self.model, call)
        };
        let fact = self.push(call.range(), target);
        fact.invoked = invoked;
        fact.arguments = args;
    }
}

impl<'a> SourceOrderVisitor<'a> for SemanticCollector<'_, '_> {
    fn visit_stmt(&mut self, stmt: &'a Stmt) {
        match stmt {
            Stmt::FunctionDef(f) => {
                let name = qualify(self.scope.as_deref(), f.name.as_str());
                if !self.is_stub {
                    self.visit_parameters(&f.parameters);
                }
                let old = self.scope.replace(name);
                for decorator in &f.decorator_list {
                    let (func, selector) = if let Expr::Call(call) = &decorator.expression {
                        let param = call
                            .arguments
                            .find_keyword("callable_param")
                            .and_then(|kw| match &kw.value {
                                Expr::StringLiteral(s) => {
                                    Some(CallableParam::Keyword(s.value.to_str().to_owned()))
                                }
                                Expr::NumberLiteral(n) => match &n.value {
                                    ast::Number::Int(i) => {
                                        i.as_usize().map(|v| CallableParam::Position(v as u64))
                                    }
                                    _ => None,
                                },
                                _ => None,
                            });
                        (&*call.func, param)
                    } else {
                        (&decorator.expression, None)
                    };
                    self.push(decorator.expression.range(), self.target(func))
                        .callable_param = selector;
                }
                if !self.is_stub {
                    self.visit_body(&f.body);
                }
                self.scope = old;
            }
            Stmt::ClassDef(c) => {
                let old = self
                    .scope
                    .replace(qualify(self.scope.as_deref(), c.name.as_str()));
                self.visit_body(&c.body);
                self.scope = old;
            }
            Stmt::Import(import) => {
                for alias in &import.names {
                    if self
                        .model
                        .resolve_module(Some(alias.name.as_str()), 0)
                        .is_none()
                    {
                        self.unresolved_imports.insert(alias.name.to_string());
                    }
                }
            }
            Stmt::ImportFrom(import) => {
                let name = import.module.as_ref().map(ast::Identifier::as_str);
                if self.model.resolve_module(name, import.level).is_none() {
                    self.unresolved_imports.insert(format!(
                        "{}{}",
                        ".".repeat(import.level as usize),
                        name.unwrap_or_default()
                    ));
                }
            }
            _ if self.is_stub => {}
            _ => {
                match stmt {
                    Stmt::With(w) if !w.is_async => {
                        for item in &w.items {
                            for member in ["__enter__", "__exit__"] {
                                self.emit_member(
                                    &item.context_expr,
                                    member,
                                    w.range(),
                                    ResolvedTarget::Unknown,
                                );
                            }
                        }
                    }
                    Stmt::For(f) if !f.is_async => {
                        self.emit_member(&f.iter, "__iter__", f.range(), ResolvedTarget::Unknown);
                    }
                    _ => {}
                }
                walk_stmt(self, stmt);
            }
        }
    }

    fn visit_expr(&mut self, expr: &'a Expr) {
        if self.is_stub {
            return;
        }
        match expr {
            Expr::Lambda(lambda) => {
                if let Some(params) = &lambda.parameters {
                    self.visit_parameters(params);
                }
                let old = self
                    .scope
                    .replace(qualify(self.scope.as_deref(), &lambda_name(lambda)));
                self.visit_expr(&lambda.body);
                self.scope = old;
                return;
            }
            Expr::Call(call) => {
                self.call(call);
                self.visit_arguments(&call.arguments);
                if let Expr::Attribute(attr) = &*call.func {
                    self.visit_expr(&attr.value);
                } else {
                    self.visit_expr(&call.func);
                }
                return;
            }
            Expr::Attribute(attr) if attr.ctx == ast::ExprContext::Load => {
                let target = self
                    .facade
                    .target_for_definitions(definitions_for_attribute(self.model, attr));
                let index = self.calls.len();
                self.emit_member(&attr.value, attr.attr.as_str(), attr.attr.range(), target);
                if let Some(fact) = self.calls.get_mut(index) {
                    fact.attribute_read = true;
                    fact.expression = snippet(self.source, attr.range());
                }
            }
            Expr::BinOp(binary) => {
                for target in self
                    .facade
                    .dunder(self.model, DunderOperation::Binary(binary))
                {
                    self.push(expr.range(), target);
                }
            }
            Expr::UnaryOp(unary) => {
                for target in self
                    .facade
                    .dunder(self.model, DunderOperation::Unary(unary))
                {
                    self.push(expr.range(), target);
                }
            }
            Expr::Compare(compare) => {
                use ast::CmpOp;
                for (op, pair) in compare.ops.iter().zip(compare.operands.windows(2)) {
                    let (receiver, name) = match op {
                        CmpOp::Lt => (&pair[0], "__lt__"),
                        CmpOp::LtE => (&pair[0], "__le__"),
                        CmpOp::Gt => (&pair[0], "__gt__"),
                        CmpOp::GtE => (&pair[0], "__ge__"),
                        CmpOp::Eq => (&pair[0], "__eq__"),
                        CmpOp::NotEq => (&pair[0], "__ne__"),
                        CmpOp::In | CmpOp::NotIn => (&pair[1], "__contains__"),
                        _ => continue,
                    };
                    self.emit_member(receiver, name, expr.range(), ResolvedTarget::Unknown);
                }
            }
            Expr::FString(f) => {
                for elt in f.value.elements() {
                    if let ast::InterpolatedStringElement::Interpolation(element) = elt {
                        self.emit_member(
                            &element.expression,
                            "__format__",
                            expr.range(),
                            ResolvedTarget::Unknown,
                        );
                    }
                }
            }
            Expr::Subscript(s) if s.ctx == ast::ExprContext::Load => self.emit_member(
                &s.value,
                "__getitem__",
                expr.range(),
                ResolvedTarget::Unknown,
            ),
            _ => {}
        }
        walk_expr(self, expr);
    }
}
fn decorators(source: &str, decorators: &[ast::Decorator]) -> Vec<String> {
    decorators
        .iter()
        .map(|decorator| snippet(source, decorator.expression.range()))
        .collect()
}

fn qualify(scope: Option<&str>, name: &str) -> String {
    scope.map_or_else(|| name.to_owned(), |scope| format!("{scope}.{name}"))
}

fn snippet(source: &str, range: ruff_text_size::TextRange) -> String {
    source[usize::from(range.start())..usize::from(range.end())]
        .trim()
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::targets::DunderOperation;
    use ruff_python_ast::{Expr, Stmt};

    fn facade_with_source(source: &str) -> (tempfile::TempDir, StratoTyFacade, FileId) {
        let tempdir = tempfile::tempdir().expect("tempdir");
        std::fs::write(tempdir.path().join("sample.py"), source).expect("write source");
        let project = StratoProject::from_root(tempdir.path()).expect("project setup");
        let facade = StratoTyFacade::new(project);
        let file = facade.files()[0].id();
        (tempdir, facade, file)
    }

    #[test]
    fn facade_resolves_direct_call_callable_reference_property_dunder_and_executor_paths() {
        let (_tempdir, facade, file) = facade_with_source(
            r"
def blocking():
    return 1

class Box:
    @property
    def value(self):
        return 1

    def __add__(self, other):
        return self

    def run_in_executor(self, executor, callback):
        return callback()

def main():
    box = Box()
    blocking()
    blocking
    box.value
    box + box
    box.run_in_executor(None, blocking)
",
        );
        let parsed = facade.parsed_module(file).unwrap().unwrap();
        let main = parsed
            .suite()
            .iter()
            .find_map(|stmt| match stmt {
                Stmt::FunctionDef(function) if function.name.as_str() == "main" => Some(function),
                _ => None,
            })
            .expect("main function");
        let blocking_call = expr_stmt(&main.body[1])
            .as_call_expr()
            .expect("blocking call");
        let alias_ref = expr_stmt(&main.body[2]);
        let property_attr = expr_stmt(&main.body[3])
            .as_attribute_expr()
            .expect("property attr");
        let dunder = expr_stmt(&main.body[4]).as_bin_op_expr().expect("bin op");
        let executor_call = expr_stmt(&main.body[5])
            .as_call_expr()
            .expect("executor call");

        let call_target = facade.resolve_call_target(file, blocking_call).unwrap();
        assert!(matches!(
            call_target,
            ResolvedTarget::FirstPartyDefinition(_)
        ));

        let callable_target = facade.resolve_callable_reference(file, alias_ref).unwrap();
        assert!(!callable_target.is_unknown());

        let attribute_target = facade
            .resolve_attribute_target(file, property_attr)
            .unwrap();
        assert!(!attribute_target.is_unknown());

        let property_target = facade.resolve_property_getter(file, property_attr).unwrap();
        assert!(!property_target.is_unknown());

        let dunder_targets = facade
            .resolve_dunder_target(file, DunderOperation::Binary(dunder))
            .unwrap();
        assert_eq!(dunder_targets.len(), 1);

        assert!(
            !facade
                .resolves_to_event_loop_run_in_executor(file, executor_call)
                .unwrap()
        );
    }

    #[test]
    fn unresolved_targets_are_none() {
        let (_tempdir, facade, file) = facade_with_source(
            r"
def main(dynamic):
    dynamic()
    dynamic.attr
    dynamic + dynamic
",
        );
        let parsed = facade.parsed_module(file).unwrap().unwrap();
        let main = parsed.suite()[0].as_function_def_stmt().expect("main");
        let dynamic_call = expr_stmt(&main.body[0])
            .as_call_expr()
            .expect("dynamic call");
        let dynamic_attr = expr_stmt(&main.body[1])
            .as_attribute_expr()
            .expect("dynamic attr");
        let dynamic_dunder = expr_stmt(&main.body[2])
            .as_bin_op_expr()
            .expect("dynamic dunder");

        assert!(
            facade
                .resolve_call_target(file, dynamic_call)
                .unwrap()
                .is_unknown()
        );
        assert!(
            facade
                .resolve_property_getter(file, dynamic_attr)
                .unwrap()
                .is_unknown()
        );
        assert_eq!(
            facade
                .resolve_dunder_target(file, DunderOperation::Binary(dynamic_dunder))
                .unwrap(),
            Vec::<ResolvedTarget>::new()
        );
    }

    #[test]
    fn facade_resolves_module_attribute_call_to_external_qualified_alias() {
        let (_tempdir, facade, file) = facade_with_source(
            r"
import time

async def main():
    time.sleep(1)
",
        );
        let parsed = facade.parsed_module(file).unwrap().unwrap();
        let main = parsed.suite()[1].as_function_def_stmt().expect("main");
        let sleep_call = expr_stmt(&main.body[0]).as_call_expr().expect("sleep call");

        let target = facade.resolve_call_target(file, sleep_call).unwrap();

        assert!(matches!(
            target,
            ResolvedTarget::ExternalQualifiedNames(names) if names.contains("time.sleep")
        ));
    }

    #[test]
    fn facade_emits_property_access_semantic_fact() {
        let (_tempdir, facade, file) = facade_with_source(
            r"
class DataFetcher:
    @property
    def data(self):
        return 1

async def handler():
    fetcher = DataFetcher()
    result = fetcher.data
",
        );

        let facts = facade.semantic_facts_in_file(file).unwrap();
        assert!(facts.calls.iter().any(|call| {
            call.enclosing_qualified_name.as_deref() == Some("handler")
                && call.expression == "fetcher.data"
                && matches!(call.target, ResolvedTarget::FirstPartyDefinition(ref key) if key.as_str().ends_with(":DataFetcher.data"))
        }));
    }

    #[test]
    fn recoverable_errors_are_representable_without_panic() {
        let (_tempdir, facade, _file) = facade_with_source("def f(): pass");
        let Err(error) = facade.parsed_module(FileId::new(99)) else {
            panic!("unknown file should be recoverable");
        };
        assert!(matches!(error, FacadeError::UnknownFile(_)));
    }

    fn expr_stmt(stmt: &Stmt) -> &Expr {
        stmt.as_expr_stmt()
            .expect("expression statement")
            .value
            .as_ref()
    }
}
