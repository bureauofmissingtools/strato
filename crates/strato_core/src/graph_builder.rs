//! Phase 4 callable graph construction over Strato-owned facts.

use std::collections::{BTreeMap, BTreeSet};

use camino::Utf8PathBuf;

use crate::{
    annotator::classify_annotations,
    graph::{BlockingStatus, CallEdge, CallGraph, CallableKind, EdgeKind},
    types::{
        BlockingDatabase, CallableParam, ExecutorWrapperConfig, FileKind, FileSyntax,
        FunctionSyntax, SemanticCall, SemanticFacts, SemanticTarget,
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
    let mut builder = GraphBuilder::new(blocking_database, executor_wrappers);
    builder.register_callable_nodes(syntax_by_path, semantic_facts);
    builder.stub_blocking_targets = stub_blocking_targets(syntax_by_path, semantic_facts);
    builder.apply_annotations(syntax_by_path, semantic_facts);
    builder.add_semantic_edges(semantic_facts);
    builder.graph.finish_edges();
    builder.graph
}

struct GraphBuilder<'a> {
    graph: CallGraph,
    decorators_by_function: BTreeMap<String, BTreeSet<String>>,
    blocking_database: &'a BlockingDatabase,
    executor_wrappers: BTreeMap<String, ExecutorWrapperConfig>,
    stub_blocking_targets: BTreeSet<String>,
}

impl<'a> GraphBuilder<'a> {
    fn new(
        blocking_database: &'a BlockingDatabase,
        executor_wrappers: &'a BTreeMap<String, ExecutorWrapperConfig>,
    ) -> Self {
        Self {
            graph: CallGraph::default(),
            decorators_by_function: BTreeMap::new(),
            blocking_database,
            executor_wrappers: executor_wrappers.clone(),
            stub_blocking_targets: BTreeSet::new(),
        }
    }

    fn register_callable_nodes(
        &mut self,
        syntax_by_path: &BTreeMap<Utf8PathBuf, FileSyntax>,
        facts: &SemanticFacts,
    ) {
        let mut functions = syntax_by_path
            .iter()
            .flat_map(|(path, syntax)| {
                syntax
                    .functions
                    .iter()
                    .map(move |function| (path.clone(), function))
            })
            .collect::<Vec<_>>();
        functions.sort_by(|left, right| {
            left.1
                .qualified_name
                .cmp(&right.1.qualified_name)
                .then_with(|| left.0.cmp(&right.0))
                .then_with(|| left.1.location.cmp(&right.1.location))
        });

        for (path, function) in functions {
            let kind = callable_kind(function);
            let identity = callable_identity(&path, &function.qualified_name);
            let database_name = facts
                .module_names
                .get(&path)
                .map(|module| format!("{module}.{}", function.qualified_name))
                .filter(|name| self.blocking_database.matches_blocking_target(name));
            let blocking_status = if database_name.is_some() {
                BlockingStatus::KnownBlocking
            } else {
                BlockingStatus::Unknown
            };
            let id = self.graph.add_node_with_identity(
                identity.clone(),
                function.qualified_name.clone(),
                kind,
                function.is_async,
                Some(function.location),
                blocking_status,
            );
            if let Some(name) = database_name {
                self.graph.set_database_name(id, name);
            }
            self.decorators_by_function.insert(
                identity,
                function
                    .decorators
                    .iter()
                    .map(|decorator| decorator.trim().trim_start_matches('@').to_string())
                    .collect(),
            );
        }
    }

    fn add_semantic_edges(&mut self, semantic_facts: &SemanticFacts) {
        for (path, calls) in &semantic_facts.calls_by_path {
            let mut ordered = calls.iter().collect::<Vec<_>>();
            ordered.sort_by(|left, right| {
                left.location
                    .cmp(&right.location)
                    .then_with(|| left.expression.cmp(&right.expression))
            });
            for call in ordered {
                self.add_semantic_edge(path, call);
            }
        }
    }

    fn apply_annotations(
        &mut self,
        syntax_by_path: &BTreeMap<Utf8PathBuf, FileSyntax>,
        semantic_facts: &SemanticFacts,
    ) {
        let effects = classify_annotations(syntax_by_path, semantic_facts);
        for (qualified_name, status) in effects.statuses {
            if let Some(id) = self.graph.node_id(qualified_name.as_str()) {
                self.graph.set_blocking_status(id, status);
            }
        }
        self.executor_wrappers.extend(effects.executor_wrappers);
    }

