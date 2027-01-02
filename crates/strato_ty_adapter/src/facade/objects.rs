//! Receiver evidence for a particular invocation. Keep only concrete
//! construction and copies from proven parameters. A declared annotation
//! never constitutes evidence that a particular override was selected.
mod collections;
mod dispatch;
mod optional;

use super::{
    SemanticCollector,
    branches::{Arguments, classes, literal_truth},
};
use crate::predicates::{self, MAX_FIELDS};
use crate::targets::DefinitionKey;
pub(crate) use dispatch::Dispatch;
pub(super) use dispatch::resolve;
use ruff_python_ast::{self as ast, Expr, Stmt};
use ruff_text_size::{Ranged, TextSize};
use std::collections::BTreeMap;
use ty_python_core::definition::{Definition, DefinitionKind};
use ty_python_semantic::SemanticModel;

#[derive(Clone, Debug, PartialEq, Eq)]
enum Source {
    Exact(Vec<String>),
    // open() selects an implementation by mode. We know the backing, not its class.
    File { buffered_reader: bool },
    RawFile,
    Parameter(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Object {
    source: Source,
    literal_truth: Option<bool>,
    // A declared stream method can rule out a path fallback without
    // proving that the object itself is file-backed.
    stream_methods: [bool; 2],
    // A parameter can inherit unmodified fields from the caller. Once it
    // escapes, forward only its own type and later definite writes.
    inherit: bool,
    // Passing a handle to another callable can transfer ownership. A
    // method call on the handle alone (read, write, tell) does not.
    pub(super) passed: bool,
    fields: BTreeMap<String, Object>,
}

impl Object {
    fn new(source: Source) -> Self {
        Self {
            source,
            literal_truth: None,
            stream_methods: [false; 2],
            inherit: true,
            passed: false,
            fields: BTreeMap::new(),
        }
    }

    // Preserve the exact None/type/truth facts of immutable field values.
    // Container length and custom truth methods are not stable evidence.
    fn literal(expr: &Expr) -> Option<Self> {
        let truth = literal_truth(expr)?;
        let mut value = Self::new(Source::Exact(classes::literal(expr)?));
        value.literal_truth = Some(truth);
        Some(value)
    }

    // A nested object can be modified through an alias of the field itself.
    // Preserve object dispatch, but do not retain its scalar snapshot after
    // it leaves the allocation tracked by this scope.
    fn captured(mut self) -> Self {
        self.fields.retain(|_, field| field.literal_truth.is_none());
        self
    }

    fn field(&self, name: &str) -> Option<Self> {
        if let Some(value) = self.fields.get(name) {
            return Some(value.clone());
        }
        if self.inherit
            && let Source::Parameter(path) = &self.source
            && path.matches('.').count() < MAX_FIELDS
        {
            return Some(Self::new(Source::Parameter(format!("{path}.{name}"))));
        }
        None
    }

    // Bound snapshots as well as propagation. Self-referential writes must
    // not create an exponentially growing sequence of copied objects.
    fn limit(&mut self, remaining: usize) {
        if remaining == 0 {
            self.invalidate();
        } else {
            for child in self.fields.values_mut() {
                child.limit(remaining - 1);
            }
        }
    }

    fn invalidate(&mut self) {
        self.inherit = false;
        self.fields.clear();
    }

    pub(super) fn bind(&self, name: &str, out: &mut Arguments) {
        if name.matches('.').count() > MAX_FIELDS {
            return;
        }
        match &self.source {
            Source::RawFile => {
                out.known.push(predicates::evidence(name, "file"));
                out.known.push(predicates::evidence(name, "raw file"));
            }
            Source::File { buffered_reader } => {
                out.known.push(predicates::evidence(name, "file"));
                if *buffered_reader {
                    out.known
                        .push(predicates::evidence(name, "buffered reader"));
                }
            }
            Source::Exact(types) => {
                out.known.push(predicates::concrete(name, types));
                for (present, method) in self.stream_methods.into_iter().zip(["read", "write"]) {
                    if present {
                        out.known.push(predicates::evidence(name, method));
                    }
                }
                out.known
                    .push((format!("{name} is None"), types[0] == "NoneType"));
                if let Some(truth) = self.literal_truth {
                    out.known.push((format!("{name} truth"), truth));
                }
            }
            Source::Parameter(path) => {
                let source = if self.inherit {
                    path.clone()
                } else {
                    format!("{path}!")
                };
                out.forwarded.push((name.to_owned(), source));
            }
        }
        for (field, value) in &self.fields {
            value.bind(&format!("{name}.{field}"), out);
        }
    }
}

// ty follows local copies back to one allocation or parameter. Mutations
// through a second name must invalidate the same allocation.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Root {
    Parameter(String),
    Allocation(TextSize),
}

impl Root {
    fn from_origin(origin: &Expr) -> Option<Self> {
        match origin {
            Expr::Name(name) => Some(Self::Parameter(name.id.to_string())),
            Expr::Call(call) => Some(Self::Allocation(call.start())),
            _ => None,
        }
    }
}

#[derive(Clone)]
pub(super) struct ContextCall {
    pub(super) method: DefinitionKey,
    pub(super) fields: Vec<(String, bool)>,
}

#[derive(Default, Clone)]
pub(super) struct Locals {
    optional: optional::OptionalFields,
    values: BTreeMap<Root, Object>,
    reads: BTreeMap<TextSize, Option<Object>>,
    pub(super) type_mutation: bool,
    pub(super) context_calls: BTreeMap<TextSize, ContextCall>,
    pub(super) conditional_writes: BTreeMap<TextSize, Vec<(String, bool)>>,
    pub(super) depth: usize,
}

impl<'db> SemanticCollector<'_, 'db> {
    pub(super) fn parameter_path(&self, expr: &Expr) -> Option<String> {
        if let Source::Parameter(path) = self.object(expr)?.source {
            Some(path)
        } else {
            None
        }
    }

