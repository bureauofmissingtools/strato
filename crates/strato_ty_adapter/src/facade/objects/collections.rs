//! Preserve concrete input evidence when a constructor unpacks a union
//! argument or eagerly converts a mapping to a list of wrapped items.
use super::{
    BTreeMap, DefinitionKind, Expr, Object, SemanticCollector, SemanticModel, Source, Stmt, ast,
    classes,
};

use crate::targets::ResolvedTarget;
use ruff_text_size::Ranged;

fn name(expr: &Expr) -> Option<&str> {
    Some(expr.as_name_expr()?.id.as_str())
}

fn attr(expr: &Expr) -> Option<&str> {
    let a = expr.as_attribute_expr()?;
    (name(&a.value) == Some("self")).then(|| a.attr.as_str())
}

fn store(stmt: &Stmt) -> Option<(&Expr, &Expr)> {
    let Stmt::Assign(a) = stmt else { return None };
    let [target] = a.targets.as_slice() else {
        return None;
    };
    Some((target, &a.value))
}

fn parameter(model: &SemanticModel<'_>, expr: &Expr) -> Option<()> {
    let reaching = model.reaching_definitions(expr.as_name_expr()?)?;
    let [def] = reaching.definitions() else {
        return None;
    };
    (def.kind(model.db()).is_parameter_def() && reaching.identifies_all_bindings()).then_some(())
}

// Files are not tuples. A tuple unpack on the true branch therefore
// cannot replace the direct alias in the else branch.
fn plain_alias<'a>(model: &SemanticModel<'_>, stmt: &'a Stmt, arg: &str) -> Option<&'a str> {
    let Stmt::If(branch) = stmt else { return None };
    let test = branch.test.as_call_expr()?;
    classes::builtin_check(model, &test.func)?;
    let [value, kind] = test.arguments.args.as_ref() else {
        return None;
    };
    parameter(model, value)?;
    let ty = classes::definition(model, kind)?;
    let db = model.db();
    if name(value) != Some(arg)
        || ty.name(db).as_deref() != Some("tuple")
        || !ty.file(db).path(db).is_vendored_path()
    {
        return None;
    }
    let [other] = branch.elif_else_clauses.as_slice() else {
        return None;
    };
    if other.test.is_some() {
        return None;
    }
    let (dst, src) = store(other.body.last()?)?;
    parameter(model, src)?;
    (name(src) == Some(arg)).then(|| name(dst)).flatten()
}

// A later assignment (including one nested inside a branch) can
// replace the file with an in-memory stream.
fn alias_reaches(model: &SemanticModel<'_>, value: &Expr, branch: &Stmt) -> bool {
    let Some(reaching) = value
        .as_name_expr()
        .and_then(|n| model.reaching_definitions(n))
    else {
        return false;
    };
    let db = model.db();
    let Some(first) = reaching.definitions().first() else {
        return false;
    };
    let module = ruff_db::parsed::parsed_module(db, first.python_file(db)).load(db);
    reaching.identifies_all_bindings()
        && reaching.definitions().iter().all(|d| {
            d.file(db) == model.file()
                && d.kind(db)
                    .value(&module)
                    .is_some_and(|e| branch.range().contains_range(e.range()))
        })
}

fn unique_method<'a>(
    class: &'a ast::StmtClassDef,
    method: &str,
) -> Option<&'a ast::StmtFunctionDef> {
    let mut methods = class
        .body
        .iter()
        .filter_map(Stmt::as_function_def_stmt)
        .filter(|m| m.name.as_str() == method);
    let function = methods.next()?;
    (methods.next().is_none() && function.decorator_list.is_empty() && !function.is_async)
        .then_some(function)
}

fn alias_slot<'a>(
    model: &SemanticModel<'_>,
    class: &'a ast::StmtClassDef,
    init: &'a ast::StmtFunctionDef,
    key: &str,
) -> Option<&'a str> {
    let mut alias = None;
    for stmt in &init.body {
        if let Some(local) = plain_alias(model, stmt, key) {
            alias = Some((local, stmt));
        }
        if let Some((dst, value)) = store(stmt)
            && let Some(slot) = attr(dst)
            && let Some((local, branch)) = alias
            && name(value) == Some(local)
            && alias_reaches(model, value, branch)
            && super::dispatch::single_store(class, slot)
            && !class
                .body
                .iter()
                .filter_map(Stmt::as_function_def_stmt)
                .any(|m| {
                    matches!(
                        m.name.as_str(),
                        "__setattr__" | "__getattribute__" | "__new__"
                    ) || m.name.as_str() == slot
                })
        {
            return Some(slot);
        }
    }
    None
}

