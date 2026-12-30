//! Refine a call to a placeholder coroutine with evidence from the receiver's
//! storage. Never enumerate all implementations of the annotated interface.
use super::{AdapterFileSemantics, Class, ResolvedTarget, Use, lookup};
use super::{
    SemanticCollector, callbacks, classes,
    resources::{Body, field},
};
use ruff_python_ast::{self as ast, Expr, Stmt, visitor::source_order::SourceOrderVisitor};
use ruff_text_size::Ranged;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use ty_python_core::definition::DefinitionKind;

fn method<'a>(class: &'a ast::StmtClassDef, name: &str) -> Option<&'a ast::StmtFunctionDef> {
    let mut matches = class
        .body
        .iter()
        .filter_map(Stmt::as_function_def_stmt)
        .filter(|m| m.name.as_str() == name);
    let m = matches.next()?;
    (matches.next().is_none() && m.decorator_list.is_empty()).then_some(m)
}

fn name(expr: &Expr) -> Option<&str> {
    Some(expr.as_name_expr()?.id.as_str())
}

// The initializer writes an annotated interface slot. An exchange later
// in this same method doesn't alter the receiver of its first invocation.
// Reject prior writes and replacement by any other method.
fn first_field<'a>(
    class: &'a ast::StmtClassDef,
    current: &ast::StmtFunctionDef,
    receiver: &Expr,
) -> Option<&'a Expr> {
    let key = field(receiver, "self")?;
    let init = method(class, "__init__")?;
    let initial = init.body.iter().find_map(|stmt| match stmt {
        Stmt::AnnAssign(a) if field(&a.target, "self") == Some(key) => Some(a),
        _ => None,
    })?;
    if class
        .body
        .iter()
        .filter_map(Stmt::as_function_def_stmt)
        .any(|m| m.name.as_str() == key)
    {
        return None;
    }
    if !super::fallback::field_writes(class)?.repeated.contains(key) {
        return initial.value.as_deref();
    }
    for f in class.body.iter().filter_map(Stmt::as_function_def_stmt) {
        let mut body = Body::default();
        body.visit_body(&f.body);
        for store in body.stores {
            if field(store, "self") == Some(key)
                && store.start() != initial.target.start()
                && (f.start() != current.start() || store.start() < receiver.start())
            {
                return None;
            }
        }
    }
    initial.value.as_deref()
}

impl SemanticCollector<'_, '_> {
    fn assigns_parameter(&self, setter: &ast::StmtFunctionDef, slot: &str) -> bool {
        if setter.is_async {
            return false;
        }
        let mut body = Body::default();
        body.visit_body(&setter.body);
        body.stores
            .iter()
            .filter(|s| field(s, "self") == Some(slot))
            .count()
            == 1
            && setter.body.iter().any(|s| {
                let Stmt::Assign(w) = s else { return false };
                matches!(w.targets.as_slice(),[target] if field(target,"self")==Some(slot))
                    && name(&w.value).and_then(|n| setter.parameters.index(n)) == Some(1)
                    && self
                        .local_definition(&w.value)
                        .is_some_and(|d| d.kind(self.model.db()).is_parameter_def())
            })
    }

    fn created_class(&self, value: &Expr) -> Option<String> {
        let db = self.model.db();
        let def = classes::constructed_class(self.model, value)?;
        if !self.facade.project.contains_raw_file(def.file(db)) {
            return None;
        }
        let DefinitionKind::Class(class) = def.kind(db) else {
            return None;
        };
        let module = self.facade.load_module(def.file(db));
        let class = class.node(&module);
        if !class.decorator_list.is_empty()
            || !class.keywords().is_empty()
            || class
                .body
                .iter()
                .filter_map(Stmt::as_function_def_stmt)
                .any(|m| {
                    matches!(
                        m.name.as_str(),
                        "__new__" | "__getattribute__" | "__setattr__"
                    )
                })
        {
            return None;
        }
        Some(classes::class_key(def.file(db).path(db).as_ref(), class))
    }

