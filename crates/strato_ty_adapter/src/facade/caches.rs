//! Successful calls in the outer suite dominate subsequent statements.
//! Never infer ordering from the relative offsets of nested expressions.
mod receiver;

use super::{ResolvedTarget, SemanticCollector, module_name};
use crate::{
    callbacks::{self, Use},
    targets::{AdapterCallKind, AdapterCallSemantic, CallableParam, DefinitionKey},
};
use ruff_python_ast::{CmpOp, Expr, ExprCall, Stmt, StmtFunctionDef};
use ruff_text_size::Ranged;
use std::collections::BTreeSet;

/// Only run-local evidence. A definition key includes both file and offset.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CacheFacts {
    /// Getter explicitly evaluated for its side effects in a constructor.
    pub primed: BTreeSet<DefinitionKey>,
    /// Methods with guarded first-use assignment to a receiver field.
    pub initializers: BTreeSet<DefinitionKey>,
    /// Unconditional await of another method on the same receiver.
    pub forwards: Vec<(DefinitionKey, DefinitionKey)>,
    /// Caller, earlier completed receiver method, later receiver call offset and target.
    pub repeats: Vec<(DefinitionKey, DefinitionKey, u32, DefinitionKey)>,
    /// Module-level, synchronous, single-key functools caches.
    pub cached: BTreeSet<DefinitionKey>,
    /// Any observed invalidation prevents reuse of the affected cache.
    pub cleared: BTreeSet<DefinitionKey>,
    /// A cache clear whose receiver could be any callable.
    pub unknown_clear: bool,
    /// Caller, end of statement, completed target, guaranteed on normal return.
    pub completed: Vec<(DefinitionKey, u32, DefinitionKey, bool)>,
    /// Home Assistant configuration barrier and the worker it waits for.
    pub bootstrap: Option<(DefinitionKey, u32, DefinitionKey, DefinitionKey)>,
    /// Coroutines started concurrently with the worker.
    pub concurrent: BTreeSet<DefinitionKey>,
    /// Resolved Home Assistant job launcher returning a default executor future.
    pub executor: Option<DefinitionKey>,
    /// Synchronous initialization preceding CLI script dispatch.
    pub script_init: Option<DefinitionKey>,
}

fn value(stmt: &Stmt) -> Option<&Expr> {
    match stmt {
        Stmt::Expr(e) => Some(&e.value),
        Stmt::Assign(a) => Some(&a.value),
        Stmt::AnnAssign(a) => a.value.as_deref(),
        _ => None,
    }
}

fn api(target: &ResolvedTarget, name: &str) -> bool {
    matches!(target, ResolvedTarget::ExternalQualifiedNames(names)
        if names.len() == 1 && names.contains(name))
}

impl SemanticCollector<'_, '_> {
    pub(super) fn cache_clear(&mut self, receiver: &Expr) {
        if let Some(key) = self.target(receiver).definition() {
            self.caches.cleared.insert(key.clone());
        } else {
            self.caches.unknown_clear = true;
        }
    }

    fn key(&self, function: &StmtFunctionDef) -> DefinitionKey {
        let scope = self
            .facade
            .function_scope(self.model.file(), None, function);
        DefinitionKey::new(format!("{}:{scope}", self.model.file_path()))
    }

    fn factory_evidence(&mut self, f: &StmtFunctionDef, first: usize) {
        if f.name.as_str() == "__init__" && f.decorator_list.is_empty() {
            for target in f
                .body
                .iter()
                .take_while(|stmt| value(stmt).is_some())
                .filter_map(|stmt| {
                    let Stmt::Expr(e) = stmt else { return None };
                    let attr = e.value.as_attribute_expr()?;
                    if attr.value.as_name_expr()?.id.as_str() != "self" {
                        return None;
                    }
                    self.calls[first..]
                        .iter()
                        .find(|call| {
                            call.location.start == u32::from(attr.attr.start())
                                && matches!(
                                    call.kind,
                                    AdapterCallKind::DescriptorRead
                                        | AdapterCallKind::AttributeRead
                                )
                        })?
                        .target
                        .definition()
                })
            {
                self.caches.primed.insert(target.clone());
            }
        }
        if let [decorator] = f.decorator_list.as_slice()
            && let Some(deco) = decorator.expression.as_call_expr()
            && api(&self.target(&deco.func), "functools.lru_cache")
            && match deco.arguments.find_argument_value("maxsize", 0) {
                None | Some(Expr::NoneLiteral(_)) => true,
                Some(Expr::NumberLiteral(lit)) => {
                    matches!(&lit.value, ruff_python_ast::Number::Int(n) if n.as_usize().is_some_and(|v|v>0))
                }
                _ => false,
            }
        {
            self.guard_cached_factories(first);
        }
    }