    fn add_semantic_edge(&mut self, path: &camino::Utf8Path, call: &SemanticCall) {
        let Some(enclosing_name) = call.enclosing_qualified_name.as_deref() else {
            return;
        };
        let enclosing = callable_identity(path, enclosing_name);
        let Some(from) = self.graph.node_id(&enclosing) else {
            return;
        };
        if let Some((name, param)) = self.executor_wrapper(call) {
            if let Some((_, target)) = call.arguments.iter().find(|(key, _)| *key == param)
                && let Some(to) = self.node_for_target(target)
            {
                let via = self
                    .graph
                    .node_id(&name)
                    .unwrap_or_else(|| self.ensure_external_node(&name, BlockingStatus::Unknown));
                self.graph.add_edge(CallEdge {
                    from,
                    to,
                    kind: EdgeKind::DirectCall,
                    location: call.location,
                    in_executor: true,
                    via: Some(via),
                    protected: true,
                });
            }
            return;
        }

        let Some(to) = self.node_for_target(&call.target) else {
            return;
        };
        // A single-step forwarder invokes this particular argument. Attaching
        // it globally to the forwarder would taint every other caller.
        if self.graph.nodes()[to.0].blocking_status != BlockingStatus::KnownNonBlocking {
            for (selector, target) in &call.arguments {
                if call.invoked.contains(selector)
                    && let Some(callback) = self.node_for_target(target)
                {
                    self.graph.add_edge(CallEdge {
                        from,
                        to: callback,
                        kind: EdgeKind::DirectCall,
                        location: call.location,
                        in_executor: false,
                        via: Some(to),
                        protected: false,
                    });
                }
            }
        }
        let is_decorator = self.is_parsed_decorator(&enclosing, call.expression.as_str());
        let Some(kind) = edge_kind(call, self.graph.nodes()[to.0].kind, is_decorator) else {
            return;
        };

        self.graph.add_edge(CallEdge {
            from,
            to,
            kind,
            location: call.location,
            in_executor: false,
            via: None,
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
                names.iter().find_map(|name| configured(name))
            }
            SemanticTarget::FirstPartyDefinition(key) => configured(key).or_else(|| {
                let module = call.module_name.as_ref()?;
                let node = self.graph.node(key)?;
                configured(&format!("{module}.{}", node.qualified_name))
            }),
            SemanticTarget::Unknown => None,
        }
    }

    fn node_for_target(&mut self, target: &SemanticTarget) -> Option<crate::graph::NodeId> {
        match target {
            SemanticTarget::FirstPartyDefinition(definition) => self.graph.node_id(definition),
            SemanticTarget::ExternalQualifiedNames(names) => self.external_node_for_aliases(names),
            SemanticTarget::Unknown => None,
        }
    }

    fn external_node_for_aliases(
        &mut self,
        aliases: &BTreeSet<String>,
    ) -> Option<crate::graph::NodeId> {
        aliases.iter().find_map(|alias| {
            self.external_blocking_status(alias.as_str())
                .map(|status| self.ensure_external_node(alias.as_str(), status))
        })
    }

    fn ensure_external_node(
        &mut self,
        alias: &str,
        status: BlockingStatus,
    ) -> crate::graph::NodeId {
        self.graph.add_node(
            alias.to_string(),
            CallableKind::Function,
            false,
            None,
            status,
        )
    }

    fn external_blocking_status(&self, alias: &str) -> Option<BlockingStatus> {
        if self.blocking_database.matches_blocking_target(alias)
            || self.stub_blocking_targets.contains(alias)
        {
            Some(BlockingStatus::KnownBlocking)
        } else {
            None
        }
    }

    fn is_parsed_decorator(&self, enclosing: &str, expression: &str) -> bool {
        self.decorators_by_function
            .get(enclosing)
            .is_some_and(|decorators| {
                decorators.contains(expression.trim().trim_start_matches('@'))
            })
    }
}

fn callable_identity(path: &camino::Utf8Path, qualified_name: &str) -> String {
    format!("{path}:{qualified_name}")
}

fn stub_blocking_targets(
    syntax_by_path: &BTreeMap<Utf8PathBuf, FileSyntax>,
    facts: &SemanticFacts,
) -> BTreeSet<String> {
    let mut targets = BTreeSet::new();
    for (path, syntax) in syntax_by_path {
        if syntax.kind != FileKind::Stub {
            continue;
        }
        let Some(module) = facts.module_names.get(path) else {
            continue;
        };
        for function in &syntax.functions {
            if function.decorators.iter().any(|decorator| {
                let decorator = decorator.trim().trim_start_matches('@').trim();
                decorator == "blocking" || decorator.ends_with(".blocking")
            }) {
                targets.insert(format!("{module}.{}", function.qualified_name));
            }
        }
    }
    targets
}

fn callable_kind(function: &FunctionSyntax) -> CallableKind {
    if function.name.starts_with("<lambda>") || function.qualified_name.contains(".<lambda>@") {
        return CallableKind::Lambda;
    }
    if function.name.starts_with("__") && function.name.ends_with("__") {
        return CallableKind::DunderMethod;
    }
    if has_decorator(function, "property") {
        return CallableKind::Property;
    }
    if has_decorator(function, "classmethod") {
        return CallableKind::ClassMethod;
    }
    if has_decorator(function, "staticmethod") {
        return CallableKind::StaticMethod;
    }
    if function.qualified_name.contains('.') {
        if function.is_async {
            CallableKind::AsyncMethod
        } else {
            CallableKind::Method
        }
    } else if function.is_async {
        CallableKind::AsyncFunction
    } else {
        CallableKind::Function
    }
}

fn has_decorator(function: &FunctionSyntax, decorator: &str) -> bool {
    function
        .decorators
        .iter()
        .any(|value| value == decorator || value.ends_with(&format!(".{decorator}")))
}

fn edge_kind(
    call: &SemanticCall,
    target_kind: CallableKind,
    is_decorator: bool,
) -> Option<EdgeKind> {
    let expression = call.expression.trim();
    if matches!(target_kind, CallableKind::Property) {
        return Some(EdgeKind::PropertyAccess);
    }
    if call.attribute_read {
        return None;
    }
    if is_decorator {
        return Some(EdgeKind::DecoratorCall);
    }
    if matches!(target_kind, CallableKind::DunderMethod) {
        return Some(EdgeKind::ImplicitDunder);
    }
    if !expression.contains('(') {
        return None;
    }
    if expression.starts_with("super().") {
        return Some(EdgeKind::SuperCall);
    }
    if expression
        .split_once('(')
        .is_some_and(|(callee, _)| callee.contains('.'))
    {
        Some(EdgeKind::MethodCall)
    } else {
        Some(EdgeKind::DirectCall)
    }
}