    pub(in crate::facade) fn resolve_storage(
        &mut self,
        attr: &ast::ExprAttribute,
        call: &ast::ExprCall,
        index: usize,
        def: ty_python_core::definition::Definition<'_>,
    ) {
        if !attr.value.is_attribute_expr() && !attr.value.is_name_expr() {
            return;
        }
        let db = self.model.db();
        if !self.facade.project.contains_raw_file(def.file(db)) {
            return;
        }
        let DefinitionKind::Function(f) = def.kind(db) else {
            return;
        };
        let target = self.facade.load_module(def.file(db));
        let f = f.node(&target);
        let [Stmt::Raise(raise)] = f.body.as_slice() else {
            return;
        };
        if raise
            .exc
            .as_deref()
            .and_then(Expr::as_call_expr)
            .and_then(|c| name(&c.func))
            != Some("NotImplementedError")
        {
            return;
        }
        let Some(scope) = self.model.scope((&*call.func).into()) else {
            return;
        };
        let scope = scope.to_scope_id(db, self.model.program_file());
        let Some(function) = scope.node(db).as_function() else {
            return;
        };
        let Some(parent) = scope.scope(db).parent() else {
            return;
        };
        let Some(owner) = parent
            .to_scope_id(db, self.model.program_file())
            .node(db)
            .as_class()
        else {
            return;
        };
        let module = self.facade.load_module(self.model.file());
        let class = owner.node(&module);
        if !class.decorator_list.is_empty()
            || ["__new__", "__setattr__", "__getattribute__"]
                .iter()
                .any(|key| method(class, key).is_some())
        {
            return;
        }
        let mut targets = BTreeSet::new();
        if attr.value.is_attribute_expr()
            && self.parameter_path(&attr.value).is_some()
            && let Some(value) = first_field(class, function.node(&module), &attr.value)
            && let Some(class) = self.created_class(value)
        {
            targets.insert(class);
        } else if attr.value.is_name_expr() {
            self.pooled_receivers(&attr.value, class, function.node(&module), &mut targets);
        }
        for key in targets {
            self.dispatch
                .stored
                .push((index, key, attr.attr.to_string()));
        }
    }

