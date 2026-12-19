//! Resolve the executed body and callbacks for a *particular* invocation.
//! A callback stored or returned as a value never implies an invocation.
use crate::targets::{CallableParam, SourceLocation};
use ruff_db::parsed::parsed_module;
use ruff_python_ast::{
    Expr, ExprCall, Stmt, StmtFunctionDef,
    visitor::source_order::{SourceOrderVisitor, walk_expr, walk_stmt},
};
use ruff_text_size::{Ranged, TextRange};
use ty_python_core::{
    definition::{Definition, DefinitionKind},
    scope::NodeWithScopeRef,
    semantic_index,
};
use ty_python_semantic::{
    HasType, SemanticModel,
    types::{
        Type, TypeDefinition,
        ide_support::{UnreachableRange, unreachable_ranges},
    },
};

/// How the value of an expression is used. Calling an async or generator
/// function produces a suspended object, whose body runs on consumption.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Use {
    Value,
    Await,
    Iterate,
    Context,
}

pub(super) fn execution(function: &StmtFunctionDef, model: &SemanticModel<'_>) -> Use {
    let index = semantic_index(model.db(), model.program_file());
    if index
        .try_node_scope(NodeWithScopeRef::Function(function))
        .is_some_and(|scope| scope.is_generator_function(index))
    {
        Use::Iterate
    } else if function.is_async {
        Use::Await
    } else {
        Use::Value
    }
}

/// ty merges the reachability ranges and sorts them by start position.
pub(super) fn unreachable(ranges: &[UnreachableRange], site: TextRange) -> bool {
    let i = ranges.partition_point(|r| r.range.end() <= site.start());
    ranges.get(i).is_some_and(|r| r.range.contains_range(site))
}

pub(super) fn callable<'db>(model: &SemanticModel<'db>, expr: &Expr) -> Option<Definition<'db>> {
    if let Some(TypeDefinition::Function(def)) = expr
        .inferred_type(model)
        .and_then(|ty| ty.definition(model.db(), &model.program_environment()))
    {
        return Some(def);
    }
    let name = expr.as_name_expr()?;
    let reaching = model.reaching_definitions(name)?;
    let [def] = reaching.definitions() else {
        return None;
    };
    def.kind(model.db()).is_function_def().then_some(*def)
}

/// Locate all reachable direct invocations of parameters. Use the binding
/// at the point of invocation so reassigning a parameter kills the old target.
pub(super) fn invoked(
    model: &SemanticModel<'_>,
    call: &ExprCall,
    def: Definition<'_>,
    usage: Use,
) -> Vec<(CallableParam, SourceLocation)> {
    let db = model.db();
    let DefinitionKind::Function(f) = def.kind(db) else {
        return Vec::new();
    };
    let parsed = parsed_module(db, def.python_file(db)).load(db);
    let function = f.node(&parsed);
    let method = matches!(call.func.inferred_type(model), Some(Type::BoundMethod(_)));
    let mut visitor = Invocations {
        caller: model,
        model: SemanticModel::new(db, def.program_file(db)),
        return_usage: if function.is_async { Use::Value } else { usage },
        function,
        call,
        method,
        hits: Vec::new(),
        unreachable: unreachable_ranges(db, def.program_file(db)),
    };
    visitor.visit_body(&function.body);
    visitor.hits
}

struct Invocations<'a, 'db> {
    caller: &'a SemanticModel<'db>,
    model: SemanticModel<'db>,
    return_usage: Use,
    function: &'a StmtFunctionDef,
    call: &'a ExprCall,
    method: bool,
    hits: Vec<(CallableParam, SourceLocation)>,
    unreachable: &'db [UnreachableRange],
}

