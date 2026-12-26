//! A dictionary of factories populated at module startup. Connect an actual
//! invocation to the registered functions only while that same global instance
//! is the receiver. Unknown plugins remain unresolved (including in strict mode).
use super::{
    AdapterFileSemantics, DefinitionKey, ResolvedTarget, SemanticCollector, Use, callbacks,
    classes, predicates,
};
use ruff_python_ast::{self as ast, Expr, Stmt};
use ruff_text_size::Ranged;
use std::collections::BTreeMap;
use ty_python_core::definition::DefinitionKind;
use ty_python_semantic::SemanticModel;

const MAX_KEYS: usize = 16;

fn literal_keys(model: &SemanticModel<'_>, value: &Expr) -> Option<Vec<String>> {
    let db = model.db();
    let (parsed, owner);
    let (model, value) = if let Some(def) = crate::instance::named_definition(model, value) {
        parsed = ruff_db::parsed::parsed_module(db, def.python_file(db)).load(db);
        owner = SemanticModel::new(db, def.program_file(db));
        (&owner, def.kind(db).value(&parsed)?)
    } else {
        (model, value)
    };
    let keys = match value {
        Expr::List(l) => &l.elts,
        Expr::Tuple(t) => &t.elts,
        _ => return None,
    };
    if keys.len() > MAX_KEYS {
        return None;
    }
    keys.iter()
        .map(|k| {
            let parsed;
            let k = if let Some(def) = crate::instance::named_definition(model, k) {
                parsed = ruff_db::parsed::parsed_module(db, def.python_file(db)).load(db);
                def.kind(db).value(&parsed)?
            } else {
                k
            };
            Some(format!("{:?}", k.as_string_literal_expr()?.value.to_str()))
        })
        .collect()
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Registries {
    // Local variable -> (allocation, table, registration key) -> callback.
    writes: BTreeMap<String, BTreeMap<(String, String, String), DefinitionKey>>,
    uses: Vec<(usize, String, String)>,
}

fn body(f: &ast::StmtFunctionDef) -> &[Stmt] {
    match f.body.as_slice() {
        [Stmt::Expr(doc), rest @ ..] if doc.value.is_string_literal_expr() => rest,
        rest => rest,
    }
}

fn name(expr: &Expr) -> Option<&str> {
    Some(expr.as_name_expr()?.id.as_str())
}

fn writer(f: &ast::StmtFunctionDef) -> Option<&ast::ExprSubscript> {
    let [Stmt::Assign(a)] = body(f) else {
        return None;
    };
    let [Expr::Subscript(s)] = a.targets.as_slice() else {
        return None;
    };
    (f.parameters.index(name(&s.slice)?) == Some(1)
        && f.parameters.index(name(&a.value)?) == Some(2))
    .then_some(s)
}

fn reader(f: &ast::StmtFunctionDef) -> Option<&ast::ExprSubscript> {
    let (last, prefix) = body(f).split_last()?;
    let returned = last.as_return_stmt()?.value.as_deref()?;
    if let Expr::Subscript(s) = returned {
        return prefix.is_empty().then_some(s);
    }
    // A lookup may translate a KeyError before returning the factory.
    let [.., Stmt::Try(t)] = prefix else {
        return None;
    };
    if !t.orelse.is_empty() || !t.finalbody.is_empty()
        || !t.handlers.iter().all(|h| matches!(h, ast::ExceptHandler::ExceptHandler(e) if matches!(e.body.as_slice(), [Stmt::Raise(_)]))) {
        return None;
    }
    let [Stmt::Assign(a)] = t.body.as_slice() else {
        return None;
    };
    let [local] = a.targets.as_slice() else {
        return None;
    };
    let Expr::Subscript(s) = &*a.value else {
        return None;
    };
    // A computed key must depend on the input, not a hardcoded default.
    if let [Stmt::Assign(derive), _] = prefix {
        let [target] = derive.targets.as_slice() else {
            return None;
        };
        if name(target)? != name(&s.slice)?
            || !ruff_python_ast::helpers::any_over_expr(&derive.value, |e| {
                name(e).and_then(|n| f.parameters.index(n)) == Some(1)
            })
        {
            return None;
        }
    } else if prefix.len() != 1 {
        return None;
    }
    (name(local)? == name(returned)?).then_some(s)
}

fn initialized(class: &ast::StmtClassDef, field: &str) -> bool {
    class
        .body
        .iter()
        .filter_map(Stmt::as_function_def_stmt)
        .find(|f| f.name.as_str() == "__init__")
        .is_some_and(|init| {
            init.body.iter().any(|s| {
                matches!(s,Stmt::Assign(a)
            if matches!(&*a.value,Expr::Dict(d) if d.items.is_empty())
            && matches!(a.targets.as_slice(),[Expr::Attribute(attr)] if attr.attr.as_str()==field
                && name(&attr.value).and_then(|n|init.parameters.index(n))==Some(0)))
            })
        })
}

impl SemanticCollector<'_, '_> {
    fn table(
        &self,
        method: &Expr,
        pattern: fn(&ast::StmtFunctionDef) -> Option<&ast::ExprSubscript>,
    ) -> Option<(String, bool)> {
        let db = self.model.db();
        let def = callbacks::callable(self.model, method)?;
        if !self.facade.project.contains_raw_file(def.file(db)) {
            return None;
        }
        let DefinitionKind::Function(function) = def.kind(db) else {
            return None;
        };
        let parsed = self.facade.load_module(def.file(db));
        let f = function.node(&parsed);
        if f.is_async || !f.decorator_list.is_empty() {
            return None;
        }
        let table = pattern(f)?;
        let attr = table.value.as_attribute_expr()?;
        if f.parameters.index(name(&attr.value)?) != Some(0) {
            return None;
        }
        let class = def.scope(db).node(db).as_class()?.node(&parsed);
        if !initialized(class, attr.attr.as_str()) {
            return None;
        }
        let class = classes::class_key(def.file(db).path(db).as_ref(), class);
        Some((
            format!("{class}.{}", attr.attr),
            f.parameters.index(name(&table.slice)?) == Some(1),
        ))
    }

    fn allocation(&self, expr: &Expr) -> Option<String> {
        let db = self.model.db();
        let def = self.local_definition(expr)?;
        if !def.scope(db).file_scope_id(db).is_global() {
            return None;
        }
        let parsed = self.facade.load_module(self.model.file());
        let value = def.kind(db).value(&parsed)?;
        classes::definition(self.model, &value.as_call_expr()?.func)?;
        Some(format!(
            "{}@{}",
            self.model.file_path(),
            u32::from(value.start())
        ))
    }

    pub(in crate::facade) fn index_registries(&mut self, suite: &[Stmt]) {
        if self.is_stub {
            return;
        }
        for stmt in suite {
            let Stmt::Expr(e) = stmt else { continue };
            let Some(call) = e.value.as_call_expr() else {
                continue;
            };
            self.registration(call, None);
            // Only one level of unconditional startup helpers, no arbitrary
            // writes from uncalled functions or conditional registration.
            if call.arguments.is_empty()
                && let Some(def) = self.local_definition(&call.func)
                && let DefinitionKind::Function(f) = def.kind(self.model.db())
            {
                let parsed = self.facade.load_module(self.model.file());
                let f = f.node(&parsed);
                if f.is_async || !f.decorator_list.is_empty() {
                    continue;
                }
                for stmt in body(f) {
                    match stmt {
                        Stmt::Expr(e) => {
                            if let Some(call) = e.value.as_call_expr() {
                                self.registration(call, None);
                            }
                        }
                        Stmt::For(loop_)
                            if !loop_.is_async
                                && let [Stmt::Expr(e)] = loop_.body.as_slice()
                                && let Some(call) = e.value.as_call_expr() =>
                        {
                            self.registration(call, Some(loop_));
                        }
                        _ => break,
                    }
                }
            }
        }
    }

    fn registration(&mut self, call: &ast::ExprCall, iter: Option<&ast::StmtFor>) {
        let [key, value] = call.arguments.args.as_ref() else {
            return;
        };
        let Some(attr) = call.func.as_attribute_expr() else {
            return;
        };
        if !call.arguments.keywords.is_empty() {
            return;
        }
        let Some(global) = name(&attr.value) else {
            return;
        };
        let callback = self.local_definition(value).and_then(|def| {
            let db = self.model.db();
            let DefinitionKind::Function(f) = def.kind(db) else {
                return None;
            };
            let parsed = self.facade.load_module(self.model.file());
            let f = f.node(&parsed);
            if !f.decorator_list.is_empty() || callbacks::execution(f, self.model) != Use::Value {
                return None;
            }
            self.facade.definition_target(def).definition().cloned()
        });
        if callback.is_none() && !self.dispatch.registries.writes.contains_key(global) {
            return;
        }
        let Some(allocation) = self.allocation(&attr.value) else {
            return;
        };
        let Some((table, _)) = self.table(&call.func, writer) else {
            return;
        };
        let keys = match (iter, key) {
            (None, Expr::StringLiteral(s)) => vec![format!("{:?}", s.value.to_str())],
            (Some(iter), Expr::Name(n)) if Some(n.id.as_str()) == name(&iter.target) => {
                let Some(keys) = literal_keys(self.model, &iter.iter) else {
                    return;
                };
                keys
            }
            _ => return,
        };
        let writes = self
            .dispatch
            .registries
            .writes
            .entry(global.to_owned())
            .or_default();
        for key in keys {
            let slot = (allocation.clone(), table.clone(), key);
            if let Some(callback) = &callback {
                writes.insert(slot, callback.clone());
            } else {
                writes.remove(&slot);
            }
        }
    }

    pub(super) fn registry_receiver(&mut self, attr: &ast::ExprAttribute, index: usize) {
        let writes = &self.dispatch.registries.writes;
        if writes.is_empty() || self.calls.len() <= index {
            return;
        }
        let Some(entries) = name(&attr.value).and_then(|n| writes.get(n)) else {
            return;
        };
        if let Some(allocation) = self.allocation(&attr.value)
            && entries.keys().any(|(a, _, _)| a == &allocation)
        {
            self.calls[index]
                .bindings
                .push(predicates::evidence("self", &allocation));
        }
    }

    pub(in crate::facade) fn guard_cached_factories(&mut self, first: usize) {
        for (i, _, _) in self
            .dispatch
            .registries
            .uses
            .iter()
            .rev()
            .take_while(|(i, _, _)| *i >= first)
        {
            self.calls[*i]
                .conditions
                .push((predicates::COLD_FACTORY.into(), true));
        }
    }

    pub(in crate::facade) fn registry_invocation(&mut self, call: &ast::ExprCall) {
        let parsed = self.facade.load_module(self.model.file());
        let Some(Expr::Call(read)) = self.origin(&parsed, &call.func) else {
            return;
        };
        let Some(attr) = read.func.as_attribute_expr() else {
            return;
        };
        let [key] = read.arguments.args.as_ref() else {
            return;
        };
        if name(&attr.value) != Some("self")
            || self.parameter_path(&attr.value).as_deref() != Some("self")
        {
            return;
        }
        let Some(path) = self.parameter_path(key) else {
            return;
        };
        let Some((table, direct)) = self.table(&read.func, reader) else {
            return;
        };
        let index = self.calls.len();
        self.push(call.range(), ResolvedTarget::Unknown);
        self.dispatch.registries.uses.push((
            index,
            table,
            if direct { path } else { String::new() },
        ));
    }
}

pub(super) fn resolve(files: &mut [&mut AdapterFileSemantics]) {
    let mut tables = BTreeMap::<String, Vec<_>>::new();
    for file in &*files {
        for writes in file.dispatch.registries.writes.values() {
            if writes.len() > MAX_KEYS {
                continue;
            }
            for ((instance, table, key), callback) in writes {
                tables.entry(table.clone()).or_default().push((
                    instance.clone(),
                    key.clone(),
                    callback.clone(),
                ));
            }
        }
    }
    if tables.is_empty() {
        return;
    }
    for file in files {
        for (index, table, param) in &file.dispatch.registries.uses {
            let Some(entries) = tables.get(table) else {
                continue;
            };
            let mut seen = std::collections::BTreeSet::new();
            for (instance, key, callback) in entries {
                if param.is_empty() && !seen.insert((instance, callback)) {
                    continue;
                }
                let mut call = file.calls[*index].clone();
                call.target = ResolvedTarget::new(callback.clone());
                call.conditions.push(predicates::evidence("self", instance));
                if !param.is_empty() {
                    call.conditions
                        .push((format!("{param} equals {key}"), true));
                }
                file.calls.push(call);
            }
        }
    }
}