// A file-valued mapping only proves a disk field if the wrapper receives
// the unmodified value from that precise items() loop.
fn wrapped_file(
    model: &SemanticModel<'_>,
    iter: &ast::StmtFor,
    value: &Expr,
    disk: &Object,
) -> Option<Object> {
    let [first, second] = iter.target.as_tuple_expr()?.elts.as_slice() else {
        return None;
    };
    let item = name(second)?;
    if name(first)? == item {
        return None;
    }
    let call = value.as_call_expr()?;
    let db = model.db();
    let def = classes::constructed_class(model, value)?;
    if def.file(db) != model.file() {
        return None;
    }
    let DefinitionKind::Class(c) = def.kind(db) else {
        return None;
    };
    let module = ruff_db::parsed::parsed_module(db, def.python_file(db)).load(db);
    let class = c.node(&module);
    let init = unique_method(class, "__init__")?;
    let mut result = Object::new(Source::Exact(classes::constructor(model, value)?));
    for (i, param) in init
        .parameters
        .iter_non_variadic_params()
        .skip(1)
        .enumerate()
    {
        let key = param.name().as_str();
        let Some(arg) = call.arguments.find_argument_value(key, i) else {
            continue;
        };
        if name(arg) == Some(item)
            && let Some(slot) = alias_slot(model, class, init, key)
        {
            result.fields.insert(slot.to_string(), disk.clone());
            return Some(result);
        }
    }
    None
}

fn yielded_item(
    model: &SemanticModel<'_>,
    class: &ast::StmtClassDef,
    list: &Expr,
    param: &str,
    disk: &Object,
) -> Option<Object> {
    let list = list.as_call_expr()?;
    let constructor = classes::definition(model, &list.func)?;
    let db = model.db();
    if constructor.name(db).as_deref() != Some("list")
        || !constructor.file(db).path(db).is_vendored_path()
    {
        return None;
    }
    let [Expr::Call(source)] = list.arguments.args.as_ref() else {
        return None;
    };
    let method = attr(&source.func)?;
    let producer = unique_method(class, method)?;
    let index = source
        .arguments
        .args
        .iter()
        .position(|a| name(a) == Some(param))?;
    parameter(model, &source.arguments.args[index])?;
    let mapping = producer
        .parameters
        .iter_non_variadic_params()
        .nth(index + 1)?
        .name()
        .as_str();
    let [prefix @ .., binding, Stmt::For(iter)] = producer.body.as_slice() else {
        return None;
    };
    if prefix.iter().any(|s| !s.is_for_stmt())
        || ast::helpers::any_over_body(prefix, |e| name(e) == Some(mapping))
    {
        return None;
    }
    let (local, items) = store(binding)?;
    if name(local).is_none() || name(local) != name(&iter.iter) {
        return None;
    }
    let items = if let Expr::If(i) = items {
        let test = i.test.as_call_expr()?;
        classes::builtin_check(model, &test.func)?;
        let [arg, kind] = test.arguments.args.as_ref() else {
            return None;
        };
        if name(arg) != Some(mapping)
            || !matches!(
                crate::facade::imported_symbol(model, kind, false).as_deref(),
                Some("typing.Mapping" | "collections.abc.Mapping")
            )
        {
            return None;
        }
        &i.body
    } else {
        items
    };
    let access = items.as_call_expr()?.func.as_attribute_expr()?;
    if access.attr.as_str() != "items" || name(&access.value) != Some(mapping) {
        return None;
    }
    parameter(model, &access.value)?;
    let [Stmt::Expr(value)] = iter.body.as_slice() else {
        return None;
    };
    let Expr::Yield(y) = value.value.as_ref() else {
        return None;
    };
    let item = wrapped_file(model, iter, y.value.as_deref()?, disk)?;
    let mut collection = Object::new(Source::Exact(vec![
        "builtins.list".into(),
        "builtins.object".into(),
    ]));
    collection.fields.insert("<item>".into(), item);
    Some(collection)
}

impl SemanticCollector<'_, '_> {
    pub(super) fn stream_fields(
        &self,
        fields: &mut BTreeMap<String, Object>,
        model: &SemanticModel<'_>,
        class: &ast::StmtClassDef,
        init: &ast::StmtFunctionDef,
        call: &ast::ExprCall,
    ) {
        if class
            .body
            .iter()
            .filter_map(Stmt::as_function_def_stmt)
            .any(|m| matches!(m.name.as_str(), "__getattribute__" | "__new__"))
            || (!init.body.iter().any(Stmt::is_if_stmt)
                && !call.arguments.args.iter().any(Expr::is_dict_expr)
                && !call
                    .arguments
                    .keywords
                    .iter()
                    .any(|k| k.value.is_dict_expr()))
        {
            return;
        }
        for (i, p) in init
            .parameters
            .iter_non_variadic_params()
            .skip(1)
            .enumerate()
        {
            let key = p.name().as_str();
            let Some(arg) = call.arguments.find_argument_value(key, i) else {
                continue;
            };
            let mapping = arg.is_dict_expr();
            let source = if let Expr::Dict(d) = arg {
                let [item] = d.items.as_slice() else { continue };
                if !item.key.as_ref().is_some_and(Expr::is_string_literal_expr) {
                    continue;
                }
                &item.value
            } else {
                arg
            };
            if !source.is_name_expr() && !source.is_call_expr() {
                continue;
            }
            let module = self.facade.load_module(self.model.file());
            let Some(Expr::Call(open)) = self.origin(&module, source) else {
                continue;
            };
            let Some(buffered_reader) = self.file_open_mode(open) else {
                continue;
            };
            let disk = Object::new(Source::File { buffered_reader });
            if !mapping {
                if let Some(slot) = alias_slot(model, class, init, key) {
                    fields.insert(slot.to_string(), disk);
                }
                continue;
            }
            for (index, stmt) in init.body.iter().enumerate() {
                let Some((dst, value)) = store(stmt) else {
                    continue;
                };
                let Some(slot) = attr(dst) else { continue };
                if let Some(item) = yielded_item(model, class, value, key, &disk)
                    && !ast::helpers::any_over_body(&init.body[..index], |e| name(e) == Some(key))
                    && !ast::helpers::any_over_body(&init.body[index + 1..], |e| {
                        name(e) == Some("self")
                    })
                    && super::dispatch::single_store(class, slot)
                    && dst
                        .as_attribute_expr()
                        .is_some_and(|attr| self.facade.property_accessor(model, attr).is_none())
                {
                    fields.insert(slot.to_string(), item);
                }
            }
        }
    }

