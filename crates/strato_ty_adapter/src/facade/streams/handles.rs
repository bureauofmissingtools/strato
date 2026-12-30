//! Preserve unbuffered disk provenance across an instance's handle table.
//! A generic IO annotation or a cast alone is never evidence of file I/O.
use crate::{
    callbacks,
    facade::{SemanticCollector, branches::Arguments, external, imported_symbol},
    predicates,
    targets::ResolvedTarget,
};
use ruff_python_ast::{
    self as ast, Expr, Stmt,
    visitor::source_order::{SourceOrderVisitor, walk_expr, walk_stmt},
};
use ruff_text_size::Ranged;
use std::collections::BTreeSet;
use ty_python_core::definition::DefinitionKind;

fn field<'a>(expr: &'a Expr, owner: &str) -> Option<&'a str> {
    let attr = expr.as_attribute_expr()?;
    (attr.value.as_name_expr()?.id.as_str() == owner).then(|| attr.attr.as_str())
}

// Inspect nested assignments as well as straight-line writes. A map that
// escapes to another consumer might be mutated through an alias.
struct Table<'a> {
    owner: &'a str,
    key: &'a str,
    initialized: bool,
    valid: bool,
}
impl<'a> SourceOrderVisitor<'a> for Table<'_> {
    fn visit_stmt(&mut self, stmt: &'a Stmt) {
        let assignment = match stmt {
            Stmt::Assign(a) if a.targets.len() == 1 => Some((&a.targets[0], &*a.value)),
            Stmt::AnnAssign(a) => a.value.as_deref().map(|v| (&*a.target, v)),
            _ => None,
        };
        if let Some((lhs, Expr::Dict(dict))) = assignment
            && dict.items.is_empty()
            && field(lhs, self.owner) == Some(self.key)
        {
            self.initialized = true;
            return;
        }
        walk_stmt(self, stmt);
    }
    fn visit_expr(&mut self, expr: &'a Expr) {
        if matches!(expr, Expr::Attribute(a) if field(&a.value,self.owner)==Some(self.key)
            && matches!(a.attr.as_str(),"keys"|"values"|"get"|"items"|"pop"|"clear"))
        {
            return;
        }
        if let Expr::Compare(cmp) = expr
            && matches!(cmp.ops.as_ref(), [ast::CmpOp::In | ast::CmpOp::NotIn])
            && field(&cmp.operands[1], self.owner) == Some(self.key)
        {
            self.visit_expr(&cmp.operands[0]);
            return;
        }
        if let Expr::Subscript(sub) = expr
            && field(&sub.value, self.owner) == Some(self.key)
            && sub.ctx == ast::ExprContext::Load
        {
            self.visit_expr(&sub.slice);
            return;
        }
        if field(expr, self.owner) == Some(self.key) {
            self.valid = false;
            return;
        }
        walk_expr(self, expr);
    }
}

impl SemanticCollector<'_, '_> {
    pub(in crate::facade) fn raw_open(&self, call: &ast::ExprCall) -> bool {
        // Missing mode defaults to text. With a dynamic mode, a successful
        // unbuffered open necessarily returned a binary file.
        match call.arguments.find_argument_value("mode", 1) {
            Some(Expr::StringLiteral(s)) if s.value.to_str().contains('b') => (),
            Some(Expr::Name(_)) => (),
            _ => return false,
        }
        matches!(call.arguments.find_argument_value("buffering", 2),Some(Expr::NumberLiteral(n)) if matches!(&n.value, ast::Number::Int(i) if i.as_usize()==Some(0)))
            && matches!(self.target(&call.func),ResolvedTarget::ExternalQualifiedNames(names)
                if names.contains("builtins.open") || names.contains("io.open"))
    }

    fn raw_factory(&self, call: &ast::ExprCall) -> bool {
        if self.raw_open(call) {
            return true;
        }
        let db = self.model.db();
        let Some(def) = callbacks::callable(self.model, &call.func) else {
            return false;
        };
        if def.file(db) != self.model.file() {
            return false;
        }
        let DefinitionKind::Function(f) = def.kind(db) else {
            return false;
        };
        let module = self.facade.load_module(self.model.file());
        let f = f.node(&module);
        !f.is_async
            && f.decorator_list.is_empty()
            && crate::facade::execution::unique_return(f)
                .and_then(Expr::as_call_expr)
                .is_some_and(|c| self.raw_open(c))
    }

