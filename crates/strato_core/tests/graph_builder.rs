#![allow(missing_docs)]

use std::collections::{BTreeMap, BTreeSet};

use camino::Utf8PathBuf;
use strato_core::{
    graph::{BlockingStatus, CallGraph, CallableKind},
    graph_builder::build_call_graph,
    types::{
        BlockingCategory, BlockingDatabase, BlockingEntry, CallableParam, ExecutorWrapperConfig,
        FileKind, FileSyntax, FunctionSyntax, SemanticCall, SemanticCallKind, SemanticFacts,
        SemanticTarget, SourceLocation,
    },
};

fn loc(start: u32) -> SourceLocation {
    SourceLocation {
        start,
        end: start + 1,
    }
}

fn function(
    name: &str,
    qualified_name: &str,
    is_async: bool,
    decorators: &[&str],
    start: u32,
) -> FunctionSyntax {
    FunctionSyntax {
        name: name.to_string(),
        qualified_name: qualified_name.to_string(),
        is_async,
        decorators: decorators
            .iter()
            .map(std::string::ToString::to_string)
            .collect(),
        location: loc(start),
    }
}

fn syntax(path: &Utf8PathBuf, functions: Vec<FunctionSyntax>) -> BTreeMap<Utf8PathBuf, FileSyntax> {
    BTreeMap::from([(
        path.clone(),
        FileSyntax {
            context: Box::default(),
            path: path.clone(),
            kind: FileKind::Source,
            functions,
            classes: Vec::new(),
            imports: Vec::new(),
            call_sites: Vec::new(),
        },
    )])
}

fn call(
    enclosing: &str,
    kind: SemanticCallKind,
    expression: &str,
    target: SemanticTarget,
    in_executor: bool,
    start: u32,
) -> SemanticCall {
    SemanticCall {
        conditions: vec![],
        bindings: vec![],
        forwarded: vec![],
        poll_arguments: vec![],
        definition_path: None,
        reason: None,
        nonblocking_socket: false,
        enclosing_qualified_name: Some(enclosing.to_string()),
        expression: expression.to_string(),
        target,
        is_event_loop_run_in_executor: in_executor,
        arguments: vec![],
        invoked: vec![],
        kind,
        callable_param: None,
        module_name: None,
        is_to_thread: false,
        location: loc(start),
    }
}

fn first_party(path: &Utf8PathBuf, name: &str) -> SemanticTarget {
    SemanticTarget::FirstPartyDefinition(format!("{path}:{name}"))
}

fn externals(names: &[&str]) -> SemanticTarget {
    SemanticTarget::ExternalQualifiedNames(
        names.iter().map(std::string::ToString::to_string).collect(),
    )
}

fn database() -> BlockingDatabase {
    BlockingDatabase {
        aliases: BTreeMap::new(),
        rules: BTreeMap::new(),
        configured_entries: BTreeSet::new(),
        entries: BTreeMap::from([(
            "time.sleep".to_string(),
            BlockingEntry {
                name: "time.sleep".to_string(),
                help: "Use asyncio.sleep()".to_string(),
                category: BlockingCategory::Sleep,
            },
        )]),
        blocking_modules: BTreeSet::from(["legacy.mod".to_string()]),
    }
}

