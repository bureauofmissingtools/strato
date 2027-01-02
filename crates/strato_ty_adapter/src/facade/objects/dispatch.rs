//! Specialize member lookups only for types delivered to this exact receiver.
//! The index discovers candidate targets. Traversal still checks the receiver
//! on each individual route, including when simulating a migration.
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::sync::Arc;
mod chunked;
mod fallback;
mod fields;
mod inherited;
mod registries;
mod resources;

use super::{Arguments, Object, SemanticCollector, Source, classes};
use crate::{
    callbacks::{self, Use},
    predicates,
    targets::{
        AdapterCallKind as Kind, AdapterCallSemantic as Call, AdapterFileSemantics, DefinitionKey,
        ResolvedTarget,
    },
};
use ruff_python_ast::{self as ast, Expr, Stmt};
use ruff_text_size::Ranged;
use ty_python_core::definition::DefinitionKind;

#[derive(Default, Debug, Clone, PartialEq, Eq)]
pub(crate) struct Dispatch {
    classes: BTreeMap<String, Arc<Class>>,
    // Only the collector appends sites. Receiver resolution mutates calls,
    // so its working copies can share this index with the tracked file.
    sites: Arc<Vec<Site>>,
    // Dispatch can replace a call, add guards or append specializations.
    // Record in-place changes so the next pass can reuse the untouched calls.
    rewritten: Vec<usize>,
    stored: Vec<(usize, String, String)>,
    sqlite_apis: bool,
    resources: resources::Resources,
    registries: registries::Registries,
}

impl Dispatch {
    pub(in crate::facade) fn restore_calls(&self, calls: &mut Vec<Call>, pristine: &[Call]) {
        calls.truncate(pristine.len());
        for &index in &self.rewritten {
            // Appended specializations have already been truncated.
            if let Some(original) = pristine.get(index) {
                calls[index].clone_from(original);
            }
        }
    }

    pub(in crate::facade) fn new(source: &str) -> Self {
        Self {
            sqlite_apis: source.contains("sqlite3"),
            ..Self::default()
        }
    }
}