    pub(super) fn cache_evidence(&mut self, f: &StmtFunctionDef, first: usize) {
        self.factory_evidence(f, first);
        let Some(scope) = self.scope.as_deref() else {
            return;
        };
        let top = !scope.contains('.');
        if !top && f.is_async && f.decorator_list.is_empty() {
            receiver::collect(
                &mut self.caches,
                f,
                &self.calls[first..],
                self.model.file_path(),
                scope,
            );
        }
        if top
            && !f.is_async
            && f.parameters.is_empty()
            && let [decorator] = f.decorator_list.as_slice()
            && api(&self.target(&decorator.expression), "functools.cache")
            && callbacks::execution(f, self.model) == Use::Value
        {
            self.caches.cached.insert(self.key(f));
        }
        if scope.starts_with("HomeAssistant.async_add_executor_job@")
            && module_name(self.model.db(), self.model.program_file()).as_deref()
                == Some("homeassistant.core")
            && forwards_job(f, |call| {
                resolved(&self.calls[first..], call)
                    .is_some_and(|c| c.is_event_loop_run_in_executor)
            })
        {
            self.caches.executor = Some(DefinitionKey::new(format!(
                "{}:{scope}",
                self.model.file_path()
            )));
        }
        // A straight-line prefix can also summarize a synchronous warm-up
        // worker. Stop exporting effects after any possible early return.
        let mut prefix = top && !f.is_async && f.decorator_list.is_empty();
        let mut calls = &self.calls[first..];
        for stmt in &f.body {
            let Some(expr) = value(stmt) else {
                prefix = false;
                continue;
            };
            let end = u32::from(stmt.end());
            // Calls within one statement need not be in source order
            // (arguments can precede the enclosing call). Reuse the same
            // resolved targets as graph construction.
            let count = calls.iter().take_while(|c| c.location.start < end).count();
            let (here, rest) = calls.split_at(count);
            calls = rest;
            let mut record = |target: &DefinitionKey| {
                let caller = DefinitionKey::new(format!("{}:{}", self.model.file_path(), scope));
                self.caches.completed.push((
                    caller,
                    end,
                    target.clone(),
                    prefix && callbacks::execution(f, self.model) == Use::Value,
                ));
            };
            match expr {
                Expr::Call(call) if call.arguments.is_empty() => {
                    if let Some(key) = resolved(here, call).and_then(|c| c.target.definition()) {
                        record(key);
                    }
                }
                Expr::Await(a) => {
                    let Some(call) = a.value.as_call_expr() else {
                        continue;
                    };
                    let Some(fact) = resolved(here, call) else {
                        continue;
                    };
                    if call.arguments.keywords.is_empty() && api(&fact.target, "asyncio.gather") {
                        for child in call.arguments.args.iter().filter_map(Expr::as_call_expr) {
                            if let Some(key) = resolved(here, child).and_then(|c| worker(child, c))
                            {
                                record(key);
                            }
                        }
                    } else if let Some(key) = worker(call, fact) {
                        record(key);
                    }
                }
                _ => {}
            }
        }
        if top && matches!(f.name.as_str(), "async_from_config_dict" | "run") {
            self.home_assistant_startup(f);
        }
    }
}

fn resolved<'a>(
    calls: &'a [AdapterCallSemantic],
    expr: &ExprCall,
) -> Option<&'a AdapterCallSemantic> {
    calls.iter().find(|c| {
        c.location.start == u32::from(expr.start())
            && c.location.end == u32::from(expr.end())
            && matches!(
                c.kind,
                AdapterCallKind::DirectCall | AdapterCallKind::MethodCall
            )
    })
}

fn worker<'a>(call: &ExprCall, fact: &'a AdapterCallSemantic) -> Option<&'a DefinitionKey> {
    let index = if fact.is_to_thread {
        0
    } else if fact.is_event_loop_run_in_executor
        && matches!(call.arguments.args.first(), Some(Expr::NoneLiteral(_)))
    {
        // A caller-provided executor could be a process pool.
        1
    } else {
        return None;
    };
    if !call.arguments.keywords.is_empty() || call.arguments.args.len() != index + 1 {
        return None;
    }
    fact.arguments
        .iter()
        .find(|(param, _)| *param == CallableParam::Position(index as u64))?
        .1
        .definition()
}

