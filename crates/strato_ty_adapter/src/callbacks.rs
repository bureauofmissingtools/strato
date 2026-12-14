//! Recognize a directly invoked callback in a simple forwarding function.
//! Keep the binding local to this call site so different callbacks never mix.

use crate::targets::CallableParam;
use ruff_db::parsed::parsed_module;
use ruff_python_ast::{Expr, ExprCall, Stmt, helpers::is_docstring_stmt};
use ty_python_core::definition::DefinitionKind;
use ty_python_semantic::{
    HasType, SemanticModel,
    types::Type,
    types::ide_support::{
        ImportAliasResolution, ResolvedDefinition, definitions_for_attribute, definitions_for_name,
    },
};

pub(crate) fn invoked(model: &SemanticModel<'_>, call: &ExprCall) -> Vec<CallableParam> {
    forwarded_parameter(model, call).into_iter().collect()
}

fn forwarded_parameter(model: &SemanticModel<'_>, call: &ExprCall) -> Option<CallableParam> {
    let definitions = match &*call.func {
        Expr::Name(name) => definitions_for_name(
            model,
            name.id.as_str(),
            name.into(),
            ImportAliasResolution::ResolveAliases,
        ),
        Expr::Attribute(attr)
            if matches!(
                attr.value.inferred_type(model),
                Some(Type::ModuleLiteral(_))
            ) =>
        {
            definitions_for_attribute(model, attr)
        }
        _ => return None,
    };
    let [ResolvedDefinition::Definition(def)] = definitions.as_slice() else {
        return None;
    };
    let db = model.db();
    let DefinitionKind::Function(function) = def.kind(db) else {
        return None;
    };
    let parsed = parsed_module(db, db.program_file(def.file(db)).python_file(db)).load(db);
    let function = function.node(&parsed);
    if !function.decorator_list.is_empty() {
        return None;
    }
    let body = function.body.as_slice();
    let body = if body.first().is_some_and(is_docstring_stmt) {
        &body[1..]
    } else {
        body
    };
    let expr = match body {
        [Stmt::Expr(stmt)] => &*stmt.value,
        [Stmt::Return(stmt)] => stmt.value.as_deref()?,
        _ => return None,
    };
    let Expr::Call(inner) = expr else { return None };
    let Expr::Name(callback) = &*inner.func else {
        return None;
    };
    let name = callback.id.as_str();
    let params = &function.parameters;
    let index = params.index(name)?;
    if index >= params.posonlyargs.len() && call.arguments.find_keyword(name).is_some() {
        Some(CallableParam::Keyword(name.to_owned()))
    } else if index < params.posonlyargs.len() + params.args.len() {
        Some(CallableParam::Position(index as u64))
    } else {
        None
    }
}
