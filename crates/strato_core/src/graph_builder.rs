//! Phase 4 callable graph construction over Strato-owned facts.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use camino::{Utf8Path, Utf8PathBuf};

use crate::{
    annotator::{AnnotationEffects, classify_annotations},
    graph::{BlockingStatus, CallEdge, CallGraph, CallableKind, EdgeKind, NodeId},
    types::{
        BlockingDatabase, CallableParam, ExecutorWrapperConfig, FileKind, FileSyntax,
        FunctionSyntax, SemanticCall, SemanticCallKind, SemanticFacts, SemanticTarget,
        definition_key,
    },
};

/// Build a deterministic callable-level call graph from parser and semantic facts.
#[must_use]
pub fn build_call_graph(
    syntax_by_path: &BTreeMap<Utf8PathBuf, FileSyntax>,
    semantic_facts: &SemanticFacts,
    blocking_database: &BlockingDatabase,
    executor_wrappers: &BTreeMap<String, ExecutorWrapperConfig>,
) -> CallGraph {
    let mut builder = GraphBuilder {
        graph: CallGraph::default(),
        blocking_database,
        executor_wrappers: executor_wrappers.clone(),
        stubs: BTreeMap::new(),
        external_nodes: HashMap::new(),
    };
    let effects = classify_annotations(syntax_by_path, semantic_facts);
    builder.register_stubs(syntax_by_path, semantic_facts, &effects);
    builder.register_callable_nodes(syntax_by_path, semantic_facts, &effects);
    builder.executor_wrappers.extend(effects.executor_wrappers);
    for (path, calls) in &semantic_facts.calls_by_path {
        builder.add_file_edges(path, calls);
    }
    builder.graph.finish_edges();
    crate::overrides::source::apply(
        &mut builder.graph,
        syntax_by_path,
        semantic_facts,
        blocking_database,
    );
    crate::context::index_loop_entries(&mut builder.graph, syntax_by_path, semantic_facts);
    builder.graph.index_caches(semantic_facts);
    builder.graph.index_imports(semantic_facts);
    builder.graph
}

/// A stub may describe a selected implementation, or merely an external library.
/// Neither a stub signature nor its placeholder body is itself executable.
struct Stub {
    reason: Option<String>,
    status: BlockingStatus,
    implementation: Option<NodeId>,
    origin: Option<(Utf8PathBuf, crate::types::SourceLocation)>,
}

struct GraphBuilder<'a> {
    graph: CallGraph,
    blocking_database: &'a BlockingDatabase,
    executor_wrappers: BTreeMap<String, ExecutorWrapperConfig>,
    stubs: BTreeMap<String, Stub>,
    // Only alias resolution is shared. Call-site guards, callback forwarding
    // and nonblocking exceptions still depend on the particular invocation.
    external_nodes: HashMap<&'a BTreeSet<String>, Option<NodeId>>,
}

impl<'a> GraphBuilder<'a> {
    fn register_stubs(
        &mut self,
        syntax_by_path: &BTreeMap<Utf8PathBuf, FileSyntax>,
        facts: &SemanticFacts,
        effects: &AnnotationEffects,
    ) {
        for (path, syntax) in syntax_by_path {
            if syntax.kind != FileKind::Stub {
                continue;
            }
            let Some(module) = facts.module_names.get(path) else {
                continue;
            };
            for function in &syntax.functions {
                let key = definition_key(path, function);
                let name = public_name(
                    module,
                    &function.qualified_name,
                    effects.kinds.get(&key).copied(),
                );
                let stub = self.stubs.entry(name.clone()).or_insert(Stub {
                    reason: None,
                    status: BlockingStatus::Unknown,
                    implementation: None,
                    origin: None,
                });
                if let Some(&status) = effects.statuses.get(&key) {
                    stub.status = annotated_status(stub.status, status);
                    if stub.status == BlockingStatus::KnownBlocking {
                        stub.reason = effects.reasons.get(&key).cloned();
                        stub.origin = Some((path.clone(), function.location));
                    }
                }
                if let Some(wrapper) = effects.executor_wrappers.get(&key) {
                    self.executor_wrappers.insert(name, wrapper.clone());
                }
            }
        }
    }