#[derive(Default, Debug, Clone, PartialEq, Eq)]
struct Class {
    parent: Option<String>,
    local_parent: bool,
    inherited: inherited::Hooks,
    fallback: Option<BTreeSet<String>>,
    // A shadowing attribute, including an unsupported decorator, must
    // never expose the inherited implementation.
    members: BTreeMap<String, Option<Member>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Member {
    key: DefinitionKey,
    usage: Option<Use>,
    params: Vec<String>,
    defaults: Vec<(usize, Arguments)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Site {
    index: usize,
    conditions: usize,
    receiver: Object,
    inherited_only: bool,
    member: String,
    usage: Option<Use>,
    args: Vec<(usize, Arguments)>,
    keywords: Arguments,
    omitted: Option<(usize, BTreeSet<String>)>,
}

impl SemanticCollector<'_, '_> {
    pub(in crate::facade) fn index_class(&mut self, class: &ast::StmtClassDef) {
        if self.scope.is_some() || self.is_stub {
            return;
        }
        let mut entry = Class::default();
        let db = self.model.db();
        if let [base] = class.bases()
            && let Some(parent) = classes::definition(self.model, base)
            && let DefinitionKind::Class(c) = parent.kind(db)
            && self.facade.project.contains_raw_file(parent.file(db))
        {
            let parsed = self.facade.load_module(parent.file(db));
            entry.local_parent = parent.file(db) == self.model.file();
            entry.parent = Some(classes::class_key(
                parent.file(db).path(db).as_ref(),
                c.node(&parsed),
            ));
        }
        for stmt in &class.body {
            match stmt {
                Stmt::FunctionDef(f) => {
                    let name = f.name.to_string();
                    let usage = callbacks::execution(f, self.model);
                    let getter = if let [decorator] = f.decorator_list.as_slice() {
                        // A setter/deleter augments an existing descriptor.
                        if let Expr::Attribute(attr) = &decorator.expression
                            && matches!(attr.attr.as_str(), "setter" | "deleter")
                            && attr
                                .value
                                .as_name_expr()
                                .is_some_and(|owner| owner.id.as_str() == f.name.as_str())
                            && entry
                                .members
                                .get(&name)
                                .is_some_and(|m| m.as_ref().is_some_and(|m| m.usage.is_none()))
                        {
                            continue;
                        }
                        classes::definition(self.model, &decorator.expression).is_some_and(|def| {
                            def.file(db).path(db).is_vendored_path()
                                && def
                                    .name(db)
                                    .is_some_and(|ident| ident.as_str() == "property")
                                && super::super::module_name(db, def.program_file(db)).as_deref()
                                    == Some("builtins")
                        })
                    } else {
                        false
                    };
                    let mut params = Vec::new();
                    let mut defaults = Vec::new();
                    for (i, param) in f.parameters.iter_non_variadic_params().enumerate() {
                        let name = param.name().as_str();
                        params.push(name.to_owned());
                        if i != 0
                            && let Some(value) = param.default()
                            && value.is_literal_expr()
                        {
                            let mut literal = Arguments::default();
                            self.value_facts(name, value, &mut literal);
                            defaults.push((i, literal));
                        }
                    }
                    let valid = !params.is_empty()
                        && (f.decorator_list.is_empty() || (getter && usage == Use::Value));
                    let scope =
                        self.facade
                            .function_scope(self.model.file(), Some(class.name.as_str()), f);
                    let key = DefinitionKey::new(format!("{}:{scope}", self.model.file_path()));
                    let member = valid.then_some(Member {
                        key,
                        usage: (!getter).then_some(usage),
                        params,
                        defaults,
                    });
                    if entry.members.insert(name.clone(), member).is_some() {
                        entry.members.insert(name, None);
                    }
                }
                Stmt::Assign(a) => {
                    for target in &a.targets {
                        if let Expr::Name(n) = target {
                            entry.members.insert(n.id.to_string(), None);
                        }
                    }
                }
                Stmt::AnnAssign(a) if a.value.is_some() => {
                    if let Expr::Name(n) = a.target.as_ref() {
                        entry.members.insert(n.id.to_string(), None);
                    }
                }
                _ => {}
            }
        }
        let key = classes::class_key(self.model.file_path().as_ref(), class);
        entry.index_fallback(class);
        entry.inherited = self.inherited_hooks(class, &entry);
        self.index_resources(class, &entry);
        self.dispatch.classes.insert(key, Arc::new(entry));
    }

    pub(in crate::facade) fn member_site(
        &mut self,
        attr: &ast::ExprAttribute,
        index: usize,
        method: Option<(&ast::ExprCall, Use)>,
    ) {
        if method.is_some() {
            self.registry_receiver(attr, index);
        }
        let (receiver, inherited_only) = if let Some(obj) = self.object(&attr.value) {
            (obj, false)
        } else if method.is_some()
            && self.calls.len() == index
            && let Some(path) = self.item_path(&attr.value)
        {
            (Object::new(Source::Parameter(path)), false)
        } else if !self.resuming.is_empty()
            && method.is_some()
            && let Some(path) = self.inherited_field(&attr.value)
        {
            (Object::new(Source::Parameter(path)), true)
        } else {
            return;
        };
        let mut args = Vec::new();
        let mut keywords = Arguments::default();
        if let Some((call, _)) = method {
            for (i, arg) in call
                .arguments
                .args
                .iter()
                .take_while(|a| !a.is_starred_expr())
                .enumerate()
            {
                let mut bindings = Arguments::default();
                self.argument_facts("", arg, &mut bindings);
                if !bindings.known.is_empty() || !bindings.forwarded.is_empty() {
                    args.push((i, bindings));
                }
            }
            for kw in &call.arguments.keywords {
                if let Some(name) = &kw.arg {
                    self.argument_facts(name.as_str(), &kw.value, &mut keywords);
                }
            }
        }
        if self.calls.len() == index {
            let range = method.map_or_else(|| attr.attr.range(), |(c, _)| c.range());
            let fact = self.push(range, ResolvedTarget::Unknown);
            fact.kind = if method.is_some() {
                Kind::MethodCall
            } else {
                Kind::AttributeRead
            };
        }
        let usage = method.map(|(_, usage)| usage);
        // A spread may supply any otherwise missing argument.
        let omitted = method.and_then(|(call, _)| {
            if call.arguments.args.iter().any(Expr::is_starred_expr) {
                return None;
            }
            let names = call
                .arguments
                .keywords
                .iter()
                .map(|kw| kw.arg.as_ref().map(ToString::to_string))
                .collect::<Option<_>>()?;
            Some((call.arguments.args.len(), names))
        });
        Arc::make_mut(&mut self.dispatch.sites).push(Site {
            index,
            conditions: self.calls[index].conditions.len(),
            receiver,
            inherited_only,
            member: attr.attr.to_string(),
            usage,
            args,
            keywords,
            omitted,
        });
    }
}

pub(super) fn single_store(class: &ast::StmtClassDef, field: &str) -> bool {
    fallback::field_writes(class).is_some_and(|writes| !writes.repeated.contains(field))
}

fn lookup<'a>(
    classes: &'a BTreeMap<String, Arc<Class>>,
    mut class: &'a str,
    name: &str,
) -> Option<&'a Member> {
    // An incomplete base hierarchy proves only overrides declared
    // on the actual receiver. Do not select a different inherited body.
    if let Some(key) = class.strip_prefix("direct:") {
        return classes.get(key)?.members.get(name)?.as_ref();
    }
    for _ in 0..32 {
        let entry = classes.get(class)?;
        if let Some(member) = entry.members.get(name) {
            return member.as_ref();
        }
        class = entry.parent.as_deref()?;
    }
    None
}

