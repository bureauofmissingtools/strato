//! Separate eager evaluation (including arguments and class bodies) from
//! execution of suspended callables and delayed generator expressions.

mod factory;
pub(super) use factory::unique_return;
mod worker;

use super::{
    SemanticCollector, constructors::FACTORY_OWNER, lambda_name, operations::Iteration, qualify,
};
use crate::{
    callbacks::{self, Use},
    targets::{AdapterCallKind as Kind, CallableParam, DefinitionKey, ResolvedTarget},
};
use ruff_python_ast::{self as ast, Expr, visitor::source_order::SourceOrderVisitor};
use ruff_text_size::Ranged;
use ty_python_core::definition::{Definition, DefinitionKind};
use ty_python_semantic::{HasType, SemanticModel};

impl<'db> SemanticCollector<'_, 'db> {
    pub(super) fn target(&self, expr: &Expr) -> ResolvedTarget {
        if let Expr::Lambda(lambda) = expr {
            return self.lambda_target(self.scope.as_deref(), lambda);
        }
        let target = self
            .references
            .get(&expr.range())
            .cloned()
            .unwrap_or_else(|| self.facade.reference(self.model, expr));
        // A lambda or partial has no named function definition in ty.
        // Use its single reaching assignment, never a same-named local.
        if target.is_unknown()
            && let Some(def) = self.local_definition(expr)
        {
            let db = self.model.db();
            let module = self.facade.load_module(self.model.file());
            match def.kind(db).value(&module) {
                Some(Expr::Lambda(lambda)) => {
                    let qualified = self.facade.definition_name(def);
                    let parent = qualified.rsplit_once('.').map(|(prefix, _)| prefix);
                    return self.lambda_target(parent, lambda);
                }
                Some(Expr::Call(call)) => {
                    if matches!(def.kind(db), DefinitionKind::Assignment(a) if a.unpack().is_none())
                        && let Some(target) = self.returned_callback(call)
                    {
                        return target;
                    }
                    return self.partial_target(call);
                }
                _ => {}
            }
        }
        if target.is_unknown()
            && let Expr::Call(call) = expr
        {
            return self
                .returned_callback(call)
                .unwrap_or_else(|| self.partial_target(call));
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

    pub(super) fn local_definition(&self, expr: &Expr) -> Option<Definition<'db>> {
        let reaching = self.model.reaching_definitions(expr.as_name_expr()?)?;
        let [def] = reaching.definitions() else {
            return None;
        };
        (reaching.identifies_all_bindings() && def.file(self.model.db()) == self.model.file())
            .then_some(*def)
    }

    // An identity function returns a value. Only the later invocation or
    // a recognized consumer runs it. Require a single plain local function
    // on both sides. A returned coroutine or generator is still suspended.
    fn returned_callback(&self, call: &ast::ExprCall) -> Option<ResolvedTarget> {
        let [arg] = call.arguments.args.as_ref() else {
            return None;
        };
        if !call.arguments.keywords.is_empty() {
            return None;
        }
        let db = self.model.db();
        let identity = self.local_definition(&call.func)?;
        let callback = self.local_definition(arg)?;
        let module = self.facade.load_module(self.model.file());
        let function = |def: Definition<'db>| {
            let DefinitionKind::Function(f) = def.kind(db) else {
                return None;
            };
            let f = f.node(&module);
            (f.decorator_list.is_empty() && callbacks::execution(f, self.model) == Use::Value)
                .then_some(f)
        };
        let identity = function(identity)?;
        let [ast::Stmt::Return(ret)] = identity.body.as_slice() else {
            return None;
        };
        let returned = ret.value.as_deref()?.as_name_expr()?;
        let params = &identity.parameters;
        if params.len() != 1
            || params.args.len() + params.posonlyargs.len() != 1
            || params.index(returned.id.as_str()) != Some(0)
        {
            return None;
        }
        function(callback)?;
        Some(self.facade.definition_target(callback))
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

    // Decorators can obscure the callable type. Retain a unique definition
    // selected by ty even when its return type is opaque.
    fn call_signature(&self, expr: &Expr) -> Option<Definition<'db>> {
        if let Some(def) = callbacks::callable(self.model, expr) {
            return Some(def);
        }
        let defs = match expr {
            Expr::Name(n) => super::definitions_for_name(
                self.model,
                n.id.as_str(),
                n.into(),
                super::ImportAliasResolution::ResolveAliases,
            ),
            Expr::Attribute(attr) => super::definitions_for_attribute(self.model, attr),
            _ => return None,
        };
        let [super::ResolvedDefinition::Definition(def)] = defs.as_slice() else {
            return None;
        };
        def.kind(self.model.db()).is_function_def().then_some(*def)
    }

    fn disk_path(&self, arg: &Expr) -> bool {
        let path = |value: &Expr| {
            value.is_string_literal_expr()
                || value.is_f_string_expr()
                || matches!(value, Expr::Call(c) if matches!(self.target(&c.func),
                    ResolvedTarget::ExternalQualifiedNames(names) if names.iter().any(|n|
                        matches!(n.as_str(), "pathlib.Path" | "pathlib.PosixPath" | "pathlib.WindowsPath" | "builtins.str"))))
        };
        if path(arg) {
            return true;
        }
        let Some(def) = self.local_definition(arg) else {
            return false;
        };
        let module = self.facade.load_module(def.file(self.model.db()));
        match def.kind(self.model.db()) {
            DefinitionKind::Assignment(a) if a.unpack().is_none() => path(a.value(&module)),
            DefinitionKind::WithItem(item)
                if !item.is_async() && item.target(&module).is_name_expr() =>
            {
                matches!(item.context_expr(&module), Expr::Call(c) if matches!(self.target(&c.func),
                    ResolvedTarget::ExternalQualifiedNames(names) if names.contains("dask.utils.tmpfile")))
            }
            _ => false,
        }
    }

    fn call_inputs(
        &self,
        call: &ast::ExprCall,
        target: &ResolvedTarget,
        def: Option<Definition<'_>>,
    ) -> (Option<std::path::PathBuf>, super::branches::Arguments) {
        let external = matches!(target, ResolvedTarget::ExternalQualifiedNames(_));
        let signature = def.or_else(|| self.call_signature(&call.func));
        let definition_path = signature.filter(|_| external).map(|d| {
            std::path::PathBuf::from(d.file(self.model.db()).path(self.model.db()).to_string())
        });
        let mut bindings =
            self.argument_bindings(call, signature, call.func.inferred_type(self.model));
        if let Some(owner) = def.and_then(|method| self.factory_owner(&call.func, method)) {
            bindings.known.push((FACTORY_OWNER.into(), owner));
        }
        if let Some(snapshot) = self.objects.context_calls.get(&call.start())
            && target.definition() == Some(&snapshot.method)
        {
            bindings.known.extend_from_slice(&snapshot.fields);
        }
        if external {
            if let ResolvedTarget::ExternalQualifiedNames(names) = target
                && ((names.contains("zipfile.ZipFile")
                    && call
                        .arguments
                        .find_argument_value("file", 0)
                        .is_some_and(|file| self.disk_path(file)))
                    || (names.contains("ssl.create_default_context")
                        && ["cafile", "capath"].iter().any(|key| {
                            call.arguments
                                .find_keyword(key)
                                .is_some_and(|arg| self.disk_path(&arg.value))
                        })))
            {
                bindings
                    .known
                    .push((crate::predicates::DISK_PATH.into(), true));
            }
            if let Expr::Attribute(attr) = call.func.as_ref()
                && matches!(
                    super::HasType::inferred_type(&*attr.value, self.model),
                    Some(super::Type::ClassLiteral(_))
                )
                && let Some(def) = signature
                && let DefinitionKind::Function(function) = def.kind(self.model.db())
                && function
                    .node(&self.facade.load_module(def.file(self.model.db())))
                    .parameters
                    .iter_non_variadic_params()
                    .next()
                    .is_some_and(|p| p.name().as_str() == "self")
            {
                bindings.known.push((" unbound".into(), true));
            }
            // Some native APIs have incomplete or overloaded signatures. Preserve
            // explicit positions for the reviewed polling selectors in core.
            for (index, arg) in call.arguments.args.iter().enumerate() {
                if arg.is_starred_expr() {
                    break;
                }
                self.argument_facts(&format!("#{index}"), arg, &mut bindings);
            }
            if call.arguments.args.iter().any(Expr::is_starred_expr)
                || call.arguments.keywords.iter().any(|kw| kw.arg.is_none())
            {
                bindings.known.push((" spread".into(), true));
            }
            if self.ready_iteration(call, target) {
                bindings
                    .known
                    .push((crate::predicates::FUTURE_READY.into(), true));
            }
            if let Some(local) = self.sqlite_local(call, target) {
                bindings.known.push(local);
            }
        }
        (definition_path, bindings)
    }

    fn invocations(
        &self,
        call: &ast::ExprCall,
        def: Definition<'db>,
        usage: Use,
    ) -> Vec<crate::targets::CallbackInvocation> {
        let db = self.model.db();
        callbacks::invoked(self.model, call, def, usage)
            .into_iter()
            .map(|(selector, site)| {
                let arg = match &selector {
                    CallableParam::Keyword(k) => call.arguments.find_keyword(k).map(|kw| &kw.value),
                    CallableParam::Position(i) => usize::try_from(*i)
                        .ok()
                        .and_then(|n| call.arguments.find_positional(n)),
                };
                let mut invocation = crate::targets::CallbackInvocation {
                    selector,
                    site,
                    bindings: Vec::new(),
                    forwarded: Vec::new(),
                };
                if let Some(actual) = arg.and_then(|a| self.local_definition(a))
                    && let DefinitionKind::Function(f) = actual.kind(db)
                {
                    let module = self.facade.load_module(actual.file(db));
                    let f = f.node(&module);
                    if f.decorator_list.is_empty() {
                        if def.file(db) == self.model.file() {
                            invocation.bindings = self.callback_input(f, site);
                        }
                        let scope = actual.scope(db);
                        if self.model.scope(call.func.as_ref().into())
                            == Some(scope.file_scope_id(db))
                            && let Some(outer) = scope.node(db).as_function()
                        {
                            let outer = outer.node(&module);
                            for param in outer.parameters.iter_non_variadic_params() {
                                let name = param.name().as_str();
                                if self.source[f.range()].contains(name) {
                                    invocation.forwarded.push((
                                        format!("<{}>{name}", u32::from(outer.start())),
                                        format!("{name}!"),
                                    ));
                                }
                            }
                        }
                    }
                }
                invocation
            })
            .collect()
    }

    fn unknown_call(&mut self, call: &ast::ExprCall, kind: Kind, usage: Use) {
        if let Expr::Attribute(attr) = &*call.func {
            self.connection_target(call, attr);
            self.chunked_read(call, attr);
            let index = self.calls.len();
            self.emit_member(
                &attr.value,
                attr.attr.as_str(),
                call.range(),
                attr.value.inferred_type(self.model),
            );
            let resolved = self.calls.len() > index;
            if resolved {
                self.calls[index].kind = kind;
            }
            self.member_site(attr, index, Some((call, usage)));
            if resolved {
                return;
            }
        } else if usage == Use::Value && call.func.is_name_expr() {
            self.registry_invocation(call);
        }
        self.unresolved_sites.push(super::UnresolvedSite::explicit(
            super::SourceLocation::from_range(call.range()),
        ));
    }

    fn resolve_call(
        &mut self,
        call: &ast::ExprCall,
        mut target: ResolvedTarget,
        kind: Kind,
        usage: Use,
    ) -> Option<ResolvedTarget> {
        if target.is_unknown()
            && let Some(mapped) = self.mapped_call(call)
        {
            target = mapped;
        }
        self.offloaded_stream(call, &mut target);
        if target.is_unknown() {
            if let Some((init, ty)) = self.factory_initializer(&call.func) {
                let bindings = self.argument_bindings(call, None, Some(ty));
                let fact = self.push(call.range(), init);
                fact.conditions.push((FACTORY_OWNER.into(), true));
                fact.bindings = bindings.known;
                fact.forwarded = bindings.forwarded;
                return None;
            }
            if let Some((method, owner)) = self.factory_member(&call.func, usage) {
                let bindings = self.argument_bindings(call, Some(method), Some(owner));
                let args = self.arguments(call);
                let fact = self.push(call.range(), self.facade.definition_target(method));
                fact.kind = kind;
                fact.bindings = bindings.known;
                fact.forwarded = bindings.forwarded;
                fact.arguments = args;
                return None;
            }
        }
        if target.is_unknown() {
            self.unknown_call(call, kind, usage);
            return None;
        }
        Some(target)
    }

    pub(super) fn emit_call(
        &mut self,
        call: &ast::ExprCall,
        mut target: ResolvedTarget,
        usage: Use,
        resumed: bool,
    ) {
        if target.is_unknown()
            && let Some(member) = self.worker_item(&call.func)
        {
            target = member;
        }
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
             if names.contains("dask.utils.tmpfile"))
        {
            if usage != Use::Context {
                return;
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
        let Some(mut target) = self.resolve_call(call, target, kind, usage) else {
            return;
        };
        self.bind_local_arguments(call, &target);
        let mut args = self.arguments(call);
        if let Some(def) = def {
            self.defaults(call, def, &mut args);
        }
        let invoked = if let Some(def) = def
            && args.iter().any(|(_, arg)| !arg.is_unknown())
        {
            self.invocations(call, def, usage)
        } else {
            Vec::new()
        };
        let (definition_path, mut bindings) = self.call_inputs(call, &target, def);
        self.raw_stream_input(call, &mut target, &mut bindings);
        self.stream_input(call, &mut target, &mut bindings);
        let nonblocking_socket = matches!(&target, ResolvedTarget::ExternalQualifiedNames(names)
        if names.iter().any(|name| match name.as_str() {
            "socket.getaddrinfo" | "_socket.getaddrinfo" =>
                crate::nonblocking::numeric_address(self.model, call),
            _ => self.nonblocking.contains(&call.start())
                && (name.starts_with("socket.socket.") || name.starts_with("_socket.socket.")),
        }));
        let index = self.calls.len();
        let fact = self.push(call.range(), target);
        fact.definition_path = definition_path;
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
            if usage == Use::Await
                && let Some(def) = def
            {
                self.resolve_storage(attr, call, index, def);
            }
            self.member_site(attr, index, Some((call, usage)));
        }
    }

    // A static method receives no implicit receiver. A read-only stream
    // lookahead can also preserve fields. Always invalidate explicit arguments.
    fn preserves_receiver(&self, func: &Expr) -> bool {
        let Some(def) = callbacks::callable(self.model, func) else {
            return false;
        };
        let db = self.model.db();
        let DefinitionKind::Function(method) = def.kind(db) else {
            return false;
        };
        let module = self.facade.load_module(def.file(db));
        let method = method.node(&module);
        if method.decorator_list.is_empty() {
            return super::streams::lookahead(method);
        }
        let [decorator] = method.decorator_list.as_slice() else {
            return false;
        };
        if !matches!(&decorator.expression, Expr::Name(n) if n.id.as_str() == "staticmethod") {
            return false;
        }
        let model = SemanticModel::new(db, def.program_file(db));
        super::branches::classes::definition(&model, &decorator.expression).is_some_and(|d| {
            d.name(db).as_deref() == Some("staticmethod")
                && d.file(db).path(db).is_vendored_path()
                && super::module_name(db, d.program_file(db)).as_deref() == Some("builtins")
        })
    }

    // A submitted coroutine executes on the destination loop. Record the
    // selected definition without adding an inline call from the submitter.
    fn submission(&mut self, call: &ast::ExprCall, threadsafe: bool) {
        let Some(coro) = call
            .arguments
            .find_positional(0)
            .or_else(|| call.arguments.find_keyword("coro").map(|kw| &kw.value))
        else {
            return;
        };
        let module = self.facade.load_module(self.model.file());
        if let Some(Expr::Call(invocation)) = self.origin(&module, coro)
            && let ResolvedTarget::FirstPartyDefinition(key) = self.target(&invocation.func)
        {
            // Local loop runners are classified with their module. A runner
            // in a different module can also start a framework coroutine.
            let same_file = key
                .as_str()
                .rsplit_once(':')
                .is_some_and(|(path, _)| path == self.model.file_path().as_str());
            if threadsafe || !same_file {
                self.submitted.insert(key);
            }
        }
    }

    pub(super) fn call(&mut self, call: &ast::ExprCall, usage: Use) {
        if let Expr::Attribute(attr) = &*call.func
            && attr.attr.as_str() == "cache_clear"
        {
            self.cache_clear(&attr.value);
        }
        let mut target = self.target(&call.func);
        for hook in self.constructor_hooks(&call.func, &mut target) {
            if target.is_unknown() {
                target = hook;
            } else if hook != target {
                self.push(call.range(), hook).kind = Kind::ImplicitDunder;
            }
        }
        let use_args = if let ResolvedTarget::ExternalQualifiedNames(names) = &target {
            if (names.contains("asyncio.run_coroutine_threadsafe")
                || names.contains("asyncio.tasks.run_coroutine_threadsafe"))
                && !super::branches::threads::application_destination(self, call)
            {
                self.submission(call, true);
            } else if names.iter().any(|name| {
                matches!(
                    name.as_str(),
                    "asyncio.run"
                        | "asyncio.runners.run"
                        | "asyncio.Runner.run"
                        | "asyncio.runners.Runner.run"
                ) || name.ends_with(".run_until_complete")
            }) {
                self.submission(call, false);
            }
            if names.contains("importlib.reload") {
                self.reload(call);
            }
            self.builtin_protocol(call, names);
            self.consumer(call, names, usage);
            names
                .iter()
                .find_map(|name| match name.as_str() {
                    "collections.deque" | "builtins.list" | "builtins.tuple" | "builtins.set"
                    | "builtins.dict" | "builtins.frozenset" | "builtins.next" | "builtins.sum"
                    | "builtins.any" | "builtins.all" | "builtins.sorted" => Some(Use::Iterate),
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
            if lazy.is_some_and(|names| super::consumers::lazy_input(call, names, i)) {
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
        let project_call = target.definition().is_some();
        let pipe_wait = matches!(&target, ResolvedTarget::ExternalQualifiedNames(names)
            if names.contains("subprocess.Popen.wait"));
        self.emit_call(call, target, usage, false);
        for keyword in &call.arguments.keywords {
            self.visit_expr(&keyword.value);
        }
        if let Expr::Attribute(attr) = &*call.func {
            self.visit_expr(&attr.value);
            if attr.value.is_name_expr()
                && !pipe_wait
                && !(project_call && self.preserves_receiver(&call.func))
            {
                self.escape(&attr.value);
            }
        } else {
            self.visit_expr(&call.func);
        }
        if type_check {
            return;
        }
        self.escape_arguments(call);
    }

    fn escape_arguments(&mut self, call: &ast::ExprCall) {
        for (index, arg) in call.arguments.args.iter().enumerate() {
            self.escape_argument(arg, call, index, None);
        }
        for kw in &call.arguments.keywords {
            self.escape_argument(
                &kw.value,
                call,
                0,
                kw.arg.as_ref().map(ast::Identifier::as_str),
            );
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
        let prefix = &self.source[..usize::from(function.start())];
        if let Some((previous, indent)) = prefix.rsplit_once('\n')
            && let Some(comment) = previous
                .lines()
                .next_back()
                .and_then(|line| line.strip_prefix(indent))
            && let Some(tail) = comment.strip_prefix("# strato: blocking")
            && (tail.trim().is_empty() || tail.trim_start().starts_with("--"))
        {
            let fact = self.push(
                function.name.range(),
                super::external("strato.blocking".into()),
            );
            fact.kind = Kind::Annotation;
            fact.reason = tail
                .trim_start()
                .strip_prefix("--")
                .map(|s| s.trim().to_owned());
        }
        for decorator in &function.decorator_list {
            let expr = &decorator.expression;
            let (func, selector) = match expr {
                Expr::Call(call) => (&*call.func, callable_parameter(call)),
                _ => (expr, None),
            };
            let fact = self.push(expr.range(), self.target(func));
            fact.kind = Kind::Annotation;
            fact.callable_param = selector;
            if let Expr::Call(call) = expr
                && let Some(keyword) = call.arguments.find_keyword("reason")
                && let Expr::StringLiteral(reason) = &keyword.value
            {
                fact.reason = Some(reason.value.to_str().to_owned());
            }
        }
        if !self.is_stub {
            let mut run_original = true;
            for decorator in &function.decorator_list {
                if let Some((wrapper, forwards)) = callbacks::returned_wrapper(
                    self.model,
                    &decorator.expression,
                    function.is_async,
                ) {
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
                self.objects.type_mutation = super::branches::changes_class(function, self.source);
                let first = self.calls.len();
                self.visit_body(&function.body);
                self.cache_evidence(function, first);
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
        let tables = self.raw_file_tables(class);
        let outer_tables = std::mem::replace(&mut self.raw_tables, tables);
        self.apply_decorators(&class.decorator_list);
        if let Some(args) = &class.arguments {
            self.visit_arguments(args);
        }
        // A class creates a lexical scope but evaluates its body immediately.
        let old = self
            .scope
            .replace(qualify(self.scope.as_deref(), class.name.as_str()));
        self.visit_body(&class.body);
        self.raw_tables = outer_tables;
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
