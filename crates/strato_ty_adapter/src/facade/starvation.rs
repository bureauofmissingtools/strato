//! Run-local, scope-aware evidence about loops and potential suspension points.
use super::{FacadeResult, StratoTyFacade, branches::type_checking};
use crate::{
    callbacks::{self, Use},
    targets::{FileId, ResolvedTarget, SourceLocation},
};
use ruff_python_ast::{
    Comprehension, Expr, Number, Stmt, UnaryOp,
    visitor::source_order::{SourceOrderVisitor, walk_comprehension, walk_expr, walk_stmt},
};
use ruff_text_size::Ranged;
use std::{collections::BTreeMap, ops::Range};
use ty_python_semantic::{
    SemanticModel,
    types::ide_support::{UnreachableRange, unreachable_ranges},
};

/// A possible checkpoint. Only a resolved direct coroutine call can be
/// discharged by consulting a project-local function summary.
pub type Checkpoint = Option<SourceLocation>;

/// Facts about an ordinary function or coroutine, keyed by its name offset.
#[derive(Default)]
pub struct Body {
    /// May be used as an immediate-await target if every checkpoint is discharged.
    pub plain_coroutine: bool,
    /// Definition only passes, raises or contains a stub expression.
    pub placeholder: bool,
    /// Potential suspension points, excluding nested function and class bodies.
    pub checkpoints: Vec<Checkpoint>,
    /// Repeated regions worth checking, excluding known short loops.
    pub loops: Vec<Loop>,
}

/// Evidence for repeated execution.
#[derive(Clone, Copy)]
pub enum Bound {
    /// Number of elements in a built-in range of literal integers.
    Range(u64),
    /// An unconditional while loop.
    Busy,
    /// Iteration over a variable or attribute. Requires additional evidence of work.
    Input,
}

/// One loop without a visible early exit.
pub struct Loop {
    /// Start byte of the loop keyword.
    pub start: u32,
    /// Body byte range, excluding one-time iteration setup and the else suite.
    pub body: Range<u32>,
    /// Slice of the containing function's possible checkpoints.
    pub checkpoints: Range<usize>,
    /// Repetition evidence.
    pub bound: Bound,
    /// Nested nontrivial iterations, including eager comprehensions.
    pub nested_scans: usize,
    /// Resolved list append or extend sites in this region.
    pub list_writes: usize,
    /// An outer exception handler could terminate this loop.
    pub handled: bool,
}

impl StratoTyFacade {
    /// Collect loop evidence only for the experimental starvation command.
    pub fn loop_facts(&self, file: FileId) -> FacadeResult<BTreeMap<u32, Body>> {
        self.with_model(file, |facade, model| {
            let parsed = facade.load_module(model.file());
            let mut functions = BTreeMap::new();
            Collector {
                facade,
                model,
                dead: unreachable_ranges(model.db(), model.program_file()),
                functions: &mut functions,
                body: Body::default(),
                scope: Scope::default(),
            }
            .visit_body(parsed.suite());
            functions
        })
    }
}

struct Collector<'a, 'db> {
    facade: &'a StratoTyFacade,
    model: &'a SemanticModel<'db>,
    dead: &'db [UnreachableRange],
    functions: &'a mut BTreeMap<u32, Body>,
    body: Body,
    scope: Scope,
}

#[derive(Default, Clone, Copy)]
struct Scope {
    exits: usize,
    scans: usize,
    handled: bool,
}

