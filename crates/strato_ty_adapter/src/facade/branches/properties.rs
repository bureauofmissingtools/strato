//! Prove a necessary condition for a getter used inside `__init__`. A plain
//! field, even as one operand of a conjunction, has to be truthy. Track a
//! single direct parameter store and reject possible mutations before use.
use super::{SemanticCollector, classes};
use crate::predicates;
use ruff_python_ast::{
    Expr, ExprAttribute, ExprContext, Stmt, StmtClassDef, StmtFunctionDef,
    visitor::source_order::{SourceOrderVisitor, walk_expr},
};
use ruff_text_size::Ranged;

fn receiver(f: &StmtFunctionDef) -> Option<&str> {
    Some(
        f.parameters
            .iter_non_variadic_params()
            .next()?
            .name()
            .as_str(),
    )
}

fn method<'a>(class: &'a StmtClassDef, name: &str) -> Option<&'a StmtFunctionDef> {
    let mut defs = class
        .body
        .iter()
        .filter_map(Stmt::as_function_def_stmt)
        .filter(|f| f.name.as_str() == name);
    let f = defs.next()?;
    defs.next().is_none().then_some(f)
}

// Even a setter or a redefinition shadows an ordinary field.
fn plain_field(class: &StmtClassDef, name: &str) -> bool {
    !name.starts_with("__")
        && !class
            .body
            .iter()
            .filter_map(Stmt::as_function_def_stmt)
            .any(|f| f.name.as_str() == name)
}

fn field<'a>(expr: &'a Expr, owner: &str) -> Option<&'a ExprAttribute> {
    let attr = expr.as_attribute_expr()?;
    (attr.value.as_name_expr()?.id.as_str() == owner).then_some(attr)
}

pub(super) fn predicate(
    collector: &SemanticCollector<'_, '_>,
    attr: &ExprAttribute,
) -> Option<String> {
    let model = collector.model;
    let db = model.db();
    let module = collector.facade.load_module(model.file());
    let scope = model
        .scope(attr.value.as_ref().into())?
        .to_scope_id(db, model.program_file());
    let init = scope.node(db).as_function()?.node(&module);
    let owner = receiver(init)?;
    if !init.decorator_list.is_empty()
        || init.name.as_str() != "__init__"
        || attr.value.as_name_expr()?.id.as_str() != owner
    {
        return None;
    }
    let class = scope
        .scope(db)
        .parent()?
        .to_scope_id(db, model.program_file())
        .node(db)
        .as_class()?
        .node(&module);
    if !class.bases().is_empty()
        || !class.keywords().is_empty()
        || !class.decorator_list.is_empty()
        || class.body.iter().any(|stmt| match stmt {
            Stmt::FunctionDef(f) => matches!(
                f.name.as_str(),
                "__new__" | "__getattr__" | "__getattribute__" | "__setattr__"
            ),
            Stmt::Expr(e) => !e.value.is_string_literal_expr(),
            _ => true,
        })
    {
        return None;
    }
    if method(class, "__init__")?.range() != init.range() {
        return None;
    }
    let getter = method(class, attr.attr.as_str())?;
    let required = required_field(model, class, getter)?;
    let end = init.body.iter().position(|s| {
        s.as_if_stmt()
            .is_some_and(|b| b.test.range() == attr.range())
    })?;
    let before = &init.body[..end];
    let (store, source) = before.iter().find_map(|stmt| {
        let (target, value) = match stmt {
            Stmt::Assign(a) if a.targets.len() == 1 => (&a.targets[0], &*a.value),
            Stmt::AnnAssign(a) => (&*a.target, a.value.as_deref()?),
            _ => return None,
        };
        let target = field(target, owner)?;
        (target.attr.as_str() == required).then_some((target, value))
    })?;
    let source = source.as_name_expr()?;
    let refs = model.reaching_definitions(source)?;
    let [param] = refs.definitions() else {
        return None;
    };
    if !param.kind(db).is_parameter_def() || param.scope(db) != scope {
        return None;
    }
    let mut check = Unmodified {
        class,
        getter,
        owner,
        store,
        helper: false,
        valid: true,
    };
    check.visit_body(before);
    check.valid.then(|| {
        predicates::property_guard(
            &classes::class_key(model.file_path().as_ref(), class),
            source.id.as_str(),
        )
    })
}

fn required_field<'a>(
    model: &ty_python_semantic::SemanticModel<'_>,
    class: &StmtClassDef,
    getter: &'a StmtFunctionDef,
) -> Option<&'a str> {
    let db = model.db();
    let [decorator] = getter.decorator_list.as_slice() else {
        return None;
    };
    if !classes::definition(model, &decorator.expression).is_some_and(|def| {
        def.file(db).path(db).is_vendored_path()
            && def.name(db).is_some_and(|n| n.as_str() == "property")
    }) {
        return None;
    }
    let [Stmt::Return(ret)] = getter.body.as_slice() else {
        return None;
    };
    let value = ret.value.as_deref()?;
    let operands = match value {
        Expr::BoolOp(op) if op.op == ruff_python_ast::BoolOp::And => op.values.as_slice(),
        _ => std::slice::from_ref(value),
    };
    let getter_owner = receiver(getter)?;
    let mut required = None;
    for operand in operands {
        if let Some(a) = field(operand, getter_owner) {
            if !plain_field(class, a.attr.as_str()) {
                return None;
            }
            required = Some(a.attr.as_str());
        } else if let Expr::Call(c) = operand
            && let [arg, check] = c.arguments.args.as_ref()
            && let Some(a) = field(arg, getter_owner)
            && plain_field(class, a.attr.as_str())
            && check.is_name_expr()
            && classes::definition(model, check)?
                .file(db)
                .path(db)
                .is_vendored_path()
        {
            classes::builtin_check(model, &c.func)?;
        } else {
            return None;
        }
    }
    required
}

// Permit one level of direct helper calls, provided the helper does not
// mutate this field, expose the receiver, or delegate to another method.
struct Unmodified<'a> {
    class: &'a StmtClassDef,
    getter: &'a StmtFunctionDef,
    owner: &'a str,
    store: &'a ExprAttribute,
    helper: bool,
    valid: bool,
}

impl<'a> SourceOrderVisitor<'a> for Unmodified<'a> {
    fn visit_expr(&mut self, expr: &'a Expr) {
        if !self.valid {
            return;
        }
        if let Expr::Call(c) = expr
            && let Some(a) = field(&c.func, self.owner)
        {
            if !self.helper
                && c.arguments.is_empty()
                && let Some(f) = method(self.class, a.attr.as_str())
                && f.decorator_list.is_empty()
                && receiver(f) == Some(self.owner)
            {
                self.helper = true;
                self.visit_body(&f.body);
                self.helper = false;
            } else {
                self.valid = false;
            }
        } else if let Some(a) = field(expr, self.owner) {
            self.valid = !a.attr.as_str().starts_with("__")
                && (a.attr.as_str() != self.store.attr.as_str()
                    || a.ctx == ExprContext::Load
                    || a.range() == self.store.range())
                && (a.attr.as_str() == self.getter.name.as_str()
                    || plain_field(self.class, a.attr.as_str()));
        } else if expr
            .as_name_expr()
            .is_some_and(|n| n.id.as_str() == self.owner)
        {
            self.valid = false;
        } else {
            walk_expr(self, expr);
        }
    }
}