    pub(super) fn object(&self, expr: &Expr) -> Option<Object> {
        self.object_at(expr, 0)
    }

    fn object_at(&self, expr: &Expr, depth: usize) -> Option<Object> {
        if depth > MAX_FIELDS || self.objects.depth == 0 {
            return None;
        }
        if !matches!(expr, Expr::Name(_) | Expr::Call(_) | Expr::Attribute(_)) {
            return None;
        }
        let module = self.facade.load_module(self.model.file());
        let origin = self.origin(&module, expr)?;
        self.object_from_origin(origin, depth)
    }

    // Use the same reaching definition for scalar facts, object snapshots,
    // and mutations. Chasing a chain of copies can involve several ty queries.
    pub(super) fn object_from_origin(&self, origin: &Expr, depth: usize) -> Option<Object> {
        if self.objects.depth == 0 || depth > MAX_FIELDS {
            return None;
        }
        if let Expr::Attribute(attr) = origin {
            if let Some(snapshot) = self.objects.reads.get(&attr.start()) {
                return snapshot.clone();
            }
            let owner = self.object_at(&attr.value, depth + 1)?;
            return owner.field(attr.attr.as_str());
        }
        let root = Root::from_origin(origin)?;
        self.root_object(&root, origin, depth)
    }

    fn root_object(&self, root: &Root, origin: &Expr, depth: usize) -> Option<Object> {
        if let Some(value) = self.objects.values.get(root) {
            return Some(value.clone());
        }
        match origin {
            Expr::Name(name) => Some(Object::new(Source::Parameter(name.id.to_string()))),
            Expr::Call(call) => {
                if let Some(buffered_reader) = self.file_open_mode(call) {
                    if !buffered_reader && self.raw_open(call) {
                        return Some(Object::new(Source::RawFile));
                    }
                    return Some(Object::new(Source::File { buffered_reader }));
                }
                if let Some(pipes) = self.popen_pipes(call) {
                    let mut child = Object::new(Source::Exact(vec!["subprocess.Popen".into()]));
                    for pipe in pipes {
                        child.fields.insert(
                            pipe.into(),
                            Object::new(Source::File {
                                buffered_reader: true,
                            }),
                        );
                    }
                    return Some(child);
                }
                let types = classes::constructor(self.model, origin)?;
                let mut result = Object::new(Source::Exact(types));
                if depth < MAX_FIELDS
                    && let Some(def) = classes::definition(self.model, &call.func)
                {
                    self.initial_fields(
                        &mut result.fields,
                        def,
                        call,
                        depth,
                        false,
                        Some(&mut result.stream_methods),
                    );
                }
                Some(result)
            }
            _ => None,
        }
    }

