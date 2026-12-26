//! Identify shortcuts past a completed first use on the same receiver.
//! Only use these to rank explanations. An initializer can fail or be
//! invalidated, so these facts cannot prove that a call is unreachable.
use super::{CacheFacts, value};
use crate::targets::{AdapterCallKind, AdapterCallSemantic, DefinitionKey};
use ruff_python_ast::{
    self as ast, CmpOp, Expr, Stmt, StmtFunctionDef, visitor::source_order::SourceOrderVisitor,
};
use ruff_text_size::Ranged;
use std::collections::{BTreeMap, BTreeSet};

fn field(expr: &Expr) -> Option<&str> {
    let attr = expr.as_attribute_expr()?;
    (attr.value.as_name_expr()?.id.as_str() == "self").then_some(attr.attr.as_str())
}

fn initializer(stmt: &Stmt) -> bool {
    let Stmt::If(branch) = stmt else { return false };
    let Expr::Compare(c) = &*branch.test else {
        return false;
    };
    let Some(slot) = field(&c.operands[0]) else {
        return false;
    };
    c.ops.as_ref() == [CmpOp::Is]
        && matches!(c.operands[1], Expr::NoneLiteral(_))
        && matches!(branch.body.first(), Some(Stmt::Assign(a))
            if matches!(a.targets.as_slice(), [target] if field(target) == Some(slot))
                && a.value.is_call_expr())
}

fn awaited(expr: &Expr) -> Option<&ast::ExprCall> {
    let mut expr = expr;
    loop {
        expr = match expr {
            Expr::Attribute(attr) => &attr.value,
            Expr::Subscript(sub) => &sub.value,
            // Only the outermost iterable executes even for an empty input.
            Expr::ListComp(comp) => &comp.generators.first()?.iter,
            Expr::Await(a) => {
                let call = a.value.as_call_expr()?;
                field(&call.func)?;
                return Some(call);
            }
            _ => return None,
        };
    }
}

#[derive(Default)]
struct Uses<'a> {
    calls: Vec<&'a ast::ExprCall>,
    rebound: bool,
    writes: BTreeSet<ruff_text_size::TextSize>,
}
impl<'a> SourceOrderVisitor<'a> for Uses<'a> {
    fn visit_stmt(&mut self, stmt: &'a Stmt) {
        if !matches!(stmt, Stmt::FunctionDef(_) | Stmt::ClassDef(_)) {
            ast::visitor::source_order::walk_stmt(self, stmt);
        }
    }
    fn visit_expr(&mut self, expr: &'a Expr) {
        if expr.is_await_expr()
            && let Some(call) = awaited(expr)
        {
            self.calls.push(call);
        }
        if matches!(expr, Expr::Attribute(a) if a.ctx != ast::ExprContext::Load && field(expr).is_some())
        {
            self.writes.insert(expr.start());
        }
        self.rebound |= matches!(expr, Expr::Name(n) if n.id.as_str() == "self" && n.ctx != ast::ExprContext::Load);
        ast::visitor::source_order::walk_expr(self, expr);
    }
}

pub(super) fn collect(
    facts: &mut CacheFacts,
    f: &StmtFunctionDef,
    calls: &[AdapterCallSemantic],
    path: impl std::fmt::Display,
    scope: &str,
) {
    if calls.is_empty()
        || f.parameters
            .iter_non_variadic_params()
            .next()
            .is_none_or(|p| p.name().as_str() != "self")
    {
        return;
    }
    let key = || DefinitionKey::new(format!("{path}:{scope}"));
    let mut prefix = true;
    let mut outer = Vec::new();
    for stmt in &f.body {
        if initializer(stmt)
            || matches!(stmt, Stmt::If(branch) if branch.body.iter().any(initializer))
        {
            facts.initializers.insert(key());
        }
        let expr = match stmt {
            Stmt::With(w) => w.body.first().and_then(value),
            Stmt::For(loop_) => Some(&*loop_.iter),
            Stmt::Return(ret) => ret.value.as_deref(),
            _ => value(stmt),
        };
        if let Some(call) = expr.and_then(awaited) {
            // A context manager may suppress a failed await.
            let completed = !matches!(stmt, Stmt::With(_) | Stmt::Return(_));
            outer.push((call, prefix, completed));
        }
        prefix &= value(stmt).is_some() || matches!(stmt, Stmt::FunctionDef(_));
    }
    if outer.is_empty() {
        return;
    }
    let mut uses = Uses::default();
    uses.visit_body(&f.body);
    if uses.rebound {
        return;
    }
    // Keep long sequences of awaits subquadratic. Reuse exact graph targets.
    let methods: BTreeMap<_, _> = calls
        .iter()
        .filter(|c| {
            matches!(
                c.kind,
                AdapterCallKind::DirectCall | AdapterCallKind::MethodCall
            )
        })
        .filter_map(|c| Some(((c.location.start, c.location.end), c.target.definition()?)))
        .collect();
    let target = |call: &ast::ExprCall| {
        methods
            .get(&(call.start().into(), call.end().into()))
            .copied()
    };
    let mut completed = Vec::new();
    for (call, prefix, completes) in outer {
        let Some(callee) = target(call) else { continue };
        if prefix {
            facts.forwards.push((key(), callee.clone()));
        }
        if completes {
            completed.push((call.end(), callee));
        }
    }
    for call in uses.calls {
        let before = completed.partition_point(|(end, _)| *end <= call.start());
        if let Some(&(end, earlier)) = completed[..before].last()
            && uses.writes.range(end..call.start()).next().is_none()
            && let Some(callee) = target(call)
        {
            facts
                .repeats
                .push((key(), earlier.clone(), call.start().into(), callee.clone()));
        }
    }
}
