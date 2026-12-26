//! Synchronous callback and iterator consumers with known execution semantics.
//! Attribute spellings alone never establish a callback or offload boundary.
use super::{SemanticCollector, operations::Iteration};
use crate::{
    callbacks::{self, Use},
    targets::{CallableParam, ResolvedTarget},
};
use ruff_python_ast::{self as ast, Expr};
use ruff_text_size::Ranged;
use std::collections::BTreeSet;
use ty_python_core::definition::{Definition, DefinitionKind};
use ty_python_semantic::{HasType, SemanticModel, types::Type};

impl SemanticCollector<'_, '_> {
    pub(super) fn defaults(
        &self,
        call: &ast::ExprCall,
        def: Definition<'_>,
        args: &mut Vec<(CallableParam, ResolvedTarget)>,
    ) {
        if call.arguments.args.iter().any(Expr::is_starred_expr)
            || call.arguments.keywords.iter().any(|kw| kw.arg.is_none())
        {
            return;
        }
        let db = self.model.db();
        let DefinitionKind::Function(func) = def.kind(db) else {
            return;
        };
        let module = self.facade.load_module(def.file(db));
        let params = &func.node(&module).parameters;
        let bound = usize::from(matches!(
            call.func.inferred_type(self.model),
            Some(Type::BoundMethod(_))
        ));
        let model = SemanticModel::new(db, def.program_file(db));
        for (i, param) in params.iter_non_variadic_params().enumerate().skip(bound) {
            let Some(default @ (Expr::Name(_) | Expr::Attribute(_))) = param.default() else {
                continue;
            };
            if call.arguments.find_keyword(param.name().as_str()).is_some()
                || (i < params.args.len() + params.posonlyargs.len()
                    && i - bound < call.arguments.args.len())
            {
                continue;
            }
            let target = self.facade.reference(&model, default);
            if !target.is_unknown() && !suspended(&model, default) {
                args.push((CallableParam::Keyword(param.name().to_string()), target));
            }
        }
    }

    /// Only invoke known synchronous callbacks. Calling an async function here
    /// produces a discarded coroutine, not execution of its body.
    pub(super) fn consumer(&mut self, call: &ast::ExprCall, names: &BTreeSet<String>, usage: Use) {
        // Feeding a multipart stream can invoke these registered callbacks
        // synchronously. Construction and finalization alone do not dispatch.
        if names.iter().any(|name| {
            matches!(
                name.as_str(),
                "python_multipart.multipart.MultipartParser.write"
                    | "python_multipart.MultipartParser.write"
                    | "multipart.multipart.MultipartParser.write"
            )
        }) && matches!(call.arguments.args.as_ref(), [data] if !matches!(data, Expr::BytesLiteral(b) if b.value.is_empty()))
        {
            self.registered_callbacks(
                call,
                &[
                    "on_part_begin",
                    "on_part_data",
                    "on_part_end",
                    "on_header_begin",
                    "on_header_field",
                    "on_header_value",
                    "on_header_end",
                    "on_headers_finished",
                    "on_end",
                ],
            );
        }
        let callback = names.iter().find_map(|name| match name.as_str() {
            "builtins.sorted" | "builtins.max" | "builtins.min" | "builtins.list.sort" => {
                if (call.arguments.args.len() == 1 && empty(&call.arguments.args[0]))
                    || (name == "builtins.list.sort"
                        && call
                            .func
                            .as_attribute_expr()
                            .is_some_and(|a| empty(&a.value)))
                {
                    return None;
                }
                call.arguments.find_keyword("key").map(|kw| &kw.value)
            }
            "builtins.map" | "builtins.filter"
                if usage == Use::Iterate && !call.arguments.args.iter().skip(1).any(empty) =>
            {
                call.arguments.find_positional(0)
            }
            "functools.reduce" => call.arguments.find_positional(0),
            _ => {
                let (class, method) = name.rsplit_once('.')?;
                if !matches!(
                    class,
                    "asyncio.events.AbstractEventLoop"
                        | "asyncio.base_events.BaseEventLoop"
                        | "asyncio.AbstractEventLoop"
                        | "asyncio.BaseEventLoop"
                ) {
                    return None;
                }
                let index = match method {
                    "call_soon" | "call_soon_threadsafe" => 0,
                    "call_later" | "call_at" => 1,
                    _ => return None,
                };
                call.arguments.find_argument_value("callback", index)
            }
        });
        if let Some(expr) = callback
            && !suspended(self.model, expr)
        {
            let target = self.target(expr);
            if !target.is_unknown() {
                self.push(expr.range(), target);
            }
        }
    }

