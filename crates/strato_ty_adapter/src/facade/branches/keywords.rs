//! Preserve explicit keyword facts forwarded by an unchanged **mapping.
//! Python creates a fresh dict for the callee, so another expansion is safe.
//! Reject aliasing, unknown methods, dynamic subscripts and rebinding.
use super::{Arguments, SemanticCollector, literal_truth};
use ruff_python_ast::{
    CmpOp, Expr, ExprCall, Keyword, Stmt, StmtFunctionDef,
    visitor::source_order::{SourceOrderVisitor, walk_expr},
};
use ruff_text_size::Ranged;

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
            // Checking membership doesn't mutate a fresh **mapping. A pop
            // with a literal key affects only that key.
            Expr::Compare(cmp)
                if matches!(cmp.ops.as_ref(), [CmpOp::In | CmpOp::NotIn])
                    && matches!(cmp.operands.as_ref(), [Expr::StringLiteral(_), Expr::Name(n)] if n.id.as_str() == self.name) =>
                {}
            Expr::Call(call)
                if matches!(call.func.as_ref(), Expr::Attribute(attr)
                    if attr.attr.as_str() == "pop" && matches!(attr.value.as_ref(), Expr::Name(n) if n.id.as_str() == self.name))
                    && let Some(Expr::StringLiteral(key)) = call.arguments.args.first() =>
            {
                self.excluded.push(key.value.to_str().to_owned());
                self.visit_arguments(&call.arguments);
            }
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

// Each pop has its own key. An earlier pop of the same name, alias or
// mutation invalidates the evidence, even if the later default is a literal.
pub(super) fn pop_key(call: &ExprCall) -> Option<String> {
    let attr = call.func.as_attribute_expr()?;
    (attr.attr.as_str() == "pop"
        && matches!(
            call.arguments.args.as_ref(),
            [Expr::StringLiteral(_), Expr::BooleanLiteral(_)]
        ))
    .then(|| format!(" pop {}", u32::from(call.start())))
}

pub(super) fn pop_defaults(call: &ExprCall, dest: &StmtFunctionDef, out: &mut Arguments) {
    let Some(mapping) = &dest.parameters.kwarg else {
        return;
    };
    let mut uses = Uses {
        name: mapping.name.as_str(),
        excluded: Vec::new(),
        escaped: false,
    };
    let mut start = 0;
    for (index, stmt) in dest.body.iter().enumerate() {
        let value = match stmt {
            Stmt::AnnAssign(assign) => assign.value.as_deref(),
            Stmt::Assign(assign) => Some(assign.value.as_ref()),
            _ => None,
        };
        let Some(Expr::Call(pop)) = value else {
            continue;
        };
        let Some(key) = pop_key(pop) else { continue };
        let [Expr::StringLiteral(name), default] = pop.arguments.args.as_ref() else {
            continue;
        };
        let name = name.value.to_str();
        if !matches!(pop.func.as_ref(), Expr::Attribute(attr)
            if matches!(attr.value.as_ref(), Expr::Name(n) if n.id.as_str() == mapping.name.as_str()))
            || dest
                .parameters
                .iter_non_variadic_params()
                .any(|p| p.name().as_str() == name)
        {
            continue;
        }
        uses.visit_body(&dest.body[start..index]);
        start = index;
        if uses.escaped {
            break;
        }
        if !uses.excluded.iter().any(|k| k == name)
            && let Some(truth) = literal_truth(
                call.arguments
                    .find_keyword(name)
                    .map_or(default, |kw| &kw.value),
            )
        {
            out.known.push((key, truth));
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
