//! `ExitStack.enter_context` returns the result of the supplied context's
//! `__enter__`. Only trust a self-returning file opened by a known factory.
use super::{ResolvedTarget, SemanticCollector, predicates};
use crate::targets::SourceLocation;
use ruff_python_ast::{Expr, ExprCall, Stmt, UnaryOp};
use ruff_text_size::Ranged;
use ty_python_core::definition::DefinitionKind;

impl SemanticCollector<'_, '_> {
    pub(super) fn entered_context<'a>(&self, call: &'a ExprCall) -> Option<&'a ExprCall> {
        if call.func.as_attribute_expr()?.attr.as_str() != "enter_context"
            || call.arguments.len() != 1
            || !matches!(self.target(&call.func), ResolvedTarget::ExternalQualifiedNames(names)
                if !names.is_empty() && names.iter().all(|n| matches!(n.as_str(),
                    "contextlib._BaseExitStack.enter_context" | "contextlib.ExitStack.enter_context"
                    | "contextlib.AsyncExitStack.enter_context")))
        {
            return None;
        }
        call.arguments.find_argument_value("cm", 0)?.as_call_expr()
    }

    // Keep this join narrow: a parameter is reassigned from an open of
    // that same parameter only when it lacks the required stream method.
    fn path_fallback<'a>(&self, previous: &'a Stmt) -> Option<(&'a str, &'a str, SourceLocation)> {
        let branch = previous.as_if_stmt()?;
        let [Stmt::Assign(assign)] = branch.body.as_slice() else {
            return None;
        };
        let [Expr::Name(dest)] = assign.targets.as_slice() else {
            return None;
        };
        let negated = branch.test.as_unary_op_expr()?;
        let check = negated.operand.as_call_expr()?;
        let [arg, Expr::StringLiteral(method)] = check.arguments.args.as_ref() else {
            return None;
        };
        if !branch.elif_else_clauses.is_empty()
            || negated.op != UnaryOp::Not
            || !check.arguments.keywords.is_empty()
            || !matches!(method.value.to_str(), "read" | "write")
            || dest.id != arg.as_name_expr()?.id
            || self.parameter_path(arg)? != dest.id.as_str()
            || !matches!(self.target(&check.func), ResolvedTarget::ExternalQualifiedNames(names)
                if names.len() == 1 && names.contains("builtins.hasattr"))
        {
            return None;
        }
        let open = self.entered_context(assign.value.as_call_expr()?)?;
        let path = open
            .arguments
            .find_argument_value("file", 0)?
            .as_name_expr()?;
        if path.id != dest.id || self.file_open_mode(open).is_none() {
            return None;
        }
        Some((
            dest.id.as_str(),
            method.value.to_str(),
            SourceLocation::from_range(open.range()),
        ))
    }

    /// Restrict the proof to a parser operating on the resulting name in
    /// the very next statement. Other joins and arbitrary wrappers stay unknown.
    pub(in crate::facade) fn guarded_file(
        &mut self,
        previous: &Stmt,
        current: &Stmt,
        first: usize,
    ) {
        let Some((name, method, location)) = self.path_fallback(previous) else {
            return;
        };
        // Do not enumerate path types: a user object can implement __fspath__.
        // Only proven streams rule out the open. An existing real file still
        // reaches the parser, whereas an in-memory or custom stream does not
        // establish file backing.
        let without_method = (predicates::evidence(name, method).0, false);
        let outside_io = (predicates::type_test(name, &["io.IOBase".into()]), false);
        let Some(open) = self.calls[..first]
            .iter_mut()
            .rev()
            .find(|f| f.location == location)
        else {
            return;
        };
        open.conditions.push(without_method.clone());
        open.conditions.push(outside_io.clone());
        open.conditions
            .push((predicates::evidence(name, "file").0, false));
        let value = match current {
            Stmt::Return(ret) => ret.value.as_deref(),
            Stmt::Expr(expr) => Some(expr.value.as_ref()),
            Stmt::Assign(a) => Some(a.value.as_ref()),
            _ => None,
        };
        let Some(call) = value.and_then(Expr::as_call_expr) else {
            return;
        };
        let Some(fact) = self.calls[first..]
            .iter_mut()
            .find(|f| f.location == SourceLocation::from_range(call.range()))
        else {
            return;
        };
        let ResolvedTarget::ExternalQualifiedNames(names) = &fact.target else {
            return;
        };
        let (position, selector) = if method == "read" && names.contains("json.load") {
            (0, "#0")
        } else if method == "write" && names.contains("json.dump") {
            (1, "#1")
        } else {
            return;
        };
        // A preceding argument could rebind the stream with a named expression.
        let args = &call.arguments;
        let Some(stream) = args
            .find_argument_value("fp", position)
            .and_then(Expr::as_name_expr)
        else {
            return;
        };
        let Some(defs) = self.model.reaching_definitions(stream) else {
            return;
        };
        let db = self.model.db();
        let module = self.facade.load_module(self.model.file());
        if stream.id.as_str() == name
            && defs.identifies_all_bindings()
            && defs.definitions().len() == 2
            && defs.definitions().iter().all(|def| match def.kind(db) {
                DefinitionKind::Assignment(a) => {
                    previous.range().contains_range(a.target(&module).range())
                }
                kind => kind.is_parameter_def(),
            })
        {
            fact.conditions.push(without_method);
            fact.conditions.push(outside_io);
            let key = if args.find_keyword("fp").is_some() {
                "fp"
            } else {
                selector
            };
            fact.bindings.push(predicates::evidence(key, "file"));
        }
    }
}
