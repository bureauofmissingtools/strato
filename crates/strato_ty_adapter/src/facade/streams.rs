//! File provenance. Generic IO annotations admit memory buffers, so a
//! concrete open must reach the operation on this particular call chain.
mod exit_stack;
mod handles;
use super::{SemanticCollector, branches::classes};
use crate::{predicates, targets::ResolvedTarget};
use ruff_python_ast::{self as ast, Expr, ExprCall, visitor::source_order::SourceOrderVisitor};
use ruff_text_size::Ranged;

/// A peek wrapper can observe the contents of a field without replacing
/// the field itself. Reject receiver stores, escapes and nested self calls.
pub(super) fn lookahead(method: &ast::StmtFunctionDef) -> bool {
    struct Borrow<'a> {
        receiver: &'a str,
        safe: bool,
    }
    impl<'a> SourceOrderVisitor<'a> for Borrow<'_> {
        fn visit_expr(&mut self, expr: &'a Expr) {
            let owner = |expr: &Expr| {
                expr.as_name_expr()
                    .is_some_and(|n| n.id.as_str() == self.receiver)
            };
            if let Expr::Attribute(a) = expr
                && owner(&a.value)
                && a.ctx == ast::ExprContext::Load
            {
                return;
            }
            if owner(expr)
                || matches!(expr, Expr::Call(c) if c.func.as_attribute_expr().is_some_and(|a| owner(&a.value)))
            {
                self.safe = false;
            }
            if self.safe {
                ast::visitor::source_order::walk_expr(self, expr);
            }
        }
    }
    if method.name.as_str() != "peek" {
        return false;
    }
    let Some(receiver) = method.parameters.iter_non_variadic_params().next() else {
        return false;
    };
    let mut borrow = Borrow {
        receiver: receiver.name().as_str(),
        safe: true,
    };
    borrow.visit_body(&method.body);
    borrow.safe
}

impl SemanticCollector<'_, '_> {
    /// A known file factory, with an extra bit for default-buffered binary reads.
    pub(super) fn file_open_mode(&self, call: &ExprCall) -> Option<bool> {
        let call = self.entered_context(call).unwrap_or(call);
        let member = match call.func.as_ref() {
            Expr::Name(n) => n.id.as_str(),
            Expr::Attribute(a) => a.attr.as_str(),
            _ => return None,
        };
        if !matches!(
            member,
            "open" | "fdopen" | "NamedTemporaryFile" | "TemporaryFile"
        ) {
            return None;
        }
        let ResolvedTarget::ExternalQualifiedNames(names) = self.target(&call.func) else {
            return None;
        };
        for name in &names {
            let position = match name.as_str() {
                "builtins.open" | "io.open" | "_io.open" | "os.fdopen" => 1,
                "pathlib.Path.open" => 0,
                "codecs.open" | "tempfile.NamedTemporaryFile" | "tempfile.TemporaryFile" => {
                    return Some(false);
                }
                _ => continue,
            };
            let args = &call.arguments;
            return Some(
                args.find_argument_value("mode", position).is_some_and(|expr|
                    matches!(expr, Expr::StringLiteral(s) if matches!(s.value.to_str(), "rb" | "br")))
                    && args.args.len() <= position + 1
                    && !args.keywords.iter().any(|k| k.arg.as_ref().is_none_or(|n| n.as_str() == "buffering"))
            );
        }
        None
    }

    // A real buffered reader provides peek(). If the only protected
    // expression probes that method, its missing-attribute fallback does
    // not apply to this backing. Other exceptions can still reach a seek.
    fn missing_peek(&self, call: &ExprCall, stream: &Expr) -> Option<()> {
        let db = self.model.db();
        let base = &stream.as_attribute_expr()?.value;
        let owner = self.local_definition(base)?;
        let module = self.facade.load_module(self.model.file());
        let method = owner.scope(db).node(db).as_function()?.node(&module);
        let block = method.body.iter().find_map(|stmt| {
            let block = stmt.as_try_stmt()?;
            block
                .handlers
                .iter()
                .any(|handler| {
                    let ast::ExceptHandler::ExceptHandler(h) = handler;
                    h.range().contains_range(call.range())
                        && h.type_
                            .as_deref()
                            .and_then(|exc| classes::definition(self.model, exc))
                            .is_some_and(|d| {
                                d.file(db).path(db).is_vendored_path()
                                    && d.name(db).as_deref() == Some("AttributeError")
                            })
                })
                .then_some(block)
        })?;
        let [ast::Stmt::Return(ret)] = block.body.as_slice() else {
            return None;
        };
        let peek = ret.value.as_deref()?.as_call_expr()?;
        let attr = peek.func.as_attribute_expr()?;
        if attr.attr.as_str() != "peek"
            || !peek.arguments.keywords.is_empty()
            || !peek
                .arguments
                .args
                .iter()
                .all(|v| v.is_name_expr() || v.is_number_literal_expr())
        {
            return None;
        }
        let cast = attr.value.as_call_expr()?;
        let [kind, value] = cast.arguments.args.as_ref() else {
            return None;
        };
        if !matches!(self.target(kind), ResolvedTarget::ExternalQualifiedNames(names)
            if names.len() == 1 && (names.contains("io.BufferedReader") || names.contains("_io.BufferedReader")))
            || !matches!(
                super::imported_symbol(self.model, &cast.func, false).as_deref(),
                Some("typing.cast" | "typing_extensions.cast")
            )
        {
            return None;
        }
        (self.parameter_path(value)? == self.parameter_path(stream)?).then_some(())
    }