impl Collector<'_, '_> {
    fn bound(&self, expr: &Expr) -> Option<Bound> {
        match expr {
            Expr::Name(name) => {
                // A local name can hide a short literal or a small range.
                // Exclude these even if a mutable collection might later grow.
                if let Some(reaching) = self.model.reaching_definitions(name)
                    && let [def] = reaching.definitions()
                    && def.file(self.model.db()) == self.model.file()
                {
                    let module = self.facade.load_module(self.model.file());
                    match def.kind(self.model.db()).value(&module) {
                        Some(
                            Expr::Tuple(_)
                            | Expr::List(_)
                            | Expr::Dict(_)
                            | Expr::Set(_)
                            | Expr::StringLiteral(_)
                            | Expr::BytesLiteral(_),
                        ) => return None,
                        Some(value @ Expr::Call(call))
                            if matches!(
                                self.facade.reference(self.model, &call.func),
                                ResolvedTarget::ExternalQualifiedNames(names) if names.contains("builtins.range")
                            ) =>
                        {
                            return self.bound(value);
                        }
                        _ => {}
                    }
                }
                Some(Bound::Input)
            }
            Expr::Attribute(_) => Some(Bound::Input),
            Expr::Call(call) if call.arguments.keywords.is_empty() => {
                let ResolvedTarget::ExternalQualifiedNames(names) =
                    self.facade.reference(self.model, &call.func)
                else {
                    return None;
                };
                if !names.contains("builtins.range") {
                    return None;
                }
                let args = &call.arguments.args;
                let (a, b, step) = match args.as_ref() {
                    [b] => (0, integer(b)?, 1),
                    [a, b] => (integer(a)?, integer(b)?, 1),
                    [a, b, step] => (integer(a)?, integer(b)?, integer(step)?),
                    _ => return None,
                };
                let distance = if step > 0 { b - a } else { a - b };
                if distance <= 0 || step == 0 {
                    return None;
                }
                let count = u64::try_from((distance - 1) / step.abs() + 1).ok()?;
                (count >= 10_000).then_some(Bound::Range(count))
            }
            _ => None,
        }
    }

    // Count direct statements only. An append on each side of an if/else
    // performs just one write per iteration.
    fn writes_list(&self, stmt: &Stmt) -> bool {
        let Stmt::Expr(e) = stmt else { return false };
        let Expr::Call(c) = &*e.value else {
            return false;
        };
        !callbacks::unreachable(self.dead, stmt.range())
            && c.func
                .as_attribute_expr()
                .is_some_and(|a| matches!(a.attr.as_str(), "append" | "extend"))
            && matches!(self.facade.reference(self.model, &c.func),
                ResolvedTarget::ExternalQualifiedNames(names)
                    if names.contains("builtins.list.append") || names.contains("builtins.list.extend"))
    }

    fn repeated(&mut self, start: u32, body: &[Stmt], from: usize, bound: Option<Bound>) {
        let before = self.scope;
        self.visit_body(body);
        if let (Some(bound), Some(first), Some(last)) = (bound, body.first(), body.last())
            && before.exits == self.scope.exits
            && !callbacks::unreachable(self.dead, first.range())
        {
            self.body.loops.push(Loop {
                start,
                body: first.start().into()..last.end().into(),
                checkpoints: from..self.body.checkpoints.len(),
                bound,
                nested_scans: self.scope.scans - before.scans,
                list_writes: body.iter().filter(|stmt| self.writes_list(stmt)).count(),
                handled: before.handled,
            });
        }
    }
}

// Widen before negating or subtracting large Python integers.
fn integer(expr: &Expr) -> Option<i128> {
    let (sign, expr) = match expr {
        Expr::UnaryOp(op) if op.op == UnaryOp::USub => (-1, &*op.operand),
        _ => (1, expr),
    };
    let Number::Int(n) = &expr.as_number_literal_expr()?.value else {
        return None;
    };
    Some(sign * i128::from(n.as_u64()?))
}

