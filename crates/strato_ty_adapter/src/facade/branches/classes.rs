//! Nominal summaries for `isinstance` tests on unmodified parameters.
//! Class names alone are ambiguous. Follow ty definitions through aliases and
//! walk only statically known bases. If any base has dynamic behavior, abandon
//! the entire proof, including negative evidence.
use ruff_db::{parsed::parsed_module, source::source_text};
use ruff_python_ast::{Expr, ExprCall, Number};
use ruff_text_size::Ranged;
use ty_python_core::definition::{Definition, DefinitionKind};
use ty_python_semantic::{
    HasType, SemanticModel,
    types::{Type, TypeDefinition},
};

use super::{super::module_name, SemanticCollector};
use crate::predicates;

pub(in crate::facade) fn definition<'db>(
    model: &SemanticModel<'db>,
    expr: &Expr,
) -> Option<Definition<'db>> {
    let ty @ Type::ClassLiteral(_) = expr.inferred_type(model)? else {
        return None;
    };
    let TypeDefinition::StaticClass(def) =
        ty.definition(model.db(), &model.program_environment())?
    else {
        return None;
    };
    Some(def)
}

// Vendored typeshed adds typing-only bases, and the public io ABCs use
// virtual subclass registration. Use only the runtime relationships here.
fn standard(name: &str, result: &mut Vec<String>) -> Option<()> {
    match name {
        "builtins.bool" => result.push("builtins.int".into()),
        "builtins.int" | "builtins.float" | "builtins.complex" | "builtins.str"
        | "builtins.bytes" | "builtins.bytearray" | "builtins.list" | "builtins.tuple"
        | "builtins.dict" | "builtins.set" | "builtins.frozenset" | "builtins.object"
        | "io.IOBase" | "abc.ABC" | "pathlib.PurePath" => {}
        "pathlib.Path" => result.push("pathlib.PurePath".into()),
        "_io.BytesIO" | "_io.BufferedReader" | "_io.BufferedWriter" | "_io.BufferedRandom"
        | "_io.BufferedRWPair" => {
            result.extend(["io.BufferedIOBase".into(), "io.IOBase".into()]);
        }
        "_io.StringIO" | "_io.TextIOWrapper" => {
            result.extend(["io.TextIOBase".into(), "io.IOBase".into()]);
        }
        "_io.FileIO" => result.extend(["io.RawIOBase".into(), "io.IOBase".into()]),
        "io.BufferedIOBase" | "io.TextIOBase" | "io.RawIOBase" => result.push("io.IOBase".into()),
        _ => return None,
    }
    Some(())
}

fn ancestry<'db>(model: &SemanticModel<'db>, root: Definition<'db>) -> Option<Vec<String>> {
    walk_bases(model, root, false)
}

fn walk_bases<'db>(
    model: &SemanticModel<'db>,
    root: Definition<'db>,
    async_manager: bool,
) -> Option<Vec<String>> {
    let db = model.db();
    let mut work = vec![root];
    let mut seen = Vec::new();
    let mut classes = Vec::new();
    while let Some(def) = work.pop() {
        if seen.contains(&def) {
            continue;
        }
        seen.push(def);
        let file = def.file(db);
        if file.path(db).is_vendored_path() {
            let module = module_name(db, def.program_file(db))?;
            let name = format!("{module}.{}", def.name(db)?);
            // Concrete implementations of both hooks suffice for this standard
            // base. Its structural protocol cannot justify nominal type tests.
            if async_manager && def != root && name == "contextlib.AbstractAsyncContextManager" {
                continue;
            }
            // A user subclass of an ABC inherits its registration behavior.
            if def != root && module == "io" {
                return None;
            }
            classes.push(name.clone());
            standard(&name, &mut classes)?;
            continue;
        }

        let DefinitionKind::Class(class) = def.kind(db) else {
            return None;
        };
        let parsed = parsed_module(db, def.python_file(db)).load(db);
        let class = class.node(&parsed);
        if file.is_stub(db)
            || !def.scope(db).file_scope_id(db).is_global()
            || !class.keywords().is_empty()
            || !class.decorator_list.is_empty()
        {
            return None;
        }
        let source = source_text(db, file);
        let text = &source.as_str()[class.range()];
        if [
            "__new__",
            "__class__",
            "__getattribute__",
            "__init_subclass__",
        ]
        .iter()
        .any(|name| text.contains(name))
        {
            return None;
        }
        classes.push(class_key(file.path(db).as_ref(), class));
        let owner = SemanticModel::new(db, def.program_file(db));
        if async_manager
            && class
                .body
                .iter()
                .filter_map(ruff_python_ast::Stmt::as_function_def_stmt)
                .flat_map(|method| &method.decorator_list)
                .any(|d| {
                    super::super::imported_symbol(&owner, &d.expression, false).as_deref()
                        == Some("abc.abstractmethod")
                })
        {
            return None;
        }
        for base in class.bases() {
            work.push(definition(&owner, base)?);
        }
    }
    classes.push("builtins.object".into());
    Some(classes)
}

