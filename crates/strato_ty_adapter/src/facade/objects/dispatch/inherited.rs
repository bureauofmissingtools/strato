//! An async entry defined on a base class can be inherited verbatim. At
//! this entry alone, a concrete subclass supplies its own implementation
//! of an abstract hook, or initializes an otherwise empty field.
use super::{Class, Flow, SemanticCollector, Source, Use};
use crate::{
    facade::{external, imported_symbol},
    predicates,
    targets::{AdapterFileSemantics, ResolvedTarget},
};
use ruff_python_ast::{self as ast, Expr, Stmt};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use ty_python_core::definition::DefinitionKind;

#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub(super) struct Hooks {
    required: BTreeSet<String>,
    empty: BTreeSet<String>,
    initialized: BTreeMap<String, String>,
    constructed: BTreeMap<String, Vec<String>>,
}

fn field<'a>(expr: &'a Expr, owner: &str) -> Option<&'a str> {
    let attr = expr.as_attribute_expr()?;
    (attr.value.as_name_expr()?.id.as_str() == owner).then(|| attr.attr.as_str())
}

impl SemanticCollector<'_, '_> {
    // An eagerly consumed generator can reference the enclosing receiver.
    // Do not forward mutable fields from the time of generator creation.
    pub(super) fn inherited_field(&self, expr: &Expr) -> Option<String> {
        let attr = expr.as_attribute_expr()?;
        let reaching = self
            .model
            .reaching_definitions(attr.value.as_name_expr()?)?;
        let [param] = reaching.definitions() else {
            return None;
        };
        let db = self.model.db();
        if param.file(db) != self.model.file() || !param.kind(db).is_parameter_def() {
            return None;
        }
        let module = self.facade.load_module(self.model.file());
        let scope = param.scope(db);
        let class = scope
            .scope(db)
            .parent()?
            .to_scope_id(db, self.model.program_file())
            .node(db)
            .as_class()?
            .node(&module);
        let key = super::classes::class_key(self.model.file_path().as_ref(), class);
        let parent = self.dispatch.classes.get(&key)?;
        if !parent.inherited.empty.contains(attr.attr.as_str()) {
            return None;
        }
        Some(format!("{}.{}", attr.value.as_name_expr()?.id, attr.attr))
    }

    // Optional imports often bind None on ImportError. Only the imported
    // module can supply the constructor on a completed initialization.
    fn external_factory(&self, expr: &Expr) -> Option<String> {
        match self.target(expr) {
            ResolvedTarget::ExternalQualifiedNames(names) if names.len() == 1 => {
                return names.into_iter().next();
            }
            ResolvedTarget::Unknown => {}
            _ => return None,
        }
        let attr = expr.as_attribute_expr()?;
        let base = attr.value.as_name_expr()?;
        let reaching = self.model.reaching_definitions(base)?;
        let [a, b] = reaching.definitions() else {
            return None;
        };
        let db = self.model.db();
        let module = self.facade.load_module(self.model.file());
        if a.file(db) != self.model.file() || b.file(db) != self.model.file() {
            return None;
        }
        let ((DefinitionKind::Import(import), DefinitionKind::Assignment(assignment))
        | (DefinitionKind::Assignment(assignment), DefinitionKind::Import(import))) =
            (a.kind(db), b.kind(db))
        else {
            return None;
        };
        let alias = import.alias(&module);
        (assignment.value(&module).is_none_literal_expr() && !alias.name.contains('.'))
            .then(|| format!("{}.{}", alias.name, attr.attr))
    }

    // A later super().__init__ may replace the field. Require a complete
    // chain of local bases with no other stores or dynamic dispatch.
    fn base_preserves(&self, class: &ast::StmtClassDef, field: &str) -> Option<()> {
        let db = self.model.db();
        let module = self.facade.load_module(self.model.file());
        let mut bases = class.bases();
        for _ in 0..32 {
            if bases.is_empty() {
                return Some(());
            }
            let [base] = bases else { return None };
            let def = super::classes::definition(self.model, base)?;
            let DefinitionKind::Class(c) = def.kind(db) else {
                return None;
            };
            if def.file(db) != self.model.file() {
                return None;
            }
            let parent = c.node(&module);
            if !parent.decorator_list.is_empty()
                || !parent.keywords().is_empty()
                || super::fallback::field_writes(parent)?.names.contains(field)
                || parent
                    .body
                    .iter()
                    .filter_map(Stmt::as_function_def_stmt)
                    .any(|f| {
                        matches!(
                            f.name.as_str(),
                            "__new__" | "__setattr__" | "__getattribute__"
                        ) || f.name.as_str() == field
                    })
            {
                return None;
            }
            bases = parent.bases();
        }
        None
    }

