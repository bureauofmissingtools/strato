//! Facts about literal polling arguments. API-specific policy lives in core.

use ruff_db::parsed::parsed_module;
use ruff_python_ast::{Expr, ExprCall, Number, Operator};
use ty_python_core::definition::DefinitionKind;
use ty_python_semantic::SemanticModel;

use crate::{facade::imported_symbol, targets::CallableParam};

fn is_false_or_zero(expr: &Expr) -> bool {
    match expr {
        Expr::BooleanLiteral(value) => !value.value,
        Expr::NumberLiteral(value) => match &value.value {
            Number::Int(integer) => integer.as_usize() == Some(0),
            Number::Float(float) => *float == 0.0,
            Number::Complex { .. } => false,
        },
        _ => false,
    }
}

pub(crate) fn poll_arguments(call: &ExprCall) -> Vec<CallableParam> {
    let positional = call
        .arguments
        .args
        .iter()
        .take_while(|arg| !arg.is_starred_expr())
        .enumerate()
        .filter(|(_, arg)| is_false_or_zero(arg))
        .map(|(position, _)| CallableParam::Position(position as u64));
    let keywords = call
        .arguments
        .keywords
        .iter()
        .filter(|kw| is_false_or_zero(&kw.value))
        .filter_map(|kw| Some(CallableParam::Keyword(kw.arg.as_ref()?.to_string())));
    positional.chain(keywords).collect()
}

/// Iterators whose traversal starts when consumed. `CPython` 3.13
/// changed `Path.iterdir` to collect entries before returning the iterator.
/// `glob.iglob` can synchronously advance its iterator during setup.
pub(crate) fn lazy_iterator(
    names: &std::collections::BTreeSet<String>,
    python_version: &str,
) -> bool {
    names.iter().any(|name| match name.as_str() {
        "concurrent.futures.as_completed"
        | "concurrent.futures._base.as_completed"
        | "os.walk"
        | "os.fwalk"
        | "pathlib.Path.walk"
        | "pathlib.Path.glob"
        | "pathlib.Path.rglob" => true,
        "pathlib.Path.iterdir" => !matches!(python_version, "3.13" | "3.14" | "3.15"),
        _ => false,
    })
}

/// Resolve inherited file methods against their concrete receiver. The same
/// stub method can be inherited by both a file and an in-memory buffer.
pub(crate) fn file_alias(
    facade: &crate::facade::StratoTyFacade,
    model: &ty_python_semantic::SemanticModel<'_>,
    expr: &Expr,
    names: &std::collections::BTreeSet<String>,
) -> Option<String> {
    use crate::targets::ResolvedTarget;
    use ty_python_semantic::{HasType, types::TypeDefinition};
    let Expr::Attribute(attr) = expr else {
        return None;
    };
    if !names.iter().any(|name| {
        name.starts_with("_io.") || name.starts_with("io.") || name.starts_with("typing.")
    }) {
        return None;
    }
    let TypeDefinition::StaticClass(class) = attr
        .value
        .inferred_type(model)?
        .definition(model.db(), &model.program_environment())?
    else {
        return None;
    };
    let ResolvedTarget::ExternalQualifiedNames(classes) = facade.definition_target(class) else {
        return None;
    };
    classes
        .iter()
        .find(|receiver| {
            receiver.starts_with("_io.")
                || receiver.starts_with("io.")
                || receiver.starts_with("typing.")
        })
        .map(|receiver| format!("{receiver}.{}", attr.attr))
}

enum NumericFlag {
    Host,
    Service,
}

fn numeric_flag(model: &SemanticModel<'_>, flag: &Expr) -> Option<NumericFlag> {
    match imported_symbol(model, flag, false)?.as_str() {
        "socket.AI_NUMERICHOST" | "_socket.AI_NUMERICHOST" => Some(NumericFlag::Host),
        "socket.AI_NUMERICSERV" | "_socket.AI_NUMERICSERV" => Some(NumericFlag::Service),
        _ => None,
    }
}

/// A numeric host flag disables DNS. A missing service (None), integer port
/// or numeric service flag also rules out a service-name lookup.
pub(crate) fn numeric_address(model: &SemanticModel<'_>, call: &ExprCall) -> bool {
    let Some(flags) = call.arguments.find_argument_value("flags", 5) else {
        return false;
    };
    if let Some(port) = call.arguments.find_argument_value("port", 1)
        && (port.is_none_literal_expr()
            || matches!(port, Expr::NumberLiteral(n) if matches!(n.value, Number::Int(_))))
        && matches!(numeric_flag(model, flags), Some(NumericFlag::Host))
    {
        return true;
    }

    // A module constant often holds both flags. Follow one unambiguous
    // assignment only, resolving its operands where the constant was defined.
    let module;
    let flags = if let Expr::Name(name) = flags {
        let Some(bindings) = model.reaching_definitions(name) else {
            return false;
        };
        let [def] = bindings.definitions() else {
            return false;
        };
        let db = model.db();
        let DefinitionKind::Assignment(assignment) = def.kind(db) else {
            return false;
        };
        if !bindings.identifies_all_bindings()
            || def.file(db) != model.file()
            || assignment.unpack().is_some()
        {
            return false;
        }
        module = parsed_module(db, def.python_file(db)).load(db);
        assignment.value(&module)
    } else {
        flags
    };
    let Expr::BinOp(pair) = flags else {
        return false;
    };
    pair.op == Operator::BitOr
        && matches!(
            (
                numeric_flag(model, &pair.left),
                numeric_flag(model, &pair.right)
            ),
            (Some(NumericFlag::Host), Some(NumericFlag::Service))
                | (Some(NumericFlag::Service), Some(NumericFlag::Host))
        )
}
