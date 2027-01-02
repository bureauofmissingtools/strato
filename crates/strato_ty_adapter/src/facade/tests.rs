use super::*;
use crate::targets::DunderOperation;
use ruff_python_ast::{Expr, Stmt};

fn facade_with_source(source: &str) -> (tempfile::TempDir, StratoTyFacade, FileId) {
    let tempdir = tempfile::tempdir().expect("tempdir");
    std::fs::write(tempdir.path().join("sample.py"), source).expect("write source");
    let project = StratoProject::from_root(tempdir.path()).expect("project setup");
    let facade = StratoTyFacade::new(project);
    let file = facade.files()[0].id();
    (tempdir, facade, file)
}

#[test]
fn facade_resolves_direct_call_callable_reference_property_dunder_and_executor_paths() {
    let (_tempdir, facade, file) = facade_with_source(
        r"
def blocking():
    return 1

class Box:
    @property
    def value(self):
        return 1

    def __add__(self, other):
        return self

    def run_in_executor(self, executor, callback):
        return callback()

def main():
    box = Box()
    blocking()
    blocking
    box.value
    box + box
    box.run_in_executor(None, blocking)
",
    );
    let parsed = facade.parsed_module(file).unwrap().unwrap();
    let main = parsed
        .suite()
        .iter()
        .find_map(|stmt| match stmt {
            Stmt::FunctionDef(function) if function.name.as_str() == "main" => Some(function),
            _ => None,
        })
        .expect("main function");
    let blocking_call = expr_stmt(&main.body[1])
        .as_call_expr()
        .expect("blocking call");
    let alias_ref = expr_stmt(&main.body[2]);
    let property_attr = expr_stmt(&main.body[3])
        .as_attribute_expr()
        .expect("property attr");
    let dunder = expr_stmt(&main.body[4]).as_bin_op_expr().expect("bin op");
    let executor_call = expr_stmt(&main.body[5])
        .as_call_expr()
        .expect("executor call");

    let call_target = facade.resolve_call_target(file, blocking_call).unwrap();
    assert!(matches!(
        call_target,
        ResolvedTarget::FirstPartyDefinition(_)
    ));

    let callable_target = facade.resolve_callable_reference(file, alias_ref).unwrap();
    assert!(!callable_target.is_unknown());

    let attribute_target = facade
        .resolve_attribute_target(file, property_attr)
        .unwrap();
    assert!(!attribute_target.is_unknown());

    let property_target = facade.resolve_property_getter(file, property_attr).unwrap();
    assert!(!property_target.is_unknown());

    let dunder_targets = facade
        .resolve_dunder_target(file, DunderOperation::Binary(dunder))
        .unwrap();
    assert_eq!(dunder_targets.len(), 1);

    assert!(
        !facade
            .resolves_to_event_loop_run_in_executor(file, executor_call)
            .unwrap()
    );
}

#[test]
fn unresolved_targets_are_none() {
    let (_tempdir, facade, file) = facade_with_source(
        r"
def main(dynamic):
    dynamic()
    dynamic.attr
    dynamic + dynamic
",
    );
    let parsed = facade.parsed_module(file).unwrap().unwrap();
    let main = parsed.suite()[0].as_function_def_stmt().expect("main");
    let dynamic_call = expr_stmt(&main.body[0])
        .as_call_expr()
        .expect("dynamic call");
    let dynamic_attr = expr_stmt(&main.body[1])
        .as_attribute_expr()
        .expect("dynamic attr");
    let dynamic_dunder = expr_stmt(&main.body[2])
        .as_bin_op_expr()
        .expect("dynamic dunder");

    assert!(
        facade
            .resolve_call_target(file, dynamic_call)
            .unwrap()
            .is_unknown()
    );
    assert!(
        facade
            .resolve_property_getter(file, dynamic_attr)
            .unwrap()
            .is_unknown()
    );
    assert_eq!(
        facade
            .resolve_dunder_target(file, DunderOperation::Binary(dynamic_dunder))
            .unwrap(),
        Vec::<ResolvedTarget>::new()
    );
}

#[test]
fn invocation_requires_a_reachable_parameter_call() {
    let (_tempdir, facade, file) = facade_with_source(
        r"
def work(): return 1
def direct(fn): return fn()
def ordinary(fn): return work()
def rebound(fn):
    fn = work
    return fn()
def skipped(fn):
    if False:
        fn()
async def handler():
    direct(work)
    ordinary(work)
    rebound(work)
    skipped(work)
",
    );
    let facts = facade.semantic_facts_in_file(file).unwrap();
    for (expression, count) in [
        ("direct(work)", 1),
        ("ordinary(work)", 0),
        ("rebound(work)", 0),
        ("skipped(work)", 0),
    ] {
        let call = facts
            .calls
            .iter()
            .find(|call| call.expression == expression)
            .unwrap();
        assert_eq!(call.invoked.len(), count, "{expression}");
    }
}