    pub(super) fn item_path(&self, expr: &Expr) -> Option<String> {
        let DefinitionKind::For(iter) = self.local_definition(expr)?.kind(self.model.db()) else {
            return None;
        };
        let module = self.facade.load_module(self.model.file());
        if iter.is_async() || !iter.target(&module).is_name_expr() {
            return None;
        }
        let field = iter.iterable(&module);
        let slot = attr(field)?;
        let key = self.parameter_path(field)?;
        (key == format!("self.{slot}")).then(|| format!("{key}.<item>"))
    }
}

// Only the delegated stream can retain its backing across an earlier helper.
// A helper may populate an unrelated cache, but must not observe the stream,
// invoke a sibling, pass self out, or change how attributes are resolved.
struct Reads<'a, 'model, 'db> {
    collector: &'a SemanticCollector<'model, 'db>,
    slot: &'a str,
    escaped: bool,
}

impl<'a> ast::visitor::source_order::SourceOrderVisitor<'a> for Reads<'_, '_, '_> {
    fn visit_expr(&mut self, e: &'a Expr) {
        if let Some(field) = attr(e) {
            self.escaped |= field == self.slot;
            return;
        }
        if let Expr::Call(check) = e
            && check.arguments.keywords.is_empty()
            && matches!(check.arguments.args.as_ref(), [arg, Expr::StringLiteral(field)]
                if name(arg) == Some("self") && field.value.to_str() != self.slot)
            && matches!(self.collector.target(&check.func), ResolvedTarget::ExternalQualifiedNames(names)
                if names.len() == 1 && names.contains("builtins.hasattr"))
        {
            return;
        }
        if name(e) == Some("self") || e.as_call_expr().is_some_and(|c| attr(&c.func).is_some()) {
            self.escaped = true;
            return;
        }
        ast::visitor::source_order::walk_expr(self, e);
    }
}

impl SemanticCollector<'_, '_> {
    pub(in crate::facade) fn forward_stream(&mut self, delegated: &Expr, start: usize) {
        if !self.calls[start..]
            .iter()
            .any(|c| c.forwarded.iter().any(|(k, v)| k == "self" && v == "self!"))
        {
            return;
        }
        let Some(slot) = self.delegated_slot(delegated) else {
            return;
        };
        for call in &mut self.calls[start..] {
            if call.location == crate::targets::SourceLocation::from_range(delegated.range())
                && call
                    .forwarded
                    .iter()
                    .any(|(k, v)| k == "self" && v == "self!")
            {
                call.forwarded
                    .push((format!("self.{slot}"), format!("self.{slot}!")));
            }
        }
    }

    fn delegated_slot(&self, delegated: &Expr) -> Option<String> {
        use ast::visitor::source_order::SourceOrderVisitor;
        let target = delegated.as_call_expr()?;
        attr(&target.func)?;
        if !target.arguments.is_empty() {
            return None;
        }
        let db = self.model.db();
        let scope = self
            .model
            .scope(delegated.into())?
            .to_scope_id(db, self.model.program_file());
        let module = self.facade.load_module(self.model.file());
        let function = scope.node(db).as_function()?.node(&module);
        let [Stmt::Expr(first), Stmt::Expr(next), ..] = function.body.as_slice() else {
            return None;
        };
        if next.value.as_yield_from_expr()?.value.range() != delegated.range() {
            return None;
        }
        let call = first
            .value
            .as_yield_expr()?
            .value
            .as_deref()?
            .as_call_expr()?;
        if !call.arguments.is_empty() {
            return None;
        }
        let class = scope
            .scope(db)
            .parent()?
            .to_scope_id(db, self.model.program_file())
            .node(db)
            .as_class()?
            .node(&module);
        let helper = unique_method(class, attr(&call.func)?)?;
        let init = unique_method(class, "__init__")?;
        let slot = init
            .parameters
            .iter_non_variadic_params()
            .skip(1)
            .find_map(|p| alias_slot(self.model, class, init, p.name().as_str()))?;
        let mut reads = Reads {
            collector: self,
            slot,
            escaped: false,
        };
        reads.visit_body(&helper.body);
        (!reads.escaped).then(|| slot.to_string())
    }
}