    // A conditional open may leave the incoming stream untouched. The
    // concrete type of the opened branch alone cannot prove a disk seek.
    // Require a buffered reader on both the caller and replacement paths.
    fn conditional_reader(&self, name: &ast::ExprName) -> bool {
        let Some(reaching) = self.model.reaching_definitions(name) else {
            return false;
        };
        let db = self.model.db();
        let defs = reaching.definitions();
        if defs.len() < 2 || !defs.iter().any(|d| d.kind(db).is_parameter_def()) {
            return false;
        }
        let module = self.facade.load_module(self.model.file());
        reaching.identifies_all_bindings()
            && defs.iter().all(|def| {
                def.file(db) == self.model.file()
                    && (def.kind(db).is_parameter_def()
                        || def
                            .kind(db)
                            .value(&module)
                            .and_then(Expr::as_call_expr)
                            .and_then(|call| self.file_open_mode(call))
                            == Some(true))
            })
    }

    pub(super) fn stream_input(
        &self,
        call: &ExprCall,
        target: &mut ResolvedTarget,
        bindings: &mut super::branches::Arguments,
    ) {
        let Expr::Attribute(attr) = call.func.as_ref() else {
            return;
        };
        let ResolvedTarget::ExternalQualifiedNames(names) = target else {
            return;
        };
        if attr.attr.as_str() == "seek"
            && attr.value.is_name_expr()
            && self.object(&attr.value).is_some_and(|obj| obj.passed)
        {
            bindings
                .known
                .push((predicates::STREAM_PASSED.into(), true));
            return;
        }
        if attr.attr.as_str() == "seek"
            && (names.contains("io.BufferedReader.seek")
                || names.contains("_io.BufferedReader.seek"))
            && let Some(name) = attr.value.as_name_expr()
            && self.conditional_reader(name)
        {
            bindings
                .known
                .push((predicates::BUFFERED_INPUT.into(), true));
            bindings
                .forwarded
                .push((predicates::BUFFERED_INPUT.into(), name.id.to_string()));
            return;
        }
        let source = match attr.attr.as_str() {
            // A buffer may already contain a short prefix. Also recognize
            // chunked reads following a seek on the same proven file.
            "read"
                if names.contains("typing.IO.read")
                    && (!attr.value.is_attribute_expr()
                        || call.arguments.is_empty()
                        || self.parameter_path(&attr.value).is_some_and(|path| {
                            self.calls.iter().rev().take_while(|c|
                                c.enclosing_qualified_name == self.execution_scope
                            ).any(|c| matches!(&c.target,ResolvedTarget::ExternalQualifiedNames(names) if names.contains("io.BufferedReader.seek"))
                                && c.forwarded.iter().any(|(param,source)| param == predicates::BUFFERED_INPUT && source == &path))
                        }))
                    && names.iter().all(|name| {
                        name.starts_with("typing.")
                            || matches!(
                                name.as_str(),
                                "subprocess.Popen.stdout.read" | "subprocess.Popen.stderr.read"
                            )
                    }) =>
            {
                names.insert("io.BufferedReader.read".into());
                attr.value.as_ref()
            }
            "seek"
                if names.contains("typing.IO.seek")
                    && names.iter().all(|name| name.starts_with("typing."))
                    && self.missing_peek(call, &attr.value).is_none() =>
            {
                names.insert("io.BufferedReader.seek".into());
                attr.value.as_ref()
            }
            // A typing cast does not make a BytesIO support peek().
            "peek"
                if names.contains("_io.BufferedReader.peek")
                    || names.contains("io.BufferedReader.peek") =>
            {
                let Expr::Call(cast) = attr.value.as_ref() else {
                    return;
                };
                if !matches!(
                    super::imported_symbol(self.model, &cast.func, false).as_deref(),
                    Some("typing.cast" | "typing_extensions.cast")
                ) {
                    return;
                }
                let Some(value) = cast.arguments.find_argument_value("val", 1) else {
                    return;
                };
                value
            }
            _ => return,
        };
        bindings
            .known
            .push((predicates::BUFFERED_INPUT.to_owned(), true));
        self.argument_facts(predicates::BUFFERED_INPUT, source, bindings);
    }
}