    fn field_value(&self, expr: &Expr, depth: usize) -> Option<Object> {
        if depth > MAX_FIELDS {
            return None;
        }
        if expr.is_name_expr() {
            let module = self.facade.load_module(self.model.file());
            let origin = self.origin(&module, expr)?;
            return Object::literal(origin).or_else(|| self.object_from_origin(origin, depth));
        }
        Object::literal(expr).or_else(|| self.object_at(expr, depth))
    }

    fn initial_argument(
        &self,
        model: &SemanticModel<'_>,
        init: &ast::StmtFunctionDef,
        call: &ast::ExprCall,
        name: &str,
        depth: usize,
    ) -> Option<Object> {
        let (i, param) = init
            .parameters
            .iter_non_variadic_params()
            .enumerate()
            .skip(1)
            .find(|(_, p)| p.name().as_str() == name)?;
        if let Some(kw) = call.arguments.find_keyword(name) {
            return self.field_value(&kw.value, depth + 1);
        }
        let positional = init.parameters.posonlyargs.len() + init.parameters.args.len();
        if i < positional
            && let Some(arg) = call.arguments.find_positional(i - 1)
        {
            return self.field_value(arg, depth + 1);
        }
        if call.arguments.args.iter().any(Expr::is_starred_expr)
            || call.arguments.keywords.iter().any(|kw| kw.arg.is_none())
        {
            return None;
        }
        let default = param.default()?;
        Object::literal(default)
            .or_else(|| classes::constructor(model, default).map(|v| Object::new(Source::Exact(v))))
    }

    // Only the first use of a fresh, self-returning async context can
    // consume the constructor snapshot. Do not transfer through arbitrary
    // __aenter__ code, intervening statements, or a replacement receiver.
    pub(super) fn context_call(&mut self, stmt: &ast::StmtWith) {
        let [item] = stmt.items.as_slice() else {
            return;
        };
        let Some(Expr::Name(local)) = item.optional_vars.as_deref() else {
            return;
        };
        let Some(constructor) = item.context_expr.as_call_expr() else {
            return;
        };
        let first = match stmt.body.first() {
            Some(Stmt::Try(t)) => t.body.first(),
            other => other,
        };
        let Some(Stmt::For(iter)) = first else { return };
        let Some(call) = iter.iter.as_call_expr() else {
            return;
        };
        if !iter.is_async
            || !matches!(&*call.func, Expr::Name(n) if n.id == local.id)
            || !call.arguments.keywords.is_empty()
            || !call
                .arguments
                .args
                .iter()
                .all(|a| a.is_literal_expr() || matches!(a, Expr::Name(n) if n.id != local.id))
        {
            return;
        }
        let Some(def) = classes::definition(self.model, &constructor.func) else {
            return;
        };
        let Some((method, receiver)) = self.context_receiver(def) else {
            return;
        };
        let mut fields = BTreeMap::new();
        self.initial_fields(&mut fields, def, constructor, 0, true, None);
        let mut out = Arguments::default();
        for (field, value) in fields {
            if value.literal_truth.is_some() {
                value.bind(&format!("{receiver}.{field}"), &mut out);
            }
        }
        if !out.known.is_empty() {
            self.objects.context_calls.insert(
                call.start(),
                ContextCall {
                    method,
                    fields: out.known,
                },
            );
        }
    }

