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

use crate::facade::{StratoTyFacade, imported_symbol, member_types, module_name};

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
            let def = match reaching.definitions() {
                [def] => def,
                [a, b] if path_variant(model, *a, *b) => a,
                [a, b] if path_variant(model, *b, *a) => b,
                _ => return None,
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
        if let Expr::Attribute(field) = current
            && let Some(path) = property_type(model, field)
        {
            return Some(path);
        }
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

pub(crate) fn named_definition<'db>(
    model: &SemanticModel<'db>,
    expr: &Expr,
) -> Option<Definition<'db>> {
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

// An optional reassignment such as p = p.with_suffix(ext) preserves a
// concrete Path only when the receiver reaches the very same initial binding.
fn path_variant<'db>(
    model: &SemanticModel<'db>,
    initial: Definition<'db>,
    update: Definition<'db>,
) -> bool {
    let db = model.db();
    let DefinitionKind::Assignment(a) = update.kind(db) else {
        return false;
    };
    if a.unpack().is_some() || update.file(db) != model.file() {
        return false;
    }
    let module = parsed_module(db, update.python_file(db)).load(db);
    let Some(method) = a
        .value(&module)
        .as_call_expr()
        .and_then(|call| call.func.as_attribute_expr())
    else {
        return false;
    };
    matches!(
        method.attr.as_str(),
        "with_suffix" | "with_name" | "with_stem"
    ) && method
        .value
        .as_name_expr()
        .and_then(|name| model.reaching_definitions(name))
        .is_some_and(|defs| defs.identifies_all_bindings() && defs.definitions() == [initial])
}

/// Limit return inference to unresolved operations on path-valued properties.
/// A single synchronous return is enough to ask ty for the type in its own module.
pub(crate) fn property_path<'db>(
    model: &SemanticModel<'db>,
    attr: &ruff_python_ast::ExprAttribute,
) -> Option<Type<'db>> {
    let field = attr.value.as_attribute_expr()?;
    if !matches!(
        attr.attr.as_str(),
        "read_text"
            | "write_text"
            | "read_bytes"
            | "write_bytes"
            | "open"
            | "exists"
            | "is_file"
            | "is_dir"
            | "mkdir"
            | "unlink"
            | "stat"
            | "touch"
    ) {
        return None;
    }
    property_type(model, field)
}

fn property_type<'db>(
    model: &SemanticModel<'db>,
    field: &ruff_python_ast::ExprAttribute,
) -> Option<Type<'db>> {
    let db = model.db();
    let env = model.program_environment();
    if matches!(
        field.value.inferred_type(model),
        Some(Type::ClassLiteral(_) | Type::GenericAlias(_) | Type::SubclassOf(_))
    ) {
        return None;
    }
    let member =
        ty_python_semantic::types::ide_support::static_member_type_for_attribute(model, field)
            .filter(|t| matches!(t, Type::PropertyInstance(_)))
            .or_else(|| {
                let name = field.value.as_name_expr()?;
                let defs = model.reaching_definitions(name)?;
                let [def] = defs.definitions() else {
                    return None;
                };
                let DefinitionKind::Assignment(a) = def.kind(db) else {
                    return None;
                };
                if a.unpack().is_some() || def.file(db) != model.file() {
                    return None;
                }
                let parsed = parsed_module(db, def.python_file(db)).load(db);
                let method =
                    crate::callbacks::callable(model, &a.value(&parsed).as_call_expr()?.func)?;
                let mut ty = returned_type(model, method, false)?;
                if let Type::Union(union) = ty {
                    let mut items = union.elements(db).iter().filter(|t| !t.is_none(db));
                    ty = *items.next()?;
                    if items.next().is_some() {
                        return None;
                    }
                }
                if !matches!(ty, Type::NominalInstance(_)) {
                    return None;
                }
                let TypeDefinition::StaticClass(class) = ty.definition(db, &env)? else {
                    return None;
                };
                let DefinitionKind::Class(c) = class.kind(db) else {
                    return None;
                };
                let parsed = parsed_module(db, class.python_file(db)).load(db);
                let class_ty = c
                    .node(&parsed)
                    .inferred_type(&SemanticModel::new(db, class.program_file(db)))?;
                member_types(db, model.program(), class_ty)
                    .get(field.attr.as_str())
                    .copied()
            })?;
    let Type::PropertyInstance(property) = member else {
        return None;
    };
    let TypeDefinition::Function(getter) = property.getter(db)?.definition(db, &env)? else {
        return None;
    };
    let ty = returned_type(model, getter, true)?;
    let TypeDefinition::StaticClass(class) = ty.definition(db, &env)? else {
        return None;
    };
    (matches!(ty, Type::NominalInstance(_))
        && class.file(db).path(db).is_vendored_path()
        && class.name(db)? == "Path"
        && module_name(db, class.program_file(db))? == "pathlib")
        .then_some(ty)
}

fn returned_type<'db>(
    model: &SemanticModel<'db>,
    def: Definition<'db>,
    property: bool,
) -> Option<Type<'db>> {
    let db = model.db();
    let DefinitionKind::Function(f) = def.kind(db) else {
        return None;
    };
    let parsed = parsed_module(db, def.python_file(db)).load(db);
    let f = f.node(&parsed);
    let (last, body) = f.body.split_last()?;
    let model = SemanticModel::new(db, def.program_file(db));
    if f.returns.is_some()
        || f.is_async
        || !body.iter().all(|s| {
            matches!(s, Stmt::Import(_) | Stmt::ImportFrom(_))
                || matches!(s, Stmt::Expr(e) if e.value.is_string_literal_expr())
        })
    {
        return None;
    }
    let [decorator] = f.decorator_list.as_slice() else {
        return None;
    };
    let TypeDefinition::StaticClass(kind) = decorator
        .expression
        .inferred_type(&model)?
        .definition(db, &model.program_environment())?
    else {
        return None;
    };
    if !kind.file(db).path(db).is_vendored_path()
        || module_name(db, kind.program_file(db))? != "builtins"
        || !matches!(
            (property, kind.name(db)?.as_ref()),
            (true, "property") | (false, "staticmethod" | "classmethod")
        )
    {
        return None;
    }
    last.as_return_stmt()?
        .value
        .as_deref()?
        .inferred_type(&model)
}
