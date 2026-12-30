//! Recover an awaited factory result after unpacking a pair. A concrete
//! class argument alone is insufficient: follow the parameter to the
//! constructor call and the returned value back to the selected slot.
use crate::{
    callbacks::{self, Use},
    facade::{ImportAliasResolution, ResolvedDefinition, SemanticCollector, definitions_for_name},
};
use ruff_python_ast::{
    self as ast, Expr, Stmt,
    helpers::any_over_body,
    visitor::source_order::{SourceOrderVisitor, walk_stmt},
};
use ruff_text_size::Ranged;
use ty_python_core::definition::{Definition, DefinitionKind};
use ty_python_semantic::{HasType, SemanticModel, types::Type};

pub(in crate::facade) fn unique_return(f: &ast::StmtFunctionDef) -> Option<&Expr> {
    let last = f.body.last()?.as_return_stmt()?.value.as_deref()?;
    let mut returns = Returns::default();
    returns.visit_body(&f.body);
    (returns.0 == 1).then_some(last)
}

// A factory with alternative return paths might supply a different receiver.
#[derive(Default)]
struct Returns(usize);
impl<'a> SourceOrderVisitor<'a> for Returns {
    fn visit_stmt(&mut self, stmt: &'a Stmt) {
        match stmt {
            Stmt::FunctionDef(_) | Stmt::ClassDef(_) => return,
            Stmt::Return(_) => self.0 += 1,
            _ => (),
        }
        walk_stmt(self, stmt);
    }
}

fn named<'db>(model: &SemanticModel<'db>, expr: &Expr) -> Option<Definition<'db>> {
    let name = expr.as_name_expr()?;
    let defs = definitions_for_name(
        model,
        name.id.as_str(),
        name.into(),
        ImportAliasResolution::ResolveAliases,
    );
    let [ResolvedDefinition::Definition(def)] = defs.as_slice() else {
        return None;
    };
    Some(*def)
}

fn forwarded(model: &SemanticModel<'_>, f: &ast::StmtFunctionDef, expr: &Expr) -> bool {
    let Some(name) = expr.as_name_expr() else {
        return false;
    };
    f.parameters.index(name.id.as_str()) == Some(1)
        && model.reaching_definitions(name).is_some_and(
            |defs| matches!(defs.definitions(), [d] if d.kind(model.db()).is_parameter_def()),
        )
}

fn field<'a>(value: &'a Expr, f: &ast::StmtFunctionDef) -> Option<&'a str> {
    let attr = value.as_attribute_expr()?;
    (f.parameters.index(attr.value.as_name_expr()?.id.as_str()) == Some(0))
        .then(|| attr.attr.as_str())
}

fn factory_result(model: &SemanticModel<'_>, f: &ast::StmtFunctionDef) -> Option<()> {
    let (_, body) = f.body.split_last()?;
    let result = unique_return(f)?;
    let attr = field(result, f)?;
    let mut found = false;
    for stmt in body {
        if let Stmt::Assign(a) = stmt
            && let [target] = a.targets.as_slice()
            && field(target, f) == Some(attr)
        {
            let call = a.value.as_call_expr()?;
            if found || !call.arguments.is_empty() || !forwarded(model, f, &call.func) {
                return None;
            }
            found = true;
        } else if any_over_body(
            std::slice::from_ref(stmt),
            |expr| matches!(expr,Expr::Attribute(a) if a.ctx!=ast::ExprContext::Load && field(expr,f)==Some(attr)),
        ) {
            return None;
        }
    }
    found.then_some(())
}