// The application job launcher must actually forward the callback and
// return the future that gather waits for. A lookalike no-op is insufficient.
pub(super) fn forwards_job(f: &StmtFunctionDef, executor: impl Fn(&ExprCall) -> bool) -> bool {
    let Some(callback) = f.parameters.iter_non_variadic_params().nth(1) else {
        return false;
    };
    let Some((Stmt::Return(ret), body)) = f.body.split_last() else {
        return false;
    };
    let Some(result) = ret.value.as_deref() else {
        return false;
    };
    let submitted = |expr: &Expr| {
        let Some(call) = expr.as_call_expr() else {
            return false;
        };
        matches!(call.arguments.args.as_ref(), [Expr::NoneLiteral(_),Expr::Name(target),..]
            if target.id.as_str() == callback.name().as_str())
            && executor(call)
    };
    if submitted(result) {
        return true;
    }
    let Some(slot) = result.as_name_expr() else {
        return false;
    };
    let mut found = false;
    for stmt in body {
        if let Stmt::Assign(assign) = stmt
            && matches!(assign.targets.as_slice(),[Expr::Name(name)] if name.id == slot.id)
        {
            found = submitted(&assign.value);
        } else if value(stmt).is_none() {
            return false;
        }
    }
    found
}

// The framework dispatches native integrations after async_from_config_dict
// has awaited base initialization. Require the actual barrier and executor
// job, and derive the cache identities from the worker body.
impl SemanticCollector<'_, '_> {
    fn framework_target(&self, func: &Expr, module: &str, name: &str) -> Option<DefinitionKey> {
        let ResolvedTarget::FirstPartyDefinition(target) = self.target(func) else {
            return None;
        };
        let (file, scope) = target.as_str().rsplit_once(':')?;
        (self.modules.get(file)?.as_deref()? == module && scope.rsplit_once('@')?.0 == name)
            .then_some(target)
    }

    fn home_assistant_startup(&mut self, f: &StmtFunctionDef) {
        let module = module_name(self.model.db(), self.model.program_file());
        if module.as_deref() == Some("homeassistant.scripts") && f.name.as_str() == "run" {
            let mut init = None;
            for stmt in &f.body {
                if let Some(call) = value(stmt).and_then(Expr::as_call_expr)
                    && let Some(target) = self.framework_target(
                        &call.func,
                        "homeassistant.requirements",
                        "pip_kwargs",
                    )
                {
                    init = Some(target);
                }
                if let Stmt::Return(ret) = stmt
                    && let Some(call) = ret.value.as_deref().and_then(Expr::as_call_expr)
                    && call
                        .func
                        .as_attribute_expr()
                        .is_some_and(|a| a.attr.as_str() == "run")
                {
                    self.caches.script_init = init;
                    break;
                }
            }
            return;
        }
        if !f.is_async
            || !f.decorator_list.is_empty()
            || module.as_deref() != Some("homeassistant.bootstrap")
            || f.name.as_str() != "async_from_config_dict"
        {
            return;
        }
        let parsed = self.facade.load_module(self.model.file());
        let Some(base) = parsed
            .suite()
            .iter()
            .filter_map(Stmt::as_function_def_stmt)
            .find(|s| {
                s.name.as_str() == "async_load_base_functionality"
                    && s.is_async
                    && s.decorator_list.is_empty()
            })
        else {
            return;
        };
        let Some(barrier) = f.body.iter().find(|stmt| {
            matches!(value(stmt), Some(Expr::Await(a)) if a.value.as_call_expr()
                .is_some_and(|c| self.target(&c.func).definition() == Some(&self.key(base))))
        }) else {
            return;
        };
        for stmt in &base.body {
            // Home Assistant's idempotence guard skips repeat loads.
            if let Stmt::If(branch) = stmt
                && matches!(&*branch.test, Expr::Compare(c) if c.ops.as_ref() == [CmpOp::In]
                    && c.operands[1].as_attribute_expr().is_some_and(|a| a.attr.as_str()=="data")
                    && c.operands[0].as_name_expr()
                    .is_some_and(|n| n.id.as_str() == "DATA_REGISTRIES_LOADED"))
                && matches!(branch.body.as_slice(), [Stmt::Return(_)])
            {
                continue;
            }
            let Some(expr) = value(stmt) else { return };
            let Expr::Await(a) = expr else { continue };
            let Some(gather) = a.value.as_call_expr() else {
                continue;
            };
            if !gather.arguments.keywords.is_empty()
                || !api(&self.target(&gather.func), "asyncio.gather")
            {
                continue;
            }
            for call in gather.arguments.args.iter().filter_map(Expr::as_call_expr) {
                if let [arg] = call.arguments.args.as_ref()
                    && let Some(worker) = self.target(arg).definition()
                    && call.arguments.keywords.is_empty()
                    && let Some(executor) = self.framework_target(
                        &call.func,
                        "homeassistant.core",
                        "HomeAssistant.async_add_executor_job",
                    )
                {
                    self.caches.bootstrap =
                        Some((self.key(f), barrier.end().into(), worker.clone(), executor));
                }
                for inner in call.arguments.args.iter().filter_map(Expr::as_call_expr) {
                    if let Some(target) = self.target(&inner.func).definition() {
                        self.caches.concurrent.insert(target.clone());
                    }
                }
            }
        }
    }
}