    /// Resume only delayed inputs of lazy iterator wrappers. Arguments to the
    /// wrapper already ran at creation, possibly in another scope.
    pub(super) fn resume(&mut self, expr: &Expr, usage: Use) {
        match expr {
            Expr::Generator(generator) => self.generator_body(generator),
            Expr::Name(name) => {
                let Some(reaching) = self.model.reaching_definitions(name) else {
                    return;
                };
                let module = self.facade.load_module(self.model.file());
                let db = self.model.db();
                for def in reaching.definitions() {
                    if def.file(db) != self.model.file() {
                        continue;
                    }
                    if let Some(value @ (Expr::Call(_) | Expr::Generator(_))) =
                        def.kind(db).value(&module)
                    {
                        self.resume(value, usage);
                    }
                }
            }
            Expr::Call(call) => {
                if !self.resuming.insert(call.start()) {
                    return;
                }
                let target = self.target(&call.func);
                if let ResolvedTarget::ExternalQualifiedNames(names) = &target
                    && usage == Use::Iterate
                {
                    if names.contains("builtins.map") || names.contains("builtins.filter") {
                        self.consumer(call, names, usage);
                    }
                    for (index, arg) in call.arguments.args.iter().enumerate() {
                        if lazy_input(call, names, index) {
                            self.iteration(arg, call.range(), Iteration::Advance);
                            self.resume(arg, usage);
                        }
                    }
                }
                self.emit_call(call, target, usage, true);
                self.resuming.remove(&call.start());
            }
            _ => {}
        }
    }
}

pub(super) fn empty(expr: &Expr) -> bool {
    match expr {
        Expr::List(l) => l.elts.is_empty(),
        Expr::Tuple(t) => t.elts.is_empty(),
        Expr::Dict(d) => d.items.is_empty(),
        Expr::StringLiteral(s) => s.value.is_empty(),
        _ => false,
    }
}

pub(super) fn suspended(model: &SemanticModel<'_>, arg: &Expr) -> bool {
    let Some(def) = callbacks::callable(model, arg) else {
        return false;
    };
    let db = model.db();
    let DefinitionKind::Function(f) = def.kind(db) else {
        return false;
    };
    let module = ruff_db::parsed::parsed_module(db, def.python_file(db)).load(db);
    callbacks::execution(
        f.node(&module),
        &SemanticModel::new(db, def.program_file(db)),
    ) != Use::Value
}

pub(super) fn lazy_input(call: &ast::ExprCall, names: &BTreeSet<String>, index: usize) -> bool {
    names.iter().any(|name| match name.as_str() {
        "builtins.iter" | "builtins.enumerate" => index == 0,
        "builtins.zip" | "itertools.chain" => true,
        // islice(source, 0) does not advance source, even when exhausted.
        // Do not guess about dynamic bounds or the start/stop/step form.
        "itertools.islice" if index == 0 && call.arguments.keywords.is_empty() => {
            match call.arguments.args.as_ref() {
                [_, Expr::NoneLiteral(_)] => true,
                [_, Expr::NumberLiteral(n)] => matches!(&n.value,
                    ast::Number::Int(stop) if stop.as_usize().is_some_and(|n| n > 0 && isize::try_from(n).is_ok())),
                _ => false,
            }
        }
        "builtins.map" | "builtins.filter" => index > 0,
        _ => false,
    })
}