fn graph_with_callable_kinds() -> CallGraph {
    let path = Utf8PathBuf::from("/workspace/app.py");
    let syntax_by_path = syntax(
        &path,
        vec![
            function("handler", "handler", true, &[], 1),
            function("helper", "helper", false, &[], 10),
            function("method", "Worker.method", false, &[], 20),
            function("factory", "Worker.factory", false, &["classmethod"], 30),
            function("parse", "Worker.parse", false, &["staticmethod"], 40),
            function("data", "Worker.data", false, &["property"], 50),
            function("__str__", "Worker.__str__", false, &[], 60),
            function("<lambda>", "handler.<lambda>@70:1", false, &[], 70),
        ],
    );
    let semantic_facts = SemanticFacts {
        unresolved_calls: 0,
        unselected_definitions: BTreeMap::new(),
        unresolved_sites: BTreeMap::new(),
        startup_imports: BTreeMap::new(),
        unresolved_imports: BTreeMap::new(),
        submitted: std::collections::BTreeSet::new(),
        stub_annotations: BTreeMap::new(),
        module_names: BTreeMap::new(),
        calls_by_path: BTreeMap::from([(
            path.clone(),
            vec![
                call(
                    "Worker.factory@30",
                    SemanticCallKind::Annotation,
                    "classmethod",
                    externals(&["builtins.classmethod"]),
                    false,
                    29,
                ),
                call(
                    "Worker.parse@40",
                    SemanticCallKind::Annotation,
                    "staticmethod",
                    externals(&["builtins.staticmethod"]),
                    false,
                    39,
                ),
                call(
                    "Worker.data@50",
                    SemanticCallKind::Annotation,
                    "property",
                    externals(&["builtins.property"]),
                    false,
                    49,
                ),
                call(
                    "handler@1",
                    SemanticCallKind::DirectCall,
                    "helper()",
                    first_party(&path, "helper@10"),
                    false,
                    100,
                ),
                call(
                    "handler@1",
                    SemanticCallKind::MethodCall,
                    "worker.method()",
                    first_party(&path, "Worker.method@20"),
                    false,
                    110,
                ),
                call(
                    "handler@1",
                    SemanticCallKind::AttributeRead,
                    "worker.data",
                    first_party(&path, "Worker.data@50"),
                    false,
                    120,
                ),
                call(
                    "handler@1",
                    SemanticCallKind::ImplicitDunder,
                    "str(worker)",
                    first_party(&path, "Worker.__str__@60"),
                    false,
                    130,
                ),
                call(
                    "handler@1",
                    SemanticCallKind::SuperCall,
                    "super().method()",
                    first_party(&path, "Worker.method@20"),
                    false,
                    140,
                ),
            ],
        )]),
        warnings: Vec::new(),
    };

    build_call_graph(
        &syntax_by_path,
        &semantic_facts,
        &database(),
        &BTreeMap::new(),
    )
}

#[test]
fn graph_builder_registers_callable_kinds_and_first_party_edges() {
    let graph = graph_with_callable_kinds();
    let kinds = graph
        .nodes()
        .iter()
        .map(|node| (node.qualified_name.as_str(), node.kind))
        .collect::<BTreeMap<_, _>>();
    assert_eq!(kinds["handler"], CallableKind::AsyncFunction);
    assert_eq!(kinds["helper"], CallableKind::Function);
    assert_eq!(kinds["Worker.method"], CallableKind::Method);
    assert_eq!(kinds["Worker.factory"], CallableKind::ClassMethod);
    assert_eq!(kinds["Worker.parse"], CallableKind::StaticMethod);
    assert_eq!(kinds["Worker.data"], CallableKind::Property);
    assert_eq!(kinds["Worker.__str__"], CallableKind::DunderMethod);
    assert_eq!(kinds["handler.<lambda>@70:1"], CallableKind::Lambda);

    let snapshots = graph.edge_snapshots();
    assert!(
        snapshots
            .iter()
            .any(|edge| edge
                == "handler -> helper [DirectCall executor=false via=- protected=false]")
    );
    assert!(
        snapshots.iter().any(|edge| edge
            == "handler -> Worker.method [MethodCall executor=false via=- protected=false]")
    );
    assert!(snapshots.iter().any(|edge| edge
        == "handler -> Worker.data [PropertyAccess executor=false via=- protected=false]"));
    assert!(snapshots.iter().any(|edge| edge
        == "handler -> Worker.__str__ [ImplicitDunder executor=false via=- protected=false]"));
    assert!(
        snapshots.iter().any(|edge| edge
            == "handler -> Worker.method [SuperCall executor=false via=- protected=false]")
    );
}

