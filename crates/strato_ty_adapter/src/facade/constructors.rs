//! Python invokes `__new__` before `__init__`. A generated dataclass initializer
//! additionally calls `__post_init__`, unless generation was disabled.
use super::SemanticCollector;
use crate::targets::ResolvedTarget;
use ruff_python_ast::{Expr, Stmt};
use ty_python_core::definition::DefinitionKind;
use ty_python_semantic::{
    HasType, SemanticModel,
    types::{Type, TypeDefinition},
};

impl SemanticCollector<'_, '_> {
    pub(super) fn constructor_hooks(&self, expr: &Expr) -> Vec<ResolvedTarget> {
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
        if !class
            .body
            .iter()
            .any(|stmt| matches!(stmt,Stmt::FunctionDef(f) if f.name.as_str()=="__init__"))
            && class.decorator_list.iter().any(|d| {
                let func = if let Expr::Call(call) = &d.expression {
                    if let Some(init) = call.arguments.find_keyword("init")
                        && !matches!(&init.value, Expr::BooleanLiteral(b) if b.value)
                    {
                        return false;
                    }
                    &call.func
                } else {
                    &d.expression
                };
                super::imported_symbol(&model, func, false).as_deref()
                    == Some("dataclasses.dataclass")
            })
        {
            let post = self.facade.member(self.model, ty, "__post_init__");
            if post.definition().is_some() {
                hooks.push(post);
            }
        }
        hooks
    }
}
