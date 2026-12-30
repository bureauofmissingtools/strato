//! Only a missing attribute calls __getattr__. Require a local, unmodified
//! construction and skip classes with unknown bases or dynamic field writes.
use super::{Call, Class, Site, Use};
use ruff_python_ast::{
    self as ast, Expr, Stmt,
    visitor::source_order::{SourceOrderVisitor, walk_expr},
};
use std::collections::BTreeSet;

#[derive(Default)]
pub(super) struct Writes {
    pub(super) names: BTreeSet<String>,
    pub(super) repeated: BTreeSet<String>,
    dynamic: bool,
}

impl<'a> SourceOrderVisitor<'a> for Writes {
    fn visit_expr(&mut self, expr: &'a Expr) {
        match expr {
            Expr::Attribute(attr) if attr.ctx != ast::ExprContext::Load => {
                if !self.names.insert(attr.attr.to_string()) {
                    self.repeated.insert(attr.attr.to_string());
                }
            }
            Expr::Attribute(attr) if matches!(attr.attr.as_str(), "__dict__" | "__setattr__") => {
                self.dynamic = true;
            }
            Expr::Name(n) if matches!(n.id.as_str(), "setattr" | "vars") => self.dynamic = true,
            _ => {}
        }
        walk_expr(self, expr);
    }
}

pub(super) fn field_writes(class: &ast::StmtClassDef) -> Option<Writes> {
    let mut writes = Writes::default();
    writes.visit_body(&class.body);
    (!writes.dynamic).then_some(writes)
}

impl Class {
    pub(super) fn index_fallback(&mut self, class: &ast::StmtClassDef) {
        if !self.members.contains_key("__getattr__")
            || self.members.contains_key("__getattribute__")
            || self.members.contains_key("__setattr__")
            || !class.bases().is_empty()
            || !class.decorator_list.is_empty()
            || !class.keywords().is_empty()
        {
            return;
        }
        let mut writes = Writes::default();
        for stmt in &class.body {
            match stmt {
                Stmt::FunctionDef(f) => writes.visit_body(&f.body),
                Stmt::Assign(a) if a.targets.iter().all(Expr::is_name_expr) => {}
                Stmt::AnnAssign(a) if a.target.is_name_expr() => {}
                Stmt::Pass(_) | Stmt::Expr(_) => {}
                _ => return,
            }
        }
        if !writes.dynamic {
            self.fallback = Some(writes.names);
        }
    }
}

impl Site {
    pub(super) fn fallback(&self, class: &Class, call: &Call) -> Option<Call> {
        if !self.receiver.inherit
            || self.usage.is_some()
            || !call.target.is_unknown()
            || self.member.starts_with("__")
            || class.members.contains_key(&self.member)
            || class.fallback.as_ref()?.contains(&self.member)
        {
            return None;
        }
        let hook = class.members.get("__getattr__")?.as_ref()?;
        if hook.usage != Some(Use::Value) || hook.params.len() != 2 {
            return None;
        }
        let mut edge = self.specialize(call, hook, None);
        edge.bindings
            .push((format!("{} equals {:?}", hook.params[1], self.member), true));
        Some(edge)
    }
}
