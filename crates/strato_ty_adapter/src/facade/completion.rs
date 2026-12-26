//! Completion applies to one future. Neither a callback registration nor an
//! arbitrary wait establishes that a particular future has completed.
use super::{SemanticCollector, SourceLocation, imported_symbol};
use crate::{predicates::FUTURE_READY, targets::ResolvedTarget};
use ruff_python_ast::{Expr, ExprCall, Stmt};
use ruff_text_size::Ranged;
use ty_python_core::definition::DefinitionKind;

fn result_receiver(call: &ExprCall) -> Option<&Expr> {
    let attr = call.func.as_attribute_expr()?;
    matches!(attr.attr.as_str(), "result" | "exception").then_some(&attr.value)
}

impl SemanticCollector<'_, '_> {
    /// Synchronous iteration may wait. Checking the yielded value cannot.
    pub(super) fn ready_iteration(&self, call: &ExprCall, target: &ResolvedTarget) -> bool {
        if let ResolvedTarget::ExternalQualifiedNames(names) = target
            && call
                .arguments
                .find_argument_value("fs", 0)
                .is_some_and(super::consumers::empty)
            && (names.contains("concurrent.futures.as_completed")
                || names.contains("concurrent.futures._base.as_completed"))
        {
            return true;
        }
        let Some(receiver) = result_receiver(call) else {
            return false;
        };
        let Some(def) = self.local_definition(receiver) else {
            return false;
        };
        let DefinitionKind::For(body) = def.kind(self.model.db()) else {
            return false;
        };
        let module = self.facade.load_module(self.model.file());
        let Some(iter) = self
            .origin(&module, body.iterable(&module))
            .and_then(Expr::as_call_expr)
        else {
            return false;
        };
        !body.is_async()
            && body.target(&module).is_name_expr()
            && matches!(
                imported_symbol(self.model, &iter.func, false).as_deref(),
                Some("concurrent.futures.as_completed" | "concurrent.futures._base.as_completed")
            )
    }

    /// Adjacent statements in the same suite: exceptions and cancellation
    /// must bypass this read. Require a single, unchanged local binding.
    fn awaited_read(&self, previous: &Stmt, current: &Stmt) -> Option<SourceLocation> {
        let wrap = previous
            .as_expr_stmt()?
            .value
            .as_await_expr()?
            .value
            .as_call_expr()?;
        let value = match current {
            Stmt::Return(ret) => ret.value.as_deref()?,
            Stmt::Expr(expr) => expr.value.as_ref(),
            Stmt::Assign(a) => a.value.as_ref(),
            _ => return None,
        };
        let call = value.as_call_expr()?;
        let receiver = result_receiver(call)?;
        let arg = wrap.arguments.find_argument_value("future", 0)?;
        let def = self.local_definition(receiver)?;
        let db = self.model.db();
        def.scope(db).node(db).as_function()?;
        (self.model.scope(receiver.into()) == Some(def.scope(db).file_scope_id(db))
            && self.local_definition(arg) == Some(def)
            && matches!(
                imported_symbol(self.model, &wrap.func, false).as_deref(),
                Some("asyncio.wrap_future" | "asyncio.futures.wrap_future")
            ))
        .then(|| SourceLocation::from_range(call.range()))
    }

    pub(super) fn awaited_result(&mut self, previous: &Stmt, current: &Stmt, first: usize) {
        if let Some(location) = self.awaited_read(previous, current)
            && let Some(fact) = self.calls[first..].iter_mut().find(|f| {
                f.location == location
                    && matches!(f.target, ResolvedTarget::ExternalQualifiedNames(_))
            })
        {
            fact.bindings.push((FUTURE_READY.into(), true));
        }
    }
}