impl Site {
    fn executes(&self, member: &Member) -> bool {
        // An ordinary method executes immediately, even inside await.
        // Calling a coroutine or generator only constructs a suspended value.
        self.usage == member.usage || member.usage == Some(Use::Value)
    }

    fn specialize(&self, original: &Call, member: &Member, guard: Option<&str>) -> Call {
        let mut call = original.clone();
        if original.target.definition() != Some(&member.key) {
            // Callback invocation locations belong to the original method.
            call.invoked.clear();
        }
        call.target = ResolvedTarget::new(member.key.clone());
        call.kind = if self.usage.is_some() {
            Kind::MethodCall
        } else {
            Kind::DescriptorRead
        };
        // The original edge accumulates exclusions for other overrides.
        // The specialized edge needs only the original branch predicates.
        call.conditions.truncate(self.conditions);
        if let Some(guard) = guard {
            call.conditions.push((guard.to_owned(), true));
        }
        let mut bindings = self.keywords.clone();
        self.receiver.bind(&member.params[0], &mut bindings);
        for (i, arg) in &self.args {
            if let Some(param) = member.params.get(i + 1) {
                for (key, value) in &arg.known {
                    bindings.known.push((format!("{param}{key}"), *value));
                }
                for (key, source) in &arg.forwarded {
                    bindings
                        .forwarded
                        .push((format!("{param}{key}"), source.clone()));
                }
            }
        }
        if let Some((positional, names)) = &self.omitted {
            for (index, default) in &member.defaults {
                if index > positional && !names.contains(&member.params[*index]) {
                    bindings.known.extend_from_slice(&default.known);
                }
            }
        }
        call.bindings = bindings.known;
        call.forwarded = bindings.forwarded;
        call
    }
}

type Index = (usize, usize);
type Evidence = (String, String);

#[derive(Default)]
struct Uses {
    sites: Vec<Index>,
    forwarding: Vec<Index>,
    seen: BTreeSet<Evidence>,
}

#[derive(Default)]
struct Flow {
    // IDs are assigned in source traversal order. Never derive an edge or
    // evidence order by iterating the lookup table.
    ids: HashMap<String, usize>,
    uses: Vec<Uses>,
    pending: VecDeque<(usize, Evidence)>,
}

impl Flow {
    fn register(&mut self, caller: String) -> usize {
        *self.ids.entry(caller).or_insert_with(|| {
            let id = self.uses.len();
            self.uses.push(Uses::default());
            id
        })
    }

