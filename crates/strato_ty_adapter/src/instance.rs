//! Recover public receiver aliases from a single ty binding, including when
//! third-party libraries have no installed stubs.

use ruff_db::parsed::parsed_module;
use ruff_python_ast::{Expr, Operator, Stmt};
use ty_python_core::definition::{Definition, DefinitionKind};
use ty_python_semantic::{
    HasType, SemanticModel,
    types::ide_support::{
        ImportAliasResolution, ResolvedDefinition, definitions_for_attribute, definitions_for_name,
    },
    types::{Type, TypeDefinition},
};

use crate::facade::{StratoTyFacade, imported_symbol, module_name};

/// A path component obtained from an unannotated helper can leave the type of
/// the whole join unknown. Accept a single, straight-line return of a string.
/// An arbitrary object on the right could dispatch __rtruediv__ instead.
fn string_component(model: &SemanticModel<'_>, expr: &Expr) -> Option<()> {
    let db = model.db();
    let mut ty = expr.inferred_type(model)?;
    if matches!(ty, Type::Dynamic(_)) {
        let def = crate::callbacks::callable(model, &expr.as_call_expr()?.func)?;
        let DefinitionKind::Function(function) = def.kind(db) else {
            return None;
        };
        if def.file(db) != model.file() {
            return None;
        }
        let parsed = parsed_module(db, def.python_file(db)).load(db);
        let function = function.node(&parsed);
        let (last, prefix) = function.body.split_last()?;
        if function.returns.is_some()
            || !function.decorator_list.is_empty()
            || crate::callbacks::execution(function, model) != crate::callbacks::Use::Value
            || !prefix
                .iter()
                .all(|stmt| matches!(stmt, Stmt::Assign(_) | Stmt::Expr(_)))
        {
            return None;
        }
        ty = last
            .as_return_stmt()?
            .value
            .as_deref()?
            .inferred_type(model)?;
    }
    let TypeDefinition::StaticClass(class) = ty.definition(db, &model.program_environment())?
    else {
        return None;
    };
    (matches!(ty, Type::NominalInstance(_) | Type::LiteralValue(_))
        && class.name(db)? == "str"
        && class.file(db).path(db).is_vendored_path()
        && module_name(db, class.program_file(db))? == "builtins")
        .then_some(())
}

/// Follow a short chain of unambiguous local assignments and divisions.
/// Require the concrete stdlib class, excluding `PurePath` and user overrides.
pub(crate) fn joined_path<'db>(model: &SemanticModel<'db>, expr: &Expr) -> Option<Type<'db>> {
    let db = model.db();
    let parsed = std::cell::OnceCell::new();
    let mut current = expr;
    for _ in 0..8 {
        if let Expr::Name(name) = current {
            let reaching = model.reaching_definitions(name)?;
            let [def] = reaching.definitions() else {
                return None;
            };
            if !reaching.identifies_all_bindings() || def.file(db) != model.file() {
                return None;
            }
            let DefinitionKind::Assignment(binding) = def.kind(db) else {
                return None;
            };
            if binding.unpack().is_some() {
                return None;
            }
            let module = parsed.get_or_init(|| parsed_module(db, def.python_file(db)).load(db));
            current = binding.value(module);
        }
        let join = current.as_bin_op_expr()?;
        if join.op != Operator::Div {
            return None;
        }
        string_component(model, &join.right)?;
        current = &join.left;
        let ty = current.inferred_type(model)?;
        if let Type::NominalInstance(_) = ty
            && let Some(TypeDefinition::StaticClass(class)) =
                ty.definition(db, &model.program_environment())
            && matches!(
                class.name(db)?.as_ref(),
                "Path" | "PosixPath" | "WindowsPath"
            )
            && class.file(db).path(db).is_vendored_path()
            && module_name(db, class.program_file(db))? == "pathlib"
        {
            return Some(ty);
        }
    }
    None
}

fn named_definition<'db>(model: &SemanticModel<'db>, expr: &Expr) -> Option<Definition<'db>> {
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