impl<'db> SemanticCollector<'_, 'db> {
    fn factory_class(&self, factory: &Expr) -> Option<Definition<'db>> {
        let def = named(self.model, factory)?;
        let db = self.model.db();
        let DefinitionKind::Function(function) = def.kind(db) else {
            return Some(def);
        };
        // A nested no-argument factory can supply captured constructor
        // arguments. Only accept a docstring and a direct constructor call.
        if def.file(db) != self.model.file() {
            return None;
        }
        let parsed = self.facade.load_module(self.model.file());
        let f = function.node(&parsed);
        if f.is_async || !f.decorator_list.is_empty() || !f.parameters.is_empty() {
            return None;
        }
        let stmt = match f.body.as_slice() {
            [stmt] => stmt,
            [Stmt::Expr(doc), stmt] if doc.value.is_string_literal_expr() => stmt,
            _ => return None,
        };
        let call = stmt.as_return_stmt()?.value.as_deref()?.as_call_expr()?;
        named(self.model, &call.func)
    }

    pub(super) fn factory_member(
        &self,
        expr: &Expr,
        usage: Use,
    ) -> Option<(Definition<'db>, Type<'db>)> {
        if usage != Use::Await {
            return None;
        }
        let attr = expr.as_attribute_expr()?;
        let db = self.model.db();
        let def = self.local_definition(&attr.value)?;
        let DefinitionKind::Assignment(a) = def.kind(db) else {
            return None;
        };
        let unpack = a.unpack()?;
        let parsed = self.facade.load_module(self.model.file());
        let tuple = unpack.target(db, &parsed).as_tuple_expr()?;
        if tuple.elts.iter().any(|v| !v.is_name_expr()) {
            return None;
        }
        let index = tuple
            .elts
            .iter()
            .position(|v| v.range() == a.target(&parsed).range())?;
        let call = a.value(&parsed).as_await_expr()?.value.as_call_expr()?;
        let factory = call.arguments.find_positional(0)?;
        let class = self.factory_class(factory)?;
        let DefinitionKind::Class(class_def) = class.kind(db) else {
            return None;
        };
        if !self.facade.project.contains_raw_file(class.file(db))
            || !class_def
                .node(&self.facade.load_module(class.file(db)))
                .decorator_list
                .is_empty()
        {
            return None;
        }
        self.forwarded_factory_slot(call, index, tuple.elts.len())?;
        let class_model = SemanticModel::new(db, class.program_file(db));
        let class_module = self.facade.load_module(class.file(db));
        let owner = class_def.node(&class_module).inferred_type(&class_model)?;
        let method =
            crate::facade::members::method(&class_model, owner, class, attr.attr.as_str())?;
        let DefinitionKind::Function(function) = method.kind(db) else {
            return None;
        };
        if !self.facade.project.contains_raw_file(method.file(db)) {
            return None;
        }
        let source = self.facade.load_module(method.file(db));
        let f = function.node(&source);
        if !f.is_async || !f.decorator_list.is_empty() {
            return None;
        }
        Some((method, owner))
    }

    fn forwarded_factory_slot(
        &self,
        call: &ast::ExprCall,
        index: usize,
        arity: usize,
    ) -> Option<()> {
        let db = self.model.db();
        let outer = callbacks::callable(self.model, &call.func)?;
        let DefinitionKind::Function(f) = outer.kind(db) else {
            return None;
        };
        if outer.file(db) != self.model.file()
            || !matches!(
                call.func.inferred_type(self.model),
                Some(Type::BoundMethod(_))
            )
        {
            return None;
        }
        let parsed = self.facade.load_module(self.model.file());
        let f = f.node(&parsed);
        if !f.is_async || !f.decorator_list.is_empty() {
            return None;
        }
        let returned = unique_return(f)?.as_tuple_expr()?;
        if returned.elts.len() != arity || returned.elts.iter().any(Expr::is_starred_expr) {
            return None;
        }
        let result = self.origin(&parsed, &returned.elts[index])?;
        let inner = result.as_await_expr()?.value.as_call_expr()?;
        if !forwarded(self.model, f, inner.arguments.find_positional(0)?)
            || !matches!(
                inner.func.inferred_type(self.model),
                Some(Type::BoundMethod(_))
            )
        {
            return None;
        }
        let creator = callbacks::callable(self.model, &inner.func)?;
        let DefinitionKind::Function(g) = creator.kind(db) else {
            return None;
        };
        if !self.facade.project.contains_raw_file(creator.file(db)) {
            return None;
        }
        let source = self.facade.load_module(creator.file(db));
        let g = g.node(&source);
        if !g.is_async || !g.decorator_list.is_empty() {
            return None;
        }
        factory_result(&SemanticModel::new(db, creator.program_file(db)), g)?;
        Some(())
    }
}
