//! Strato-owned syntax extraction. No semantic queries or database handles.
use super::{Expr, Stmt, ast, lambda_name, qualify, snippet};
use crate::targets::{
    AdapterCallSiteSyntax, AdapterClassSyntax, AdapterContextSyntax, AdapterFileSyntax,
    AdapterFunctionSyntax, AdapterImportSyntax, FileInfo, SourceLocation,
};
use ruff_python_ast::visitor::source_order::{SourceOrderVisitor, walk_expr, walk_stmt};
use ruff_text_size::Ranged;

pub(super) struct SyntaxCollector<'s> {
    source: &'s str,
    is_stub: bool,
    scope: Option<String>,
    owner: Option<u32>,
    context: AdapterContextSyntax,
    functions: Vec<AdapterFunctionSyntax>,
    classes: Vec<AdapterClassSyntax>,
    imports: Vec<AdapterImportSyntax>,
    has_calls: bool,
    collect_sites: bool,
    call_sites: Vec<AdapterCallSiteSyntax>,
}

impl<'s> SyntaxCollector<'s> {
    pub(super) fn new(source: &'s str, is_stub: bool, collect_sites: bool) -> Self {
        Self {
            source,
            is_stub,
            scope: None,
            owner: None,
            context: AdapterContextSyntax::default(),
            functions: vec![],
            classes: vec![],
            imports: vec![],
            has_calls: false,
            collect_sites,
            call_sites: vec![],
        }
    }
    pub(super) fn collect(&mut self, body: &[Stmt]) {
        // Only unconditional module-level imports and direct assignments
        // establish potential decorator receivers. Ignore local lookalikes.
        if !self.is_stub {
            for stmt in body {
                match stmt {
                    Stmt::Import(i) => self.module_imports(&i.names),
                    Stmt::ImportFrom(i) => self.module_imports(&i.names),
                    Stmt::Assign(a) => {
                        for target in &a.targets {
                            self.binding(target, Some(&a.value));
                        }
                    }
                    Stmt::AnnAssign(a) => self.binding(&a.target, a.value.as_deref()),
                    _ => {}
                }
            }
        }
        self.visit_body(body);
    }

    fn module_imports(&mut self, aliases: &[ast::Alias]) {
        self.context
            .imports
            .extend(aliases.iter().map(|a| u32::from(a.start())));
    }

    fn binding(&mut self, target: &Expr, value: Option<&Expr>) {
        if let Some(name) = target.as_name_expr() {
            let constructor = value
                .and_then(Expr::as_call_expr)
                .and_then(|c| dotted(&c.func));
            self.context
                .bindings
                .push((name.id.to_string(), constructor));
        }
    }

    fn repeated(&mut self, location: SourceLocation) {
        if let Some(owner) = self.owner {
            self.context
                .repeated
                .entry(owner)
                .or_default()
                .push(location);
        }
    }

    fn repeated_body(&mut self, body: &[Stmt]) {
        if let (Some(first), Some(last)) = (body.first(), body.last()) {
            self.repeated(SourceLocation {
                start: first.start().into(),
                end: last.end().into(),
            });
        }
    }

    fn comprehension(&mut self, element: &Expr, generators: &[ast::Comprehension]) {
        self.repeated(SourceLocation::from_range(element.range()));
        for (index, generator) in generators.iter().enumerate() {
            // The outer iterable is evaluated once, before iteration.
            if index > 0 {
                self.repeated(SourceLocation::from_range(generator.iter.range()));
            }
            for filter in &generator.ifs {
                self.repeated(SourceLocation::from_range(filter.range()));
            }
        }
    }

    fn callbacks(&mut self, call: &ast::ExprCall) {
        let Some(path) = dotted(&call.func) else {
            return;
        };
        for (index, arg) in call.arguments.args.iter().take(2).enumerate() {
            if let Some(name) = arg.as_name_expr() {
                self.context
                    .callbacks
                    .push((path.clone(), index.to_string(), name.id.to_string()));
            }
        }
        for arg in &call.arguments.keywords {
            if let (Some(key), Some(name)) = (&arg.arg, arg.value.as_name_expr()) {
                self.context
                    .callbacks
                    .push((path.clone(), key.to_string(), name.id.to_string()));
            }
        }
    }

    pub(super) fn finish(mut self, file: &FileInfo) -> AdapterFileSyntax {
        self.functions
            .sort_by(|a, b| a.qualified_name.cmp(&b.qualified_name));
        // Module bodies execute once, on their first import. Represent
        // that execution separately from each function they define.
        if !self.is_stub && (!self.imports.is_empty() || self.has_calls) {
            self.functions.push(AdapterFunctionSyntax {
                name: "<module>".into(),
                qualified_name: "<module>".into(),
                is_async: false,
                decorators: vec![],
                location: SourceLocation { start: 0, end: 0 },
            });
        }
        self.classes
            .sort_by(|a, b| a.qualified_name.cmp(&b.qualified_name));
        AdapterFileSyntax {
            context: self.context,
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
                    let offset = f.name.start().into();
                    if self.owner.is_none() {
                        for decorator in &f.decorator_list {
                            let expr = &decorator.expression;
                            let (callee, literal) = if let Expr::Call(call) = expr {
                                let value = call
                                    .arguments
                                    .find_argument_value("event_type", 0)
                                    .and_then(Expr::as_string_literal_expr)
                                    .map(|s| s.value.to_str().to_owned());
                                (call.func.as_ref(), value)
                            } else {
                                (expr, None)
                            };
                            if let Some(path) = dotted(callee) {
                                self.context.decorators.push((offset, path, literal));
                            }
                        }
                    }
                    let old = self.scope.replace(name);
                    let owner = self.owner.replace(offset);
                    self.visit_body(&f.body);
                    self.owner = owner;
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
            Stmt::For(stmt_for) => {
                self.repeated_body(&stmt_for.body);
                walk_stmt(self, stmt);
            }
            Stmt::While(stmt_while) => {
                self.repeated(SourceLocation::from_range(stmt_while.test.range()));
                self.repeated_body(&stmt_while.body);
                walk_stmt(self, stmt);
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
            let owner = self.owner.replace(lambda.start().into());
            self.visit_expr(&lambda.body);
            self.owner = owner;
            self.scope = old;
            return;
        }
        match expr {
            Expr::ListComp(c) => self.comprehension(&c.elt, &c.generators),
            Expr::SetComp(c) => self.comprehension(&c.elt, &c.generators),
            Expr::Generator(c) => self.comprehension(&c.elt, &c.generators),
            Expr::DictComp(c) => {
                if let Some(key) = &c.key {
                    self.repeated(SourceLocation::from_range(key.range()));
                }
                self.comprehension(&c.value, &c.generators);
            }
            _ => {}
        }
        if let Expr::Call(call) = expr {
            if self.scope.is_none() {
                self.callbacks(call);
            }
            self.has_calls = true;
            if self.collect_sites {
                self.call_sites.push(AdapterCallSiteSyntax {
                    enclosing_qualified_name: self.scope.clone(),
                    expression: snippet(self.source, expr.range()),
                    location: SourceLocation::from_range(expr.range()),
                });
            }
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

fn dotted(expr: &Expr) -> Option<String> {
    Some(ast::name::UnqualifiedName::from_expr(expr)?.to_string())
}
