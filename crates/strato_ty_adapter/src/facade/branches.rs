//! Record proven predicates on call edges. These are per invocation, so two
//! callers supplying different values never change each other's graph.
pub(super) mod classes;
mod keywords;
mod properties;
pub(super) mod threads;

use super::{ParsedModuleRef, SemanticCollector};
use crate::{callbacks::Use, predicates};
use ruff_python_ast::{
    self as ast, CmpOp, Expr, UnaryOp, visitor::source_order::SourceOrderVisitor,
};
use ruff_text_size::Ranged;
use ty_python_core::definition::{Definition, DefinitionKind};
use ty_python_core::scope::NodeWithScopeKind;
use ty_python_semantic::{HasType, SemanticModel, types::Type};

#[derive(Default, Debug, Clone, PartialEq, Eq)]
pub(super) struct Arguments {
    pub(super) known: Vec<(String, bool)>,
    pub(super) forwarded: Vec<(String, String)>,
}

/// `TYPE_CHECKING` is false at runtime, while ty computes reachability with it true.
pub(super) fn type_checking(model: &SemanticModel<'_>, expr: &Expr) -> Option<bool> {
    match expr {
        Expr::UnaryOp(op) if op.op == UnaryOp::Not => type_checking(model, &op.operand).map(|x| !x),
        Expr::Name(_) | Expr::Attribute(_)
            if matches!(
                super::imported_symbol(model, expr, false).as_deref(),
                Some("typing.TYPE_CHECKING" | "typing_extensions.TYPE_CHECKING")
            ) =>
        {
            Some(false)
        }
        _ => None,
    }
}

// A read such as client.__class__.__name__ does not invalidate unrelated
// parameters. Check for stores once per function, before collecting facts.
pub(super) fn changes_class(function: &ast::StmtFunctionDef, source: &str) -> bool {
    #[derive(Default)]
    struct Mutation(bool);
    impl<'a> SourceOrderVisitor<'a> for Mutation {
        fn visit_expr(&mut self, expr: &'a Expr) {
            self.0 |= matches!(expr, Expr::Attribute(a) if a.attr.as_str() == "__class__" && a.ctx != ast::ExprContext::Load)
                || matches!(expr, Expr::StringLiteral(s) if s.value.to_str() == "__class__");
            if !self.0 {
                ast::visitor::source_order::walk_expr(self, expr);
            }
        }
    }
    if !source[function.range()].contains("__class__") {
        return false;
    }
    let mut mutation = Mutation::default();
    mutation.visit_body(&function.body);
    mutation.0
}

impl SemanticCollector<'_, '_> {
    pub(super) fn only_running_loop_probe(&self, body: &[ast::Stmt]) -> bool {
        let value = match body {
            [ast::Stmt::Assign(assign)] if matches!(assign.targets.as_slice(), [Expr::Name(_)]) => {
                &assign.value
            }
            [ast::Stmt::Expr(stmt)] => &stmt.value,
            _ => return false,
        };
        matches!(value.as_ref(), Expr::Call(call)
            if call.arguments.is_empty()
            && matches!(self.facade.reference(self.model, &call.func),
                super::ResolvedTarget::ExternalQualifiedNames(names)
                if names.len() == 1 && names.contains("asyncio.get_running_loop")))
    }

