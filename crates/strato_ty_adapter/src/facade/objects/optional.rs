//! Keep a constructor's optional argument separate from mutable object
//! snapshots. A write to a sibling field does not change None identity.
//! Only forward along direct self calls, never via an escaped allocation.
use super::{Arguments, SemanticCollector, classes};
use crate::callbacks;
use ruff_python_ast::{
    self as ast, Expr, ExprContext, Stmt,
    visitor::source_order::{SourceOrderVisitor, walk_expr, walk_stmt},
};
use ruff_text_size::Ranged;
use std::collections::BTreeMap;
use ty_python_core::{definition::DefinitionKind, scope::NodeWithScopeKind};
use ty_python_semantic::SemanticModel;

#[derive(Default, Clone)]
pub(super) struct OptionalFields {
    // Attribute -> direct initializer store and optional argument.
    fields: BTreeMap<String, (u32, String)>,
    loaded: bool,
    init: bool,
    mapping: Option<String>,
}

impl OptionalFields {
    pub(super) fn clear(&mut self) {
        self.loaded = true;
        self.fields.clear();
    }

    pub(super) fn write(&mut self, attr: &ast::ExprAttribute) {
        if let Some((site, _)) = self.fields.get_mut(attr.attr.as_str()) {
            if *site == u32::from(attr.start()) {
                *site = 0;
            } else {
                self.fields.remove(attr.attr.as_str());
            }
        }
    }
}

impl SemanticCollector<'_, '_> {
    pub(super) fn load_optional(&mut self, expr: &Expr) {
        if self.objects.optional.loaded {
            return;
        }
        self.objects.optional = self.optional_fields(expr).unwrap_or_default();
        self.objects.optional.loaded = true;
    }

    fn optional_fields(&self, expr: &Expr) -> Option<OptionalFields> {
        let def = self.local_definition(expr)?;
        let db = self.model.db();
        let module = self.facade.load_module(self.model.file());
        let scope = def.scope(db);
        let function = scope.node(db).as_function()?.node(&module);
        let class = scope
            .scope(db)
            .parent()?
            .to_scope_id(db, self.model.program_file())
            .node(db)
            .as_class()?
            .node(&module);
        if !class.decorator_list.is_empty()
            || !class.keywords().is_empty()
            || !function.decorator_list.is_empty()
        {
            return None;
        }
        let mut methods = class.body.iter().filter_map(Stmt::as_function_def_stmt);
        let init = methods.clone().find(|f| f.name.as_str() == "__init__")?;
        if !init.decorator_list.is_empty()
            || !init
                .parameters
                .iter_non_variadic_params()
                .any(|p| p.default().is_some_and(Expr::is_none_literal_expr))
            || methods.any(|m| {
                matches!(
                    m.name.as_str(),
                    "__new__" | "__getattribute__" | "__setattr__" | "__getattr__"
                )
            })
        {
            return None;
        }
        let mut result = OptionalFields {
            init: init.start() == function.start(),
            ..OptionalFields::default()
        };
        for stmt in &init.body {
            let (attr, value) = match stmt {
                Stmt::Assign(a) if a.targets.len() == 1 => (&a.targets[0], a.value.as_ref()),
                Stmt::AnnAssign(a) if a.value.is_some() => (&*a.target, a.value.as_deref()?),
                _ => continue,
            };
            let (Expr::Attribute(attr), Expr::Name(name)) = (attr, value) else {
                continue;
            };
            if attr
                .value
                .as_name_expr()
                .is_some_and(|n| n.id.as_str() == "self")
                && init.parameters.iter_non_variadic_params().any(|p| {
                    p.name().as_str() == name.id.as_str()
                        && p.default().is_some_and(Expr::is_none_literal_expr)
                })
                && self
                    .local_definition(value)
                    .is_some_and(|param| param.kind(db).is_parameter_def())
                && self.facade.property_accessor(self.model, attr).is_none()
            {
                result.fields.insert(
                    attr.attr.to_string(),
                    (
                        if result.init {
                            u32::from(attr.start())
                        } else {
                            0
                        },
                        name.id.to_string(),
                    ),
                );
            }
        }
        Some(result)
    }

    pub(in crate::facade) fn optional_path(&self, expr: &Expr) -> Option<String> {
        let attr = expr.as_attribute_expr()?;
        let fields = &self.objects.optional;
        if fields.init || self.parameter_path(&attr.value)?.as_str() != "self" {
            return None;
        }
        fields.fields.get(attr.attr.as_str())?;
        Some(format!("self.{}", attr.attr))
    }

    pub(in crate::facade) fn forward_optional(
        &self,
        receiver: &Expr,
        name: &str,
        out: &mut Arguments,
    ) {
        let fields = &self.objects.optional;
        if fields.fields.is_empty() || self.parameter_path(receiver).as_deref() != Some("self") {
            return;
        }
        for (key, (site, arg)) in &fields.fields {
            if *site != 0 {
                continue;
            }
            let dest = format!("{name}.{key}");
            if out.forwarded.iter().any(|(param, _)| *param == dest) {
                continue;
            }
            let source = if !fields.init {
                format!("self.{key}!")
            } else if let Some(mapping) = &fields.mapping {
                format!("<empty:{mapping}>{arg}!")
            } else {
                format!("{arg}!")
            };
            out.forwarded.push((dest, source));
        }
    }

    pub(in crate::facade) fn escape_argument(
        &mut self,
        expr: &Expr,
        call: &ast::ExprCall,
        index: usize,
        kw: Option<&str>,
    ) {
        self.invalidate_object(expr, Some((call, index, kw)));
    }