    fn raw_assignment(&self, value: &Expr) -> bool {
        if let Expr::Call(c) = value {
            return self.raw_factory(c);
        }
        let Some(defs) = value
            .as_name_expr()
            .and_then(|n| self.model.reaching_definitions(n))
        else {
            return false;
        };
        let module = self.facade.load_module(self.model.file());
        let db = self.model.db();
        let mut found = false;
        for def in defs.definitions() {
            if def.file(db) != self.model.file() {
                return false;
            }
            match def.kind(db).value(&module) {
                Some(Expr::Call(c)) if self.raw_factory(c) => found = true,
                Some(Expr::Await(wait)) => {
                    let awaited = wait
                        .value
                        .as_call_expr()
                        .and_then(|c| {
                            matches!(
                                imported_symbol(self.model, &c.func, false).as_deref(),
                                Some("typing.cast" | "typing_extensions.cast")
                            )
                            .then(|| c.arguments.find_argument_value("val", 1))
                            .flatten()
                        })
                        .unwrap_or(&wait.value);
                    if awaited.as_name_expr().map(|n| n.id.as_str())
                        != value.as_name_expr().map(|n| n.id.as_str())
                    {
                        return false;
                    }
                }
                _ => return false,
            }
        }
        found
    }

    pub(in crate::facade) fn raw_file_tables(&self, class: &ast::StmtClassDef) -> BTreeSet<String> {
        let mut tables = BTreeSet::new();
        let methods = || class.body.iter().filter_map(Stmt::as_function_def_stmt);
        // Only consider direct stores on the receiver. Validate each candidate
        // throughout the class before accepting a lookup from any method.
        for f in methods() {
            let Some(owner) = f.parameters.iter_non_variadic_params().next() else {
                continue;
            };
            for stmt in &f.body {
                let Stmt::Assign(a) = stmt else {
                    continue;
                };
                let [Expr::Subscript(sub)] = a.targets.as_slice() else {
                    continue;
                };
                let Some(key) = field(&sub.value, owner.name().as_str()) else {
                    continue;
                };
                if !f.decorator_list.is_empty()
                    || callbacks::unreachable(self.unreachable, stmt.range())
                    || !self.raw_assignment(&a.value)
                {
                    continue;
                }
                let mut table = Table {
                    owner: "",
                    key,
                    initialized: false,
                    valid: true,
                };
                for method in methods() {
                    let Some(param) = method.parameters.iter_non_variadic_params().next() else {
                        continue;
                    };
                    table.owner = param.name().as_str();
                    for other in &method.body {
                        if stmt.range() != other.range() {
                            table.visit_stmt(other);
                        }
                    }
                }
                if table.valid && table.initialized {
                    tables.insert(key.to_owned());
                }
            }
        }
        tables
    }

    pub(in crate::facade) fn raw_file_lookup(&self, call: &ast::ExprCall) -> bool {
        let Some(get) = call.func.as_attribute_expr() else {
            return false;
        };
        get.attr.as_str() == "get"
            && call.arguments.args.len() == 1
            && call.arguments.keywords.is_empty()
            && self.parameter_path(&get.value).is_some_and(|path| {
                path.strip_prefix("self.")
                    .is_some_and(|s| self.raw_tables.contains(s))
            })
    }

    pub(in crate::facade) fn raw_stream_input(
        &mut self,
        call: &ast::ExprCall,
        target: &mut ResolvedTarget,
        bindings: &mut Arguments,
    ) {
        let Some(attr) = call.func.as_attribute_expr() else {
            return;
        };
        let op = attr.attr.as_str();
        if !matches!(op, "read" | "write" | "seek")
            || !matches!(target,ResolvedTarget::ExternalQualifiedNames(names) if names.contains(&format!("typing.IO.{op}")))
        {
            return;
        }
        let module = self.facade.load_module(self.model.file());
        if attr.value.is_attribute_expr() {
            // The same parameter can bind either a buffered reader or an
            // unbuffered handle. Keep the two conditional edges separate.
            let mut raw = bindings.clone();
            self.argument_facts(predicates::RAW_FILE, &attr.value, &mut raw);
            raw.known.push((predicates::RAW_FILE.into(), true));
            let fact = self.push(call.range(), external(format!("io.FileIO.{op}")));
            fact.bindings = raw.known;
            fact.forwarded = raw.forwarded;
            fact.kind = crate::targets::AdapterCallKind::MethodCall;
            fact.poll_arguments = crate::nonblocking::poll_arguments(call);
            return;
        }
        let Some(Expr::Call(cast)) = self.origin(&module, &attr.value) else {
            return;
        };
        if !matches!(
            imported_symbol(self.model, &cast.func, false).as_deref(),
            Some("typing.cast" | "typing_extensions.cast")
        ) {
            return;
        }
        let Some(input) = cast.arguments.find_argument_value("val", 1) else {
            return;
        };
        *target = external(format!("io.FileIO.{op}"));
        bindings.known.push((predicates::RAW_FILE.into(), true));
        self.argument_facts(predicates::RAW_FILE, input, bindings);
    }
}