#[test]
fn graph_builder_materializes_only_known_external_phantoms_and_skips_unknowns() {
    let path = Utf8PathBuf::from("/workspace/app.py");
    let syntax_by_path = syntax(&path, vec![function("handler", "handler", true, &[], 1)]);
    let semantic_facts = SemanticFacts {
        unresolved_calls: 0,
        unselected_definitions: BTreeMap::new(),
        unresolved_sites: BTreeMap::new(),
        startup_imports: BTreeMap::new(),
        unresolved_imports: BTreeMap::new(),
        submitted: std::collections::BTreeSet::new(),
        stub_annotations: BTreeMap::new(),
        module_names: BTreeMap::new(),
        calls_by_path: BTreeMap::from([(
            path,
            vec![
                call(
                    "handler@1",
                    SemanticCallKind::DirectCall,
                    "time.sleep(1)",
                    externals(&["time.sleep"]),
                    false,
                    10,
                ),
                call(
                    "handler@1",
                    SemanticCallKind::DirectCall,
                    "legacy.mod.slow()",
                    externals(&["legacy.mod.slow"]),
                    false,
                    20,
                ),
                call(
                    "handler@1",
                    SemanticCallKind::DirectCall,
                    "legacy.module_extra.slow()",
                    externals(&["legacy.module_extra.slow"]),
                    false,
                    30,
                ),
                call(
                    "handler@1",
                    SemanticCallKind::DirectCall,
                    "unknown()",
                    SemanticTarget::Unknown,
                    false,
                    40,
                ),
            ],
        )]),
        warnings: Vec::new(),
    };

    let graph = build_call_graph(
        &syntax_by_path,
        &semantic_facts,
        &database(),
        &BTreeMap::new(),
    );

    let node_names = graph
        .nodes()
        .iter()
        .map(|node| node.qualified_name.as_str())
        .collect::<BTreeSet<_>>();
    assert!(node_names.contains("time.sleep"));
    assert!(node_names.contains("legacy.mod.slow"));
    assert!(!node_names.contains("legacy.module_extra.slow"));
    assert!(!node_names.contains("unknown"));
    assert_eq!(
        graph.node("time.sleep").map(|node| node.blocking_status),
        Some(BlockingStatus::KnownBlocking)
    );
    assert_eq!(
        graph
            .node("legacy.mod.slow")
            .map(|node| node.blocking_status),
        Some(BlockingStatus::KnownBlocking)
    );
    assert_eq!(graph.edges().len(), 2);
}

#[test]
fn graph_builder_skips_unknown_dynamic_call_property_and_dunder_without_artifacts() {
    let path = Utf8PathBuf::from("/workspace/app.py");
    let syntax_by_path = syntax(&path, vec![function("handler", "handler", true, &[], 1)]);
    let semantic_facts = SemanticFacts {
        unresolved_calls: 0,
        unselected_definitions: BTreeMap::new(),
        unresolved_sites: BTreeMap::new(),
        startup_imports: BTreeMap::new(),
        unresolved_imports: BTreeMap::new(),
        submitted: std::collections::BTreeSet::new(),
        stub_annotations: BTreeMap::new(),
        module_names: BTreeMap::new(),
        calls_by_path: BTreeMap::from([(
            path,
            vec![
                call(
                    "handler@1",
                    SemanticCallKind::DirectCall,
                    "funcs[0]()",
                    SemanticTarget::Unknown,
                    false,
                    10,
                ),
                call(
                    "handler@1",
                    SemanticCallKind::AttributeRead,
                    "item.unknown_property",
                    SemanticTarget::Unknown,
                    false,
                    20,
                ),
                call(
                    "handler@1",
                    SemanticCallKind::ImplicitDunder,
                    "left + right",
                    SemanticTarget::Unknown,
                    false,
                    30,
                ),
            ],
        )]),
        warnings: Vec::new(),
    };

    let graph = build_call_graph(
        &syntax_by_path,
        &semantic_facts,
        &database(),
        &BTreeMap::new(),
    );

    assert_eq!(graph.edge_snapshots(), Vec::<String>::new());
    assert_eq!(graph.nodes().len(), 1);
    assert!(graph.node("handler").is_some());
    assert!(graph.node("funcs[0]").is_none());
    assert!(graph.node("item.unknown_property").is_none());
    assert!(graph.node("left.__add__").is_none());
}