    pub(super) fn inherited_hooks(&self, class: &ast::StmtClassDef, entry: &Class) -> Hooks {
        let mut hooks = Hooks::default();
        for f in class.body.iter().filter_map(Stmt::as_function_def_stmt) {
            if let [d] = f.decorator_list.as_slice()
                && imported_symbol(self.model, &d.expression, false).as_deref()
                    == Some("abc.abstractmethod")
            {
                hooks.required.insert(f.name.to_string());
            }
            if f.name.as_str() != "__init__" {
                continue;
            }
            let Some(Some(init)) = entry.members.get("__init__") else {
                continue;
            };
            let receiver = &init.params[0];
            for stmt in &f.body {
                // A subclass can extend a concrete hook using its own
                // resource. Require a direct construction, not an annotation
                // alone, and preserve the receiver only for this entry.
                if entry.local_parent
                    && class.decorator_list.is_empty()
                    && class.keywords().is_empty()
                    && !entry.members.contains_key("__new__")
                    && let Stmt::AnnAssign(a) = stmt
                    && let Some(name) = field(&a.target, receiver)
                    && let Some(value) = a.value.as_deref()
                    && let Some(types) = super::classes::constructor(self.model, value)
                    && types[0].starts_with("class:")
                {
                    hooks.constructed.insert(name.into(), types);
                }
                let Stmt::Assign(a) = stmt else { continue };
                let [target] = a.targets.as_slice() else {
                    continue;
                };
                let Some(name) = field(target, receiver) else {
                    continue;
                };
                if a.value.is_none_literal_expr() {
                    hooks.empty.insert(name.into());
                    continue;
                }
                if entry.parent.is_none() {
                    continue;
                }
                let Some(call) = a.value.as_call_expr() else {
                    continue;
                };
                let Some(factory) = field(&call.func, receiver) else {
                    continue;
                };
                if !matches!(entry.members.get(factory), Some(Some(m)) if m.usage==Some(Use::Value))
                {
                    continue;
                }
                let Some(factory) = class
                    .body
                    .iter()
                    .filter_map(Stmt::as_function_def_stmt)
                    .find(|f| f.name.as_str() == factory)
                else {
                    continue;
                };
                let [Stmt::Return(ret)] = factory.body.as_slice() else {
                    continue;
                };
                if let Some(ctor) = ret.value.as_deref().and_then(Expr::as_call_expr)
                    && let Some(owner) = self.external_factory(&ctor.func)
                {
                    hooks.initialized.insert(name.into(), owner);
                }
            }
        }
        if !hooks.empty.is_empty() || !hooks.initialized.is_empty() || !hooks.constructed.is_empty()
        {
            let repeated = super::fallback::field_writes(class);
            let stable = |name: &String| {
                repeated
                    .as_ref()
                    .is_some_and(|writes| !writes.repeated.contains(name))
                    && !entry.members.contains_key(name)
                    && !entry.members.contains_key("__setattr__")
                    && !entry.members.contains_key("__getattribute__")
            };
            hooks.empty.retain(stable);
            hooks.initialized.retain(|name, _| stable(name));
            hooks
                .constructed
                .retain(|name, _| stable(name) && self.base_preserves(class, name).is_some());
        }
        hooks
    }
}

pub(super) fn resolve(
    files: &mut [&mut AdapterFileSemantics],
    classes: &BTreeMap<String, Arc<Class>>,
    flow: &Flow,
) {
    // Imported extension classes (including test doubles) are not evidence
    // that the declaring module exposes that implementation as its own API.
    for child in classes.values().filter(|child| child.local_parent) {
        let Some(parent) = child.parent.as_ref().and_then(|p| classes.get(p)) else {
            continue;
        };
        let hooks = &parent.inherited;
        if (hooks.required.is_empty()
            && child.inherited.initialized.is_empty()
            && child.inherited.constructed.is_empty())
            || !child.inherited.required.is_empty()
            || !hooks
                .required
                .iter()
                .all(|h| matches!(child.members.get(h), Some(Some(_))))
        {
            continue;
        }
        for (name, member) in &parent.members {
            let Some(entry) = member else { continue };
            if entry.usage != Some(Use::Await) || child.members.contains_key(name) {
                continue;
            }
            let Some(uses) = flow.uses.get(entry.key.as_str()) else {
                continue;
            };
            for &(i, j) in &uses.sites {
                let file = &mut *files[i];
                let site = &file.dispatch.sites[j];
                let Source::Parameter(path) = &site.receiver.source else {
                    continue;
                };
                if site.usage.is_none() {
                    continue;
                }
                let original = &file.calls[site.index];
                let mut call = if path == &entry.params[0] {
                    let Some(Some(m)) = child.members.get(&site.member) else {
                        continue;
                    };
                    if !site.executes(m) {
                        continue;
                    }
                    let mut call = site.specialize(original, m, None);
                    if !hooks.required.contains(&site.member) {
                        let Some(Some(base)) = parent.members.get(&site.member) else {
                            continue;
                        };
                        if original.target.definition() != Some(&base.key)
                            || child.inherited.constructed.is_empty()
                        {
                            continue;
                        }
                        let Some(calls) = flow.uses.get(m.key.as_str()) else {
                            continue;
                        };
                        let mut bound = false;
                        for (field, types) in &child.inherited.constructed {
                            let path = format!("{}.{field}", m.params[0]);
                            if calls.sites.iter().any(|&(f, j)| {
                                f == i
                                    && matches!(
                                        &file.dispatch.sites[j].receiver.source,
                                        Source::Parameter(p) if *p == path
                                    )
                            }) {
                                call.bindings.push(predicates::concrete(&path, types));
                                bound = true;
                            }
                        }
                        if !bound {
                            continue;
                        }
                    }
                    call
                } else {
                    let Some((receiver, field)) = path.split_once('.') else {
                        continue;
                    };
                    if receiver != entry.params[0]
                        || !hooks.empty.contains(field)
                        || !original.target.is_unknown()
                    {
                        continue;
                    }
                    let Some(owner) = child.inherited.initialized.get(field) else {
                        continue;
                    };
                    let mut call = original.clone();
                    call.target = external(format!("{owner}.{}", site.member));
                    call
                };
                call.conditions.push((predicates::ENTRY_ONLY.into(), true));
                file.calls.push(call);
            }
        }
    }
}
