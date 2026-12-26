//! Constructor protocols include allocation and generated initializer hooks.
use super::SemanticCollector;
use crate::targets::ResolvedTarget;
use ruff_python_ast::{Expr, Stmt};
use ty_python_core::definition::DefinitionKind;
use ty_python_semantic::{
    HasType, SemanticModel,
    types::{Type, TypeDefinition},
};

impl SemanticCollector<'_, '_> {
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