#[test]
fn graph_builder_marks_decorator_and_executor_wrapper_edges() {
    let path = Utf8PathBuf::from("/workspace/app.py");
    let syntax_by_path = syntax(
        &path,
        vec![
            function("decorator", "decorator", false, &[], 1),
            function("handler", "handler", true, &["decorator"], 10),
        ],
    );
    let mut semantic_facts = SemanticFacts {
        unresolved_calls: 0,
        unselected_definitions: BTreeMap::new(),
        unresolved_sites: BTreeMap::new(),
        startup_imports: BTreeMap::new(),
        unresolved_imports: BTreeMap::new(),
        submitted: std::collections::BTreeSet::new(),
        stub_annotations: BTreeMap::new(),
        module_names: BTreeMap::new(),
        calls_by_path: BTreeMap::from([(
            path.clone(),
            vec![
                call(
                    "handler@10",
                    SemanticCallKind::DecoratorCall,
                    "decorator",
                    first_party(&path, "decorator@1"),
                    false,
                    11,
                ),
                call(
                    "handler@10",
                    SemanticCallKind::DirectCall,
                    "asyncio.to_thread(time.sleep, 1)",
                    externals(&["asyncio.to_thread"]),
                    false,
                    20,
                ),
                call(
                    "handler@10",
                    SemanticCallKind::DirectCall,
                    "mylib.offload(time.sleep, 1)",
                    externals(&["mylib.offload"]),
                    false,
                    30,
                ),
            ],
        )]),
        warnings: Vec::new(),
    };
    let calls = semantic_facts.calls_by_path.get_mut(&path).unwrap();
    calls[1].is_to_thread = true;
    for call in &mut calls[1..] {
        call.arguments
            .push((CallableParam::Position(0), externals(&["time.sleep"])));
    }
    let wrappers = BTreeMap::from([(
        "mylib.offload".to_string(),
        ExecutorWrapperConfig {
            callable_param: CallableParam::Position(0),
        },
    )]);

    let graph = build_call_graph(&syntax_by_path, &semantic_facts, &database(), &wrappers);

    assert!(
        graph.edge_snapshots().iter().any(|edge| edge
            == "handler -> decorator [DecoratorCall executor=false via=- protected=false]")
    );
    assert!(graph.edge_snapshots().iter().any(|edge| edge == "handler -> time.sleep [DirectCall executor=true via=asyncio.to_thread protected=true]"));
    assert!(graph.edge_snapshots().iter().any(|edge| edge
        == "handler -> time.sleep [DirectCall executor=true via=mylib.offload protected=true]"));
}

#[test]
fn graph_builder_distinguishes_decorator_calls_from_attribute_reads() {
    let path = Utf8PathBuf::from("/workspace/app.py");
    let syntax_by_path = syntax(
        &path,
        vec![
            function("decorator", "decorator", false, &[], 1),
            function("helper", "helper", false, &[], 5),
            function("handler", "handler", true, &["decorator"], 10),
        ],
    );
    let semantic_facts = SemanticFacts {
        unresolved_calls: 0,
        unselected_definitions: BTreeMap::new(),
        unresolved_sites: BTreeMap::new(),
        startup_imports: BTreeMap::new(),
        unresolved_imports: BTreeMap::new(),
        submitted: std::collections::BTreeSet::new(),
        stub_annotations: BTreeMap::new(),
        module_names: BTreeMap::new(),
        calls_by_path: BTreeMap::from([(
            path.clone(),
            vec![
                call(
                    "handler@10",
                    SemanticCallKind::DecoratorCall,
                    "decorator",
                    first_party(&path, "decorator@1"),
                    false,
                    11,
                ),
                call(
                    "handler@10",
                    SemanticCallKind::AttributeRead,
                    "helper",
                    first_party(&path, "helper@5"),
                    false,
                    12,
                ),
            ],
        )]),
        warnings: Vec::new(),
    };

    let graph = build_call_graph(
        &syntax_by_path,
        &semantic_facts,
        &database(),
        &BTreeMap::new(),
    );

    assert!(graph.edge_snapshots().iter().any(|edge| {
        edge == "handler -> decorator [DecoratorCall executor=false via=- protected=false]"
    }));
    assert!(
        !graph
            .edge_snapshots()
            .iter()
            .any(|edge| edge.contains("handler -> helper"))
    );
}

