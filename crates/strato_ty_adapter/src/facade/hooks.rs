//! Implicit invocation of user code at a consumption site.
use super::{SemanticCollector, members};
use crate::targets::ResolvedTarget;
use crate::{
    callbacks::{self, Use},
    targets::AdapterCallKind,
};
use ruff_db::parsed::ParsedModuleRef;
use ruff_python_ast::{Expr, ExprCall, helpers::any_over_body};
use ruff_text_size::Ranged;
use ty_python_core::definition::BindingsOwner;
use ty_python_core::definition::DefinitionKind;
use ty_python_semantic::{
    HasType, SemanticModel,
    types::{Type, TypeDefinition},
};

impl SemanticCollector<'_, '_> {
    // An async generator defined as __aiter__ is resumed by async for.
    // Require a concrete construction. An annotation or coroutine method
    // alone does not establish which iterator will run.
    pub(super) fn async_iterator(&mut self, receiver: &Expr) {
        if !receiver.is_call_expr() {
            return;
        }
        let db = self.model.db();
        let Some(class) = super::branches::classes::constructed_class(self.model, receiver) else {
            return;
        };
        if !self.facade.project.contains_raw_file(class.file(db)) {
            return;
        }
        let Some(ty) = receiver.inferred_type(self.model) else {
            return;
        };
        let Some(def) = members::method(self.model, ty, class, "__aiter__") else {
            return;
        };
        if !self.facade.project.contains_raw_file(def.file(db)) || def.file(db).is_stub(db) {
            return;
        }
        let DefinitionKind::Function(method) = def.kind(db) else {
            return;
        };
        let source = self.facade.load_module(def.file(db));
        let function = method.node(&source);
        if !function.is_async
            || !function.decorator_list.is_empty()
            || callbacks::execution(function, &SemanticModel::new(db, def.program_file(db)))
                != Use::Iterate
            || !super::branches::classes::constructs_manager(self.model, receiver)
        {
            return;
        }
        let Some(param) = function.parameters.iter_non_variadic_params().next() else {
            return;
        };
        let mut args = super::branches::Arguments::default();
        self.argument_facts(param.name().as_str(), receiver, &mut args);
        let fact = self.push(receiver.range(), self.facade.definition_target(def));
        fact.kind = AdapterCallKind::ImplicitDunder;
        fact.bindings = args.known;
        fact.forwarded = args.forwarded;
    }

    // Both methods must exist before Python enters the manager. In particular,
    // don't turn an unresolved protocol, a union or a contextlib wrapper into
    // two extra unresolved calls, or resume an async generator as a coroutine.
    pub(super) fn async_context_hooks(&mut self, manager: &Expr) {
        let Some(ty @ Type::NominalInstance(_)) = manager.inferred_type(self.model) else {
            return;
        };
        let db = self.model.db();
        let Some(TypeDefinition::StaticClass(class)) =
            ty.definition(db, &self.model.program_environment())
        else {
            return;
        };
        if !self.facade.project.contains_raw_file(class.file(db)) {
            return;
        }
        // An annotation can describe a base class with an entirely different
        // implementation. Require construction of this exact manager.
        let module = self.facade.load_module(self.model.file());
        let Some(origin @ Expr::Call(_)) = self.origin(&module, manager) else {
            return;
        };
        // A nominal result alone cannot establish construction semantics
        // for custom metaclasses, virtual bases or model factories.
        if !super::branches::classes::constructs_manager(self.model, origin) {
            return;
        }
        let resolve = |name| {
            let def = members::method(self.model, ty, class, name)?;
            if !self.facade.project.contains_raw_file(def.file(db)) || def.file(db).is_stub(db) {
                return None;
            }
            let DefinitionKind::Function(method) = def.kind(db) else {
                return None;
            };
            let source = self.facade.load_module(def.file(db));
            let function = method.node(&source);
            let model = SemanticModel::new(db, def.program_file(db));
            (function.decorator_list.is_empty()
                && callbacks::execution(function, &model) != Use::Iterate)
                .then(|| self.facade.definition_target(def))
        };
        if let (Some(enter), Some(exit)) = (resolve("__aenter__"), resolve("__aexit__")) {
            for hook in [enter, exit] {
                self.push(manager.range(), hook).kind = AdapterCallKind::ImplicitDunder;
            }
        }
    }
}

impl SemanticCollector<'_, '_> {
    // A literal or an unaliased single assignment in this function. Reject
    // even a read before consumption: it might pass a mutable value elsewhere.
    fn unshared<'a>(
        &self,
        module: &'a ParsedModuleRef,
        expr: &'a Expr,
        site: &ExprCall,
    ) -> Option<&'a Expr> {
        let Expr::Name(name) = expr else {
            return Some(expr);
        };
        let db = self.model.db();
        let def = self.local_definition(expr)?;
        let DefinitionKind::Assignment(assign) = def.kind(db) else {
            return None;
        };
        if !matches!(assign.owner(), BindingsOwner::Definition)
            || self.model.scope(expr.into()) != Some(def.scope(db).file_scope_id(db))
        {
            return None;
        }
        let function = def.scope(db).node(db).as_function()?.node(module);
        let target = assign.target(module);
        let escaped = any_over_body(&function.body, |other| {
            matches!(other, Expr::Name(n) if n.id == name.id)
                && other.start() != expr.start()
                && other.start() != target.start()
                && other.start() < site.end()
        });
        (!escaped).then(|| assign.value(module))
    }

    // A computed key or **expansion could overwrite any earlier registration.
    fn callback_map(
        &self,
        mapping: &Expr,
        site: &ExprCall,
        events: &[&str],
    ) -> Option<Vec<ResolvedTarget>> {
        let module = self.facade.load_module(self.model.file());
        let dict = self.unshared(&module, mapping, site)?.as_dict_expr()?;
        let mut targets = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        for item in dict.items.iter().rev() {
            let key = item.key.as_ref()?.as_string_literal_expr()?.value.to_str();
            if !events.contains(&key) || !seen.insert(key) {
                continue;
            }
            let expr = &item.value;
            if matches!(expr, Expr::Name(_) | Expr::Attribute(_) | Expr::Lambda(_))
                && !super::consumers::suspended(self.model, expr)
            {
                let target = self.target(expr);
                if !target.is_unknown() {
                    targets.push(target);
                }
            }
        }
        Some(targets)
    }

    pub(super) fn mapped_call(&self, call: &ExprCall) -> Option<ResolvedTarget> {
        let sub = call.func.as_subscript_expr()?;
        let key = sub.slice.as_string_literal_expr()?.value.to_str();
        self.callback_map(&sub.value, call, &[key])?.pop()
    }

    pub(super) fn registered_callbacks(&mut self, call: &ExprCall, events: &[&str]) {
        let Some(attr) = call.func.as_attribute_expr() else {
            return;
        };
        let module = self.facade.load_module(self.model.file());
        if let Some(Expr::Call(init)) = self.unshared(&module, &attr.value, call)
            && let Some(mapping) = init.arguments.find_argument_value("callbacks", 1)
            && let Some(targets) = self.callback_map(mapping, call, events)
        {
            for target in targets {
                self.push(call.range(), target);
            }
        }
    }
}