    fn register_callable_nodes(
        &mut self,
        syntax_by_path: &BTreeMap<Utf8PathBuf, FileSyntax>,
        facts: &SemanticFacts,
        effects: &AnnotationEffects,
    ) {
        let mut functions = syntax_by_path
            .iter()
            .filter(|(_, syntax)| syntax.kind == FileKind::Source)
            .flat_map(|(path, syntax)| {
                syntax
                    .functions
                    .iter()
                    .map(move |function| (path, function))
            })
            .collect::<Vec<_>>();
        functions.sort_by_key(|(path, f)| (&f.qualified_name, *path, f.location));
        self.graph.reserve_declarations(functions.len());
        let has_config = !self.blocking_database.configured_entries.is_empty()
            || !self.blocking_database.blocking_modules.is_empty();
        let need_public_name = has_config || !self.stubs.is_empty();
        for (path, function) in functions {
            let identity = definition_key(path, function);
            let kind = effects
                .kinds
                .get(&identity)
                .copied()
                .unwrap_or_else(|| callable_kind(function));
            let public = need_public_name
                .then(|| facts.module_names.get(path))
                .flatten()
                .map(|module| public_name(module, &function.qualified_name, Some(kind)));
            let configured = public
                .as_ref()
                .filter(|_| has_config && function.qualified_name != "<module>")
                .filter(|name| self.blocking_database.matches_configured_target(name));
            let stub = public.as_ref().and_then(|name| self.stubs.get_mut(name));
            let annotation = annotated_status(
                effects
                    .statuses
                    .get(&identity)
                    .copied()
                    .unwrap_or(BlockingStatus::Unknown),
                stub.as_ref().map_or(BlockingStatus::Unknown, |s| s.status),
            );
            let status = if annotation != BlockingStatus::Unknown {
                annotation
            } else if configured.is_some_and(|n| !self.blocking_database.rules.contains_key(n)) {
                BlockingStatus::KnownBlocking
            } else if !function.is_async && effects.offloaded.contains(&identity) {
                BlockingStatus::KnownNonBlocking
            } else {
                BlockingStatus::Unknown
            };
            let reason = effects
                .reasons
                .get(&identity)
                .or_else(|| stub.as_ref()?.reason.as_ref())
                .cloned();
            let id = self.graph.add_node_with_identity(
                identity,
                function.qualified_name.clone(),
                kind,
                function.is_async,
                Some(function.location),
                status,
            );
            if let Some(reason) = reason {
                self.graph.reasons.insert(id, reason);
            }
            if let Some(name) = configured.filter(|_| annotation == BlockingStatus::Unknown) {
                self.graph.set_database_name(id, name.clone());
            }
            if let Some(stub) = stub {
                stub.implementation = Some(id);
                if status == BlockingStatus::KnownBlocking
                    && let Some(origin) = &stub.origin
                {
                    self.graph.record_stub_origin(id, origin.clone());
                }
            }
        }
    }

    fn add_file_edges(&mut self, path: &Utf8Path, calls: &'a [SemanticCall]) {
        // Calls are in source order and usually share one caller for a run
        // of sites. Keep a single scratch key for changes of scope.
        let mut key = format!("{path}:");
        let prefix = key.len();
        let mut caller = None;
        for call in calls {
            if call.kind == SemanticCallKind::Annotation
                || (matches!(call.target, SemanticTarget::Unknown)
                    && !call.is_to_thread
                    && !call.is_event_loop_run_in_executor)
            {
                continue;
            }
            let Some(owner) = call.enclosing_qualified_name.as_deref() else {
                continue;
            };
            if caller.is_none() || &key[prefix..] != owner {
                key.truncate(prefix);
                key.push_str(owner);
                caller = self.graph.node_id(&key);
            }
            if let Some(from) = caller {
                self.add_semantic_edge(from, call);
            }
        }
    }

