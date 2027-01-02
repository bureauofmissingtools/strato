//! Keep the evidence for an untyped, lazily allocated connection on the
//! invocation which actually supplies it. A similarly named method on a
//! parameter of another invocation is not enough to establish blocking.
use super::{Class, DefinitionKey, Kind, ResolvedTarget, SemanticCollector, lookup};
use crate::{
    facade::{external, sqlite},
    predicates,
    targets::{AdapterFileSemantics, SourceLocation},
};
use ruff_python_ast::{
    self as ast, Expr, Stmt,
    visitor::source_order::{SourceOrderVisitor, walk_expr, walk_stmt},
};
use ruff_text_size::Ranged;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub(super) struct Resources {
    // Byte offsets of calls whose first argument is a proven connection.
    inputs: BTreeSet<u32>,
    helpers: BTreeMap<u32, Helper>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Helper {
    constructor: DefinitionKey,
    owner_param: String,
    method: String,
}

pub(super) fn field<'a>(expr: &'a Expr, receiver: &str) -> Option<&'a str> {
    let attr = expr.as_attribute_expr()?;
    (attr.value.as_name_expr()?.id.as_str() == receiver).then(|| attr.attr.as_str())
}

#[derive(Default)]
pub(super) struct Body<'a> {
    pub(super) returns: Vec<&'a Expr>,
    writes: Vec<(&'a Expr, &'a Expr)>,
    pub(super) calls: Vec<&'a ast::ExprCall>,
    pub(super) stores: Vec<&'a Expr>,
}

impl<'a> SourceOrderVisitor<'a> for Body<'a> {
    fn visit_stmt(&mut self, stmt: &'a Stmt) {
        match stmt {
            Stmt::FunctionDef(_) | Stmt::ClassDef(_) => return,
            Stmt::Return(ret) => self.returns.extend(ret.value.as_deref()),
            Stmt::Assign(a) if a.targets.len() == 1 => self.writes.push((&a.targets[0], &a.value)),
            _ => {}
        }
        walk_stmt(self, stmt);
    }
    fn visit_expr(&mut self, expr: &'a Expr) {
        match expr {
            Expr::Lambda(_) => return,
            Expr::Attribute(a) if a.ctx != ast::ExprContext::Load => self.stores.push(expr),
            Expr::Call(c) => self.calls.push(c),
            _ => {}
        }
        walk_expr(self, expr);
    }
}

fn methods(class: &ast::StmtClassDef) -> Vec<(&ast::StmtFunctionDef, &str, Body<'_>)> {
    class
        .body
        .iter()
        .filter_map(Stmt::as_function_def_stmt)
        .filter_map(|f| {
            let receiver = f
                .parameters
                .iter_non_variadic_params()
                .next()?
                .name()
                .as_str();
            let mut body = Body::default();
            body.visit_body(&f.body);
            Some((f, receiver, body))
        })
        .collect()
}

impl SemanticCollector<'_, '_> {
    fn opens_connection(&self, expr: &Expr) -> bool {
        if !matches!(expr, Expr::Name(_) | Expr::Call(_)) {
            return false;
        }
        let module = self.facade.load_module(self.model.file());
        let Some(Expr::Call(call)) = self.origin(&module, expr) else {
            return false;
        };
        // The sixth argument can replace the connection class.
        call.arguments.args.len() < 6
            && call.arguments.args.iter().all(|a| !a.is_starred_expr())
            && call
                .arguments
                .keywords
                .iter()
                .all(|k| k.arg.as_ref().is_some_and(|n| n.as_str() != "factory"))
            && sqlite::sqlite(&self.target(&call.func), "connect")
    }

    pub(super) fn index_resources(&mut self, class: &ast::StmtClassDef, entry: &Class) {
        if !self.dispatch.sqlite_apis
            || !class.bases().is_empty()
            || !class.decorator_list.is_empty()
            || ["__new__", "__setattr__", "__getattr__", "__getattribute__"]
                .iter()
                .any(|n| entry.members.contains_key(*n))
        {
            return;
        }
        let methods = methods(class);
        let factories = methods
            .iter()
            .filter(|(f, _, body)| {
                matches!(entry.members.get(f.name.as_str()), Some(Some(m)) if m.usage == Some(crate::callbacks::Use::Value))
                    && !body.returns.is_empty()
                    && body.returns.iter().all(|ret| self.opens_connection(ret))
            })
            .map(|(f, _, _)| f.name.as_str())
            .collect::<BTreeSet<_>>();
        let mut sources = BTreeSet::new();
        let mut owners = BTreeMap::new();
        let mut stores = BTreeMap::new();
        let mut empty = BTreeSet::new();
        for (f, receiver, body) in &methods {
            for store in &body.stores {
                if let Some(key) = field(store, receiver) {
                    *stores.entry(key).or_insert(0usize) += 1;
                }
            }
            for (lhs, rhs) in &body.writes {
                let Some(key) = field(lhs, receiver) else {
                    continue;
                };
                if !f.decorator_list.is_empty()
                    || entry.members.contains_key(key)
                    || crate::callbacks::unreachable(self.unreachable, lhs.range())
                {
                    continue;
                }
                if f.name.as_str() == "__init__" && rhs.is_none_literal_expr() {
                    empty.insert(key);
                } else if f.name.as_str() == "__init__"
                    && let Some(n) = rhs.as_name_expr()
                    && f.parameters.index(n.id.as_str()).is_some_and(|n| n > 0)
                    && self
                        .local_definition(rhs)
                        .is_some_and(|d| d.kind(self.model.db()).is_parameter_def())
                {
                    owners.insert(key, n.id.as_str());
                } else if self.opens_connection(rhs)
                    || rhs
                        .as_call_expr()
                        .and_then(|c| field(&c.func, receiver))
                        .is_some_and(|key| factories.contains(key))
                {
                    sources.insert(key);
                }
            }
        }
        // Exactly one productive assignment. A single None initializer
        // permits a lazy cache but cannot establish an owner.
        sources.retain(|k| stores.get(k) == Some(&(1 + usize::from(empty.contains(k)))));
        for (f, receiver, body) in &methods {
            if !f.decorator_list.is_empty() {
                continue;
            }
            for call in &body.calls {
                let Some(arg) = call.arguments.find_positional(0) else {
                    continue;
                };
                if !field(arg, receiver).is_some_and(|key| sources.contains(key))
                    && !self.opens_connection(arg)
                {
                    continue;
                }
                self.dispatch.resources.inputs.insert(call.start().into());
                let Some(attr) = call.func.as_attribute_expr() else {
                    continue;
                };
                let Some(key) = field(&attr.value, receiver) else {
                    continue;
                };
                if stores.get(key) != Some(&1) {
                    continue;
                }
                if let Some(param) = owners.get(key)
                    && let Some(Some(init)) = entry.members.get("__init__")
                {
                    self.dispatch.resources.helpers.insert(
                        call.start().into(),
                        Helper {
                            constructor: init.key.clone(),
                            owner_param: (*param).to_string(),
                            method: attr.attr.to_string(),
                        },
                    );
                }
            }
        }
    }

