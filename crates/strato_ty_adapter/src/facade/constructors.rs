//! Constructor protocols include allocation and generated initializer hooks.
use super::{SemanticCollector, branches::classes, module_name};
use crate::targets::ResolvedTarget;
use ruff_python_ast::{
    Expr, Stmt,
    helpers::{body_without_leading_docstring, is_stub_body},
};
use ruff_text_size::Ranged;
use ty_python_core::definition::{Definition, DefinitionKind};
use ty_python_semantic::{
    HasType, SemanticModel,
    types::{Type, TypeDefinition},
};

pub(super) const FACTORY_OWNER: &str = " factory owner";

// Recover the implicit constructor only at a direct return. Ordinary guards
// are handled by the branch collector. A context manager, loop or exception
// handler can change whether control reaches the factory's return at all.
fn direct_factory_return(body: &[Stmt], expr: &Expr) -> bool {
    for stmt in body {
        if stmt.range().contains_range(expr.range()) {
            return match stmt {
                Stmt::Return(ret) => ret
                    .value
                    .as_deref()
                    .and_then(Expr::as_call_expr)
                    .is_some_and(|call| call.func.range() == expr.range()),
                Stmt::If(branch) => {
                    direct_factory_return(&branch.body, expr)
                        || branch
                            .elif_else_clauses
                            .iter()
                            .any(|arm| direct_factory_return(&arm.body, expr))
                }
                _ => false,
            };
        }
        if !matches!(
            stmt,
            Stmt::Assign(_) | Stmt::AnnAssign(_) | Stmt::Expr(_) | Stmt::If(_)
        ) {
            return false;
        }
    }
    false
}

fn class_method(model: &SemanticModel<'_>, method: &ruff_python_ast::StmtFunctionDef) -> bool {
    let [decorator] = method.decorator_list.as_slice() else {
        return false;
    };
    let db = model.db();
    classes::definition(model, &decorator.expression).is_some_and(|def| {
        def.name(db).as_deref() == Some("classmethod")
            && def.file(db).path(db).is_vendored_path()
            && module_name(db, def.program_file(db)).as_deref() == Some("builtins")
    })
}

