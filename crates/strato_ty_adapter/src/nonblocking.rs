//! Facts about literal polling arguments. API-specific policy lives in core.

use ruff_python_ast::{Expr, ExprCall, Number};

use crate::targets::CallableParam;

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

/// Filesystem iterators whose traversal starts when consumed. `CPython` 3.13
/// changed `Path.iterdir` to collect entries before returning the iterator.
/// `glob.iglob` can synchronously advance its iterator during setup.
pub(crate) fn lazy_iterator(
    names: &std::collections::BTreeSet<String>,
    python_version: &str,
) -> bool {
    names.iter().any(|name| match name.as_str() {
        "os.walk" | "os.fwalk" | "pathlib.Path.walk" | "pathlib.Path.glob"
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

/// A numeric host flag disables DNS even for invalid IP addresses. A numeric
/// port also avoids a service-name lookup. Resolve flag imports semantically.
pub(crate) fn numeric_address(
    model: &ty_python_semantic::SemanticModel<'_>,
    call: &ExprCall,
) -> bool {
    let Some(Expr::NumberLiteral(port)) = call.arguments.find_argument_value("port", 1) else {
        return false;
    };
    matches!(port.value, Number::Int(_))
        && call
            .arguments
            .find_argument_value("flags", 5)
            .and_then(|flags| crate::facade::imported_symbol(model, flags, false))
            .is_some_and(|name| {
                matches!(
                    name.as_str(),
                    "socket.AI_NUMERICHOST" | "_socket.AI_NUMERICHOST"
                )
            })
}