    fn lookup(&self, name: &str) -> Option<&Uses> {
        self.ids.get(name).map(|&id| &self.uses[id])
    }

    fn seed(&mut self, files: &[&mut AdapterFileSemantics]) {
        // Only parameter-dependent sites and forwarders can consume evidence.
        // Register all forwarders before sending anything so a later-declared
        // helper still sees an earlier incoming call. Specialized edges are
        // emitted only by callers already registered for a site.
        let mut edges = Vec::new();
        for (i, file) in files.iter().enumerate() {
            for (j, call) in file.calls.iter().enumerate() {
                if (call.bindings.is_empty() && call.forwarded.is_empty())
                    || call.target.definition().is_none()
                    || call.enclosing_qualified_name.is_none()
                {
                    continue;
                }
                let owner = (!call.forwarded.is_empty())
                    .then(|| self.register(caller(file, call).expect("caller checked")));
                edges.push((owner, (i, j)));
            }
        }
        for (owner, (i, j)) in edges {
            self.edge(owner, (i, j), &files[i].calls[j]);
        }
    }

    fn send(&mut self, target: &str, path: &str, class: &str) {
        let Some(&id) = self.ids.get(target) else {
            return;
        };
        let evidence = (path.to_owned(), class.to_owned());
        if self.uses[id].seen.insert(evidence.clone()) {
            self.pending.push_back((id, evidence));
        }
    }

    fn forward(&mut self, call: &Call, (path, class): &Evidence) {
        let Some(target) = call.target.definition() else {
            return;
        };
        for (dest, source) in &call.forwarded {
            if let Some(key) = predicates::forward(path, source, dest) {
                self.send(target.as_str(), &key, class);
            }
        }
    }

    fn edge(&mut self, caller: Option<usize>, index: Index, call: &Call) {
        let Some(target) = call.target.definition() else {
            return;
        };
        for (key, _) in &call.bindings {
            if let Some((path, class)) = predicates::receiver(key)
                && (class.starts_with("class:") || class.starts_with("direct:class:"))
            {
                self.send(target.as_str(), path, class);
            }
        }
        if !call.forwarded.is_empty() {
            let uses = &mut self.uses[caller.expect("registered forwarder")];
            uses.forwarding.push(index);
            for fact in uses.seen.clone() {
                self.forward(call, &fact);
            }
        }
    }
}

fn caller(file: &AdapterFileSemantics, call: &Call) -> Option<String> {
    Some(format!(
        "{}:{}",
        file.path.display(),
        call.enclosing_qualified_name.as_ref()?
    ))
}