#[test]
fn graph_builder_is_deterministic_across_repeated_builds() {
    let path = Utf8PathBuf::from("/workspace/app.py");
    let syntax_by_path = syntax(
        &path,
        vec![
            function("b", "b", false, &[], 20),
            function("a", "a", false, &[], 10),
        ],
    );
    let semantic_facts = SemanticFacts {
        unresolved_calls: 0,
        unselected_definitions: BTreeMap::new(),
        unresolved_sites: BTreeMap::new(),
        startup_imports: BTreeMap::new(),
        unresolved_imports: BTreeMap::new(),
        submitted: std::collections::BTreeSet::new(),
        stub_annotations: BTreeMap::new(),
        module_names: BTreeMap::new(),
        calls_by_path: BTreeMap::from([(
            path.clone(),
            vec![
                call(
                    "a@10",
                    SemanticCallKind::DirectCall,
                    "b()",
                    first_party(&path, "b@20"),
                    false,
                    30,
                ),
                call(
                    "a@10",
                    SemanticCallKind::DirectCall,
                    "time.sleep(1)",
                    externals(&["time.sleep"]),
                    false,
                    40,
                ),
            ],
        )]),
        warnings: Vec::new(),
    };

    let first = build_call_graph(
        &syntax_by_path,
        &semantic_facts,
        &database(),
        &BTreeMap::new(),
    );
    let second = build_call_graph(
        &syntax_by_path,
        &semantic_facts,
        &database(),
        &BTreeMap::new(),
    );

    assert_eq!(first.node_snapshots(), second.node_snapshots());
    assert_eq!(first.edge_snapshots(), second.edge_snapshots());
}

#[test]
fn real_executor_arguments_have_protected_edges_only_when_recognized() {
    use strato_core::{
        AnalysisOptions, discovery::discover_project, parser::parse_project,
        semantics::analyze_semantics,
    };
    let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures");
    for (fixture, target, configured) in [
        ("a03_executor_safe", "time.sleep", false),
        ("a04_to_thread_safe", "time.sleep", false),
        ("a15_executor_wrapper_config", "time.sleep", true),
        ("a19_alias_wrapper", "time.sleep", true),
        ("a32_partial_executor_wrapper", "time.sleep", false),
        ("a42_keyword_executor_wrapper", "slow", true),
    ] {
        let manifest =
            discover_project(fixtures.join(fixture), &AnalysisOptions::defaults()).unwrap();
        let parsed = parse_project(&manifest).unwrap();
        let facts = analyze_semantics(&parsed).unwrap();
        let build = |wrappers: &BTreeMap<String, ExecutorWrapperConfig>| {
            build_call_graph(
                &parsed.syntax_by_path,
                &facts,
                &manifest.blocking_database,
                wrappers,
            )
        };
        let graph = build(&manifest.escape_hatch_config.executor_wrappers);
        assert!(
            graph.edges().iter().any(|edge| {
                edge.in_executor
                    && edge.protected
                    && edge.via.is_some()
                    && graph.nodes()[edge.to.0].qualified_name == target
            }),
            "{fixture}: {:#?}",
            graph.edge_snapshots()
        );
        if configured {
            let control = build(&BTreeMap::new());
            assert!(
                control
                    .edges()
                    .iter()
                    .any(|edge| !edge.protected
                        && control.nodes()[edge.to.0].qualified_name == target),
                "{fixture} should invoke the callback inline without the configured offload policy: {:?}",
                control.edge_snapshots()
            );
            assert!(
                !control.edges().iter().any(|edge| edge.protected),
                "{fixture}"
            );
        }
    }
}
