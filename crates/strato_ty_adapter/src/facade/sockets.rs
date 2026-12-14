//! Socket mode is a receiver fact, not a property of the send/receive API.
//! A mode change inside a branch cannot establish a fact after the branch.
//! Reassignment or restoring blocking mode kills the old fact.
use ruff_python_ast::{
    self as ast, Expr, ExprContext, Stmt,
    visitor::source_order::{SourceOrderVisitor, walk_body, walk_expr, walk_stmt},
};
use ruff_text_size::{Ranged, TextSize};
use std::collections::BTreeSet;

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
enum Receiver {
    Local(String),
    Field(String, String),
}

impl Receiver {
    fn of(expr: &Expr) -> Option<Self> {
        match expr {
            Expr::Name(name) => Some(Self::Local(name.id.to_string())),
            Expr::Attribute(attr) => Some(Self::Field(
                attr.value.as_name_expr()?.id.to_string(),
                attr.attr.to_string(),
            )),
            _ => None,
        }
    }
}

#[derive(Default)]
struct Modes {
    receivers: BTreeSet<Receiver>,
    sites: BTreeSet<TextSize>,
    fields: BTreeSet<Receiver>,
    checking_fields: bool,
    early_return: bool,
}

pub(super) fn sites(stmts: &[Stmt]) -> BTreeSet<TextSize> {
    let mut modes = Modes::default();
    modes.visit_body(stmts);
    modes.sites
}

fn update(call: &ast::ExprCall) -> Option<(Receiver, bool)> {
    let attr = call.func.as_attribute_expr()?;
    if !matches!(attr.attr.as_str(), "setblocking" | "settimeout") {
        return None;
    }
    let receiver = Receiver::of(&attr.value)?;
    let poll = !crate::nonblocking::poll_arguments(call).is_empty();
    Some((receiver, poll))
}

// Constructor facts may be used in sibling methods only if no other method
// replaces the field or changes its mode. Clearing a closed socket is benign.
fn initialized(class: &ast::StmtClassDef) -> BTreeSet<Receiver> {
    let methods = class.body.iter().filter_map(Stmt::as_function_def_stmt);
    let Some(init) = methods.clone().find(|m| m.name.as_str() == "__init__") else {
        return BTreeSet::new();
    };
    let Some(param) = init.parameters.iter_non_variadic_params().next() else {
        return BTreeSet::new();
    };
    let mut modes = Modes {
        checking_fields: true,
        ..Modes::default()
    };
    // Walk the outer block directly to retain its unconditional assignments.
    walk_body(&mut modes, &init.body);
    modes.receivers.retain(
        |receiver| matches!(receiver, Receiver::Field(owner,_) if owner == param.name().as_str()),
    );
    if modes.early_return {
        return BTreeSet::new();
    }
    for method in methods {
        if modes.receivers.is_empty() {
            break;
        }
        if method.name.as_str() != "__init__" {
            modes.visit_body(&method.body);
        }
    }
    modes.receivers
}

impl<'a> SourceOrderVisitor<'a> for Modes {
    fn visit_body(&mut self, body: &'a [Stmt]) {
        let before = self.receivers.clone();
        walk_body(self, body);
        self.receivers.retain(|r| before.contains(r));
    }

    fn visit_stmt(&mut self, stmt: &'a Stmt) {
        match stmt {
            Stmt::ClassDef(_) | Stmt::FunctionDef(_) if self.checking_fields => {}
            Stmt::Return(_) if self.checking_fields => {
                self.early_return = true;
                walk_stmt(self, stmt);
            }
            Stmt::Assign(assign) if self.checking_fields && assign.value.is_none_literal_expr() => {
            }
            Stmt::Expr(expr) => {
                self.visit_expr(&expr.value);
                if let Expr::Call(call) = &*expr.value
                    && let Some((receiver, true)) = update(call)
                {
                    self.receivers.insert(receiver);
                }
            }
            Stmt::ClassDef(class) => {
                let old = std::mem::replace(&mut self.fields, initialized(class));
                self.visit_body(&class.body);
                self.fields = old;
            }
            Stmt::FunctionDef(f) => {
                let mut saved = std::mem::take(&mut self.fields);
                let old = std::mem::take(&mut self.receivers);
                if f.name.as_str() != "__init__" {
                    self.receivers.clone_from(&saved);
                }
                self.visit_body(&f.body);
                self.receivers = old;
                std::mem::swap(&mut self.fields, &mut saved);
            }
            _ => walk_stmt(self, stmt),
        }
    }

    fn visit_expr(&mut self, expr: &'a Expr) {
        match expr {
            Expr::Call(call) => {
                if let Some((receiver, poll)) = update(call) {
                    // A conditional expression can invalidate a known mode
                    // but cannot establish it for every subsequent call.
                    if !poll {
                        self.receivers.remove(&receiver);
                    }
                } else if !self.checking_fields
                    && let Some(attr) = call.func.as_attribute_expr()
                    && let Some(receiver) = Receiver::of(&attr.value)
                    && self.receivers.contains(&receiver)
                {
                    self.sites.insert(call.start());
                }
            }
            Expr::Name(ast::ExprName {
                ctx: ExprContext::Store | ExprContext::Del,
                ..
            })
            | Expr::Attribute(ast::ExprAttribute {
                ctx: ExprContext::Store | ExprContext::Del,
                ..
            }) => {
                if let Some(key) = Receiver::of(expr) {
                    if let Receiver::Local(owner) = &key {
                        self.receivers
                            .retain(|r| !matches!(r, Receiver::Field(name,_) if name == owner));
                    }
                    self.receivers.remove(&key);
                }
            }
            _ => {}
        }
        walk_expr(self, expr);
    }
}