impl Invocations<'_, '_> {
    fn parameter(&self, inner: &ExprCall, usage: Use) -> Option<CallableParam> {
        let callback = inner.func.as_name_expr()?;
        let reaching = self.model.reaching_definitions(callback)?;
        let [def] = reaching.definitions() else {
            return None;
        };
        if !def.kind(self.model.db()).is_parameter_def() {
            return None;
        }
        let params = &self.function.parameters;
        let name = callback.id.as_str();
        let index = params.index(name)?;
        let (param, actual) = if index >= params.posonlyargs.len()
            && let Some(kw) = self.call.arguments.find_keyword(name)
        {
            (CallableParam::Keyword(name.to_owned()), &kw.value)
        } else if index < params.posonlyargs.len() + params.args.len()
            && let Some(pos) = index.checked_sub(usize::from(self.method))
            && let Some(actual) = self.call.arguments.find_positional(pos)
        {
            (CallableParam::Position(pos as u64), actual)
        } else {
            // Missing actuals can bind a callable default resolved in the
            // callee's defining scope. The caller records only proven defaults.
            return Some(CallableParam::Keyword(name.to_string()));
        };
        // A forwarded callback can itself produce suspended work.
        let db = self.caller.db();
        if let Some(def) = callable(self.caller, actual)
            && let DefinitionKind::Function(f) = def.kind(db)
        {
            let parsed = parsed_module(db, def.python_file(db)).load(db);
            let required = execution(
                f.node(&parsed),
                &SemanticModel::new(db, def.program_file(db)),
            );
            if required != Use::Value && required != usage {
                return None;
            }
        }
        Some(param)
    }

    fn invoke(&mut self, expr: &Expr, usage: Use) {
        if let Expr::Call(inner) = expr {
            if let Some(param) = self.parameter(inner, usage) {
                self.hits
                    .push((param, SourceLocation::from_range(inner.range())));
            }
            walk_expr(self, expr);
        } else {
            self.visit_expr(expr);
        }
    }
}

impl<'a> SourceOrderVisitor<'a> for Invocations<'_, '_> {
    fn visit_stmt(&mut self, stmt: &'a Stmt) {
        if !matches!(stmt, Stmt::FunctionDef(_) | Stmt::ClassDef(_))
            && !unreachable(self.unreachable, stmt.range())
        {
            if let Stmt::Return(ret) = stmt
                && let Some(value) = &ret.value
            {
                self.invoke(value, self.return_usage);
            } else {
                walk_stmt(self, stmt);
            }
        }
    }
    fn visit_expr(&mut self, expr: &'a Expr) {
        if matches!(expr, Expr::Lambda(_) | Expr::Generator(_))
            || unreachable(self.unreachable, expr.range())
        {
            return;
        }
        match expr {
            Expr::Call(_) => self.invoke(expr, Use::Value),
            Expr::Await(awaited) => self.invoke(&awaited.value, Use::Await),
            _ => walk_expr(self, expr),
        }
    }
}

/// Recover the common pattern in which a decorator returns a named local
/// function. Only follow an unconditional final return of a single binding.
/// A decorator that merely returns its argument contributes no call-time edge.
pub(super) fn returned_wrapper<'db>(
    model: &SemanticModel<'db>,
    decorator: &Expr,
) -> Option<(Definition<'db>, bool)> {
    if decorator.is_call_expr() {
        return None;
    }
    let def = callable(model, decorator)?;
    let db = model.db();
    let DefinitionKind::Function(f) = def.kind(db) else {
        return None;
    };
    let module = parsed_module(db, def.python_file(db)).load(db);
    let function = f.node(&module);
    let (last, prefix) = function.body.split_last()?;
    if !prefix
        .iter()
        .all(|stmt| matches!(stmt, Stmt::FunctionDef(_) | Stmt::Expr(_) | Stmt::Assign(_)))
    {
        return None;
    }
    let arg = function.parameters.iter_non_variadic_params().next()?;
    let returned = last.as_return_stmt()?.value.as_ref()?.as_name_expr()?;
    let decorator_model = SemanticModel::new(db, def.program_file(db));
    let reaching = decorator_model.reaching_definitions(returned)?;
    let [wrapper] = reaching.definitions() else {
        return None;
    };
    let DefinitionKind::Function(inner) = wrapper.kind(db) else {
        return None;
    };
    if wrapper.file(db) != def.file(db) {
        return None;
    }
    let inner = inner.node(&module);
    if !function.range().contains_range(inner.range()) {
        return None;
    }
    let forwards = ruff_python_ast::helpers::any_over_body(&inner.body, |expr| {
        let Expr::Call(call) = expr else { return false };
        let Some(name) = call.func.as_name_expr() else {
            return false;
        };
        if name.id.as_str() != arg.parameter.name.as_str() {
            return false;
        }
        let Some(reaching) = decorator_model.reaching_definitions(name) else {
            return false;
        };
        let [binding] = reaching.definitions() else {
            return false;
        };
        binding.kind(db).is_parameter_def()
            && binding.kind(db).target_range(&module) == arg.parameter.name.range()
    });
    Some((*wrapper, forwards))
}