    // Follow a queue only when its producer iterates the same list,
    // invokes the holder's setter, and passes a direct factory result.
    fn queue_factory<'a>(
        &self,
        send: &ast::ExprCall,
        owner: &'a ast::StmtClassDef,
        holder: &ast::StmtClassDef,
        slot: &str,
        queue: &str,
    ) -> Option<&'a ast::StmtFunctionDef> {
        if callbacks::unreachable(self.unreachable, send.range()) {
            return None;
        }
        let module = self.facade.load_module(self.model.file());
        let set = send.func.as_attribute_expr()?;
        if !self.assigns_parameter(method(holder, set.attr.as_str())?, slot) {
            return None;
        }
        let binding = self.local_definition(&set.value)?;
        let DefinitionKind::For(iter) = binding.kind(self.model.db()) else {
            return None;
        };
        if iter.is_async() || !iter.target(&module).is_name_expr() {
            return None;
        }
        let iter = self.origin(&module, iter.iterable(&module))?;
        let source = if let Expr::ListComp(items) = iter {
            let [generator] = items.generators.as_slice() else {
                return None;
            };
            if name(&items.elt).is_none() || name(&items.elt) != name(&generator.target) {
                return None;
            }
            &generator.iter
        } else {
            iter
        };
        if field(source, "self") != Some(queue) {
            return None;
        }
        let [arg] = send.arguments.args.as_ref() else {
            return None;
        };
        let call = self.origin(&module, arg)?.as_call_expr()?;
        let factory = method(owner, field(&call.func, "self")?)?;
        // Each result is a possible choice for an open-ended request. Do
        // not take all branches when a default or fixed argument selects one.
        if factory.is_async
            || !call.arguments.keywords.is_empty()
            || factory.parameters.iter_non_variadic_params().count()
                != call.arguments.args.len() + 1
        {
            return None;
        }
        for input in &call.arguments.args {
            let mut root = self.origin(&module, input)?;
            while let Expr::Attribute(a) = root {
                root = &a.value;
            }
            if self.local_definition(root)? != binding {
                return None;
            }
        }
        Some(factory)
    }

    fn enqueue<'a>(
        &self,
        body: &Body<'a>,
        create: &ast::ExprCall,
        before: ruff_text_size::TextSize,
        slot: &str,
    ) -> Option<(&'a ast::ExprCall, &'a str)> {
        let module = self.facade.load_module(self.model.file());
        let same_job =
            |expr: &Expr| self.origin(&module, expr).map(Ranged::start) == Some(create.start());
        // A second enqueue or an explicit change to the job before the
        // awaited getter invalidates the association with the factory.
        let mut enqueue = None;
        for call in body.calls.iter().filter(|c| c.start() < before) {
            let Some(attr) = call.func.as_attribute_expr() else {
                continue;
            };
            if same_job(&attr.value) {
                return None;
            }
            if attr.attr.as_str() == "append"
                && matches!(call.arguments.args.as_ref(), [job] if same_job(job))
                && let Some(queue) = field(&attr.value, "self")
                && (callbacks::unreachable(self.unreachable, call.range())
                    || enqueue.replace((*call, queue)).is_some())
            {
                return None;
            }
        }

        if body.stores.iter().any(|s| {
            s.start() < before
                && s.as_attribute_expr()
                    .is_some_and(|attr| attr.attr.as_str() == slot && same_job(&attr.value))
        }) {
            return None;
        }
        enqueue
    }

    // Start from a concrete, local request object. Its awaited getter
    // returns one field. Connect this field to suppliers only after that
    // particular request is enqueued and the dispatch method is invoked.
    fn pooled_receivers(
        &self,
        receiver: &Expr,
        owner: &ast::StmtClassDef,
        function: &ast::StmtFunctionDef,
        targets: &mut BTreeSet<String>,
    ) {
        let module = self.facade.load_module(self.model.file());
        let Some(Expr::Await(a)) = self.origin(&module, receiver) else {
            return;
        };
        let Some(get) = a
            .value
            .as_call_expr()
            .and_then(|c| c.func.as_attribute_expr())
        else {
            return;
        };
        let Some(Expr::Call(create)) = self.origin(&module, &get.value) else {
            return;
        };
        let Some(ctor) = classes::definition(self.model, &create.func) else {
            return;
        };
        let db = self.model.db();
        if ctor.file(db) != self.model.file() {
            return;
        }
        let DefinitionKind::Class(holder) = ctor.kind(db) else {
            return;
        };
        let holder = holder.node(&module);
        let Some(getter) = method(holder, get.attr.as_str()) else {
            return;
        };
        if !getter.is_async || !holder.decorator_list.is_empty() {
            return;
        }
        let mut returns = Body::default();
        returns.visit_body(&getter.body);
        let [value] = returns.returns.as_slice() else {
            return;
        };
        let Some(slot) = field(value, "self") else {
            return;
        };
        if returns
            .stores
            .iter()
            .any(|s| field(s, "self") == Some(slot))
        {
            return;
        }
        let mut body = Body::default();
        body.visit_body(&function.body);
        let Some((push, queue)) = self.enqueue(&body, create, a.start(), slot) else {
            return;
        };
        let mut seen = BTreeSet::new();
        for dispatch in &body.calls {
            if dispatch.start() <= push.start() || dispatch.start() >= a.start() {
                continue;
            }
            let Some(assignment) = field(&dispatch.func, "self").and_then(|n| method(owner, n))
            else {
                continue;
            };
            if assignment.is_async
                || callbacks::unreachable(self.unreachable, dispatch.range())
                || !seen.insert(assignment.start())
            {
                continue;
            }
            let mut actions = Body::default();
            actions.visit_body(&assignment.body);
            for send in actions.calls {
                let Some(factory) = self.queue_factory(send, owner, holder, slot, queue) else {
                    continue;
                };
                if !seen.insert(factory.start()) {
                    continue;
                }
                let mut body = Body::default();
                body.visit_body(&factory.body);
                for value in body.returns {
                    if !callbacks::unreachable(self.unreachable, value.range())
                        && let Some(types) = self.created_class(value)
                    {
                        targets.insert(types);
                    }
                }
            }
        }
    }
}

pub(super) fn resolve(
    files: &mut [&mut AdapterFileSemantics],
    classes: &BTreeMap<String, Arc<Class>>,
) {
    for file in &mut *files {
        for (index, class, name) in std::mem::take(&mut file.dispatch.stored) {
            if let Some(member) = lookup(classes, &class, &name)
                && member.usage == Some(Use::Await)
                && let Some(parent) = classes.get(&class).and_then(|c| c.parent.as_deref())
                && let Some(base) = lookup(classes, parent, &name)
                && Some(&base.key) == file.calls[index].target.definition()
            {
                let mut edge = file.calls[index].clone();
                edge.target = ResolvedTarget::new(member.key.clone());
                file.calls.push(edge);
            }
        }
    }
}
