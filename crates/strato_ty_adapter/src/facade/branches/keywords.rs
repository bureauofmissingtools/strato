//! Preserve explicit keyword facts forwarded by an unchanged **mapping.
//! Python creates a fresh dict for the callee, so another expansion is safe.
//! Reject aliasing, method calls, dynamic subscripts and rebinding.
use super::{Arguments, SemanticCollector};
use ruff_python_ast::{
    Expr, ExprCall, Keyword, StmtFunctionDef,
    visitor::source_order::{SourceOrderVisitor, walk_expr},
};

struct Uses<'a> {
    name: &'a str,
    excluded: Vec<String>,
    escaped: bool,
}

impl<'a> SourceOrderVisitor<'a> for Uses<'_> {
    fn visit_keyword(&mut self, kw: &'a Keyword) {
        if kw.arg.is_some()
            || kw
                .value
                .as_name_expr()
                .is_none_or(|n| n.id.as_str() != self.name)
        {
            self.visit_expr(&kw.value);
        }
    }

    fn visit_expr(&mut self, expr: &'a Expr) {
        if self.escaped {
            return;
        }
        match expr {
            Expr::Name(n) if n.id.as_str() == self.name => self.escaped = true,
            Expr::Subscript(sub)
                if sub
                    .value
                    .as_name_expr()
                    .is_some_and(|n| n.id.as_str() == self.name) =>
            {
                if let Expr::StringLiteral(key) = sub.slice.as_ref() {
                    self.excluded.push(key.value.to_str().to_owned());
                } else {
                    self.escaped = true;
                }
            }
            _ => walk_expr(self, expr),
        }
    }
}

impl SemanticCollector<'_, '_> {
    pub(super) fn forward_keywords(
        &self,
        call: &ExprCall,
        destination: &StmtFunctionDef,
        out: &mut Arguments,
    ) {
        let mut spreads = call.arguments.keywords.iter().filter(|kw| kw.arg.is_none());
        let (Some(kw), None) = (spreads.next(), spreads.next()) else {
            return;
        };
        let Some(def) = self.local_definition(&kw.value) else {
            return;
        };
        let db = self.model.db();
        if !def.kind(db).is_parameter_def()
            || self.model.scope((&kw.value).into()) != Some(def.scope(db).file_scope_id(db))
        {
            return;
        }
        let module = self.facade.load_module(self.model.file());
        let Some(node) = def.scope(db).node(db).as_function() else {
            return;
        };
        let caller = node.node(&module);
        let Some(mapping) = &caller.parameters.kwarg else {
            return;
        };
        if kw
            .value
            .as_name_expr()
            .is_none_or(|n| n.id.as_str() != mapping.name.as_str())
        {
            return;
        }
        let mut uses = Uses {
            name: mapping.name.as_str(),
            excluded: Vec::new(),
            escaped: false,
        };
        uses.visit_body(&caller.body);
        if uses.escaped {
            return;
        }
        for param in destination
            .parameters
            .args
            .iter()
            .chain(&destination.parameters.kwonlyargs)
        {
            let name = param.name().as_str();
            if call.arguments.find_keyword(name).is_none()
                && !caller
                    .parameters
                    .iter_non_variadic_params()
                    .any(|p| p.name().as_str() == name)
                && !uses.excluded.iter().any(|key| key == name)
            {
                out.forwarded.push((name.to_owned(), name.to_owned()));
            }
        }
    }
}