    fn predicate(&self, expr: &Expr) -> Option<(String, bool)> {
        let (name, suffix, expected) = match expr {
            Expr::Name(_) | Expr::Attribute(_) => (expr, "", true),
            Expr::Call(call) => {
                if let Some((receiver, suffix)) = prefix_test(call) {
                    return Some((format!("{}{suffix}", self.parameter_path(receiver)?), true));
                }
                return Some((classes::predicate(self, call)?, true));
            }
            Expr::Compare(test) => {
                let [op @ (CmpOp::Is | CmpOp::IsNot | CmpOp::Eq | CmpOp::NotEq)] =
                    test.ops.as_ref()
                else {
                    return None;
                };
                let [name, literal] = test.operands.as_ref() else {
                    return None;
                };
                if matches!(op, CmpOp::Eq | CmpOp::NotEq) {
                    if self.thread_apis
                        && let Some(key) = threads::guard(self, name, literal)
                    {
                        return Some((key, *op == CmpOp::Eq));
                    }
                    let (name, value) = if let Some(val) = scalar(literal) {
                        (name, val)
                    } else {
                        (literal, scalar(name)?)
                    };
                    return Some((
                        format!("{} equals {value}", self.parameter_path(name)?),
                        *op == CmpOp::Eq,
                    ));
                }
                if let Expr::Call(call) = name {
                    let key = classes::exact_test(self, call, literal)?;
                    return Some((key, *op == CmpOp::Is));
                }
                let suffix = match literal {
                    Expr::NoneLiteral(_) => " is None",
                    Expr::BooleanLiteral(b) if b.value => " is True",
                    Expr::BooleanLiteral(_) => " is False",
                    _ => return None,
                };
                (name, suffix, *op == CmpOp::Is)
            }
            _ => return None,
        };
        // Parameter paths already track straight-line copies into fields,
        // including scoped invalidation when the receiver is mutated.
        let key = self
            .parameter_path(name)
            .or_else(|| {
                (suffix == " is None")
                    .then(|| self.optional_path(name))
                    .flatten()
            })
            .or_else(|| {
                // A closure reads the outer argument only when ty identifies
                // that parameter as its sole reaching definition.
                let def = self.local_definition(name)?;
                let db = self.model.db();
                let scope = def.scope(db);
                if self.model.scope(name.into()) == Some(scope.file_scope_id(db)) {
                    if !suffix.is_empty() {
                        return None;
                    }
                    let module = self.facade.load_module(self.model.file());
                    return keywords::pop_key(def.kind(db).value(&module)?.as_call_expr()?);
                }
                if !def.kind(db).is_parameter_def() {
                    return None;
                }
                let module = self.facade.load_module(self.model.file());
                let outer = scope.node(db).as_function()?.node(&module);
                Some(format!(
                    "<{}>{}",
                    u32::from(outer.start()),
                    name.as_name_expr()?.id
                ))
            })?;
        Some((format!("{key}{suffix}"), expected))
    }