    fn context_receiver(&self, mut def: Definition<'db>) -> Option<(DefinitionKey, String)> {
        let db = self.model.db();
        let mut receiver = None;
        for _ in 0..32 {
            let DefinitionKind::Class(class) = def.kind(db) else {
                return None;
            };
            if !self.facade.project.contains_raw_file(def.file(db)) {
                return None;
            }
            let module = self.facade.load_module(def.file(db));
            let class = class.node(&module);
            let methods = class.body.iter().filter_map(Stmt::as_function_def_stmt);
            if !class.decorator_list.is_empty()
                || methods.clone().any(|m| {
                    matches!(
                        m.name.as_str(),
                        "__new__" | "__setattr__" | "__getattribute__" | "__getattr__"
                    )
                })
            {
                return None;
            }
            if receiver.is_none() {
                let invoke = methods.clone().find(|m| m.name.as_str() == "__call__")?;
                if !invoke.decorator_list.is_empty() {
                    return None;
                }
                let scope = self.facade.function_scope(
                    def.file(db),
                    Some(&self.facade.definition_name(def)),
                    invoke,
                );
                let method = self
                    .facade
                    .qualified_target(def, &scope)
                    .definition()?
                    .clone();
                let name = invoke.parameters.iter_non_variadic_params().next()?.name();
                receiver = Some((method, name.to_string()));
            }
            if let Some(enter) = methods.clone().find(|m| m.name.as_str() == "__aenter__") {
                let [Stmt::Return(ret)] = enter.body.as_slice() else {
                    return None;
                };
                let name = ret.value.as_ref()?.as_name_expr()?;
                return (enter.is_async
                    && enter.decorator_list.is_empty()
                    && name.id.as_str()
                        == enter
                            .parameters
                            .iter_non_variadic_params()
                            .next()?
                            .name()
                            .as_str())
                .then_some(receiver)
                .flatten();
            }
            let [base] = class.bases() else { return None };
            def = classes::definition(&SemanticModel::new(db, def.program_file(db)), base)?;
        }
        None
    }

    // Inspect only plain instance stores in a statically selected __init__.
    // Conditional writes, custom setters or an escaping self cancel evidence.
    fn initial_fields(
        &self,
        result: &mut BTreeMap<String, Object>,
        mut def: Definition<'db>,
        call: &ast::ExprCall,
        depth: usize,
        context: bool,
        mut stream_methods: Option<&mut [bool; 2]>,
    ) {
        let db = self.model.db();
        for _ in 0..32 {
            let DefinitionKind::Class(c) = def.kind(db) else {
                return;
            };
            if !self.facade.project.contains_raw_file(def.file(db)) {
                return;
            }
            let module = self.facade.load_module(def.file(db));
            let class = c.node(&module);
            let model = SemanticModel::new(db, def.program_file(db));
            let mut methods = class.body.iter().filter_map(Stmt::as_function_def_stmt);
            for method in methods.clone() {
                if matches!(method.name.as_str(), "__setattr__" | "__getattr__") {
                    return;
                }
                if let Some(flags) = stream_methods.as_mut()
                    && method.decorator_list.is_empty()
                {
                    match method.name.as_str() {
                        "read" => flags[0] = true,
                        "write" => flags[1] = true,
                        _ => {}
                    }
                }
            }
            let Some(init) = methods.find(|f| f.name.as_str() == "__init__") else {
                if let [base] = class.bases()
                    && let Some(parent) = classes::definition(&model, base)
                {
                    def = parent;
                    continue;
                }
                return;
            };
            if !init.decorator_list.is_empty() {
                return;
            }
            let Some(receiver) = init.parameters.iter_non_variadic_params().next() else {
                return;
            };
            if !context && depth < MAX_FIELDS && class.decorator_list.is_empty() {
                self.stream_fields(result, &model, class, init, call);
            }
            let mut fields = BTreeMap::new();
            for (index, stmt) in init.body.iter().enumerate() {
                let (target, value) = match stmt {
                    Stmt::Expr(e) if e.value.is_string_literal_expr() => continue,
                    Stmt::Expr(e)
                        if index == 0 && context && base_initializer(&model, &e.value) =>
                    {
                        continue;
                    }
                    Stmt::Pass(_) => continue,
                    Stmt::Assign(a) if a.targets.len() == 1 => (&a.targets[0], a.value.as_ref()),
                    Stmt::AnnAssign(a) => {
                        let Some(value) = a.value.as_deref() else {
                            continue;
                        };
                        (a.target.as_ref(), value)
                    }
                    _ => return,
                };
                let Some(attr) = target.as_attribute_expr() else {
                    return;
                };
                if attr
                    .value
                    .as_name_expr()
                    .is_none_or(|n| n.id.as_str() != receiver.name().as_str())
                    || self.facade.property_accessor(&model, attr).is_some()
                {
                    return;
                }
                let field = attr.attr.to_string();
                fields.remove(&field);
                let object = match value {
                    Expr::Name(name) => {
                        if name.id.as_str() == receiver.name().as_str() {
                            return;
                        }
                        self.initial_argument(&model, init, call, name.id.as_str(), depth)
                    }
                    Expr::Call(c) if c.arguments.is_empty() => {
                        classes::constructor(&model, value).map(|v| Object::new(Source::Exact(v)))
                    }
                    _ if value.is_literal_expr() => Object::literal(value),
                    _ => return,
                };
                if let Some(object) = object {
                    fields.insert(field, object.captured());
                }
            }
            *result = fields;
            return;
        }
    }