pub(in crate::facade) fn builtin_check(model: &SemanticModel<'_>, func: &Expr) -> Option<()> {
    let db = model.db();
    let ty @ Type::FunctionLiteral(_) = func.inferred_type(model)? else {
        return None;
    };
    let TypeDefinition::Function(def) = ty.definition(db, &model.program_environment())? else {
        return None;
    };
    (def.file(db).path(db).is_vendored_path()
        && def.name(db)? == "isinstance"
        && module_name(db, def.program_file(db))? == "builtins")
        .then_some(())
}

pub(in crate::facade) fn class_key(path: &str, class: &ruff_python_ast::StmtClassDef) -> String {
    let path = path
        .replace('%', "%25")
        .replace('|', "%7C")
        .replace(' ', "%20");
    format!("class:{path}@{}", u32::from(class.name.start()))
}

/// Record the condition on the outgoing edge. An annotation on the first
/// operand is deliberately insufficient to decide the condition.
pub(super) fn predicate(collector: &SemanticCollector<'_, '_>, call: &ExprCall) -> Option<String> {
    let [operand, check] = call.arguments.args.as_ref() else {
        return None;
    };
    let model = collector.model;
    builtin_check(model, &call.func)?;
    let name = collector.parameter_path(operand)?;
    let cases = if let Expr::Tuple(tuple) = check {
        tuple.elts.as_slice()
    } else {
        std::slice::from_ref(check)
    };
    let mut ids = Vec::new();
    for case in cases {
        let classes = ancestry(model, definition(model, case)?)?;
        // A virtual subclass may satisfy an ABC without inheriting it.
        let virtual_base = classes.iter().any(|c| c == "abc.ABC");
        let id = classes.into_iter().next()?;
        ids.push(if virtual_base { format!("?{id}") } else { id });
    }
    (!ids.is_empty()).then(|| predicates::type_test(&name, &ids))
}

// Exact type identity differs from isinstance for subclasses. Check the
// builtin's semantic identity, and never substitute a parameter annotation.
pub(super) fn exact_test(
    collector: &SemanticCollector<'_, '_>,
    call: &ExprCall,
    expected: &Expr,
) -> Option<String> {
    let [receiver] = call.arguments.args.as_ref() else {
        return None;
    };
    let model = collector.model;
    let db = model.db();
    let builtin = definition(model, &call.func)?;
    if !call.arguments.keywords.is_empty()
        || !builtin.file(db).path(db).is_vendored_path()
        || builtin.name(db)? != "type"
        || module_name(db, builtin.program_file(db))? != "builtins"
    {
        return None;
    }
    let param = collector.parameter_path(receiver)?;
    let class = ancestry(model, definition(model, expected)?)?
        .into_iter()
        .next()?;
    // Path() and PurePath() select concrete subclasses at runtime. Only
    // isinstance can use the cross-platform ancestry recorded here.
    if matches!(class.as_str(), "pathlib.Path" | "pathlib.PurePath") {
        return None;
    }
    Some(predicates::exact_test(&param, &class))
}

pub(in crate::facade) fn constructed_class<'db>(
    model: &SemanticModel<'db>,
    expr: &Expr,
) -> Option<Definition<'db>> {
    let Expr::Call(call) = expr else {
        return None;
    };
    let class = definition(model, &call.func)?;
    let ty @ Type::NominalInstance(_) = expr.inferred_type(model)? else {
        return None;
    };
    let TypeDefinition::StaticClass(result) =
        ty.definition(model.db(), &model.program_environment())?
    else {
        return None;
    };
    if class != result {
        return None;
    }
    Some(class)
}