    // A sequence of guarded clears cannot turn a missing argument into
    // a present one. Nor can a fallback evaluated only when it was True.
    // This is a necessary condition, never a guarantee that the arm runs.
    fn cleared_parameter(
        &self,
        name: &ast::ExprName,
        definitions: &[Definition<'_>],
        suffix: &str,
    ) -> bool {
        let db = self.model.db();
        let module = self.facade.load_module(self.model.file());
        let mut parameter = false;
        for def in definitions {
            if def.file(db) != self.model.file()
                || self.model.scope(name.into()) != Some(def.scope(db).file_scope_id(db))
            {
                return false;
            }
            match def.kind(db) {
                kind if kind.is_parameter_def() => parameter = true,
                DefinitionKind::Assignment(assign) if assign.unpack().is_none() => {
                    if assign.value(&module).is_none_literal_expr() {
                        continue;
                    }
                    let guards = self
                        .objects
                        .conditional_writes
                        .get(&assign.target(&module).start());
                    if suffix != " is None"
                        || !guards
                            .is_some_and(|g| g.contains(&(format!("{} is True", name.id), true)))
                    {
                        return false;
                    }
                }
                _ => return false,
            }
        }
        parameter
    }

    // After "if guard: x = ...", a later test of x can only pass if
    // the old value passed or the assignment could execute. Use ty's
    // reaching definitions so that loops and other rebindings stay unknown.
    fn after_write(
        &self,
        test: &Expr,
        positive: &mut Vec<(String, bool)>,
        negative: &mut Vec<(String, bool)>,
    ) {
        let (name, suffix, expected) = match test {
            Expr::Name(_) => (test, String::new(), true),
            Expr::Call(call) => {
                let Some((name, suffix)) = prefix_test(call) else {
                    return;
                };
                (name, suffix, true)
            }
            Expr::Compare(cmp)
                if matches!(cmp.operands.as_ref(), [_, Expr::BooleanLiteral(b)] if b.value)
                    && matches!(cmp.ops.as_ref(), [CmpOp::Is | CmpOp::IsNot]) =>
            {
                (&cmp.operands[0], " is True".into(), cmp.ops[0] == CmpOp::Is)
            }
            Expr::Compare(cmp)
                if matches!(cmp.operands.as_ref(), [_, Expr::NoneLiteral(_)])
                    && matches!(cmp.ops.as_ref(), [CmpOp::Is | CmpOp::IsNot]) =>
            {
                (&cmp.operands[0], " is None".into(), cmp.ops[0] == CmpOp::Is)
            }
            _ => return,
        };
        let Some(n) = name.as_name_expr() else { return };
        let Some(reaching) = self.model.reaching_definitions(n) else {
            return;
        };
        if reaching.definitions().len() > 1
            && reaching.identifies_all_bindings()
            && matches!(suffix.as_str(), " is True" | " is None")
            && self.cleared_parameter(n, reaching.definitions(), &suffix)
        {
            let value = suffix == " is True";
            let arm = if value == expected {
                &mut *positive
            } else {
                &mut *negative
            };
            arm.push((format!("{}{suffix}", n.id), value));
            arm.push(predicates::opaque());
        }
        let [a, b] = reaching.definitions() else {
            return;
        };
        let db = self.model.db();
        if self.objects.type_mutation
            || a.scope(db) != b.scope(db)
            || a.file(db) != self.model.file()
            || self.model.scope(name.into()) != Some(a.scope(db).file_scope_id(db))
        {
            return;
        }
        let module = self.facade.load_module(self.model.file());
        for (write, original) in [(a, b), (b, a)] {
            let DefinitionKind::Assignment(assign) = write.kind(db) else {
                continue;
            };
            let Some(guards) = self
                .objects
                .conditional_writes
                .get(&assign.target(&module).start())
            else {
                continue;
            };
            let path = match original.kind(db) {
                kind if kind.is_parameter_def() => n.id.to_string(),
                DefinitionKind::Assignment(old)
                    if old.unpack().is_none()
                        && old.target(&module).start() < assign.target(&module).start() =>
                {
                    let Some(path) = self.parameter_path(old.value(&module)) else {
                        return;
                    };
                    path
                }
                _ => return,
            };
            let original_test = predicates::stable_guard(&format!("{path}{suffix}"));
            for guard in guards {
                if !guard.0.starts_with(' ') {
                    // Either the pre-assignment value explains this outcome,
                    // or the guarded write may have changed the value.
                    for (facts, value) in [(&mut *positive, expected), (&mut *negative, !expected)]
                    {
                        facts.push(predicates::any(&[
                            (original_test.clone(), value),
                            (predicates::stable_guard(&guard.0), guard.1),
                        ]));
                    }
                }
            }
            return;
        }
    }

    // A true conjunction or a false disjunction constrains every operand.
    // The opposite side needs a disjunction of the operand conditions.
    fn branch_facts(
        &self,
        test: &Expr,
        positive: &mut Vec<(String, bool)>,
        negative: &mut Vec<(String, bool)>,
    ) {
        let pos = positive.len();
        let neg = negative.len();
        match test {
            Expr::UnaryOp(op) if op.op == UnaryOp::Not => {
                self.branch_facts(&op.operand, negative, positive);
            }
            Expr::BoolOp(op) => {
                let and = op.op == ast::BoolOp::And;
                let mut simple = true;
                for operand in &op.values {
                    let (p, n) = (positive.len(), negative.len());
                    self.branch_facts(operand, positive, negative);
                    simple &= if and {
                        negative.len() == n + 1 && !negative[n].0.starts_with(" any ")
                    } else {
                        positive.len() == p + 1 && !positive[p].0.starts_with(" any ")
                    };
                }
                let (terms, start) = if and {
                    (&mut *negative, neg)
                } else {
                    (&mut *positive, pos)
                };
                let alternative = simple.then(|| predicates::any(&terms[start..]));
                terms.truncate(start);
                terms.extend(alternative);
            }
            Expr::Attribute(attr) if self.facade.property_accessor(self.model, attr).is_some() => {
                if let Some(key) = properties::predicate(self, attr) {
                    positive.push((key, true));
                    // The backing field is necessary for this getter, but it
                    // may additionally check other values before returning.
                    positive.push(predicates::opaque());
                }
            }
            _ => {
                if let Some((key, expected)) = self.predicate(test) {
                    positive.push((key.clone(), expected));
                    negative.push((key, !expected));
                } else if let Expr::Compare(cmp) = test
                    && cmp.ops.as_ref() == [CmpOp::In]
                    && let [operand, Expr::Tuple(tuple)] = cmp.operands.as_ref()
                    && let Some(path) = self.parameter_path(operand)
                    && let Some(values) = tuple.elts.iter().map(scalar).collect::<Option<Vec<_>>>()
                    && !values.is_empty()
                {
                    let terms = values
                        .into_iter()
                        .map(|v| (format!("{path} equals {v}"), true))
                        .collect::<Vec<_>>();
                    positive.push(predicates::any(&terms));
                    negative.extend(terms.into_iter().map(|(key, _)| (key, false)));
                } else if !self.objects.conditional_writes.is_empty() {
                    self.after_write(test, positive, negative);
                }
            }
        }
        // Complex disjunctions may still have no representable facts.
        // Keep these branches reachable without silently certifying them.
        if positive.len() == pos && literal_truth(test) != Some(true) {
            positive.push(predicates::opaque());
        }
        if negative.len() == neg && literal_truth(test) != Some(false) {
            negative.push(predicates::opaque());
        }
    }

    // Preserve how each arm's value is consumed. In particular, awaiting
    // a conditional does not await both possible coroutines on every path.
    pub(super) fn conditional(&mut self, branch: &ast::ExprIf, usage: Use) {
        self.implicit(&branch.test, "__bool__", branch.test.range());
        self.visit_expr(&branch.test);
        let mut positive = Vec::new();
        let mut negative = Vec::new();
        self.branch_facts(&branch.test, &mut positive, &mut negative);
        let base = self.conditions.len();
        for (facts, arm) in [(positive, &branch.body), (negative, &branch.orelse)] {
            self.conditions.extend(facts);
            if usage == Use::Value {
                self.visit_expr(arm);
            } else {
                self.consume(arm, usage);
            }
            self.conditions.truncate(base);
        }
    }

    // Every prior operand must be truthy for AND, or falsy for OR, before
    // Python evaluates the next one. Discard the constraints after the value.
    pub(super) fn short_circuit(&mut self, op: &ast::ExprBoolOp) {
        let Some((last, prefix)) = op.values.split_last() else {
            return;
        };
        let base = self.conditions.len();
        for operand in prefix {
            self.implicit(operand, "__bool__", operand.range());
            self.visit_expr(operand);
            let mut positive = Vec::new();
            let mut negative = Vec::new();
            self.branch_facts(operand, &mut positive, &mut negative);
            self.conditions.extend(if op.op == ast::BoolOp::And {
                positive
            } else {
                negative
            });
        }
        self.visit_expr(last);
        self.conditions.truncate(base);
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
        let mut terminal_prefix = true;
        let mut fallthrough = Vec::new();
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
            if let Some(taken) = type_checking(self.model, test) {
                self.unreachable = &[];
                if taken {
                    self.visit_arm(body);
                    break;
                }
                continue;
            }
            self.implicit(test, "__bool__", test.range());
            self.visit_expr(test);
            let mut positive = Vec::new();
            let mut negative = Vec::new();
            self.branch_facts(test, &mut positive, &mut negative);
            if self.objects.depth == 1
                && let [ast::Stmt::Assign(assign)] = body.as_slice()
                && let [Expr::Name(target)] = assign.targets.as_slice()
            {
                self.objects
                    .conditional_writes
                    .insert(target.start(), positive.clone());
            }
            let len = self.conditions.len();
            self.conditions.extend(positive);
            self.visit_arm(body);
            self.conditions.truncate(len);

            // An elif constrains later siblings only if all previous arms
            // also terminate. Capture its facts before a later arm mutates state.
            terminal_prefix &= matches!(
                body.last(),
                Some(
                    ast::Stmt::Return(_)
                        | ast::Stmt::Raise(_)
                        | ast::Stmt::Continue(_)
                        | ast::Stmt::Break(_)
                )
            );
            if terminal_prefix {
                fallthrough.extend(
                    negative
                        .iter()
                        .map(|(key, val)| (predicates::stable_guard(key), *val)),
                );
            }
            self.conditions.extend(negative);
        }
        self.conditions.truncate(base);
        self.conditions.extend(fallthrough);
        self.unreachable = old;
    }

