//! Resolve SSL context methods when the optional factory dependency has no
//! stubs. Every reaching value must be a known context or None.
use super::{StratoTyFacade, callbacks, imported_symbol};
use ruff_python_ast::{
    Expr, Stmt,
    visitor::source_order::{SourceOrderVisitor, walk_stmt},
};
use ty_python_core::definition::DefinitionKind;
use ty_python_semantic::SemanticModel;

#[derive(Default)]
struct Returns<'a>(Vec<&'a Expr>);

impl<'a> SourceOrderVisitor<'a> for Returns<'a> {
    fn visit_stmt(&mut self, stmt: &'a Stmt) {
        match stmt {
            Stmt::FunctionDef(_) | Stmt::ClassDef(_) => {}
            Stmt::Return(ret) => self.0.extend(ret.value.as_deref()),
            _ => walk_stmt(self, stmt),
        }
    }
}

impl StratoTyFacade {
    pub(super) fn tls_method(&self, model: &SemanticModel<'_>, expr: &Expr) -> Option<String> {
        let attr = expr.as_attribute_expr()?;
        if !matches!(
            attr.attr.as_str(),
            "load_cert_chain" | "load_verify_locations"
        ) {
            return None;
        }
        self.context_value(model, &attr.value, &mut 24)?
            .then(|| format!("ssl.SSLContext.{}", attr.attr))
    }

    // None means unknown. Some(false) denotes only Python None, which
    // cannot supply either method and is common on a disabled proxy path.
    fn context_value(
        &self,
        model: &SemanticModel<'_>,
        expr: &Expr,
        budget: &mut u8,
    ) -> Option<bool> {
        *budget = budget.checked_sub(1)?;
        let db = model.db();
        if expr.is_none_literal_expr() {
            return Some(false);
        }
        if let Expr::Name(name) = expr {
            let reaching = model.reaching_definitions(name)?;
            if !reaching.identifies_all_bindings() {
                return None;
            }
            let parsed = self.load_module(model.file());
            let mut found = false;
            for def in reaching.definitions() {
                let DefinitionKind::Assignment(binding) = def.kind(db) else {
                    return None;
                };
                if def.file(db) != model.file() || binding.unpack().is_some() {
                    return None;
                }
                found |= self.context_value(model, binding.value(&parsed), budget)?;
            }
            return Some(found);
        }
        let call = expr.as_call_expr()?;
        if let Some(name) = imported_symbol(model, &call.func, false) {
            let (module, _) = name.rsplit_once('.')?;
            return (matches!(
                name.as_str(),
                "botocore.httpsession.create_urllib3_context"
                    | "urllib3.util.ssl_.create_urllib3_context"
                    | "urllib3.util.create_urllib3_context"
            ) && !model
                .resolve_module(Some(module), 0)
                .and_then(|m| m.file(db))
                .is_some_and(|file| self.project.contains_raw_file(file)))
            .then_some(true);
        }
        let def = callbacks::callable(model, &call.func)?;
        if def.file(db) != model.file() {
            return None;
        }
        let DefinitionKind::Function(function) = def.kind(db) else {
            return None;
        };
        let parsed = self.load_module(model.file());
        let f = function.node(&parsed);
        if !f.decorator_list.is_empty() || callbacks::execution(f, model) != callbacks::Use::Value {
            return None;
        }
        let mut returns = Returns::default();
        returns.visit_body(&f.body);
        let mut found = false;
        for value in returns.0 {
            found |= self.context_value(model, value, budget)?;
        }
        Some(found)
    }
}
