//! Record proven predicates on call edges. These are per invocation, so two
//! callers supplying different values never change each other's graph.
use super::SemanticCollector;
use ruff_python_ast::{
    self as ast, CmpOp, Expr, UnaryOp, visitor::source_order::SourceOrderVisitor,
};
use ruff_text_size::Ranged;
use ty_python_core::definition::{Definition, DefinitionKind};
use ty_python_semantic::{HasType, SemanticModel, types::Type};

#[derive(Default)]
pub(super) struct Arguments {
    pub(super) known: Vec<(String, bool)>,
    pub(super) forwarded: Vec<(String, String)>,
}

impl SemanticCollector<'_, '_> {
    /// Follow a copy of an initializer argument through a straight line of
    /// plain field stores. Stop at control flow, calls and possible mutations.
    fn field_parameter(&self, attr: &ast::ExprAttribute) -> Option<String> {
        let db = self.model.db();
        let owner = attr.value.as_name_expr()?;
        let reaching = self.model.reaching_definitions(owner)?;
        let [param] = reaching.definitions() else {
            return None;
        };
        if !param.kind(db).is_parameter_def() || param.file(db) != self.model.file() {
            return None;
        }
        let parsed = self.facade.load_module(self.model.file());
        let init = param.scope(db).node(db).as_function()?.node(&parsed);
        let first = init.parameters.iter_non_variadic_params().next()?;
        if init.name.as_str() != "__init__"
            || first.name().as_str() != owner.id.as_str()
            || self.facade.property_accessor(self.model, attr).is_some()
        {
            return None;
        }
        let test = init.body.iter().position(|stmt| {
            stmt.as_if_stmt()
                .is_some_and(|branch| branch.test.range().contains_range(attr.range()))
        })?;
        for stmt in init.body[..test].iter().rev() {
            let (target, value) = match stmt {
                ast::Stmt::Assign(stmt) if stmt.targets.len() == 1 => {
                    (&stmt.targets[0], &*stmt.value)
                }
                ast::Stmt::AnnAssign(stmt) => (&*stmt.target, stmt.value.as_deref()?),
                _ => return None,
            };
            let target = target.as_attribute_expr()?;
            if target.value.as_name_expr()?.id != owner.id {
                return None;
            }
            if target.attr.as_str() == attr.attr.as_str() {
                let name = value.as_name_expr()?;
                let reaching = self.model.reaching_definitions(name)?;
                let [source] = reaching.definitions() else {
                    return None;
                };
                return (source.scope(db) == param.scope(db) && source.kind(db).is_parameter_def())
                    .then(|| name.id.to_string());
            }
            if !value.is_literal_expr()
                && !value.is_name_expr()
                && !matches!(value, Expr::List(l) if l.elts.is_empty())
                && !matches!(value, Expr::Dict(d) if d.items.is_empty())
            {
                return None;
            }
        }
        None
    }

    fn predicate(&self, expr: &Expr) -> Option<(String, bool)> {
        let (name, suffix, expected) = match expr {
            Expr::Name(_) | Expr::Attribute(_) => (expr, "", true),
            Expr::UnaryOp(op) if op.op == UnaryOp::Not => {
                let (key, value) = self.predicate(&op.operand)?;
                return Some((key, !value));
            }
            Expr::Compare(test) => {
                let [op @ (CmpOp::Is | CmpOp::IsNot)] = test.ops.as_ref() else {
                    return None;
                };
                let [name, Expr::NoneLiteral(_)] = test.operands.as_ref() else {
                    return None;
                };
                (name, " is None", *op == CmpOp::Is)
            }
            _ => return None,
        };
        if let Expr::Attribute(field) = name {
            return Some((
                format!("{}{suffix}", self.field_parameter(field)?),
                expected,
            ));
        }
        let name = name.as_name_expr()?;
        let reaching = self.model.reaching_definitions(name)?;
        let [def] = reaching.definitions() else {
            return None;
        };
        if !def.kind(self.model.db()).is_parameter_def() {
            return None;
        }
        Some((format!("{}{suffix}", name.id), expected))
    }

    /// `TYPE_CHECKING` is false at runtime, while ty computes reachability with it true.
    fn type_checking(&self, expr: &Expr) -> Option<bool> {
        match expr {
            Expr::UnaryOp(op) if op.op == UnaryOp::Not => {
                self.type_checking(&op.operand).map(|x| !x)
            }
            Expr::Name(_) | Expr::Attribute(_)
                if matches!(
                    super::imported_symbol(self.model, expr, false).as_deref(),
                    Some("typing.TYPE_CHECKING" | "typing_extensions.TYPE_CHECKING")
                ) =>
            {
                Some(false)
            }
            _ => None,
        }
    }