    /// Resolve a chain of direct local copies back to a parameter or value.
    /// A unique reaching definition is required at each hop. Reject closures,
    /// unpacking, type mutation and cycles instead of guessing a binding.
    pub(super) fn origin<'a>(
        &self,
        module: &'a ParsedModuleRef,
        arg: &'a Expr,
    ) -> Option<&'a Expr> {
        if self.objects.type_mutation && arg.is_name_expr() {
            return None;
        }
        let db = self.model.db();
        let mut scope = self.model.scope(arg.into())?;
        // Eager comprehensions execute in this invocation. Only look through
        // their implicit scopes, never through a delayed generator or closure.
        // A loop variable's own definition still fails the scope check below.
        loop {
            let current = scope.to_scope_id(db, self.model.program_file());
            if !matches!(
                current.node(db),
                NodeWithScopeKind::ListComprehension(_)
                    | NodeWithScopeKind::SetComprehension(_)
                    | NodeWithScopeKind::DictComprehension(_)
            ) {
                break;
            }
            scope = current.scope(db).parent()?;
        }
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
                def.scope(db).node(db).as_function()?;
            }
            if def.kind(db).is_parameter_def() {
                return Some(expr);
            }
            // Only known synchronous file factories have a self-returning
            // context protocol here. Never assume this of an arbitrary manager.
            if let DefinitionKind::WithItem(item) = def.kind(db)
                && !item.is_async()
                && item.target(module).is_name_expr()
                && let Expr::Call(open) = item.context_expr(module)
                && self.file_open_mode(open).is_some()
            {
                return Some(item.context_expr(module));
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

    // Module-level constructions are shared across calls. A function-local
    // allocation or a type annotation alone does not prove this.
    pub(super) fn module_object(&self, expr: &Expr) -> bool {
        let db = self.model.db();
        self.local_definition(expr).is_some_and(|def| {
            def.scope(db).file_scope_id(db).is_global()
                && def
                    .kind(db)
                    .value(&self.facade.load_module(self.model.file()))
                    .is_some_and(Expr::is_call_expr)
        })
    }

    pub(super) fn argument_facts(&self, name: &str, arg: &Expr, out: &mut Arguments) {
        if let Expr::UnaryOp(op) = arg
            && op.op == UnaryOp::Not
            && let Some(source) = self.parameter_path(&op.operand)
        {
            out.forwarded.push((name.to_owned(), format!("!{source}")));
            return;
        }
        if !arg.is_name_expr() {
            if let Some(value) = self.object(arg) {
                value.bind(name, out);
            } else {
                self.value_facts(name, arg, out);
            }
            return;
        }
        let module = self.facade.load_module(self.model.file());
        let origin = self.origin(&module, arg);
        if let Some(expr) = origin
            && let Some(value) = self.object_from_origin(expr, 0)
        {
            value.bind(name, out);
            scalar_facts(name, expr, out);
            return;
        }
        match origin {
            Some(Expr::Name(n)) => out.forwarded.push((name.to_owned(), n.id.to_string())),
            Some(Expr::Call(c)) if !self.raw_tables.is_empty() && self.raw_file_lookup(c) => {
                out.known.push(predicates::evidence(name, "raw file"));
            }
            Some(value) => self.value_facts(name, value, out),
            None if self.module_object(arg) => out.known.push(predicates::evidence(name, "shared")),
            None => {}
        }
    }

    pub(super) fn value_facts(&self, name: &str, arg: &Expr, out: &mut Arguments) {
        if self.thread_apis
            && let Some(key) = threads::argument(self, name, arg)
        {
            out.known.push((key, true));
        }
        scalar_facts(name, arg, out);
        let classes = classes::literal(arg).or_else(|| classes::constructor(self.model, arg));
        if let Some(classes) = &classes {
            out.known.push(predicates::concrete(name, classes));
        }
        if let Some(truth) = literal_truth(arg) {
            out.known.push((format!("{name} truth"), truth));
        }
        if arg.is_literal_expr() || classes.is_some() || constructed(self.model, arg) {
            out.known
                .push((format!("{name} is None"), arg.is_none_literal_expr()));
        }
    }

    // A functools cache is a descriptor at runtime, even when ty
    // exposes the wrapper rather than a bound method. The first
    // explicit argument belongs after self, never in its place.
    fn cached_method(
        &self,
        call: &ast::ExprCall,
        f: &ast::StmtFunctionDef,
        def: Option<Definition<'_>>,
    ) -> bool {
        let db = self.model.db();
        if let [decorator] = f.decorator_list.as_slice()
            && let Some(def) = def
            && matches!(call.func.as_ref(), Expr::Attribute(a)
                if a.value.as_name_expr().is_some_and(|n| n.id == "self"))
        {
            let model = SemanticModel::new(db, def.program_file(db));
            let d = &decorator.expression;
            let func = d.as_call_expr().map_or(d, |c| &*c.func);
            matches!(
                super::imported_symbol(&model, func, false).as_deref(),
                Some("functools.lru_cache" | "functools.cache")
            )
        } else {
            false
        }
    }

    fn bind_receiver(
        &self,
        call: &ast::ExprCall,
        f: &ast::StmtFunctionDef,
        def: Option<Definition<'_>>,
        out: &mut Arguments,
    ) {
        if let Expr::Attribute(attr) = &*call.func
            && let Some(receiver) = f.parameters.iter_non_variadic_params().next()
        {
            let name = receiver.name().as_str();
            let before = (out.known.len(), out.forwarded.len());
            self.argument_facts(name, &attr.value, out);
            self.forward_optional(&attr.value, name, out);
            if attr.attr.as_str() == "read"
                && def.is_some_and(|method| self.chunked_reader(attr, method).is_some())
            {
                out.known.push(predicates::evidence(
                    &format!("{name}._raw"),
                    "chunked reader",
                ));
            }
            if before.1 == out.forwarded.len()
                && !out.known[before.0..]
                    .iter()
                    .any(|(key, _)| predicates::exact(key).is_some())
                && let Some(method) = def
                && self
                    .facade
                    .project
                    .contains_raw_file(method.file(self.model.db()))
                && let Some(class) = classes::inherited_receiver(self, &attr.value, method)
            {
                out.known.push(predicates::dispatch_class(name, &class));
            }
        }
    }

    pub(super) fn argument_bindings(
        &self,
        call: &ast::ExprCall,
        def: Option<Definition<'_>>,
        ty: Option<Type<'_>>,
    ) -> Arguments {
        let mut out = Arguments::default();
        for kw in &call.arguments.keywords {
            if let Some(name) = &kw.arg {
                self.argument_facts(name.as_str(), &kw.value, &mut out);
            }
        }
        let db = self.model.db();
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
            // A base initializer called via super() can observe an overridden
            // property. Only direct construction certifies the getter here.
            let owner = classes::class_key(class.file(db).path(db).as_ref(), c.node(&parsed));
            out.known.push((predicates::initializer(&owner), true));
            init
        } else {
            return out;
        };
        let cached = self.cached_method(call, f, def);
        let bound = cached || matches!(ty, Some(Type::BoundMethod(_) | Type::ClassLiteral(_)));
        // An explicit instance access can bind self. Never infer a concrete
        // receiver from a method declaration alone, since subclasses inherit it.
        if cached || (matches!(ty, Some(Type::BoundMethod(_))) && f.decorator_list.is_empty()) {
            self.bind_receiver(call, f, def, &mut out);
        }
        if call.arguments.keywords.iter().any(|kw| kw.arg.is_none())
            && def.is_some_and(|d| self.facade.project.contains_raw_file(d.file(db)))
        {
            self.forward_keywords(call, f, &mut out);
        }
        let spread = call.arguments.args.iter().any(Expr::is_starred_expr)
            || call.arguments.keywords.iter().any(|kw| kw.arg.is_none());
        if !spread && f.decorator_list.is_empty() {
            keywords::pop_defaults(call, f, &mut out);
        }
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
            {
                if arg.is_literal_expr() {
                    self.value_facts(name, arg, &mut out);
                } else if let Some(def) = def
                    && matches!(arg, Expr::Name(_) | Expr::Call(_))
                    && def.kind(db).is_function_def()
                    && self.facade.project.contains_raw_file(def.file(db))
                    && object_default(&SemanticModel::new(db, def.program_file(db)), arg)
                {
                    // An object() sentinel cannot equal any supported scalar.
                    out.known.push((format!("{name} equals <object>"), true));
                }
            }
        }
        if !spread
            && f.name.as_str() == "__init__"
            && let Some(def) = def.or_else(|| classes::definition(self.model, &call.func))
            && self.facade.project.contains_raw_file(def.file(db))
        {
            self.empty_mapping_defaults(def, call, f, &mut out);
        }
        out
    }

    // A callback in a comprehension over an omitted empty mapping cannot
    // mutate the receiver. Supply this extra condition only for a unique,
    // local empty dictionary default. Never infer emptiness from its name.
    fn empty_mapping_defaults(
        &self,
        def: Definition<'_>,
        call: &ast::ExprCall,
        f: &ast::StmtFunctionDef,
        out: &mut Arguments,
    ) {
        let db = self.model.db();
        let model = SemanticModel::new(db, def.program_file(db));
        for (i, p) in f.parameters.iter_non_variadic_params().enumerate().skip(1) {
            if let Some(Expr::Name(n)) = p.default()
                && call.arguments.find_keyword(p.name().as_str()).is_none()
                && i > call.arguments.args.len()
                && let Some(r) = model.reaching_definitions(n)
                && r.identifies_all_bindings()
                && let [d] = r.definitions()
                && d.file(db) == def.file(db)
                && let Some(Expr::Dict(dict)) =
                    d.kind(db).value(&self.facade.load_module(def.file(db)))
                && dict.items.is_empty()
            {
                let facts = out
                    .known
                    .iter()
                    .filter(|(key, yes)| *yes && key.ends_with(" is None"))
                    .map(|(key, _)| (format!("<empty:{}>{key}", p.name()), true))
                    .collect::<Vec<_>>();
                out.known.extend(facts);
                break;
            }
        }
    }
}

