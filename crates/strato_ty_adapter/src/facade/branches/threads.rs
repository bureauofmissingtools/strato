//! Thread identity is relative to the current synchronous execution path.
//! Knowing that some loop is running does not identify an arbitrary loop.
use super::super::{ResolvedTarget, SemanticCollector, module_name};
use crate::predicates;
use ruff_python_ast::{Expr, Stmt};
use ty_python_core::definition::DefinitionKind;
use ty_python_semantic::{HasType, SemanticModel, types::TypeDefinition};

fn call(
    collector: &SemanticCollector<'_, '_>,
    model: &SemanticModel<'_>,
    expr: &Expr,
    api: &str,
) -> bool {
    let Some(call) = expr.as_call_expr() else {
        return false;
    };
    call.arguments.is_empty()
        && matches!(collector.facade.reference(model, &call.func),
            ResolvedTarget::ExternalQualifiedNames(names) if names.len() == 1 && names.contains(api))
}

fn current(collector: &SemanticCollector<'_, '_>, expr: &Expr) -> bool {
    call(collector, collector.model, expr, "threading.get_ident")
}

// Recognize an id captured here, including a simple local alias. Never look
// through a closure, a module-level capture or a call returning an unknown loop.
fn captured(collector: &SemanticCollector<'_, '_>, source: &Expr) -> bool {
    if let Expr::Attribute(attr) = source
        && attr.attr.as_str() == "_thread_id"
    {
        let module = collector.facade.load_module(collector.model.file());
        return collector.origin(&module, &attr.value).is_some_and(|owner| {
            call(
                collector,
                collector.model,
                owner,
                "asyncio.get_running_loop",
            )
        });
    }
    current(collector, source)
}

pub(super) fn argument(
    collector: &SemanticCollector<'_, '_>,
    name: &str,
    expr: &Expr,
) -> Option<String> {
    if captured(collector, expr) {
        return Some(format!("{name} current thread"));
    }
    call(collector, collector.model, expr, "asyncio.get_running_loop")
        .then(|| format!("{name}._thread_id current thread"))
}

pub(super) fn guard(
    collector: &SemanticCollector<'_, '_>,
    left: &Expr,
    right: &Expr,
) -> Option<String> {
    let other = if current(collector, left) {
        right
    } else if current(collector, right) {
        left
    } else {
        return None;
    };
    let module = collector.facade.load_module(collector.model.file());
    if collector
        .origin(&module, other)
        .is_some_and(|source| captured(collector, source))
    {
        return Some(predicates::CURRENT_THREAD.into());
    }
    if let Some(attr) = other.as_attribute_expr()
        && attr.attr.as_str() == "loop_thread_id"
        && frame_owner(collector, &attr.value).is_some()
    {
        return Some(predicates::HOME_ASSISTANT_LOOP.into());
    }
    Some(format!(
        "{} current thread",
        collector.parameter_path(other)?
    ))
}

fn field<'a>(expr: &'a Expr, receiver: &str) -> Option<&'a str> {
    let attr = expr.as_attribute_expr()?;
    (attr.value.as_name_expr()?.id.as_str() == receiver).then_some(attr.attr.as_str())
}

