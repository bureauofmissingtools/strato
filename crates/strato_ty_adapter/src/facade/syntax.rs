//! Strato-owned syntax extraction. No semantic queries or database handles.
use super::{Expr, Stmt, ast, lambda_name, qualify, snippet};
use crate::targets::{
    AdapterCallSiteSyntax, AdapterClassSyntax, AdapterFileSyntax, AdapterFunctionSyntax,
    AdapterImportSyntax, FileInfo, SourceLocation,
};
use ruff_python_ast::visitor::source_order::{SourceOrderVisitor, walk_expr, walk_stmt};
use ruff_text_size::Ranged;

pub(super) struct SyntaxCollector<'s> {
    source: &'s str,
    is_stub: bool,
    scope: Option<String>,
    functions: Vec<AdapterFunctionSyntax>,
    classes: Vec<AdapterClassSyntax>,
    imports: Vec<AdapterImportSyntax>,
    call_sites: Vec<AdapterCallSiteSyntax>,
}

impl<'s> SyntaxCollector<'s> {
    pub(super) fn new(source: &'s str, is_stub: bool) -> Self {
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
    pub(super) fn finish(mut self, file: &FileInfo) -> AdapterFileSyntax {
        self.functions
            .sort_by(|a, b| a.qualified_name.cmp(&b.qualified_name));
        // Module bodies execute once, on their first import. Represent
        // that execution separately from each function they define.
        if !self.is_stub && (!self.imports.is_empty() || !self.call_sites.is_empty()) {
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

fn decorators(source: &str, decorators: &[ast::Decorator]) -> Vec<String> {
    decorators
        .iter()
        .map(|decorator| snippet(source, decorator.expression.range()))
        .collect()
}