// Only a unique direct builtin construction certifies a default sentinel.
// Resolve in the declaring module, never in the caller's namespace.
fn object_default(model: &SemanticModel<'_>, expr: &Expr) -> bool {
    let parsed;
    let db = model.db();
    let value = if let Expr::Name(n) = expr {
        let Some(r) = model.reaching_definitions(n) else {
            return false;
        };
        if !r.identifies_all_bindings() {
            return false;
        }
        let [d] = r.definitions() else { return false };
        let DefinitionKind::Assignment(a) = d.kind(db) else {
            return false;
        };
        if d.file(db) != model.file() || a.unpack().is_some() {
            return false;
        }
        parsed = ruff_db::parsed::parsed_module(db, d.python_file(db)).load(db);
        a.value(&parsed)
    } else {
        expr
    };
    matches!(value, Expr::Call(call) if call.arguments.is_empty()
        && classes::constructor(model, value).is_some_and(|c| c.first().is_some_and(|name| name == "builtins.object")))
}

fn prefix_test(call: &ast::ExprCall) -> Option<(&Expr, String)> {
    let attr = call.func.as_attribute_expr()?;
    let [Expr::StringLiteral(prefix)] = call.arguments.args.as_ref() else {
        return None;
    };
    if attr.attr.as_str() != "startswith" || !call.arguments.keywords.is_empty() {
        return None;
    }
    Some((
        &attr.value,
        format!(" startswith {:?}", prefix.value.to_str()),
    ))
}