impl<'a> SourceOrderVisitor<'a> for Collector<'_, '_> {
    fn visit_stmt(&mut self, stmt: &'a Stmt) {
        if callbacks::unreachable(self.dead, stmt.range()) {
            return;
        }
        match stmt {
            Stmt::FunctionDef(f) => {
                // Defaults and decorators execute in the enclosing scope.
                for decorator in &f.decorator_list {
                    self.visit_decorator(decorator);
                }
                self.visit_parameters(&f.parameters);
                if let Some(returns) = &f.returns {
                    self.visit_annotation(returns);
                }
                // Generator bodies run on consumption and can yield control back
                // to an unknown consumer. Do not infer a synchronous route.
                if callbacks::execution(f, self.model) == Use::Iterate {
                    return;
                }
                let outer = std::mem::take(&mut self.body);
                let scope = std::mem::take(&mut self.scope);
                self.body.plain_coroutine = f.is_async && f.decorator_list.is_empty();
                self.body.placeholder = f.body.iter().all(|stmt| match stmt {
                    Stmt::Pass(_) | Stmt::Raise(_) => true,
                    Stmt::Expr(e) => {
                        e.value.is_string_literal_expr() || e.value.is_ellipsis_literal_expr()
                    }
                    _ => false,
                });
                self.visit_body(&f.body);
                self.functions.insert(
                    f.name.start().into(),
                    std::mem::replace(&mut self.body, outer),
                );
                self.scope = scope;
                return;
            }
            Stmt::Try(t) if !t.handlers.is_empty() => {
                let old = std::mem::replace(&mut self.scope.handled, true);
                self.visit_body(&t.body);
                self.scope.handled = old;
                for handler in &t.handlers {
                    self.visit_except_handler(handler);
                }
                self.visit_body(&t.orelse);
                self.visit_body(&t.finalbody);
                return;
            }
            Stmt::If(branch)
                if std::iter::once(branch.test.as_ref())
                    .chain(
                        branch
                            .elif_else_clauses
                            .iter()
                            .filter_map(|c| c.test.as_ref()),
                    )
                    .any(|test| type_checking(self.model, test).is_some()) =>
            {
                // ty assumes TYPE_CHECKING is true. In this conditional the
                // runtime arm may contain an await that ty sees as dead.
                self.body.checkpoints.push(None);
                return;
            }
            Stmt::For(f) => {
                self.visit_expr(&f.iter);
                // Assignment to the target runs on every iteration and
                // may itself suspend, e.g. for cache[await key()] in items.
                let from = self.body.checkpoints.len();
                self.visit_expr(&f.target);
                if f.is_async {
                    self.body.checkpoints.push(None);
                    self.visit_body(&f.body);
                } else {
                    let bound = self.bound(&f.iter);
                    self.scope.scans += usize::from(bound.is_some());
                    self.repeated(f.start().into(), &f.body, from, bound);
                }
                self.visit_body(&f.orelse);
                return;
            }
            Stmt::While(w) => {
                self.visit_expr(&w.test);
                let busy = matches!(&*w.test, Expr::BooleanLiteral(lit) if lit.value);
                self.repeated(
                    w.start().into(),
                    &w.body,
                    self.body.checkpoints.len(),
                    busy.then_some(Bound::Busy),
                );
                self.visit_body(&w.orelse);
                return;
            }
            Stmt::With(w) if w.is_async => self.body.checkpoints.push(None),
            Stmt::Return(_) | Stmt::Break(_) | Stmt::Raise(_) => self.scope.exits += 1,
            _ => {}
        }
        walk_stmt(self, stmt);
    }

    fn visit_expr(&mut self, expr: &'a Expr) {
        if callbacks::unreachable(self.dead, expr.range()) {
            return;
        }
        match expr {
            Expr::Await(a) => self.body.checkpoints.push(
                a.value
                    .as_call_expr()
                    .map(|call| SourceLocation::from_range(call.range())),
            ),
            Expr::Yield(_) | Expr::YieldFrom(_) => self.body.checkpoints.push(None),
            Expr::Generator(g) => {
                if let Some(first) = g.generators.first() {
                    self.visit_expr(&first.iter);
                }
                return;
            }
            Expr::Lambda(l) => {
                if let Some(params) = &l.parameters {
                    self.visit_parameters(params);
                }
                return;
            }
            _ => {}
        }
        walk_expr(self, expr);
    }

    fn visit_comprehension(&mut self, comprehension: &'a Comprehension) {
        if comprehension.is_async {
            self.body.checkpoints.push(None);
        } else if self.bound(&comprehension.iter).is_some() {
            self.scope.scans += 1;
        }
        walk_comprehension(self, comprehension);
    }
}