/// A task's publish methods contact the broker without executing the task
/// body. Recover the receiver only from a known outermost Celery decorator.
pub(crate) fn task_method(
    facade: &StratoTyFacade,
    model: &SemanticModel<'_>,
    expr: &Expr,
) -> Option<String> {
    let attr = expr.as_attribute_expr()?;
    if !matches!(attr.attr.as_str(), "delay" | "apply_async") {
        return None;
    }
    let def = named_definition(model, &attr.value)?;
    let db = model.db();
    let DefinitionKind::Function(function) = def.kind(db) else {
        return None;
    };
    let parsed = parsed_module(db, def.python_file(db)).load(db);
    let decorator = &function.node(&parsed).decorator_list.first()?.expression;
    let decorator = match decorator {
        Expr::Call(call) if call.arguments.find_keyword("base").is_none() => &call.func,
        Expr::Call(_) => return None,
        _ => decorator,
    };
    let origin = SemanticModel::new(db, def.program_file(db));
    let target = imported_symbol(&origin, decorator, true)?;
    if !matches!(target.as_str(), "celery.shared_task" | "celery.Celery.task")
        || origin
            .resolve_module(Some("celery"), 0)
            .and_then(|m| m.file(db))
            .is_some_and(|file| facade.project().contains_raw_file(file))
    {
        return None;
    }
    Some(format!("celery.Task.{}", attr.attr))
}

/// `FastAPI` commonly publishes a dependency as `Annotated[Session, Depends(...)]`.
/// Read the underlying type in its defining module. Never treat arbitrary
/// generic arguments (e.g. the contents of a list) as the receiver.
fn annotated_type(model: &SemanticModel<'_>, expr: &Expr) -> Option<String> {
    let Expr::Subscript(subscript) = expr else {
        return None;
    };
    let wrapper = imported_symbol(model, &subscript.value, false)?;
    match wrapper.as_str() {
        "typing.Annotated" | "typing_extensions.Annotated" => {
            let Expr::Tuple(args) = &*subscript.slice else {
                return None;
            };
            imported_symbol(model, args.elts.first()?, false)
        }
        "django.db.models.QuerySet"
        | "django.db.models.query.QuerySet"
        | "sqlalchemy.orm.scoped_session"
        | "sqlalchemy.orm.scoping.scoped_session" => Some(wrapper),
        _ => None,
    }
}

fn receiver_type(model: &SemanticModel<'_>, expr: &Expr) -> Option<String> {
    let expr = match expr {
        Expr::Subscript(subscript)
            if matches!(
                imported_symbol(model, &subscript.value, false).as_deref(),
                Some("typing.ClassVar" | "typing_extensions.ClassVar")
            ) =>
        {
            &*subscript.slice
        }
        _ => expr,
    };
    if expr.is_subscript_expr() {
        return annotated_type(model, expr);
    }
    let direct = imported_symbol(model, expr, false);
    let db = model.db();
    if let Some(def) = named_definition(model, expr)
        && let DefinitionKind::Assignment(alias) = def.kind(db)
        && alias.unpack().is_none()
    {
        let parsed = parsed_module(db, def.python_file(db)).load(db);
        let origin = SemanticModel::new(db, def.program_file(db));
        return annotated_type(&origin, alias.value(&parsed)).or(direct);
    }
    direct
}

pub(crate) fn instance_alias(
    model: &SemanticModel<'_>,
    expr: &Expr,
    self_returning: &std::collections::BTreeSet<String>,
) -> Option<String> {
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
        DefinitionKind::Parameter(param) => receiver_type(model, param.annotation(&parsed)?)?,
        DefinitionKind::AnnotatedAssignment(field) => {
            receiver_type(model, field.annotation(&parsed))?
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
                receiver_type(model, param.annotation(&parsed)?)?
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
            if !self_returning.contains(&class) {
                return None;
            }
            class
        }
        _ => return None,
    };
    Some(format!("{receiver}.{}", attr.attr))
}