#[test]
fn passing_a_copy_invalidates_its_original_parameter_fields() {
    let (_tempdir, facade, file) = facade_with_source(
        r"
def relay(data): return data
async def handler(source):
    first = source
    copied = first
    relay(copied)
    relay(source)
    relay(first)
",
    );
    let facts = facade.semantic_facts_in_file(file).unwrap();
    for (expression, forwarded) in [
        ("relay(copied)", "source"),
        ("relay(source)", "source!"),
        ("relay(first)", "source!"),
    ] {
        let call = facts
            .calls
            .iter()
            .find(|call| call.expression == expression)
            .unwrap();
        assert!(
            call.forwarded
                .iter()
                .any(|(name, path)| name == "data" && path == forwarded),
            "{expression}: {:?}",
            call.forwarded
        );
    }
}

#[test]
fn facade_resolves_module_attribute_call_to_external_qualified_alias() {
    let (_tempdir, facade, file) = facade_with_source(
        r"
import time

async def main():
    time.sleep(1)
",
    );
    let parsed = facade.parsed_module(file).unwrap().unwrap();
    let main = parsed.suite()[1].as_function_def_stmt().expect("main");
    let sleep_call = expr_stmt(&main.body[0]).as_call_expr().expect("sleep call");

    let target = facade.resolve_call_target(file, sleep_call).unwrap();

    assert!(matches!(
        target,
        ResolvedTarget::ExternalQualifiedNames(names) if names.contains("time.sleep")
    ));
}

#[test]
fn facade_emits_property_access_semantic_fact() {
    let (_tempdir, facade, file) = facade_with_source(
        r"
class DataFetcher:
    @property
    def data(self):
        return 1

async def handler():
    fetcher = DataFetcher()
    result = fetcher.data
",
    );

    let facts = facade.semantic_facts_in_file(file).unwrap();
    assert!(facts.calls.iter().any(|call| {
            call.enclosing_qualified_name.as_deref().is_some_and(|name| name.starts_with("handler@"))
                && call.expression == "fetcher.data"
                && matches!(call.target, ResolvedTarget::FirstPartyDefinition(ref key) if key.as_str().contains(":DataFetcher.data@"))
        }));
}

#[test]
fn recoverable_errors_are_representable_without_panic() {
    let (_tempdir, facade, _file) = facade_with_source("def f(): pass");
    let Err(error) = facade.parsed_module(FileId::new(99)) else {
        panic!("unknown file should be recoverable");
    };
    assert!(matches!(error, FacadeError::UnknownFile(_)));
}

fn expr_stmt(stmt: &Stmt) -> &Expr {
    stmt.as_expr_stmt()
        .expect("expression statement")
        .value
        .as_ref()
}

#[test]
fn enrollment_matches_full_collection_after_transitive_membership_changes() {
    let dir = tempfile::tempdir().unwrap();
    let root = camino::Utf8PathBuf::from_path_buf(dir.path().canonicalize().unwrap()).unwrap();
    let app = root.join("app.py");
    let stable = root.join("stable.py");
    let bridge = root.join("bridge.py");
    let leaf = root.join("leaf.py");
    std::fs::write(
        &app,
        "from bridge import work as run\nasync def main(): run()\n",
    )
    .unwrap();
    std::fs::write(&stable, "def use(receiver): receiver.pause()\n").unwrap();
    std::fs::write(&leaf, "def pause(): pass\n").unwrap();
    // Large enough to exercise concurrent callee resolution. A call through a
    // parameter in an unchanged file acquires a receiver only after enrollment.
    let source = format!(
        "from leaf import pause\nfrom stable import use\nclass Worker:\n    def pause(self): pause()\ndef work():\n    use(Worker())\n{}",
        "    pause()  # repeated dependency call\n".repeat(240)
    );
    std::fs::write(&bridge, source).unwrap();
    let project = StratoProject::from_paths(&root, [&app, &stable]).unwrap();
    let mut facade = StratoTyFacade::new(project);
    let (initial, mut enrollment) = facade.begin_enrollment(std::slice::from_ref(&root));
    assert_eq!(initial, facade.project_semantics());
    assert!(
        initial[0]
            .1
            .as_ref()
            .unwrap()
            .calls
            .iter()
            .any(|call| { call.definition_path.as_deref() == Some(bridge.as_std_path()) })
    );
    for path in [&bridge, &leaf] {
        let data = enrollment.include(path).unwrap();
        let (id, _) = facade.include_dependency(path).unwrap();
        assert_eq!(data.calls, facade.semantic_facts_in_file(id).unwrap().calls);
    }
    let final_files = enrollment.finish();
    assert_eq!(final_files, facade.project_semantics());
    assert_ne!(initial[0], final_files[0]);
    assert_ne!(initial[1], final_files[1]);
}