impl<'db> SemanticCollector<'_, 'db> {
    // The defining class is one feasible receiver at an async factory entry.
    // A call through a subclass need not run that initializer.
    pub(super) fn factory_owner(&self, expr: &Expr, def: Definition<'db>) -> Option<bool> {
        let db = self.model.db();
        let DefinitionKind::Function(method) = def.kind(db) else {
            return None;
        };
        if !method.has_decorators() || !self.facade.project.contains_raw_file(def.file(db)) {
            return None;
        }
        let module = self.facade.load_module(def.file(db));
        let model = SemanticModel::new(db, def.program_file(db));
        let f = method.node(&module);
        if !f.is_async || !class_method(&model, f) {
            return None;
        }
        let owner = def
            .scope(db)
            .node(db)
            .as_class()?
            .node(&module)
            .inferred_type(&model)?;
        Some(
            self.factory_receiver(expr)
                .is_some_and(|ty| self.inherits_factory(ty, owner).is_some()),
        )
    }

    // Even when __init__ is inherited, it can call an overridden method.
    // Accept only an unmodified chain of single-base subclasses.
    fn inherits_factory(&self, mut ty: Type<'db>, owner: Type<'db>) -> Option<()> {
        let db = self.model.db();
        for _ in 0..8 {
            if ty == owner {
                return Some(());
            }
            let TypeDefinition::StaticClass(def) =
                ty.definition(db, &self.model.program_environment())?
            else {
                return None;
            };
            let DefinitionKind::Class(class) = def.kind(db) else {
                return None;
            };
            let module = self.facade.load_module(def.file(db));
            let class = class.node(&module);
            let [base] = class.bases() else { return None };
            let body = body_without_leading_docstring(&class.body);
            if !class.decorator_list.is_empty()
                || !class.keywords().is_empty()
                || (!body.is_empty() && !is_stub_body(body))
            {
                return None;
            }
            let model = SemanticModel::new(db, def.program_file(db));
            ty = base.inferred_type(&model)?;
        }
        None
    }

    fn factory_receiver(&self, expr: &Expr) -> Option<Type<'db>> {
        let module;
        let target = if let Some(def) = self.local_definition(expr) {
            let db = self.model.db();
            let DefinitionKind::Assignment(binding) = def.kind(db) else {
                return None;
            };
            if binding.unpack().is_some() {
                return None;
            }
            module = self.facade.load_module(self.model.file());
            binding.value(&module)
        } else {
            expr
        };
        let ty @ Type::ClassLiteral(_) = target
            .as_attribute_expr()?
            .value
            .inferred_type(self.model)?
        else {
            return None;
        };
        Some(ty)
    }

    pub(super) fn factory_initializer(&self, expr: &Expr) -> Option<(ResolvedTarget, Type<'db>)> {
        let db = self.model.db();
        let binding = self.local_definition(expr)?;
        let scope = binding.scope(db);
        if !binding.kind(db).is_parameter_def()
            || self.model.scope(expr.into())? != scope.file_scope_id(db)
        {
            return None;
        }
        let module = self.facade.load_module(self.model.file());
        let method = scope.node(db).as_function()?.node(&module);
        if !method.is_async
            || method.parameters.index(expr.as_name_expr()?.id.as_str()) != Some(0)
            || !class_method(self.model, method)
            || !direct_factory_return(&method.body, expr)
        {
            return None;
        }
        let owner = scope
            .scope(db)
            .parent()?
            .to_scope_id(db, self.model.program_file());
        let class = owner.node(db).as_class()?.node(&module);
        if !class.decorator_list.is_empty() || !class.keywords().is_empty() {
            return None;
        }
        let ty @ Type::ClassLiteral(_) = class.inferred_type(self.model)? else {
            return None;
        };
        if self
            .facade
            .member(self.model, ty, "__new__")
            .definition()
            .is_some()
        {
            return None;
        }
        let init = self.facade.member(self.model, ty, "__init__");
        init.definition().is_some().then_some((init, ty))
    }

    pub(super) fn constructor_hooks(
        &self,
        expr: &Expr,
        target: &mut ResolvedTarget,
    ) -> Vec<ResolvedTarget> {
        let Some(ty @ Type::ClassLiteral(_)) = expr.inferred_type(self.model) else {
            return vec![];
        };
        let db = self.model.db();
        let Some(TypeDefinition::StaticClass(def)) =
            ty.definition(db, &self.model.program_environment())
        else {
            return vec![];
        };
        if !self.facade.project.contains_raw_file(def.file(db)) || def.file(db).is_stub(db) {
            return vec![];
        }
        let DefinitionKind::Class(class) = def.kind(db) else {
            return vec![];
        };
        let parsed = self.facade.load_module(def.file(db));
        let class = class.node(&parsed);
        let model = SemanticModel::new(db, def.program_file(db));
        let mut hooks = Vec::new();
        let new = self.facade.member(self.model, ty, "__new__");
        if new.definition().is_some() {
            hooks.push(new);
        }
        if class.decorator_list.is_empty()
            || class
                .body
                .iter()
                .any(|stmt| matches!(stmt,Stmt::FunctionDef(f) if f.name.as_str()=="__init__"))
        {
            return hooks;
        }
        for decorator in &class.decorator_list {
            let func = if let Expr::Call(call) = &decorator.expression {
                if call.arguments.keywords.iter().any(|kw| kw.arg.is_none())
                    || call
                        .arguments
                        .find_keyword("init")
                        .is_some_and(|kw| !matches!(&kw.value, Expr::BooleanLiteral(b) if b.value))
                {
                    continue;
                }
                &call.func
            } else {
                &decorator.expression
            };
            let names: &[&str] = match super::imported_symbol(&model, func, false).as_deref() {
                Some("dataclasses.dataclass") => &["__post_init__"],
                Some("attrs.define" | "attrs.frozen" | "attr.define" | "attr.frozen") => {
                    &["__attrs_pre_init__", "__attrs_post_init__"]
                }
                _ => continue,
            };
            // A synthesized initializer shadows the base initializer. Only
            // an explicit super() call in a hook should reach that base.
            if target.definition().is_some() {
                *target = ResolvedTarget::Unknown;
            }
            for name in names {
                let hook = self.facade.member(self.model, ty, name);
                if hook.definition().is_some() {
                    hooks.push(hook);
                }
            }
            break;
        }
        hooks
    }
}