pub(in crate::facade) fn resolve(files: &mut [&mut AdapterFileSemantics]) {
    let mut classes = BTreeMap::new();
    let mut flow = Flow::default();
    let mut direct = Vec::new();
    for (i, file) in files.iter_mut().enumerate() {
        // Appending two B-trees walks the accumulated map on every file.
        // Insert just this file's entries, preserving last-definition wins.
        classes.extend(std::mem::take(&mut file.dispatch.classes));
        for (j, site) in file.dispatch.sites.iter().enumerate() {
            let Some(caller) = caller(file, &file.calls[site.index]) else {
                continue;
            };
            match &site.receiver.source {
                Source::RawFile | Source::File { .. } => {}
                Source::Exact(types) => direct.push(((i, j), types[0].clone())),
                Source::Parameter(_) => {
                    let id = flow.register(caller);
                    flow.uses[id].sites.push((i, j));
                }
            }
        }
    }
    fields::resolve(files, &classes);
    registries::resolve(files);
    resources::resolve(files, &classes);
    inherited::resolve(files, &classes, &flow);
    for ((i, j), class) in direct {
        let file = &mut *files[i];
        let site = &file.dispatch.sites[j];
        if let Some(member) = lookup(&classes, &class, &site.member)
            && site.usage.is_some() == member.usage.is_some()
        {
            let original = &mut file.calls[site.index];
            if !site.executes(member) {
                file.dispatch.rewritten.push(site.index);
                original.target = ResolvedTarget::Unknown;
                continue;
            }
            if original.target.definition() != Some(&member.key) || site.usage.is_none() {
                if original.target.is_unknown() && site.usage.is_some() {
                    file.unresolved_sites.retain(|site| {
                        site.implicit_operation.is_some() || site.location != original.location
                    });
                    file.unresolved_calls = file.unresolved_sites.len();
                }
                file.dispatch.rewritten.push(site.index);
                *original = site.specialize(original, member, None);
            }
        } else if let Some(entry) = classes.get(&class)
            && let Some(call) = site.fallback(entry, &file.calls[site.index])
        {
            file.dispatch.rewritten.push(site.index);
            file.calls[site.index] = call;
        }
    }
    // With no parameter-dependent sites, evidence propagation cannot add
    // any specializations or reconcile any further unresolved calls.
    if flow.uses.is_empty() {
        return;
    }
    flow.seed(files);
    while let Some((caller, evidence)) = flow.pending.pop_front() {
        for k in 0..flow.uses[caller].forwarding.len() {
            let (i, j) = flow.uses[caller].forwarding[k];
            flow.forward(&files[i].calls[j], &evidence);
        }
        let (path, class) = &evidence;
        for k in 0..flow.uses[caller].sites.len() {
            let (i, j) = flow.uses[caller].sites[k];
            let file = &mut *files[i];
            let site = &file.dispatch.sites[j];
            if site.inherited_only
                || !matches!(&site.receiver.source,Source::Parameter(name) if name==path)
            {
                continue;
            }
            let Some(member) = lookup(&classes, class, &site.member) else {
                continue;
            };
            let original = &mut file.calls[site.index];
            if site.usage.is_some() != member.usage.is_some()
                || (site.usage.is_some() && original.target.definition() == Some(&member.key))
            {
                continue;
            }
            let guard = predicates::dispatch(path, class);
            file.dispatch.rewritten.push(site.index);
            original.conditions.push((guard.clone(), false));
            if !site.executes(member) {
                continue;
            }
            let call = site.specialize(original, member, Some(&guard));
            flow.edge(Some(caller), (i, file.calls.len()), &call);
            file.calls.push(call);
        }
    }
    reconcile_coverage(files, &classes, &flow);
}

// Keep partial resolutions visible to --strict. A formerly unresolved method
// is fully resolved only when all its observed incoming calls supply a known
// receiver with the correct invocation mode. A forwarded unknown stays a gap.
fn reconcile_coverage(
    files: &mut [&mut AdapterFileSemantics],
    classes: &BTreeMap<String, Arc<Class>>,
    flow: &Flow,
) {
    let mut inputs = vec![Vec::new(); flow.uses.len()];
    for (i, file) in files.iter().enumerate() {
        for (j, call) in file.calls.iter().enumerate() {
            if let Some(target) = call.target.definition()
                && let Some(&id) = flow.ids.get(target.as_str())
                && !flow.uses[id].sites.is_empty()
            {
                inputs[id].push((i, j));
            }
        }
    }
    let mut resolved = Vec::new();
    for (uses, inputs) in flow.uses.iter().zip(inputs) {
        if inputs.is_empty() {
            continue;
        }
        for &(i, j) in &uses.sites {
            let site = &files[i].dispatch.sites[j];
            let call = &files[i].calls[site.index];
            let Source::Parameter(receiver) = &site.receiver.source else {
                continue;
            };
            if !site.inherited_only
                && site.usage.is_some()
                && call.target.is_unknown()
                && inputs.iter().all(|&(f, c)| {
                    files[f].calls[c].bindings.iter().any(|(key, _)| {
                        predicates::exact(key).is_some_and(|(path, class)| {
                            path == receiver
                                && lookup(classes, class, &site.member)
                                    .is_some_and(|m| m.usage == site.usage)
                        })
                    })
                })
            {
                resolved.push((i, call.location));
            }
        }
    }
    for (i, location) in resolved {
        files[i]
            .unresolved_sites
            .retain(|site| site.implicit_operation.is_some() || site.location != location);
        files[i].unresolved_calls = files[i].unresolved_sites.len();
    }
}
