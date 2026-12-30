//! Iterating a result returned from a worker runs on the calling thread.
use crate::{
    callbacks::{self, Use},
    facade::{SemanticCollector, branches::classes, member_types, module_name},
    targets::ResolvedTarget,
};
use ruff_python_ast::Expr;
use ty_python_core::definition::DefinitionKind;
use ty_python_semantic::{HasType, SemanticModel, types::TypeDefinition};

impl SemanticCollector<'_, '_> {
    pub(super) fn worker_item(&self, expr: &Expr) -> Option<ResolvedTarget> {
        let attr = expr.as_attribute_expr()?;
        let db = self.model.db();
        let item = self.local_definition(&attr.value)?;
        let module = self.facade.load_module(self.model.file());
        let iterable = match item.kind(db) {
            DefinitionKind::Comprehension(c)
                if !c.is_async() && c.target(&module).is_name_expr() =>
            {
                c.iterable(&module)
            }
            DefinitionKind::For(c) if !c.is_async() && c.target(&module).is_name_expr() => {
                c.iterable(&module)
            }
            _ => return None,
        };
        let result = self.origin(&module, iterable)?;
        let job = result.as_await_expr()?.value.as_call_expr()?;
        if !matches!(self.target(&job.func), ResolvedTarget::ExternalQualifiedNames(names)
            if names.contains("asyncio.to_thread") || names.contains("asyncio.threads.to_thread")
                || names.contains("anyio.to_thread.run_sync"))
        {
            return None;
        }
        let callback = callbacks::callable(self.model, job.arguments.find_positional(0)?)?;
        let DefinitionKind::Function(f) = callback.kind(db) else {
            return None;
        };
        let source = self.facade.load_module(callback.file(db));
        let model = SemanticModel::new(db, callback.program_file(db));
        let function = f.node(&source);
        if !function.decorator_list.is_empty()
            || callbacks::execution(function, &model) != Use::Value
        {
            return None;
        }
        let annotation = function.returns.as_ref()?.as_subscript_expr()?;
        let list = classes::definition(&model, &annotation.value)?;
        let path = crate::instance::named_definition(&model, &annotation.slice)?;
        if list.name(db)? != "list"
            || !list.file(db).path(db).is_vendored_path()
            || module_name(db, list.program_file(db))? != "builtins"
            || path.name(db)? != "Path"
            || !path.file(db).path(db).is_vendored_path()
            || module_name(db, path.program_file(db))? != "pathlib"
        {
            return None;
        }
        let DefinitionKind::Class(class) = path.kind(db) else {
            return None;
        };
        let source = self.facade.load_module(path.file(db));
        let stdlib = SemanticModel::new(db, path.program_file(db));
        let ty = class.node(&source).inferred_type(&stdlib)?;
        let TypeDefinition::Function(method) = member_types(db, stdlib.program(), ty)
            .get(attr.attr.as_str())?
            .definition(db, &stdlib.program_environment())?
        else {
            return None;
        };
        Some(self.facade.definition_target(method))
    }
}
