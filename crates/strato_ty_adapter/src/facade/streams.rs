//! File provenance. Generic IO annotations admit memory buffers, so a
//! concrete open must reach the operation on this particular call chain.
use super::SemanticCollector;
use crate::{predicates, targets::ResolvedTarget};
use ruff_python_ast::{self as ast, Expr, ExprCall, visitor::source_order::SourceOrderVisitor};

/// A peek wrapper can observe the contents of a field without replacing
/// the field itself. Reject receiver stores, escapes and nested self calls.
pub(super) fn lookahead(method: &ast::StmtFunctionDef) -> bool {
    struct Borrow<'a> {
        receiver: &'a str,
        safe: bool,
    }
    impl<'a> SourceOrderVisitor<'a> for Borrow<'_> {
        fn visit_expr(&mut self, expr: &'a Expr) {
            let owner = |expr: &Expr| {
                expr.as_name_expr()
                    .is_some_and(|n| n.id.as_str() == self.receiver)
            };
            if let Expr::Attribute(a) = expr
                && owner(&a.value)
                && a.ctx == ast::ExprContext::Load
            {
                return;
            }
            if owner(expr)
                || matches!(expr, Expr::Call(c) if c.func.as_attribute_expr().is_some_and(|a| owner(&a.value)))
            {
                self.safe = false;
            }
            if self.safe {
                ast::visitor::source_order::walk_expr(self, expr);
            }
        }
    }
    if method.name.as_str() != "peek" {
        return false;
    }
    let Some(receiver) = method.parameters.iter_non_variadic_params().next() else {
        return false;
    };
    let mut borrow = Borrow {
        receiver: receiver.name().as_str(),
        safe: true,
    };
    borrow.visit_body(&method.body);
    borrow.safe
}

impl SemanticCollector<'_, '_> {
    /// A known file factory, with an extra bit for default-buffered binary reads.
    pub(super) fn file_open_mode(&self, call: &ExprCall) -> Option<bool> {
        let member = match call.func.as_ref() {
            Expr::Name(n) => n.id.as_str(),
            Expr::Attribute(a) => a.attr.as_str(),
            _ => return None,
        };
        if !matches!(
            member,
            "open" | "fdopen" | "NamedTemporaryFile" | "TemporaryFile"
        ) {
            return None;
        }
        let ResolvedTarget::ExternalQualifiedNames(names) = self.target(&call.func) else {
            return None;
        };
        for name in &names {
            let position = match name.as_str() {
                "builtins.open" | "io.open" | "_io.open" | "os.fdopen" => 1,
                "pathlib.Path.open" => 0,
                "tempfile.NamedTemporaryFile" | "tempfile.TemporaryFile" => return Some(false),
                _ => continue,
            };
            let args = &call.arguments;
            return Some(
                args.find_argument_value("mode", position).is_some_and(|expr|
                    matches!(expr, Expr::StringLiteral(s) if matches!(s.value.to_str(), "rb" | "br")))
                    && args.args.len() <= position + 1
                    && !args.keywords.iter().any(|k| k.arg.as_ref().is_none_or(|n| n.as_str() == "buffering"))
            );
        }
        None
    }

    pub(super) fn stream_input(
        &self,
        call: &ExprCall,
        target: &mut ResolvedTarget,
        bindings: &mut super::branches::Arguments,
    ) {
        let Expr::Attribute(attr) = call.func.as_ref() else {
            return;
        };
        let ResolvedTarget::ExternalQualifiedNames(names) = target else {
            return;
        };
        let source = match attr.attr.as_str() {
            // A preceding peek can satisfy a short read from a stored
            // stream. Only promote drains to EOF through such fields.
            "read"
                if (!attr.value.is_attribute_expr() || call.arguments.is_empty())
                    && names.contains("typing.IO.read")
                    && names.iter().all(|name| name.starts_with("typing.")) =>
            {
                names.insert("io.BufferedReader.read".into());
                attr.value.as_ref()
            }
            // A typing cast does not make a BytesIO support peek().
            "peek"
                if names.contains("_io.BufferedReader.peek")
                    || names.contains("io.BufferedReader.peek") =>
            {
                let Expr::Call(cast) = attr.value.as_ref() else {
                    return;
                };
                if !matches!(
                    super::imported_symbol(self.model, &cast.func, false).as_deref(),
                    Some("typing.cast" | "typing_extensions.cast")
                ) {
                    return;
                }
                let Some(value) = cast.arguments.find_argument_value("val", 1) else {
                    return;
                };
                value
            }
            _ => return,
        };
        bindings
            .known
            .push((predicates::BUFFERED_INPUT.to_owned(), true));
        self.argument_facts(predicates::BUFFERED_INPUT, source, bindings);
    }
}
