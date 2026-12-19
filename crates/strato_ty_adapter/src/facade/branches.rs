//! Record proven predicates on call edges. These are per invocation, so two
//! callers supplying different values never change each other's graph.
pub(super) mod classes;

use super::{ParsedModuleRef, SemanticCollector};
use crate::predicates;
use ruff_python_ast::{
    self as ast, CmpOp, Expr, UnaryOp, visitor::source_order::SourceOrderVisitor,
};
use ruff_text_size::Ranged;
use ty_python_core::definition::{Definition, DefinitionKind};
use ty_python_semantic::{HasType, SemanticModel, types::Type};

#[derive(Default, Debug, Clone, PartialEq, Eq)]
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
            Expr::Call(call) => return Some((classes::predicate(self, call)?, true)),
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

    fn visit_arm(&mut self, body: &[ast::Stmt]) {
        // Changes on a path that cannot fall through do not invalidate
        // the bindings at the next sibling statement.
        let saved = matches!(
            body.last(),
            Some(ast::Stmt::Return(_) | ast::Stmt::Raise(_))
        )
        .then(|| self.objects.clone());
        self.visit_body(body);
        if let Some(previous) = saved {
            self.objects = previous;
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
                self.visit_arm(body);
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
                self.visit_arm(body);
                self.execution_scope = saved;
                continue;
            }
            if let Some(taken) = self.type_checking(test) {
                self.unreachable = &[];
                if taken {
                    self.visit_arm(body);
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
                self.visit_arm(body);
                self.conditions.truncate(len);
            } else if let Some((key, expected)) = self.predicate(test) {
                self.conditions.push((key.clone(), expected));
                self.visit_arm(body);
                self.conditions.pop();
                self.conditions.push((key, !expected));
            } else {
                self.visit_arm(body);
            }
        }
        self.conditions.truncate(base);
        self.unreachable = old;

        // Successful completion of the first arm cannot fall through
        // a terminal statement. Any following sibling requires a false test.
        if matches!(
            branch.body.last(),
            Some(
                ast::Stmt::Return(_)
                    | ast::Stmt::Raise(_)
                    | ast::Stmt::Continue(_)
                    | ast::Stmt::Break(_)
            )
        ) && let Some((key, expected)) = self.predicate(&branch.test)
            && predicates::stable_guard(&key)
        {
            self.conditions.push((key, !expected));
        }
    }

    /// Resolve a chain of direct local copies back to a parameter or value.
    /// A unique reaching definition is required at each hop. Reject closures,
    /// unpacking, type mutation and cycles instead of guessing a binding.
    pub(super) fn origin<'a>(
        &self,
        module: &'a ParsedModuleRef,
        arg: &'a Expr,
    ) -> Option<&'a Expr> {
        let db = self.model.db();
        let scope = self.model.scope(arg.into())?;
        let mut expr = arg;
        for depth in 0..32 {
            let Expr::Name(n) = expr else {
                return Some(expr);
            };
            let reaching = self.model.reaching_definitions(n)?;
            let [def] = reaching.definitions() else {
                return None;
            };
            if def.file(db) != self.model.file() || def.scope(db).file_scope_id(db) != scope {
                return None;
            }
            if depth == 0 {
                let function = def.scope(db).node(db).as_function()?.node(module);
                if self.source[function.range()].contains("__class__") {
                    return None;
                }
            }
            if def.kind(db).is_parameter_def() {
                return Some(expr);
            }
            if let DefinitionKind::Assignment(assign) = def.kind(db)
                && assign.unpack().is_some()
            {
                return None;
            }
            expr = def.kind(db).value(module)?;
        }
        None
    }

    pub(super) fn argument_facts(&self, name: &str, arg: &Expr, out: &mut Arguments) {
        if let Some(value) = self.object(arg) {
            value.bind(name, out);
            return;
        }
        if !arg.is_name_expr() {
            self.value_facts(name, arg, out);
            return;
        }
        let module = self.facade.load_module(self.model.file());
        match self.origin(&module, arg) {
            Some(Expr::Name(n)) => out.forwarded.push((name.to_owned(), n.id.to_string())),
            Some(value) => self.value_facts(name, value, out),
            None => {}
        }
    }

    pub(super) fn value_facts(&self, name: &str, arg: &Expr, out: &mut Arguments) {
        if let Some(classes) =
            classes::literal(arg).or_else(|| classes::constructor(self.model, arg))
        {
            out.known.push(predicates::concrete(name, &classes));
        }
        let is_none = match arg {
            Expr::BooleanLiteral(literal) => {
                out.known.push((name.to_owned(), literal.value));
                false
            }
            Expr::NoneLiteral(_) => {
                out.known.push((name.to_owned(), false));
                true
            }
            Expr::Call(_) if constructed(self.model, arg) => false,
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
                self.argument_facts(name.as_str(), &kw.value, &mut out);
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
        // An explicit instance access can bind self. Never infer a concrete
        // receiver from a method declaration alone, since subclasses inherit it.
        if matches!(ty, Some(Type::BoundMethod(_)))
            && f.decorator_list.is_empty()
            && let Expr::Attribute(attr) = &*call.func
            && let Some(receiver) = f.parameters.iter_non_variadic_params().next()
        {
            self.argument_facts(receiver.name().as_str(), &attr.value, &mut out);
        }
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
                self.argument_facts(name, arg, &mut out);
            } else if !spread
                && call.arguments.find_keyword(name).is_none()
                && let Some(arg) = param.default()
                && arg.is_literal_expr()
            {
                self.argument_facts(name, arg, &mut out);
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