pub(in crate::facade) fn constructor(
    model: &SemanticModel<'_>,
    expr: &Expr,
) -> Option<Vec<String>> {
    if let Expr::Call(call) = expr
        && let Expr::Attribute(attr) = call.func.as_ref()
        && attr.attr.as_str() == "expanduser"
        && call.arguments.is_empty()
    {
        let classes = ancestry(model, constructed_class(model, &attr.value)?)?;
        return (classes[0] == "pathlib.Path").then_some(classes);
    }
    ancestry(model, constructed_class(model, expr)?)
}

pub(in crate::facade) fn constructs_manager(model: &SemanticModel<'_>, expr: &Expr) -> bool {
    constructed_class(model, expr)
        .and_then(|root| walk_bases(model, root, true))
        .is_some_and(|bases| !bases.iter().any(|base| base == "abc.ABC"))
}

// An external base can preclude a full nominal proof. A concrete
// subclass can still override calls in an inherited project method.
// Require a single, unmodified project chain down to that method.
pub(super) fn inherited_receiver(
    collector: &SemanticCollector<'_, '_>,
    receiver: &Expr,
    method: Definition<'_>,
) -> Option<String> {
    let model = collector.model;
    let db = model.db();
    let source = collector.facade.load_module(model.file());
    let mut def = constructed_class(model, collector.origin(&source, receiver)?)?;
    let mut key = None;
    let mut inherited = false;
    for _ in 0..8 {
        let file = def.file(db);
        if !collector.facade.project.contains_raw_file(file)
            || file.is_stub(db)
            || !def.scope(db).file_scope_id(db).is_global()
        {
            return None;
        }
        let DefinitionKind::Class(c) = def.kind(db) else {
            return None;
        };
        let parsed = collector.facade.load_module(file);
        let class = c.node(&parsed);
        let [base] = class.bases() else { return None };
        let source = source_text(db, file);
        let text = &source.as_str()[class.range()];
        if !class.decorator_list.is_empty()
            || !class.keywords().is_empty()
            || ["__new__", "__getattribute__", "__init_subclass__"]
                .iter()
                .any(|name| text.contains(name))
            || (text.contains("__class__")
                && class
                    .body
                    .iter()
                    .filter_map(ruff_python_ast::Stmt::as_function_def_stmt)
                    .any(|f| super::changes_class(f, source.as_str())))
        {
            return None;
        }
        if method.file(db) == file
            && let DefinitionKind::Function(function) = method.kind(db)
            && class.range().contains_range(function.node(&parsed).range())
        {
            key.as_ref()?;
            inherited = true;
        }
        key.get_or_insert_with(|| class_key(file.path(db).as_ref(), class));
        let owner = SemanticModel::new(db, def.program_file(db));
        let Some(parent) = definition(&owner, base) else {
            return if inherited && super::super::imported_symbol(&owner, base, false).is_some() {
                key
            } else {
                None
            };
        };
        def = parent;
    }
    None
}

pub(in crate::facade) fn literal(expr: &Expr) -> Option<Vec<String>> {
    let mut classes = match expr {
        Expr::StringLiteral(_) => vec!["builtins.str".into()],
        Expr::BytesLiteral(_) => vec!["builtins.bytes".into()],
        Expr::BooleanLiteral(_) => vec!["builtins.bool".into(), "builtins.int".into()],
        Expr::NoneLiteral(_) => vec!["NoneType".into()],
        Expr::NumberLiteral(n) => vec![
            match n.value {
                Number::Int(_) => "builtins.int",
                Number::Float(_) => "builtins.float",
                Number::Complex { .. } => "builtins.complex",
            }
            .into(),
        ],
        Expr::List(_) => vec!["builtins.list".into()],
        Expr::Tuple(_) => vec!["builtins.tuple".into()],
        Expr::Dict(_) => vec!["builtins.dict".into()],
        Expr::Set(_) => vec!["builtins.set".into()],
        _ => return None,
    };
    classes.push("builtins.object".into());
    Some(classes)
}
