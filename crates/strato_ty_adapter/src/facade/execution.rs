//! Separate eager evaluation (including arguments and class bodies) from
//! execution of suspended callables and delayed generator expressions.

use super::{SemanticCollector, lambda_name, operations::Iteration, qualify};
use crate::{
    callbacks::{self, Use},
    targets::{AdapterCallKind as Kind, CallableParam, DefinitionKey, ResolvedTarget},
};
use ruff_python_ast::{self as ast, Expr, visitor::source_order::SourceOrderVisitor};
use ruff_text_size::Ranged;
use ty_python_core::definition::{Definition, DefinitionKind};
use ty_python_semantic::SemanticModel;

impl<'db> SemanticCollector<'_, 'db> {
    pub(super) fn target(&self, expr: &Expr) -> ResolvedTarget {
        let target = self.facade.reference(self.model, expr);
        if let Expr::Lambda(lambda) = expr {
            return self.lambda_target(self.scope.as_deref(), lambda);
        }
        // A lambda or partial has no named function definition in ty.
        // Use its single reaching assignment, never a same-named local.
        if target.is_unknown()
            && let Some(def) = self.assignment(expr)
        {
            let db = self.model.db();
            let module = self.facade.load_module(self.model.file());
            match def.kind(db).value(&module) {
                Some(Expr::Lambda(lambda)) => {
                    let qualified = self.facade.definition_name(def);
                    let parent = qualified.rsplit_once('.').map(|(prefix, _)| prefix);
                    return self.lambda_target(parent, lambda);
                }
                Some(Expr::Call(partial)) => return self.partial_target(partial),
                _ => {}
            }
        }
        if target.is_unknown()
            && let Expr::Call(partial) = expr
        {
            return self.partial_target(partial);
        }
        target
    }

    fn lambda_target(&self, parent: Option<&str>, lambda: &ast::ExprLambda) -> ResolvedTarget {
        ResolvedTarget::new(DefinitionKey::new(format!(
            "{}:{}",
            self.model.file_path(),
            qualify(parent, &lambda_name(lambda))
        )))
    }

    fn assignment(&self, expr: &Expr) -> Option<Definition<'db>> {
        let reaching = self.model.reaching_definitions(expr.as_name_expr()?)?;
        let [def] = reaching.definitions() else {
            return None;
        };
        (def.file(self.model.db()) == self.model.file()).then_some(*def)
    }

    fn partial_target(&self, call: &ast::ExprCall) -> ResolvedTarget {
        if matches!(self.facade.reference(self.model, &call.func), ResolvedTarget::ExternalQualifiedNames(names) if names.contains("functools.partial"))
            && let Some(func) = call.arguments.find_positional(0)
        {
            // Don't follow a cycle of assignment references recursively.
            if let Expr::Lambda(lambda) = func {
                return self.lambda_target(self.scope.as_deref(), lambda);
            }
            return self.facade.reference(self.model, func);
        }
        ResolvedTarget::Unknown
    }

    fn arguments(&self, call: &ast::ExprCall) -> Vec<(CallableParam, ResolvedTarget)> {
        let positional = call
            .arguments
            .args
            .iter()
            .take_while(|arg| !arg.is_starred_expr())
            .enumerate()
            .map(|(i, arg)| (CallableParam::Position(i as u64), arg));
        let keywords = call.arguments.keywords.iter().filter_map(|kw| {
            Some((
                CallableParam::Keyword(kw.arg.as_ref()?.to_string()),
                &kw.value,
            ))
        });
        positional
            .chain(keywords)
            .filter_map(|(selector, expr)| {
                let target = match expr {
                    Expr::Name(_) | Expr::Lambda(_) | Expr::Attribute(_) => self.target(expr),
                    Expr::Call(partial) => self.partial_target(partial),
                    Expr::NoneLiteral(_) => return None,
                    _ => ResolvedTarget::Unknown,
                };
                Some((selector, target))
            })
            .collect()
    }

    fn call_kind(&self, call: &ast::ExprCall) -> Kind {
        let Expr::Attribute(attr) = &*call.func else {
            return Kind::DirectCall;
        };
        if let Expr::Call(receiver) = &*attr.value
            && matches!(self.facade.reference(self.model, &receiver.func), ResolvedTarget::ExternalQualifiedNames(names) if names.contains("builtins.super"))
        {
            Kind::SuperCall
        } else {
            Kind::MethodCall
        }
    }

    pub(super) fn emit_call(
        &mut self,
        call: &ast::ExprCall,
        mut target: ResolvedTarget,
        usage: Use,
        resumed: bool,
    ) {
        let def = target
            .definition()
            .and_then(|_| callbacks::callable(self.model, &call.func));
        if let Some(def) = def {
            let db = self.model.db();
            let DefinitionKind::Function(function) = def.kind(db) else {
                return;
            };
            let parsed = self.facade.load_module(def.file(db));
            let function = function.node(&parsed);
            let def_model = SemanticModel::new(db, def.program_file(db));
            let mut required = callbacks::execution(function, &def_model);
            if required == Use::Iterate
                && function.decorator_list.iter().any(|d| {
                    matches!(
                        super::imported_symbol(&def_model, &d.expression, false).as_deref(),
                        Some("contextlib.contextmanager" | "contextlib.asynccontextmanager")
                    )
                })
            {
                required = Use::Context;
            }
            if required == Use::Value && resumed || required != Use::Value && required != usage {
                return;
            }
            // Decorators may replace the function with a wrapper. Follow
            // the inferred implementation at the point of use.
            if self.facade.project.contains_raw_file(def.file(db)) && !def.file(db).is_stub(db) {
                target = self.facade.definition_target(def);
            }
        } else if matches!(&target, ResolvedTarget::ExternalQualifiedNames(names)
             if crate::nonblocking::lazy_iterator(names, self.facade.project.python_version()))
        {
            if usage != Use::Iterate {
                return;
            }
        } else if resumed {
            return;
        }
        let kind = self.call_kind(call);
        if target.is_unknown() {
            if let Expr::Attribute(attr) = &*call.func {
                let index = self.calls.len();
                self.emit_member(&attr.value, attr.attr.as_str(), call.range(), target);
                if let Some(fact) = self.calls.get_mut(index) {
                    fact.kind = kind;
                    self.member_site(attr, index, Some((call, usage)));
                    return;
                }
            }
            if let Expr::Attribute(attr) = &*call.func {
                self.member_site(attr, self.calls.len(), Some((call, usage)));
            }
            self.unresolved_sites
                .push(crate::targets::SourceLocation::from_range(call.range()));
            return;
        }
        self.bind_local_arguments(call, &target);
        let mut args = self.arguments(call);
        if let Some(def) = def {
            self.defaults(call, def, &mut args);
        }
        let invoked = if let Some(def) = def
            && args.iter().any(|(_, arg)| !arg.is_unknown())
        {
            callbacks::invoked(self.model, call, def, usage)
        } else {
            Vec::new()
        };
        let bindings = if target.definition().is_some() {
            self.argument_bindings(call, def)
        } else {
            super::branches::Arguments::default()
        };
        let nonblocking_socket = matches!(&target, ResolvedTarget::ExternalQualifiedNames(names)
        if names.iter().any(|name| match name.as_str() {
            "socket.getaddrinfo" | "_socket.getaddrinfo" =>
                crate::nonblocking::numeric_address(self.model, call),
            _ => self.nonblocking.contains(&call.start())
                && (name.starts_with("socket.socket.") || name.starts_with("_socket.socket.")),
        }));
        let index = self.calls.len();
        let fact = self.push(call.range(), target);
        fact.nonblocking_socket = nonblocking_socket;
        fact.poll_arguments = crate::nonblocking::poll_arguments(call);
        fact.bindings = bindings.known;
        fact.forwarded = bindings.forwarded;
        fact.kind = kind;
        fact.arguments = args;
        fact.invoked = invoked;
        if kind == Kind::MethodCall
            && let Expr::Attribute(attr) = &*call.func
        {
            self.member_site(attr, index, Some((call, usage)));
        }
    }

    pub(super) fn call(&mut self, call: &ast::ExprCall, usage: Use) {
        let mut target = self.target(&call.func);
        for hook in self.constructor_hooks(&call.func) {
            if target.is_unknown() {
                target = hook;
            } else if hook != target {
                self.push(call.range(), hook).kind = Kind::ImplicitDunder;
            }
        }
        let use_args = if let ResolvedTarget::ExternalQualifiedNames(names) = &target {
            if names.contains("importlib.reload") {
                self.reload(call);
            }
            self.builtin_protocol(call, names);
            self.consumer(call, names, usage);
            names
                .iter()
                .find_map(|name| match name.as_str() {
                    "builtins.list" | "builtins.tuple" | "builtins.set" | "builtins.dict"
                    | "builtins.frozenset" | "builtins.next" | "builtins.sum" | "builtins.any"
                    | "builtins.all" | "builtins.sorted" => Some(Use::Iterate),
                    "builtins.max" | "builtins.min" if call.arguments.args.len() == 1 => {
                        Some(Use::Iterate)
                    }
                    "asyncio.create_task" | "asyncio.ensure_future" | "asyncio.gather" => {
                        Some(Use::Await)
                    }
                    _ => None,
                })
                .unwrap_or(Use::Value)
        } else {
            Use::Value
        };
        let type_check = matches!(&target,ResolvedTarget::ExternalQualifiedNames(names) if names.contains("builtins.isinstance") || names.contains("builtins.type"));
        let all_args = matches!(&target, ResolvedTarget::ExternalQualifiedNames(names) if names.contains("asyncio.gather"));
        let next = matches!(&target, ResolvedTarget::ExternalQualifiedNames(names) if names.contains("builtins.next"));
        let lazy = match &target {
            ResolvedTarget::ExternalQualifiedNames(names) if usage == Use::Iterate => Some(names),
            _ => None,
        };
        for (i, arg) in call.arguments.args.iter().enumerate() {
            if lazy.is_some_and(|names| super::consumers::lazy_input(names, i)) {
                self.iteration(arg, call.range(), Iteration::Advance);
                self.consume(arg, Use::Iterate);
            } else if use_args != Use::Value && (i == 0 || all_args) {
                if use_args == Use::Iterate && !next {
                    self.iteration(arg, call.range(), Iteration::Both);
                }
                self.consume(arg, use_args);
            } else {
                self.visit_expr(arg);
            }
        }
        self.emit_call(call, target, usage, false);
        for keyword in &call.arguments.keywords {
            self.visit_expr(&keyword.value);
        }
        if let Expr::Attribute(attr) = &*call.func {
            self.visit_expr(&attr.value);
        } else {
            self.visit_expr(&call.func);
        }
        if let Expr::Attribute(attr) = &*call.func {
            self.escape(&attr.value);
        }
        if type_check {
            return;
        }
        for arg in &call.arguments.args {
            self.escape(arg);
        }
        for kw in &call.arguments.keywords {
            self.escape(&kw.value);
        }
    }

    pub(super) fn consume(&mut self, expr: &Expr, usage: Use) {
        match expr {
            Expr::If(branch) => self.conditional(branch, usage),
            Expr::Call(call) => self.call(call, usage),
            Expr::Generator(generator) => {
                self.create_generator(generator);
                self.generator_body(generator);
            }
            Expr::Name(_) => self.resume(expr, usage),
            _ => self.visit_expr(expr),
        }
    }

    pub(super) fn create_generator(&mut self, generator: &ast::ExprGenerator) {
        if let Some(first) = generator.generators.first() {
            self.visit_expr(&first.iter);
            if !first.is_async {
                self.iteration(&first.iter, first.iter.range(), Iteration::Start);
            }
        }
    }

    pub(super) fn generator_body(&mut self, generator: &ast::ExprGenerator) {
        // A generator can refer to its own binding (also indirectly).
        if !self.resuming.insert(generator.start()) {
            return;
        }
        for (index, clause) in generator.generators.iter().enumerate() {
            if index > 0 {
                self.visit_comprehension(clause);
            } else {
                // Creation evaluated the first iterable and obtained the
                // iterator. Consumption advances it without replaying setup.
                if !clause.is_async {
                    self.iteration(&clause.iter, clause.iter.range(), Iteration::Advance);
                }
                self.resume(&clause.iter, Use::Iterate);
                self.visit_expr(&clause.target);
                for condition in &clause.ifs {
                    self.visit_expr(condition);
                }
            }
        }
        self.visit_expr(&generator.elt);
        self.resuming.remove(&generator.start());
    }

    fn apply_decorators(&mut self, decorators: &[ast::Decorator]) {
        if self.is_stub || self.execution_scope.is_none() {
            return;
        }
        for decorator in decorators {
            let expr = &decorator.expression;
            self.visit_expr(expr);
            if !expr.is_call_expr() {
                self.push(expr.range(), self.target(expr)).kind = Kind::DecoratorCall;
            }
        }
    }

    pub(super) fn function(&mut self, function: &ast::StmtFunctionDef) {
        self.apply_decorators(&function.decorator_list);
        if !self.is_stub {
            self.visit_parameters(&function.parameters);
            if let Some(ret) = &function.returns {
                self.visit_annotation(ret);
            }
        }
        let name = self
            .facade
            .function_scope(self.model.file(), self.scope.as_deref(), function);
        let old = self.scope.replace(name.clone());
        let outer = self.execution_scope.replace(name);
        let conditions = std::mem::take(&mut self.conditions);
        for decorator in &function.decorator_list {
            let expr = &decorator.expression;
            let (func, selector) = match expr {
                Expr::Call(call) => (&*call.func, callable_parameter(call)),
                _ => (expr, None),
            };
            let fact = self.push(expr.range(), self.target(func));
            fact.kind = Kind::Annotation;
            fact.callable_param = selector;
        }
        if !self.is_stub {
            let mut run_original = true;
            for decorator in &function.decorator_list {
                if let Some((wrapper, forwards)) =
                    callbacks::returned_wrapper(self.model, &decorator.expression)
                {
                    let target = self.facade.definition_target(wrapper);
                    self.push(decorator.expression.range(), target).kind = Kind::DecoratorCall;
                    if !forwards {
                        run_original = false;
                        break;
                    }
                }
            }
            if run_original {
                let frame = super::imports::ImportFrame::new(&function.body);
                let previous = std::mem::replace(&mut self.imports.frame, frame);
                let objects = std::mem::take(&mut self.objects);
                self.visit_body(&function.body);
                self.objects = objects;
                self.imports.frame = previous;
            }
        }
        self.conditions = conditions;
        self.execution_scope = outer;
        self.scope = old;
    }

    pub(super) fn class(&mut self, class: &ast::StmtClassDef) {
        self.index_class(class);
        self.apply_decorators(&class.decorator_list);
        if let Some(args) = &class.arguments {
            self.visit_arguments(args);
        }
        // A class creates a lexical scope but evaluates its body immediately.
        let old = self
            .scope
            .replace(qualify(self.scope.as_deref(), class.name.as_str()));
        self.visit_body(&class.body);
        self.scope = old;
    }
}

fn callable_parameter(call: &ast::ExprCall) -> Option<CallableParam> {
    match &call.arguments.find_keyword("callable_param")?.value {
        Expr::StringLiteral(s) => Some(CallableParam::Keyword(s.value.to_str().to_owned())),
        Expr::NumberLiteral(n) if let ast::Number::Int(i) = &n.value => {
            i.as_usize().map(|v| CallableParam::Position(v as u64))
        }
        _ => None,
    }
}
