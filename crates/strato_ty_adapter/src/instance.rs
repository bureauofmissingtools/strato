//! Recover public receiver aliases from a single ty binding, including when
//! third-party libraries have no installed stubs.

use ruff_db::parsed::parsed_module;
use ruff_python_ast::Expr;
use ty_python_core::definition::DefinitionKind;
use ty_python_semantic::{
    SemanticModel,
    types::ide_support::{ResolvedDefinition, definitions_for_attribute},
};

use crate::facade::imported_symbol;

pub(crate) fn instance_alias(model: &SemanticModel<'_>, expr: &Expr) -> Option<String> {
    let Expr::Attribute(attr) = expr else {
        return None;
    };
    let def = match &*attr.value {
        Expr::Name(name) => {
            let reaching = model.reaching_definitions(name)?;
            let [def] = reaching.definitions() else {
                return None;
            };
            *def
        }
        Expr::Attribute(field) => {
            // Ask ty which field declaration the receiver reads. A class with
            // multiple possible field assignments has no single stable alias.
            let defs = definitions_for_attribute(model, field);
            let [ResolvedDefinition::Definition(def)] = defs.as_slice() else {
                return None;
            };
            *def
        }
        _ => return None,
    };
    let db = model.db();
    if def.file(db) != model.file() {
        return None;
    }
    let parsed = parsed_module(db, def.python_file(db)).load(db);
    let receiver = match def.kind(db) {
        DefinitionKind::Parameter(param) => {
            imported_symbol(model, param.annotation(&parsed)?, false)?
        }
        DefinitionKind::AnnotatedAssignment(field) => {
            imported_symbol(model, field.annotation(&parsed), false)?
        }
        DefinitionKind::Assignment(field)
            if field.target(&parsed).is_attribute_expr() && field.unpack().is_none() =>
        {
            let value = field.value(&parsed);
            if let Some(name) = value.as_name_expr() {
                let reaching = model.reaching_definitions(name)?;
                let [source] = reaching.definitions() else {
                    return None;
                };
                if source.scope(db) != def.scope(db) {
                    return None;
                }
                let DefinitionKind::Parameter(param) = source.kind(db) else {
                    return None;
                };
                imported_symbol(model, param.annotation(&parsed)?, false)?
            } else {
                imported_symbol(model, &value.as_call_expr()?.func, false)?
            }
        }
        DefinitionKind::WithItem(item)
            if !item.is_async() && item.target(&parsed).is_name_expr() =>
        {
            let Expr::Call(call) = item.context_expr(&parsed) else {
                return None;
            };
            let class = imported_symbol(model, &call.func, false)?;
            // Only infer the constructed type for known self-returning context managers.
            if !matches!(
                class.as_str(),
                "requests.Session"
                    | "requests.sessions.Session"
                    | "httpx.Client"
                    | "httpx._client.Client"
            ) {
                return None;
            }
            class
        }
        _ => return None,
    };
    Some(format!("{receiver}.{}", attr.attr))
}