impl SemanticCollector<'_, '_> {
    /// Only a PIPE produces a readable stream, and only the default binary
    /// buffering gives us a `BufferedReader`. Never infer this from `IO` alone.
    pub(super) fn popen_pipes(&self, call: &ExprCall) -> Option<Vec<&'static str>> {
        let args = &call.arguments;
        if args.args.len() > 1
            || args.keywords.is_empty()
            || !args.keywords.iter().any(|kw| {
                kw.arg
                    .as_ref()
                    .is_some_and(|n| matches!(n.as_str(), "stdout" | "stderr"))
            })
            || args.keywords.iter().any(|kw| {
                kw.arg.as_ref().is_none_or(|n| {
                    matches!(
                        n.as_str(),
                        "text" | "encoding" | "errors" | "universal_newlines" | "bufsize"
                    )
                })
            })
            || !matches!(self.target(&call.func), ResolvedTarget::ExternalQualifiedNames(names)
                if names.contains("subprocess.Popen"))
        {
            return None;
        }
        let pipes: Vec<_> = ["stdout", "stderr"]
            .into_iter()
            .filter(|name| {
                args.find_keyword(name).is_some_and(|kw| {
                    super::imported_symbol(self.model, &kw.value, false).as_deref()
                        == Some("subprocess.PIPE")
                })
            })
            .collect();
        (!pipes.is_empty()).then_some(pipes)
    }

    /// A worker opens the file, but operating on the returned stream is
    /// synchronous. At a join a real file on one reachable arm suffices.
    pub(super) fn offloaded_stream(&self, call: &ExprCall, target: &mut ResolvedTarget) {
        let Some(attr) = call.func.as_attribute_expr() else {
            return;
        };
        let op = attr.attr.as_str();
        if !matches!(op, "read" | "close")
            || !(target.is_unknown()
                || matches!(target, ResolvedTarget::ExternalQualifiedNames(names)
                if names.iter().all(|n| n.starts_with("typing."))))
        {
            return;
        }
        let Some(name) = attr.value.as_name_expr() else {
            return;
        };
        let Some(defs) = self.model.reaching_definitions(name) else {
            return;
        };
        let db = self.model.db();
        let module = self.facade.load_module(self.model.file());
        for def in defs.definitions() {
            if def.file(db) != self.model.file()
                || matches!(def.kind(db), ty_python_core::definition::DefinitionKind::Assignment(a) if a.unpack().is_some())
            {
                continue;
            }
            if let Some(Expr::Await(wait)) = def.kind(db).value(&module)
                && let Some(job) = wait.value.as_call_expr()
                && self.opens_in_worker(job)
            {
                *target = super::external(format!("io.BufferedReader.{op}"));
                return;
            }
        }
    }

    fn opens_in_worker(&self, job: &ExprCall) -> bool {
        let args = &job.arguments;
        if !args.keywords.is_empty() {
            return false;
        }
        let [func, _, Expr::StringLiteral(mode)] = (match args.args.as_ref() {
            [Expr::NoneLiteral(_), tail @ ..] => tail,
            args => args,
        }) else {
            return false;
        };
        if !matches!(mode.value.to_str(), "rb" | "br")
            || !matches!(self.target(func), ResolvedTarget::ExternalQualifiedNames(names)
                if names.contains("builtins.open") || names.contains("io.open"))
        {
            return false;
        }
        let target = self.target(&job.func);
        if args.args.len() == 4 {
            return super::is_executor(&target);
        }
        if let ResolvedTarget::ExternalQualifiedNames(names) = target {
            return names.contains("asyncio.to_thread")
                || names.contains("asyncio.threads.to_thread");
        }
        let db = self.model.db();
        let Some(def) = crate::callbacks::callable(self.model, &job.func) else {
            return false;
        };
        let ty_python_core::definition::DefinitionKind::Function(function) = def.kind(db) else {
            return false;
        };
        let module = self.facade.load_module(def.file(db));
        let f = function.node(&module);
        if !job.func.is_attribute_expr()
            || f.is_async
            || f.parameters.iter_non_variadic_params().count() != 2
        {
            return false;
        }
        let Some(rest) = f.parameters.vararg.as_ref() else {
            return false;
        };
        let model = ty_python_semantic::SemanticModel::new(db, def.program_file(db));
        super::caches::forwards_job(f, |call| {
            let parameter = |expr: &Expr| {
                expr.as_name_expr().is_some_and(|name| {
                    model.reaching_definitions(name).is_some_and(|defs|
                    matches!(defs.definitions(), [def] if def.kind(db).is_parameter_def()))
                })
            };
            matches!(call.arguments.args.as_ref(), [_, callback, Expr::Starred(tail)]
                if parameter(callback) && parameter(&tail.value)
                && tail.value.as_name_expr().is_some_and(|n| n.id.as_str() == rest.name.as_str()))
                && super::is_executor(&self.facade.reference(&model, &call.func))
        })
    }
}