    pub(super) fn write_field(&mut self, target: &Expr, rhs: Option<&Expr>) {
        // A local copy observes the field now, not when that copy is read.
        if target.is_name_expr()
            && let Some(source @ Expr::Attribute(_)) = rhs
        {
            let snapshot = self.object(source);
            self.objects.reads.insert(source.start(), snapshot);
        }
        let Some(attr) = target.as_attribute_expr() else {
            return;
        };
        let module = self.facade.load_module(self.model.file());
        let Some((origin, root)) = self
            .origin(&module, &attr.value)
            .and_then(|origin| Some((origin, Root::from_origin(origin)?)))
        else {
            if let Expr::Attribute(parent) = attr.value.as_ref() {
                self.escape(&parent.value);
            }
            return;
        };
        if self.objects.depth == 0 {
            return;
        }
        let Some(mut owner) = self.root_object(&root, origin, 0) else {
            return;
        };
        if matches!(&root,Root::Parameter(name) if name=="self") {
            self.load_optional(&attr.value);
            self.objects.optional.write(attr);
        }
        if self.objects.depth != 1 || self.facade.property_accessor(self.model, attr).is_some() {
            owner.invalidate();
        } else {
            owner.inherit = false;
            owner.fields.remove(attr.attr.as_str());
            if let Some(mut value) = rhs.and_then(|rhs| self.field_value(rhs, 0))
                && (value.literal_truth.is_none() || matches!(owner.source, Source::Exact(_)))
            {
                value.limit(MAX_FIELDS - 1);
                owner.fields.insert(attr.attr.to_string(), value.captured());
            }
        }
        self.objects.values.insert(root, owner);
    }

    pub(super) fn escape(&mut self, expr: &Expr) {
        self.invalidate_object(expr, None);
    }
    fn invalidate_object(
        &mut self,
        expr: &Expr,
        argument: Option<(&ast::ExprCall, usize, Option<&str>)>,
    ) {
        if !expr.is_name_expr() {
            return;
        }
        let module = self.facade.load_module(self.model.file());
        let Some(origin) = self.origin(&module, expr) else {
            return;
        };
        let Some(root) = Root::from_origin(origin) else {
            return;
        };
        if matches!(&root,Root::Parameter(name) if name=="self") {
            if let Some((call, index, kw)) = argument {
                self.register_receiver(expr, call, index, kw);
            } else {
                self.objects.optional.clear();
            }
        }
        if self.objects.depth == 0 {
            return;
        }
        // Avoid cloning the entire snapshot just to discard all its fields.
        if let Some(obj) = self.objects.values.get_mut(&root) {
            obj.invalidate();
            obj.passed |= argument.is_some();
        } else if let Some(mut obj) = self.root_object(&root, origin, 0) {
            obj.invalidate();
            obj.passed |= argument.is_some();
            self.objects.values.insert(root, obj);
        }
    }
}

// A cooperative base initializer precedes the plain, unconditional
// stores being read. Never infer the base class's own fields here.
fn base_initializer(model: &SemanticModel<'_>, expr: &Expr) -> bool {
    let Some(call) = expr.as_call_expr() else {
        return false;
    };
    let Some(attr) = call.func.as_attribute_expr() else {
        return false;
    };
    let Some(base) = attr.value.as_call_expr() else {
        return false;
    };
    let db = model.db();
    call.arguments.is_empty()
        && attr.attr.as_str() == "__init__"
        && base.arguments.is_empty()
        && classes::definition(model, &base.func).is_some_and(|def| {
            def.name(db).as_deref() == Some("super") && def.file(db).path(db).is_vendored_path()
        })
}