fn scalar(arg: &Expr) -> Option<String> {
    match arg {
        Expr::StringLiteral(s) => Some(format!("{:?}", s.value.to_str())),
        Expr::BooleanLiteral(b) => Some(u8::from(b.value).to_string()),
        Expr::NoneLiteral(_) => Some("None".into()),
        Expr::NumberLiteral(n) => match &n.value {
            ast::Number::Int(i) => Some(i.to_string()),
            ast::Number::Float(v) => Some(v.to_string()),
            ast::Number::Complex { .. } => None,
        },
        Expr::UnaryOp(op) if op.op == UnaryOp::USub && op.operand.is_number_literal_expr() => {
            scalar(&op.operand).map(|v| if v == "0" { v } else { format!("-{v}") })
        }
        _ => None,
    }
}

fn scalar_facts(name: &str, arg: &Expr, out: &mut Arguments) {
    if let Some(value) = scalar(arg) {
        out.known.push((format!("{name} equals {value}"), true));
    }
}

// Only immutable literal truth values survive a later use. Container
// literals establish a type and a non-None value, but their length can change.
pub(super) fn literal_truth(arg: &Expr) -> Option<bool> {
    match arg {
        Expr::BooleanLiteral(literal) => Some(literal.value),
        Expr::NoneLiteral(_) => Some(false),
        Expr::StringLiteral(text) => Some(!text.value.is_empty()),
        Expr::BytesLiteral(bytes) => Some(!bytes.value.is_empty()),
        Expr::NumberLiteral(n) => match &n.value {
            ast::Number::Int(i) => Some(i.as_usize() != Some(0)),
            ast::Number::Float(v) => Some(*v != 0.0),
            ast::Number::Complex { .. } => None,
        },
        _ => None,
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