    fn builtin_names(&self, target: &'a SemanticTarget) -> Option<&'a BTreeSet<String>> {
        let SemanticTarget::ExternalQualifiedNames(names) = target else {
            return None;
        };
        (!names.iter().any(|name| {
            self.blocking_database.matches_configured_target(name)
                || self
                    .stubs
                    .get(name)
                    .is_some_and(|s| s.status != BlockingStatus::Unknown)
        }))
        .then_some(names)
    }

    fn add_semantic_edge(&mut self, from: NodeId, call: &'a SemanticCall) {
        let wrapper = self.executor_wrapper(call);
        if let Some((name, param)) = &wrapper
            && let Some((_, target)) = call.arguments.iter().find(|(key, _)| key == param)
            && let Some(to) = self.node_for_target(target)
        {
            let via = self
                .graph
                .node_id(name)
                .unwrap_or_else(|| self.ensure_external_node(name, BlockingStatus::Unknown));
            self.graph.add_edge(CallEdge {
                conditions: call.conditions.clone(),
                bindings: Vec::new(),
                forwarded: Vec::new(),
                from,
                to,
                kind: EdgeKind::DirectCall,
                location: call.location,
                in_executor: true,
                via: Some(via),
                via_location: None,
                protected: true,
            });
        }

        let mut conditions = call.conditions.clone();
        if let Some(names) = self.builtin_names(&call.target)
            && crate::database::is_nonblocking(&mut conditions, names, call)
        {
            return;
        }
        // Offloading a callback does not offload the wrapper's own setup code.
        // Preserve its ordinary edge and suppress only the chosen callback.
        let Some(to) = self.node_for_target(&call.target) else {
            return;
        };
        let Some(kind) = edge_kind(call.kind, self.graph.nodes()[to.0].kind) else {
            return;
        };
        if call.kind == SemanticCallKind::ImplicitDunder && self.graph.nodes()[to.0].is_async {
            self.graph.implicit_async.insert(to);
        }
        if self.graph.nodes()[to.0].blocking_status != BlockingStatus::KnownNonBlocking {
            for invocation in &call.invoked {
                let selector = &invocation.selector;
                if wrapper
                    .as_ref()
                    .is_some_and(|(_, protected)| protected == selector)
                {
                    continue;
                }
                if let Some((_, target)) =
                    call.arguments.iter().find(|(param, _)| param == selector)
                    // Callback arguments belong to the wrapper. They cannot
                    // prove which stream an external parser receives.
                    && self.builtin_names(target).and_then(crate::database::parser_stream).is_none()
                    && let Some(callback) = self.node_for_target(target)
                {
                    self.graph.add_edge(CallEdge {
                        conditions: call.conditions.clone(),
                        bindings: invocation.bindings.clone(),
                        forwarded: invocation.forwarded.clone(),
                        from,
                        to: callback,
                        kind,
                        location: call.location,
                        in_executor: false,
                        via: Some(to),
                        via_location: Some(invocation.site),
                        protected: false,
                    });
                }
            }
        }
        self.add_invocation(call, from, to, kind, conditions);
    }

    fn add_invocation(
        &mut self,
        call: &SemanticCall,
        from: NodeId,
        to: NodeId,
        kind: EdgeKind,
        mut conditions: crate::rules::Conditions,
    ) {
        let name = self.graph.database_name(to);
        if !self.blocking_database.rules.is_empty()
            && let Some(rule) = self
                .blocking_database
                .canonical_name(name)
                .and_then(|n| self.blocking_database.rules.get(n))
            && self
                .stubs
                .get(name)
                .is_none_or(|s| s.status == BlockingStatus::Unknown)
        {
            let mut guard = conditions.clone();
            let active = rule.unless.as_ref().is_none_or(|(key, value)| {
                if matches!(call.target, SemanticTarget::ExternalQualifiedNames(_))
                    && call.definition_path.is_none()
                {
                    guard.push((" opaque".into(), true));
                    return true;
                }
                crate::rules::require_difference(call, key, value, &mut guard)
            });
            if self.graph.nodes()[to.0].location.is_none() {
                if !active {
                    return;
                }
                conditions = guard;
            } else if active && self.graph.nodes()[to.0].blocking_status == BlockingStatus::Unknown
            {
                // A declaration adds a separate possible wait. Preserve the body even on a poll.
                let root =
                    self.ensure_external_node(&rule.entry.name, BlockingStatus::KnownBlocking);
                self.graph.add_edge(CallEdge {
                    conditions: guard,
                    bindings: vec![],
                    forwarded: vec![],
                    from,
                    to: root,
                    kind,
                    location: call.location,
                    in_executor: false,
                    via: None,
                    via_location: None,
                    protected: false,
                });
            }
        }
        self.graph.add_edge(CallEdge {
            conditions,
            bindings: call.bindings.clone(),
            forwarded: call.forwarded.clone(),
            from,
            to,
            kind,
            location: call.location,
            in_executor: false,
            via: None,
            via_location: None,
            protected: false,
        });
    }

    fn executor_wrapper(&self, call: &SemanticCall) -> Option<(String, CallableParam)> {
        if call.is_to_thread {
            return Some(("asyncio.to_thread".into(), CallableParam::Position(0)));
        }
        if call.is_event_loop_run_in_executor {
            return Some(("loop.run_in_executor".into(), CallableParam::Position(1)));
        }
        let configured = |name: &str| {
            self.executor_wrappers
                .get(name)
                .map(|wrapper| (name.to_owned(), wrapper.callable_param.clone()))
        };
        match &call.target {
            SemanticTarget::ExternalQualifiedNames(names) => {
                names.iter().find_map(|name| configured(name)).or_else(|| {
                    let name = names.iter().find(|name| {
                        crate::annotator::is_sync_adapter(name)
                            || matches!(
                                name.as_str(),
                                "starlette.concurrency.run_in_threadpool"
                                    | "fastapi.concurrency.run_in_threadpool"
                            )
                    })?;
                    let selector =
                        call.arguments
                            .iter()
                            .find_map(|(selector, _)| match selector {
                                CallableParam::Position(0) => Some(selector.clone()),
                                CallableParam::Keyword(key) if key == "func" => {
                                    Some(selector.clone())
                                }
                                _ => None,
                            })?;
                    Some((name.clone(), selector))
                })
            }
            SemanticTarget::FirstPartyDefinition(_) if self.executor_wrappers.is_empty() => None,
            SemanticTarget::FirstPartyDefinition(key) => configured(key).or_else(|| {
                let module = call.module_name.as_ref()?;
                let node = self.graph.node_id(key)?;
                configured(&format!(
                    "{module}.{}",
                    self.graph.nodes()[node.0].qualified_name
                ))
            }),
            SemanticTarget::Unknown => None,
        }
    }

    fn node_for_target(&mut self, target: &'a SemanticTarget) -> Option<NodeId> {
        match target {
            SemanticTarget::FirstPartyDefinition(definition) => self.graph.node_id(definition),
            SemanticTarget::ExternalQualifiedNames(names) => {
                if let Some(id) = self.external_nodes.get(names) {
                    return *id;
                }
                let id = self.external_node_for_aliases(names);
                self.external_nodes.insert(names, id);
                id
            }
            SemanticTarget::Unknown => None,
        }
    }

    fn external_node_for_aliases(&mut self, aliases: &BTreeSet<String>) -> Option<NodeId> {
        if let Some(id) = aliases
            .iter()
            .find_map(|name| self.stubs.get(name)?.implementation)
        {
            return Some(id);
        }
        if aliases.iter().any(|name| {
            self.stubs
                .get(name)
                .is_some_and(|s| s.status == BlockingStatus::KnownNonBlocking)
        }) {
            return None;
        }
        let alias = aliases
            .iter()
            .find(|name| {
                self.stubs
                    .get(*name)
                    .is_some_and(|s| s.status == BlockingStatus::KnownBlocking)
            })
            .or_else(|| {
                aliases
                    .iter()
                    .find(|name| self.blocking_database.entries.contains_key(*name))
            })
            .or_else(|| {
                aliases
                    .iter()
                    .find(|name| self.blocking_database.matches_blocking_target(name))
            })?;
        let id = self.ensure_external_node(alias, BlockingStatus::KnownBlocking);
        if let Some(reason) = self.stubs.get(alias).and_then(|stub| stub.reason.clone()) {
            self.graph.reasons.insert(id, reason);
        }
        if let Some(origin) = self.stubs.get(alias).and_then(|stub| stub.origin.as_ref()) {
            self.graph.record_stub_origin(id, origin.clone());
        }
        Some(id)
    }

    fn ensure_external_node(&mut self, alias: &str, status: BlockingStatus) -> NodeId {
        self.graph.add_node(
            alias.to_string(),
            CallableKind::Function,
            false,
            None,
            status,
        )
    }
}

fn annotated_status(a: BlockingStatus, b: BlockingStatus) -> BlockingStatus {
    match (a, b) {
        (BlockingStatus::KnownNonBlocking, _) | (_, BlockingStatus::KnownNonBlocking) => {
            BlockingStatus::KnownNonBlocking
        }
        (BlockingStatus::KnownBlocking, _) | (_, BlockingStatus::KnownBlocking) => {
            BlockingStatus::KnownBlocking
        }
        _ => BlockingStatus::Unknown,
    }
}

// A property signature and its accessors can coexist in a single stub.
// Qualify writes with the descriptor slots also used by the adapter.
fn public_name(module: &str, name: &str, kind: Option<CallableKind>) -> String {
    let slot = match kind {
        Some(CallableKind::PropertySetter) => ".fset",
        Some(CallableKind::PropertyDeleter) => ".fdel",
        _ => "",
    };
    format!("{module}.{name}{slot}")
}

fn callable_kind(function: &FunctionSyntax) -> CallableKind {
    if function.name.starts_with("<lambda>") || function.qualified_name.contains(".<lambda>@") {
        return CallableKind::Lambda;
    }
    if function.name.starts_with("__") && function.name.ends_with("__") {
        return CallableKind::DunderMethod;
    }
    match (function.qualified_name.contains('.'), function.is_async) {
        (true, true) => CallableKind::AsyncMethod,
        (true, false) => CallableKind::Method,
        (false, true) => CallableKind::AsyncFunction,
        (false, false) => CallableKind::Function,
    }
}

fn edge_kind(operation: SemanticCallKind, target: CallableKind) -> Option<EdgeKind> {
    Some(match operation {
        SemanticCallKind::Annotation => return None,
        SemanticCallKind::ModuleImport => EdgeKind::ModuleImport,
        SemanticCallKind::AttributeRead if target != CallableKind::Property => return None,
        SemanticCallKind::AttributeRead
        | SemanticCallKind::DescriptorRead
        | SemanticCallKind::AttributeWrite => EdgeKind::PropertyAccess,
        SemanticCallKind::DecoratorCall => EdgeKind::DecoratorCall,
        SemanticCallKind::ImplicitDunder => EdgeKind::ImplicitDunder,
        _ if target == CallableKind::DunderMethod => EdgeKind::ImplicitDunder,
        SemanticCallKind::DirectCall => EdgeKind::DirectCall,
        SemanticCallKind::MethodCall => EdgeKind::MethodCall,
        SemanticCallKind::SuperCall => EdgeKind::SuperCall,
    })
}

/// Add an explicitly modeled subtype only at an existing resolved read.
/// Preserve the declared edge and its guards. A stale model must never
/// silently change the results after a refactor or partial selection.
pub(crate) fn apply_property_dispatch(
    graph: &mut CallGraph,
    syntax: &BTreeMap<Utf8PathBuf, FileSyntax>,
    facts: &SemanticFacts,
    rules: &BTreeSet<crate::types::PropertyDispatch>,
) -> Result<(), crate::discovery::DiscoverError> {
    use crate::discovery::DiscoverError;

    let mut names = BTreeMap::<String, Vec<NodeId>>::new();
    for (path, file) in syntax {
        let Some(module) = facts.module_names.get(path) else {
            continue;
        };
        for function in &file.functions {
            if let Some(id) = graph.node_id(&definition_key(path, function)) {
                let name = public_name(
                    module,
                    &function.qualified_name,
                    Some(graph.nodes()[id.0].kind),
                );
                names.entry(name).or_default().push(id);
            }
        }
    }
    let resolve = |name: &str, getter: bool| {
        if let Some([id]) = names.get(name).map(Vec::as_slice)
            && (!getter || graph.nodes()[id.0].kind == CallableKind::Property)
        {
            return Ok(*id);
        }
        Err(DiscoverError::Config {
            message: format!(
                "property-dispatch cannot resolve a unique {} '{name}' in analyzed sources",
                if getter { "getter" } else { "caller" }
            ),
        })
    };
    let mut extra = Vec::new();
    for rule in rules {
        let from = resolve(&rule.caller, false)?;
        let declared = resolve(&rule.declared, true)?;
        let to = resolve(&rule.implementation, true)?;
        let start = extra.len();
        for edge in graph.edges() {
            if edge.from == from && edge.to == declared && edge.kind == EdgeKind::PropertyAccess {
                extra.push(CallEdge { to, ..edge.clone() });
            }
        }
        if extra.len() == start {
            return Err(DiscoverError::Config {
                message: format!(
                    "property-dispatch found no read of '{}' in '{}'",
                    rule.declared, rule.caller
                ),
            });
        }
    }
    for edge in extra {
        graph.add_edge(edge);
    }
    graph.finish_edges();
    Ok(())
}