    pub(in crate::facade) fn callback_input(
        &self,
        f: &ast::StmtFunctionDef,
        site: SourceLocation,
    ) -> Vec<(String, bool)> {
        if self.dispatch.resources.inputs.contains(&site.start)
            && let Some(param) = f
                .parameters
                .posonlyargs
                .iter()
                .chain(&f.parameters.args)
                .next()
        {
            return vec![predicates::evidence(
                param.name().as_str(),
                "sqlite3.Connection",
            )];
        }
        Vec::new()
    }

    pub(in crate::facade) fn connection_target(
        &mut self,
        call: &ast::ExprCall,
        attr: &ast::ExprAttribute,
    ) {
        if self
            .dispatch
            .resources
            .helpers
            .contains_key(&u32::from(call.start()))
        {
            // An earlier mutation may have invalidated the generic member
            // site. Keep the call until all allocations have been checked.
            self.push(call.range(), ResolvedTarget::Unknown).kind = Kind::MethodCall;
        }
        let name = attr.attr.as_str();
        if !matches!(
            name,
            "execute"
                | "executemany"
                | "executescript"
                | "commit"
                | "rollback"
                | "fetchall"
                | "fetchone"
                | "fetchmany"
        ) {
            return;
        }
        let module = self.facade.load_module(self.model.file());
        let Some(origin) = self.origin(&module, &attr.value) else {
            return;
        };
        let (owner, receiver) = if let Expr::Call(cursor) = origin {
            let Some(member) = cursor.func.as_attribute_expr() else {
                return;
            };
            if member.attr.as_str() != "cursor" || !cursor.arguments.is_empty() {
                return;
            }
            ("Cursor", member.value.as_ref())
        } else {
            ("Connection", origin)
        };
        let Some(param) = self.parameter_path(receiver) else {
            return;
        };
        let fact = self.push(call.range(), external(format!("sqlite3.{owner}.{name}")));
        fact.kind = Kind::MethodCall;
        fact.conditions
            .push(predicates::evidence(&param, "sqlite3.Connection"));
    }
}

// A constructor parameter stored unchanged in a field can point back to
// its owner. Require every observed allocation to pass the same method
// receiver. An unknown argument or another owner invalidates the link.
fn owner<'a>(
    classes: &'a BTreeMap<String, Arc<Class>>,
    files: &[&mut AdapterFileSemantics],
    h: &Helper,
) -> Option<&'a str> {
    let mut selected = None;
    for file in files {
        for call in &file.calls {
            if call.target.definition() != Some(&h.constructor) {
                continue;
            }
            let caller = super::caller(file, call)?;
            let receiver = call
                .forwarded
                .iter()
                .find(|(p, _)| p == &h.owner_param)?
                .1
                .trim_end_matches('!');
            let (class, _) = classes.iter().find(|(_, c)| {
                c.members
                    .values()
                    .flatten()
                    .any(|m| m.key.as_str() == caller && m.params[0] == receiver)
            })?;
            if selected.is_some_and(|prior| prior != class.as_str()) {
                return None;
            }
            selected = Some(class.as_str());
        }
    }
    selected
}

pub(super) fn resolve(
    files: &mut [&mut AdapterFileSemantics],
    classes: &BTreeMap<String, Arc<Class>>,
) {
    for i in 0..files.len() {
        for (start, h) in std::mem::take(&mut files[i].dispatch.resources.helpers) {
            let Some(class) = owner(classes, files, &h) else {
                continue;
            };
            let Some(m) = lookup(classes, class, &h.method) else {
                continue;
            };
            if m.usage != Some(crate::callbacks::Use::Value) || m.params.len() < 2 {
                continue;
            }
            let file = &mut *files[i];
            let Some((index, call)) = file.calls.iter_mut().enumerate().find(|(_, call)| {
                call.location.start == start
                    && call.kind == Kind::MethodCall
                    && call.target.is_unknown()
            }) else {
                continue;
            };
            file.unresolved_sites
                .retain(|site| site.implicit_operation.is_some() || site.location != call.location);
            file.unresolved_calls = file.unresolved_sites.len();
            file.dispatch.rewritten.push(index);
            call.target = ResolvedTarget::new(m.key.clone());
            call.bindings
                .push(predicates::evidence(&m.params[1], "sqlite3.Connection"));
        }
    }
}