// The Home Assistant frame service uses the instance registered by bootstrap.
// Verify the read of that slot and the actual initialization of its owner id.
// A parameter with the same type might instead belong to a different loop.
fn frame_owner(collector: &SemanticCollector<'_, '_>, owner: &Expr) -> Option<()> {
    let model = collector.model;
    let db = model.db();
    if module_name(db, model.program_file())?.as_str() != "homeassistant.helpers.frame" {
        return None;
    }
    let binding = collector.local_definition(owner)?;
    let module = collector.facade.load_module(model.file());
    let DefinitionKind::NamedExpression(read) = binding.kind(db) else {
        return None;
    };
    // The reader and the setter must resolve the same module global.
    // A shadowing local with the same spelling can hold a foreign instance.
    let slot = |expr: &Expr| {
        let attr = expr.as_attribute_expr()?;
        let holder = collector.local_definition(&attr.value)?;
        (attr.attr.as_str() == "hass" && holder.scope(db).file_scope_id(db).is_global())
            .then_some(holder)
    };
    let holder = slot(&read.node(&module).value)?;
    let setup = module
        .suite()
        .iter()
        .filter_map(Stmt::as_function_def_stmt)
        .find(|f| f.name.as_str() == "async_setup")?;
    let param = setup.parameters.iter_non_variadic_params().next()?.name();
    let mut body = setup
        .body
        .iter()
        .filter(|s| !matches!(s, Stmt::Expr(e) if e.value.is_string_literal_expr()));
    let Stmt::Assign(store) = body.next()? else {
        return None;
    };
    if body.next().is_some()
        || store.targets.len() != 1
        || slot(&store.targets[0])? != holder
        || store.value.as_name_expr()?.id.as_str() != param.as_str()
    {
        return None;
    }
    running_loop_owner(collector, owner)
}

// Native integrations can also submit from a worker *back* to the
// application. Check the resolved owner of the destination, not its spelling.
pub(in crate::facade) fn application_destination(
    collector: &SemanticCollector<'_, '_>,
    call: &ruff_python_ast::ExprCall,
) -> bool {
    let model = collector.model;
    let Some(Expr::Attribute(dest)) = call
        .arguments
        .find_positional(1)
        .or_else(|| call.arguments.find_keyword("loop").map(|kw| &kw.value))
    else {
        return false;
    };
    dest.attr.as_str() == "loop"
        && module_name(model.db(), model.program_file())
            .is_some_and(|m| m.starts_with("homeassistant."))
        && running_loop_owner(collector, &dest.value).is_some()
}

fn running_loop_owner(collector: &SemanticCollector<'_, '_>, owner: &Expr) -> Option<()> {
    let model = collector.model;
    let db = model.db();
    let TypeDefinition::StaticClass(def) = owner
        .inferred_type(model)?
        .definition(db, &model.program_environment())?
    else {
        return None;
    };
    if !collector.facade.project.contains_raw_file(def.file(db))
        || module_name(db, def.program_file(db))? != "homeassistant.core"
        || collector.facade.definition_name(def) != "HomeAssistant"
    {
        return None;
    }
    let DefinitionKind::Class(class) = def.kind(db) else {
        return None;
    };
    let parsed = collector.facade.load_module(def.file(db));
    let init = class
        .node(&parsed)
        .body
        .iter()
        .filter_map(Stmt::as_function_def_stmt)
        .find(|f| f.name.as_str() == "__init__")?;
    let receiver = init
        .parameters
        .iter_non_variadic_params()
        .next()?
        .name()
        .as_str();
    let core = SemanticModel::new(db, def.program_file(db));
    // Require a straight-line initialization, with no later conditional
    // assignment capable of replacing the id.
    let mut running = false;
    let mut recorded = false;
    for stmt in &init.body {
        if !matches!(
            stmt,
            Stmt::Assign(_)
                | Stmt::AnnAssign(_)
                | Stmt::Expr(_)
                | Stmt::ImportFrom(_)
                | Stmt::Import(_)
        ) {
            return None;
        }
        if let Stmt::AnnAssign(a) = stmt
            && matches!(field(&a.target, receiver), Some("loop" | "loop_thread_id"))
        {
            return None;
        }
        let Stmt::Assign(a) = stmt else { continue };
        let [target] = a.targets.as_slice() else {
            return None;
        };
        match field(target, receiver) {
            Some("loop") => {
                running = call(collector, &core, &a.value, "asyncio.get_running_loop");
                recorded = false;
            }
            Some("loop_thread_id") => {
                let attr = a.value.as_attribute_expr()?;
                recorded = running
                    && attr.attr.as_str() == "_thread_id"
                    && field(&attr.value, receiver)? == "loop";
            }
            _ => {}
        }
    }
    recorded.then_some(())
}