    pub(super) fn branch(&mut self, branch: &ast::StmtIf) {
        let base = self.conditions.len();
        let old = self.unreachable;
        for (test, body) in std::iter::once((Some(branch.test.as_ref()), &branch.body)).chain(
            branch
                .elif_else_clauses
                .iter()
                .map(|item| (item.test.as_ref(), &item.body)),
        ) {
            let Some(test) = test else {
                self.visit_body(body);
                break;
            };
            // The synthetic module node models an import, never direct
            // script execution. Still collect any nested async definitions.
            if self.execution_scope.as_deref() == Some("<module>@0")
                && let Expr::Compare(cmp) = test
                && cmp.ops.as_ref() == [CmpOp::Eq]
                && let [Expr::Name(name), Expr::StringLiteral(text)] = cmp.operands.as_ref()
                && name.id.as_str() == "__name__"
                && text.value.to_str() == "__main__"
            {
                let saved = self.execution_scope.take();
                self.visit_body(body);
                self.execution_scope = saved;
                continue;
            }
            if let Some(taken) = self.type_checking(test) {
                self.unreachable = &[];
                if taken {
                    self.visit_body(body);
                    break;
                }
                continue;
            }
            self.implicit(test, "__bool__", test.range());
            self.visit_expr(test);
            if let Expr::BoolOp(op) = test
                && op.op == ast::BoolOp::And
            {
                // Each operand must be true for the body to run. Failure of
                // the conjunction implies nothing about any one operand.
                let len = self.conditions.len();
                for value in &op.values {
                    if let Some(pred) = self.predicate(value) {
                        self.conditions.push(pred);
                    }
                }
                self.visit_body(body);
                self.conditions.truncate(len);
            } else if let Some((key, expected)) = self.predicate(test) {
                self.conditions.push((key.clone(), expected));
                self.visit_body(body);
                self.conditions.pop();
                self.conditions.push((key, !expected));
            } else {
                self.visit_body(body);
            }
        }
        self.conditions.truncate(base);
        self.unreachable = old;
    }

    /// A literal bool/None or a constructed object may settle a simple branch.
    /// Don't use the mere existence of a type annotation to discard a path.
    fn argument_facts(model: &SemanticModel<'_>, name: &str, arg: &Expr, out: &mut Arguments) {
        let is_none = match arg {
            Expr::BooleanLiteral(literal) => {
                out.known.push((name.to_owned(), literal.value));
                false
            }
            Expr::NoneLiteral(_) => {
                out.known.push((name.to_owned(), false));
                true
            }
            Expr::Call(_) if constructed(model, arg) => false,
            Expr::Name(n) => {
                let Some(reaching) = model.reaching_definitions(n) else {
                    return;
                };
                let [def] = reaching.definitions() else {
                    return;
                };
                let db = model.db();
                if def.file(db) != model.file() {
                    return;
                }
                if def.kind(db).is_parameter_def() {
                    out.forwarded.push((name.to_owned(), n.id.to_string()));
                    return;
                }
                let module = ruff_db::parsed::parsed_module(db, def.python_file(db)).load(db);
                if !def
                    .kind(db)
                    .value(&module)
                    .is_some_and(|value| constructed(model, value))
                {
                    return;
                }
                false
            }
            _ if arg.is_literal_expr() => false,
            _ => return,
        };
        out.known.push((format!("{name} is None"), is_none));
    }

    pub(super) fn argument_bindings(
        &self,
        call: &ast::ExprCall,
        def: Option<Definition<'_>>,
    ) -> Arguments {
        let mut out = Arguments::default();
        for kw in &call.arguments.keywords {
            if let Some(name) = &kw.arg {
                Self::argument_facts(self.model, name.as_str(), &kw.value, &mut out);
            }
        }
        let db = self.model.db();
        let ty = call.func.inferred_type(self.model);
        let parsed;
        let f = if let Some(def) = def
            && let DefinitionKind::Function(f) = def.kind(db)
        {
            parsed = self.facade.load_module(def.file(db));
            f.node(&parsed)
        } else if let Some(ty @ Type::ClassLiteral(_)) = ty
            && let Some(ty_python_semantic::types::TypeDefinition::StaticClass(class)) =
                ty.definition(db, &self.model.program_environment())
            && let DefinitionKind::Class(c) = class.kind(db)
        {
            parsed = self.facade.load_module(class.file(db));
            let Some(init) = c
                .node(&parsed)
                .body
                .iter()
                .filter_map(ast::Stmt::as_function_def_stmt)
                .find(|f| f.name.as_str() == "__init__")
            else {
                return out;
            };
            init
        } else {
            return out;
        };
        let bound = matches!(ty, Some(Type::BoundMethod(_) | Type::ClassLiteral(_)));
        let spread = call.arguments.args.iter().any(Expr::is_starred_expr)
            || call.arguments.keywords.iter().any(|kw| kw.arg.is_none());
        let mut positional = call
            .arguments
            .args
            .iter()
            .take_while(|a| !a.is_starred_expr());
        for (index, param) in f
            .parameters
            .iter_non_variadic_params()
            .enumerate()
            .skip(usize::from(bound))
        {
            let name = param.name().as_str();
            if index < f.parameters.posonlyargs.len() + f.parameters.args.len()
                && let Some(arg) = positional.next()
            {
                Self::argument_facts(self.model, name, arg, &mut out);
            } else if !spread
                && call.arguments.find_keyword(name).is_none()
                && let Some(arg) = param.default()
                && arg.is_literal_expr()
            {
                Self::argument_facts(self.model, name, arg, &mut out);
            }
        }
        out
    }
}

// A constructor with a custom __new__ may have a different result type.
fn constructed(model: &SemanticModel<'_>, expr: &Expr) -> bool {
    let Expr::Call(call) = expr else {
        return false;
    };
    matches!(call.func.inferred_type(model), Some(Type::ClassLiteral(_)))
        && matches!(expr.inferred_type(model), Some(ty @ Type::NominalInstance(_)) if !ty.is_none(model.db()))
}