    pub(super) fn register_receiver(
        &mut self,
        expr: &Expr,
        call: &ast::ExprCall,
        index: usize,
        kw: Option<&str>,
    ) {
        self.load_optional(expr);
        if !self.objects.optional.fields.is_empty() {
            if let Some(writes) = helper_writes(self.model, call, index, kw, 0) {
                self.objects
                    .optional
                    .fields
                    .retain(|k, _| !writes.contains(k));
            } else if self.objects.optional.init
                && self.objects.optional.mapping.is_none()
                && let Some(mapping) = self.comprehension_mapping(expr)
            {
                self.objects.optional.mapping = Some(mapping);
            } else {
                self.objects.optional.clear();
            }
        }
    }

    fn comprehension_mapping(&self, expr: &Expr) -> Option<String> {
        let db = self.model.db();
        let scope = self
            .model
            .scope(expr.into())?
            .to_scope_id(db, self.model.program_file());
        let NodeWithScopeKind::DictComprehension(comp) = scope.node(db) else {
            return None;
        };
        let module = self.facade.load_module(self.model.file());
        let [generator] = comp.node(&module).generators.as_ref() else {
            return None;
        };
        let items = generator.iter.as_call_expr()?;
        let attr = items.func.as_attribute_expr()?;
        if !items.arguments.is_empty()
            || attr.attr.as_str() != "items"
            || !self
                .local_definition(&attr.value)?
                .kind(db)
                .is_parameter_def()
        {
            return None;
        }
        Some(attr.value.as_name_expr()?.id.to_string())
    }
}

// A registration helper may store the receiver or update another field.
// Reject rebinding, aliases, dynamic calls and arbitrary forwarding.
struct Uses<'a, 'db> {
    name: &'a str,
    model: &'a SemanticModel<'db>,
    depth: usize,
    writes: Option<Vec<String>>,
}
impl<'b> SourceOrderVisitor<'b> for Uses<'_, '_> {
    fn visit_stmt(&mut self, stmt: &'b Stmt) {
        if let Stmt::Assign(a) = stmt
            && a.value
                .as_name_expr()
                .is_some_and(|n| n.id.as_str() == self.name)
            && a.targets
                .iter()
                .all(|e| e.is_attribute_expr() || e.is_subscript_expr())
        {
            return;
        }
        walk_stmt(self, stmt);
    }
    fn visit_expr(&mut self, e: &'b Expr) {
        if self.writes.is_none() {
            return;
        }
        match e {
            Expr::Name(n) if n.id.as_str() == self.name => self.writes = None,
            Expr::Attribute(a)
                if a.value
                    .as_name_expr()
                    .is_some_and(|n| n.id.as_str() == self.name)
                    && a.ctx != ExprContext::Load =>
            {
                if let Some(writes) = &mut self.writes {
                    writes.push(a.attr.to_string());
                }
            }
            Expr::Compare(c)
                if c.operands.iter().all(|v| {
                    v.is_none_literal_expr()
                        || v.as_name_expr().is_some_and(|n| n.id.as_str() == self.name)
                }) => {}
            Expr::If(i)
                if i.test
                    .as_name_expr()
                    .is_some_and(|n| n.id.as_str() == self.name) =>
            {
                self.visit_expr(&i.body);
                self.visit_expr(&i.orelse);
            }
            Expr::Call(c)
                if c.arguments.args.iter().any(|arg| {
                    arg.as_name_expr()
                        .is_some_and(|n| n.id.as_str() == self.name)
                }) =>
            {
                self.visit_expr(&c.func);
                for (i, arg) in c.arguments.args.iter().enumerate() {
                    if arg
                        .as_name_expr()
                        .is_some_and(|n| n.id.as_str() == self.name)
                    {
                        if let Some(writes) = helper_writes(self.model, c, i, None, self.depth + 1)
                        {
                            if let Some(existing) = &mut self.writes {
                                existing.extend(writes);
                            }
                        } else {
                            self.writes = None;
                        }
                    } else {
                        self.visit_expr(arg);
                    }
                }
                for kw in &c.arguments.keywords {
                    self.visit_expr(&kw.value);
                }
            }
            _ => walk_expr(self, e),
        }
    }
}
fn helper_writes(
    model: &SemanticModel<'_>,
    call: &ast::ExprCall,
    index: usize,
    kw: Option<&str>,
    depth: usize,
) -> Option<Vec<String>> {
    if depth > 2 {
        return None;
    }
    let db = model.db();
    let def = classes::definition(model, &call.func)
        .or_else(|| callbacks::callable(model, &call.func))?;
    if def.file(db).path(db).is_vendored_path() {
        return (def.name(db).as_deref() == Some("ReferenceType")
            && def.file(db).path(db).as_str().ends_with("/weakref.pyi"))
        .then(Vec::new);
    }
    let parsed = ruff_db::parsed::parsed_module(db, def.python_file(db)).load(db);
    let (function, offset) = match def.kind(db) {
        DefinitionKind::Class(c) => (
            c.node(&parsed)
                .body
                .iter()
                .filter_map(Stmt::as_function_def_stmt)
                .find(|f| f.name.as_str() == "__init__")?,
            1,
        ),
        DefinitionKind::Function(f) => (f.node(&parsed), 0),
        _ => return None,
    };
    if !function.decorator_list.is_empty() {
        return None;
    }
    let p = if let Some(name) = kw {
        function
            .parameters
            .iter_non_variadic_params()
            .find(|p| p.name().as_str() == name)?
    } else {
        function
            .parameters
            .iter_non_variadic_params()
            .nth(index + offset)?
    };
    let mut uses = Uses {
        name: p.name().as_str(),
        model: &SemanticModel::new(db, def.program_file(db)),
        depth,
        writes: Some(Vec::new()),
    };
    uses.visit_body(&function.body);
    uses.writes
}