#[test]
fn balanced_queue_preserves_order_and_returns_every_result_once() {
    use std::sync::Arc;
    let dir = tempfile::tempdir().unwrap();
    let root = camino::Utf8PathBuf::from_path_buf(dir.path().canonicalize().unwrap()).unwrap();
    let sources = (0..41)
        .map(|i| {
            let path = root.join(format!("file{i:02}.py"));
            let source = "pass\n".repeat(i + 1);
            std::fs::write(&path, &source).unwrap();
            (path, Arc::new(source))
        })
        .collect();
    let project =
        StratoProject::from_snapshot(root.as_std_path(), sources, &[], &[], "3.9").unwrap();
    let facade = StratoTyFacade::new(project);
    let results = facade
        .map_files(|worker, file| (file.id().index(), worker.project().source_size(file.id())));
    assert_eq!(
        results,
        (0..41).map(|i| (i, (i + 1) * 5)).collect::<Vec<_>>()
    );
    for workers in [1, 2, 4, 8, 16] {
        let order = (0..41).rev().collect::<Vec<_>>();
        let values = facade.map_ordered(&order, workers, |_, i| i);
        assert_eq!(values, (0..41).collect::<Vec<_>>());
    }
}

#[test]
fn imported_alias_allows_only_one_constructor_in_a_chain() {
    let (_tempdir, facade, file) = facade_with_source(
        r"
from missing_client import Client as C
client = C()
C.send
C().send
client.send
client.factory().send
",
    );
    let parsed = facade.parsed_module(file).unwrap().unwrap();
    facade
        .with_model(file, |_, model| {
            let symbol = |index: usize, allow_instance| {
                imported_symbol(model, expr_stmt(&parsed.suite()[index]), allow_instance)
            };
            assert_eq!(
                symbol(2, false).as_deref(),
                Some("missing_client.Client.send")
            );
            for index in [3, 4] {
                assert_eq!(symbol(index, false), None);
                assert_eq!(
                    symbol(index, true).as_deref(),
                    Some("missing_client.Client.send")
                );
            }
            assert_eq!(symbol(5, true), None);
        })
        .unwrap();
}

#[test]
fn graph_facts_keep_sites_and_do_not_replace_full_semantics() {
    use std::sync::Arc;
    let dir = tempfile::tempdir().unwrap();
    let root = camino::Utf8PathBuf::from_path_buf(dir.path().canonicalize().unwrap()).unwrap();
    let path = root.join("example.py");
    let source = "import time\nasync def pause(): time.sleep(0.1)\n";
    std::fs::write(&path, source).unwrap();
    let sources = BTreeMap::from([(path, Arc::new(source.to_owned()))]);
    let project =
        StratoProject::resume(None, root.as_std_path(), &sources, &[], &[], "3.12").unwrap();
    let full = StratoTyFacade::new(project);
    let mut graph = full.clone();
    graph.use_graph_facts();
    let (expected, _) = full.begin_enrollment(&[]);
    let mut ranges = expected.clone();
    let calls = &mut ranges[0].1.as_mut().unwrap().calls;
    assert!(
        calls
            .iter()
            .any(|call| call.expression == "time.sleep(0.1)")
    );
    for call in calls {
        call.expression.clear();
    }
    assert_eq!(graph.begin_enrollment(&[]).0, ranges);
    assert_eq!(full.begin_enrollment(&[]).0, expected);
}

#[test]
fn overlapping_enrollments_keep_separate_expression_modes() {
    use std::sync::Arc;
    let dir = tempfile::tempdir().unwrap();
    let root = camino::Utf8PathBuf::from_path_buf(dir.path().canonicalize().unwrap()).unwrap();
    let path = root.join("example.py");
    let dep = root.join("dep.py");
    let source = "from dep import wait\nasync def pause(): wait()\n";
    std::fs::write(&path, source).unwrap();
    std::fs::write(&dep, "import time\ndef wait(): time.sleep(0.1)\n").unwrap();
    let sources = BTreeMap::from([(path, Arc::new(source.to_owned()))]);
    let project =
        StratoProject::resume(None, root.as_std_path(), &sources, &[], &[], "3.12").unwrap();
    let full = StratoTyFacade::new(project);
    let mut graph = full.clone();
    graph.use_graph_facts();
    let (_, mut complete) = full.begin_enrollment(std::slice::from_ref(&root));
    let (_, mut compact) = graph.begin_enrollment(std::slice::from_ref(&root));
    assert!(
        compact
            .include(&dep)
            .unwrap()
            .calls
            .iter()
            .all(|c| c.expression.is_empty())
    );
    assert!(
        complete
            .include(&dep)
            .unwrap()
            .calls
            .iter()
            .any(|c| c.expression == "time.sleep(0.1)")
    );
    let finished = compact.finish();
    assert!(
        finished[0]
            .1
            .as_ref()
            .unwrap()
            .calls
            .iter()
            .all(|c| c.expression.is_empty())
    );
    let finished = complete.finish();
    assert!(
        finished[0]
            .1
            .as_ref()
            .unwrap()
            .calls
            .iter()
            .any(|c| c.expression == "wait()")
    );
}
